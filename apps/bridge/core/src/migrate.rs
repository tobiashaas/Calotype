//! Take the server's data over into the local engine, once (ADR 008): the folder
//! `tools/migrate/export_server.py` writes — profiles, train jobs, photos with their previews,
//! edit results — read into `engine.sqlite3`; features computed in Rust from the previews,
//! every ready profile retrained in Rust.
//!
//! Ids stay: profiles keep the server's ids (Lightroom's choices stay valid), photos are keyed
//! by catalog UUID as in the local engine. Models are not taken over — a Rust profile learns
//! from Rust features (`histstats-face-v2-rs`), never from the server's vectors.

use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use anyhow::{bail, Context, Result};
use serde::Deserialize;
use serde_json::Value;

use crate::local::LocalEngine;
use crate::local_store::{StoredJob, StoredProfile};

pub const EXPORT_SCHEMA: &str = "server-export-v1";

#[derive(Debug, Deserialize)]
pub struct ServerExport {
    pub schema_version: String,
    pub profiles: Vec<ExportProfile>,
    pub train_jobs: Vec<ExportTrainJob>,
    pub photos: Vec<ExportPhoto>,
    pub edit_results: Vec<ExportResult>,
}

#[derive(Debug, Deserialize)]
pub struct ExportProfile {
    pub id: String,
    pub name: String,
    pub genre: String,
    pub format_type: String,
    pub color_type: String,
    pub status: String,
    #[serde(default)]
    pub version: i64,
    #[serde(default)]
    pub base_preset: Value,
    #[serde(default)]
    pub retouch: Value,
    #[serde(default)]
    pub accepted_marker: Option<Value>,
    #[serde(default)]
    pub failure_reason: Option<String>,
    #[serde(default)]
    pub deleted: bool,
}

#[derive(Debug, Deserialize)]
pub struct ExportTrainJob {
    pub job_id: String,
    pub profile_id: String,
    pub photos: Vec<String>,
    #[serde(default)]
    pub untouched: Value,
    #[serde(default)]
    pub accepted: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct ExportPhoto {
    pub uuid: String,
    #[serde(default)]
    pub settings: Value,
    #[serde(default)]
    pub exif: Value,
    /// Path of the preview inside the export folder; none when the server had none.
    pub preview: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct ExportResult {
    pub job_id: String,
    pub photo: String,
    pub profile_id: Option<String>,
    pub lr_settings: Value,
}

/// What the import did.
#[derive(Debug, Default)]
pub struct Report {
    pub profiles: usize,
    pub train_jobs: usize,
    pub photos: usize,
    /// Photos without a usable preview: (catalog UUID, why). They are not stored; the Bridge
    /// prepares them again when the plugin registers them.
    pub photos_skipped: Vec<(String, String)>,
    pub edit_results: usize,
    /// Per retrained profile: (name, the train job as it ended).
    pub trained: Vec<(String, StoredJob)>,
}

pub fn read_export(dir: &Path) -> Result<ServerExport> {
    let path = dir.join("export.json");
    let text = std::fs::read_to_string(&path)
        .with_context(|| format!("cannot read {}", path.display()))?;
    let export: ServerExport = serde_json::from_str(&text)
        .with_context(|| format!("{} is not a server export", path.display()))?;
    if export.schema_version != EXPORT_SCHEMA {
        bail!(
            "{} has schema {}, expected {EXPORT_SCHEMA}",
            path.display(),
            export.schema_version
        );
    }
    Ok(export)
}

/// Import an export folder into an empty local engine; `progress(done, total)` while the
/// photos' features are computed (on all cores). With `train`, every ready, live profile is
/// retrained afterwards.
pub fn import(
    engine: &LocalEngine,
    dir: &Path,
    export: &ServerExport,
    train: bool,
    progress: &(dyn Fn(usize, usize) + Sync),
) -> Result<Report> {
    if !engine.store().is_empty()? {
        bail!("the local engine already holds profiles or photos — import only into a new one");
    }
    let mut report = Report::default();

    // Photos first: their features are the long part.
    let next = AtomicUsize::new(0);
    let done = AtomicUsize::new(0);
    let skipped = Mutex::new(Vec::new());
    let total = export.photos.len();
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(photo) = export.photos.get(i) else {
                    break;
                };
                let outcome = match &photo.preview {
                    None => Err("no preview on the server".to_owned()),
                    Some(rel) => std::fs::read(dir.join(rel))
                        .map_err(|e| format!("{rel}: {e}"))
                        .and_then(|jpeg| {
                            engine
                                .import_photo(&photo.uuid, &photo.settings, &photo.exif, &jpeg)
                                .map_err(|e| format!("{e:#}"))
                        }),
                };
                if let Err(why) = outcome {
                    skipped.lock().unwrap().push((photo.uuid.clone(), why));
                }
                let n = done.fetch_add(1, Ordering::Relaxed) + 1;
                if n.is_multiple_of(250) || n == total {
                    progress(n, total);
                }
            });
        }
    });
    report.photos_skipped = skipped.into_inner().unwrap();
    report.photos = total - report.photos_skipped.len();

    {
        let store = engine.store();
        for p in &export.profiles {
            store.import_profile(&StoredProfile {
                id: p.id.clone(),
                name: p.name.clone(),
                genre: p.genre.clone(),
                format_type: p.format_type.clone(),
                color_type: p.color_type.clone(),
                // A ready profile has no model until it is retrained here.
                status: if p.status == "ready" {
                    "training".into()
                } else {
                    p.status.clone()
                },
                version: p.version,
                model: None,
                base_preset: object_or_empty(&p.base_preset),
                retouch: object_or_empty(&p.retouch),
                accepted_marker: p.accepted_marker.clone().filter(Value::is_object),
                failure_reason: p.failure_reason.clone(),
                deleted: p.deleted,
            })?;
            report.profiles += 1;
        }
        for j in &export.train_jobs {
            store.add_train_job(
                &j.job_id,
                &j.profile_id,
                &j.photos,
                &object_or_empty(&j.untouched),
                &j.accepted,
            )?;
            report.train_jobs += 1;
        }
        for r in &export.edit_results {
            store.add_result(&r.job_id, &r.photo, r.profile_id.as_deref(), &r.lr_settings)?;
            report.edit_results += 1;
        }
    }

    if train {
        for p in export
            .profiles
            .iter()
            .filter(|p| p.status == "ready" && !p.deleted)
        {
            report
                .trained
                .push((p.name.clone(), engine.train_now(&p.id)?));
        }
    }
    Ok(report)
}

fn object_or_empty(v: &Value) -> Value {
    if v.is_object() {
        v.clone()
    } else {
        Value::Object(Default::default())
    }
}
