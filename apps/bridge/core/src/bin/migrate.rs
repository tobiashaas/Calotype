//! `calotype-migrate <export-dir>`: the server's data into the local engine, once (ADR 008).
//!
//! Reads the folder `tools/migrate/export_server.py` wrote, computes the features in Rust,
//! stores everything in `engine.sqlite3` of the Bridge's data folder and retrains every ready
//! profile in Rust. Then set `"engine": "local"` in `bridge.json` and restart the Bridge.
//! Stop the Bridge first; the import refuses a local engine that already holds data.

use std::path::PathBuf;

use anyhow::Result;
use calotype_bridge_core::config::default_data_dir;
use calotype_bridge_core::local::LocalEngine;
use calotype_bridge_core::migrate::{import, read_export};
use clap::Parser;

#[derive(Parser)]
#[command(about = "Take the server's profiles, photos and results over into the local engine")]
struct Args {
    /// Folder written by tools/migrate/export_server.py
    export: PathBuf,
    /// The Bridge's data folder (default: the usual one, or CALOTYPE_BRIDGE_DATA_DIR)
    #[arg(long)]
    data_dir: Option<PathBuf>,
    /// Import only, without retraining the profiles
    #[arg(long)]
    no_train: bool,
}

fn main() -> Result<()> {
    let args = Args::parse();
    let data_dir = match args.data_dir {
        Some(d) => d,
        None => default_data_dir()?,
    };
    let export = read_export(&args.export)?;
    println!(
        "{} profiles, {} train jobs, {} photos, {} edit results → {}",
        export.profiles.len(),
        export.train_jobs.len(),
        export.photos.len(),
        export.edit_results.len(),
        data_dir
            .join(calotype_bridge_core::local::STORE_FILE)
            .display()
    );
    let engine = LocalEngine::open(&data_dir)?;
    let started = std::time::Instant::now();
    let report = import(
        &engine,
        &args.export,
        &export,
        !args.no_train,
        &|done, total| {
            println!(
                "  features {done} / {total} ({:.0} s)",
                started.elapsed().as_secs_f64()
            );
        },
    )?;
    println!(
        "imported {} profiles, {} train jobs, {} photos, {} edit results",
        report.profiles, report.train_jobs, report.photos, report.edit_results
    );
    if !report.photos_skipped.is_empty() {
        println!("{} photos skipped, e.g.:", report.photos_skipped.len());
        for (uuid, why) in report.photos_skipped.iter().take(10) {
            println!("  {uuid}: {why}");
        }
    }
    for (name, job) in &report.trained {
        match &job.failure_reason {
            None => println!("trained {name}: {}", job.status),
            Some(why) => println!("trained {name}: {} — {why}", job.status),
        }
    }
    println!("done in {:.0} s", started.elapsed().as_secs_f64());
    Ok(())
}
