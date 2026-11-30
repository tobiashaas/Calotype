//! How many edited photos a profile needs: train on growing random subsets of a hold-out split's
//! training photos (the split `tools/eval/engine_holdout.py` writes) and score the same held-out
//! photos each time — the yardstick for the profile's maturity stages.
//!
//!     cargo run --release -p calotype-bridge-core --example learning_curve -- \
//!         <work>/split.json %APPDATA%/Calotype/engine.sqlite3 [25,50,100,…] [repeats]
//!
//! Each size is drawn `repeats` times (default 3, a fixed seed per draw) and averaged; the
//! held-out photos are whole stretches of the shoot, so no near-identical neighbour helps.
//! Reads the vectors read-only (the Bridge may be running on the same file).

use std::collections::BTreeMap;

use calotype_edit::models::{train, TrainingRow};
use calotype_edit::sliders::Sliders;
use rusqlite::{Connection, OpenFlags};
use serde::Deserialize;

#[derive(Deserialize)]
struct Split {
    profile: String,
    rows: Vec<Row>,
    tolerance: BTreeMap<String, f64>,
}

#[derive(Deserialize)]
struct Row {
    uuid: String,
    target: Sliders,
    as_shot: bool,
    time: Option<f64>,
    test: bool,
}

/// A small deterministic shuffle (xorshift), enough to draw subsets reproducibly.
fn shuffled<T: Copy>(items: &[T], seed: u64) -> Vec<T> {
    let mut v = items.to_vec();
    let mut s = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    for i in (1..v.len()).rev() {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        v.swap(i, (s % (i as u64 + 1)) as usize);
    }
    v
}

struct Score {
    all: f64,
    exposure_mae: f64,
    exposure_within: f64,
    temp_within: f64,
}

fn score(preds: &[Sliders], test: &[&Row], tolerance: &BTreeMap<String, f64>) -> Score {
    let per = |p: &str| -> (f64, f64) {
        let errs: Vec<f64> = preds
            .iter()
            .zip(test)
            .filter_map(|(pr, t)| Some((pr.get(p)? - t.target.get(p)?).abs()))
            .collect();
        if errs.is_empty() {
            return (f64::NAN, f64::NAN);
        }
        let n = errs.len() as f64;
        (
            errs.iter().sum::<f64>() / n,
            errs.iter().filter(|e| **e <= tolerance[p]).count() as f64 / n,
        )
    };
    let all = preds
        .iter()
        .zip(test)
        .filter(|(pr, t)| {
            tolerance
                .iter()
                .all(|(p, tol)| match (pr.get(p), t.target.get(p)) {
                    (Some(a), Some(b)) => (a - b).abs() <= *tol,
                    _ => true,
                })
        })
        .count() as f64
        / test.len() as f64;
    let (exposure_mae, exposure_within) = per("exposure");
    Score {
        all,
        exposure_mae,
        exposure_within,
        temp_within: per("temp").1,
    }
}

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let split: Split = serde_json::from_str(&std::fs::read_to_string(&args[1])?)?;
    let db = Connection::open_with_flags(&args[2], OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let sizes: Vec<usize> = args
        .get(3)
        .map(|s| s.split(',').filter_map(|n| n.trim().parse().ok()).collect())
        .unwrap_or_else(|| vec![10, 25, 50, 100, 200, 400, 800, 100_000]);
    let repeats: u64 = args.get(4).and_then(|s| s.parse().ok()).unwrap_or(3);

    let mut vectors: BTreeMap<String, Vec<f64>> = BTreeMap::new();
    {
        let mut stmt =
            db.prepare("SELECT id, vector_json FROM photos WHERE vector_json IS NOT NULL")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        for row in rows {
            let (id, v) = row?;
            vectors.insert(id, serde_json::from_str(&v)?);
        }
    }
    let rows: Vec<&Row> = split
        .rows
        .iter()
        .filter(|r| vectors.contains_key(&r.uuid))
        .collect();
    let (test, pool): (Vec<&Row>, Vec<&Row>) = rows.iter().partition(|r| r.test);
    println!(
        "{}: {} training photos to draw from, {} held out\n",
        split.profile,
        pool.len(),
        test.len()
    );
    println!(
        "  photos   all sliders   exposure MAE   exposure within   temp within   (mean of draws)"
    );

    for &size in &sizes {
        let n = size.min(pool.len());
        let draws = if n == pool.len() { 1 } else { repeats };
        let mut acc = Score {
            all: 0.0,
            exposure_mae: 0.0,
            exposure_within: 0.0,
            temp_within: 0.0,
        };
        for seed in 0..draws {
            let subset: Vec<&Row> = shuffled(&pool, seed + 1).into_iter().take(n).collect();
            let training: Vec<TrainingRow> = subset
                .iter()
                .map(|r| TrainingRow {
                    vector: &vectors[&r.uuid],
                    target: &r.target,
                    as_shot: r.as_shot,
                    capture_time: r.time,
                })
                .collect();
            let model =
                train(&training, "histstats-face-v2-rs").map_err(|e| anyhow::anyhow!("{e:?}"))?;
            let preds: Vec<Sliders> = test
                .iter()
                .map(|r| model.predict(&vectors[&r.uuid], None, r.time))
                .collect::<Result<_, _>>()
                .map_err(|e| anyhow::anyhow!("{e:?}"))?;
            let s = score(&preds, &test, &split.tolerance);
            acc.all += s.all;
            acc.exposure_mae += s.exposure_mae;
            acc.exposure_within += s.exposure_within;
            acc.temp_within += s.temp_within;
        }
        let d = draws as f64;
        println!(
            "  {n:6}   {:9.1} %   {:10.3} EV   {:13.1} %   {:9.1} %",
            acc.all / d * 100.0,
            acc.exposure_mae / d,
            acc.exposure_within / d * 100.0,
            acc.temp_within / d * 100.0
        );
    }
    Ok(())
}
