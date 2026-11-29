//! The Rust half of `tools/eval/engine_holdout.py`: train on the split's training photos with the
//! local engine's features, predict the held-out ones, score like the Python half.
//!
//!     cargo run --release -p calotype-bridge-core --example engine_holdout -- \
//!         <work>/split.json %APPDATA%/Calotype/engine.sqlite3
//!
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

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let split: Split = serde_json::from_str(&std::fs::read_to_string(&args[1])?)?;
    let db = Connection::open_with_flags(&args[2], OpenFlags::SQLITE_OPEN_READ_ONLY)?;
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
    let (test, train_rows): (Vec<&Row>, Vec<&Row>) = rows.iter().partition(|r| r.test);
    println!(
        "{}: {} photos with Rust vectors — {} train, {} held out ({} of the split missing)",
        split.profile,
        rows.len(),
        train_rows.len(),
        test.len(),
        split.rows.len() - rows.len()
    );
    let training: Vec<TrainingRow> = train_rows
        .iter()
        .map(|r| TrainingRow {
            vector: &vectors[&r.uuid],
            target: &r.target,
            as_shot: r.as_shot,
            capture_time: r.time,
        })
        .collect();
    let started = std::time::Instant::now();
    let model = train(&training, "histstats-face-v2-rs").map_err(|e| anyhow::anyhow!("{e:?}"))?;
    println!("trained in {:.1} s", started.elapsed().as_secs_f64());

    let preds: Vec<Sliders> = test
        .iter()
        .map(|r| model.predict(&vectors[&r.uuid], None, r.time))
        .collect::<Result<_, _>>()
        .map_err(|e| anyhow::anyhow!("{e:?}"))?;

    println!("\nRust (local engine)");
    for (p, tol) in [
        "exposure",
        "temp",
        "tint",
        "contrast",
        "highlights",
        "shadows",
        "whites",
        "blacks",
        "vibrance",
        "saturation",
    ]
    .iter()
    .map(|p| (*p, split.tolerance[*p]))
    {
        let errs: Vec<f64> = preds
            .iter()
            .zip(&test)
            .filter_map(|(pr, t)| Some((pr.get(p)? - t.target.get(p)?).abs()))
            .collect();
        if errs.is_empty() {
            continue;
        }
        let mae = errs.iter().sum::<f64>() / errs.len() as f64;
        let within = errs.iter().filter(|e| **e <= tol).count() as f64 / errs.len() as f64;
        println!(
            "  {p:12} MAE {mae:8.3}   within {:6.1}%   (n={})",
            within * 100.0,
            errs.len()
        );
    }
    let all = preds
        .iter()
        .zip(&test)
        .filter(|(pr, t)| {
            split
                .tolerance
                .iter()
                .all(|(p, tol)| match (pr.get(p), t.target.get(p)) {
                    (Some(a), Some(b)) => (a - b).abs() <= *tol,
                    _ => true,
                })
        })
        .count();
    println!(
        "  {:12} within {:6.1}%   (n={})",
        "all sliders",
        all as f64 * 100.0 / test.len() as f64,
        test.len()
    );
    Ok(())
}
