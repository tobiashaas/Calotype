//! Background loop: turns outbox rows into engine work (ADR 013).
//!
//! 1. Pending photos → build preview → `engine.prepare`.
//! 2. Jobs waiting for photos → once all are prepared, `engine.submit`.
//! 3. Queued/running jobs → `engine.check` until they end; results arrive keyed by catalog UUID.
//!
//! The outbox owns what every engine needs: the queue in SQLite, retries with backoff and
//! photos that are offline or broken. What a job does is the engine's business.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;

use crate::db::JobRow;
use crate::engine::{PhotoInput, Prepared, Step};
use crate::preview::{build_preview, PreviewError};
use crate::AppState;

/// Photos prepared at the same time (preview building is CPU-bound, uploads wait on the
/// network — both overlap).
const PHOTO_BATCH: usize = 8;
const JOB_BATCH: usize = 20;
/// Read attempts (about a minute with the backoff) before a job goes on without a file.
const UNREACHABLE_AFTER_ATTEMPTS: i64 = 5;
/// Seconds between status checks of a queued/running job.
pub const POLL_SECS: i64 = 2;

pub async fn run(state: Arc<AppState>) {
    loop {
        // A full batch means more is waiting: go on without the idle pause.
        if tick(&state).await < PHOTO_BATCH {
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }
}

/// One pass over everything that is due; returns how many photos it handled.
/// Errors are logged, never fatal.
pub async fn tick(state: &Arc<AppState>) -> usize {
    let photos = match prepare_photos(state).await {
        Ok(n) => n,
        Err(e) => {
            tracing::warn!("photo pass failed: {e:#}");
            0
        }
    };
    if let Err(e) = advance_jobs(state).await {
        tracing::warn!("job pass failed: {e:#}");
    }
    photos
}

async fn prepare_photos(state: &Arc<AppState>) -> Result<usize> {
    let due = state.db().due_photos(PHOTO_BATCH)?;
    let count = due.len();
    let mut tasks = tokio::task::JoinSet::new();
    for photo in due {
        let state = state.clone();
        tasks.spawn(async move {
            let uuid = photo.lr_catalog_uuid.clone();
            if let Err(e) = prepare_one(&state, photo).await {
                tracing::warn!(%uuid, "photo preparation failed: {e:#}");
            }
        });
    }
    while tasks.join_next().await.is_some() {}
    Ok(count)
}

async fn prepare_one(state: &AppState, photo: crate::db::PhotoRow) -> Result<()> {
    let uuid = photo.lr_catalog_uuid.clone();
    let path = PathBuf::from(&photo.file_path);
    let known = photo.exif_snapshot.clone();
    let (preview, record) = tokio::task::spawn_blocking(move || {
        (
            build_preview(&path),
            crate::exif::camera_record(&path, &known),
        )
    })
    .await?;
    let mut photo = photo;
    photo.exif_snapshot = record;
    let jpeg = match preview {
        Ok(jpeg) => jpeg,
        // File not reachable (external drive unplugged, NAS offline): try again later.
        Err(e @ PreviewError::Read { .. }) => {
            return state.db().retry_photo_later(&uuid, &e.to_string());
        }
        Err(e) => {
            tracing::warn!(%uuid, "no usable preview: {e}");
            return state.db().mark_photo_failed(&uuid, &e.to_string());
        }
    };
    let input = PhotoInput {
        uuid: uuid.clone(),
        jpeg,
        photo,
    };
    match state.engine.prepare(input).await {
        Prepared::Ready(engine_id) => {
            tracing::info!(%uuid, engine = %engine_id, "photo prepared");
            state.db().mark_photo_uploaded(&uuid, &engine_id)
        }
        Prepared::Later(msg) => state.db().retry_photo_later(&uuid, &msg),
        Prepared::Failed(msg) => state.db().mark_photo_failed(&uuid, &msg),
    }
}

async fn advance_jobs(state: &AppState) -> Result<()> {
    let due = state.db().due_jobs(JOB_BATCH)?;
    for job in due {
        match job.status.as_str() {
            "waiting_for_photos" => submit_when_ready(state, &job).await?,
            _ => check(state, &job).await?,
        }
    }
    Ok(())
}

/// Engine photo ids of the job's photos, or the reason the job cannot run (yet).
enum PhotoReadiness {
    Ready(Vec<String>),
    Waiting,
    Failed(String),
}

fn photo_readiness(state: &AppState, job: &JobRow) -> Result<PhotoReadiness> {
    let db = state.db();
    let mut ids = Vec::with_capacity(job.lr_catalog_uuids.len());
    let mut skipped = Vec::new();
    let mut waiting = false;
    for uuid in &job.lr_catalog_uuids {
        match db.photo(uuid)? {
            None => {
                return Ok(PhotoReadiness::Failed(format!(
                    "photo {uuid} is not registered"
                )))
            }
            Some(p) if p.status == "uploaded" && p.remote_photo_id.is_some() => {
                ids.extend(p.remote_photo_id)
            }
            // One broken or offline photo must not hold up the others (found when a single
            // offline OneDrive file kept a five-photo edit job waiting forever).
            Some(p) if p.status == "failed" || unreachable(&p) => {
                let reason = p.last_error.unwrap_or_default();
                skipped.push(format!("photo {uuid} skipped: {reason}"));
            }
            Some(_) => waiting = true,
        }
    }
    if waiting {
        return Ok(PhotoReadiness::Waiting);
    }
    if ids.is_empty() {
        return Ok(PhotoReadiness::Failed(format!(
            "no usable photo ({})",
            skipped.join("; ")
        )));
    }
    for reason in &skipped {
        tracing::warn!(job = %job.job_id, "{reason}");
    }
    Ok(PhotoReadiness::Ready(ids))
}

/// File still not readable after several tries: the job goes on without it. The photo
/// itself keeps being retried, so a later job can use it once the drive is back.
fn unreachable(photo: &crate::db::PhotoRow) -> bool {
    photo.attempts >= UNREACHABLE_AFTER_ATTEMPTS
        && photo
            .last_error
            .as_deref()
            .is_some_and(|e| e.starts_with(crate::preview::READ_ERROR_PREFIX))
}

async fn submit_when_ready(state: &AppState, job: &JobRow) -> Result<()> {
    let photo_ids = match photo_readiness(state, job)? {
        PhotoReadiness::Ready(ids) => ids,
        PhotoReadiness::Waiting => {
            state.db().update_job(&job.job_id, &job.status, None, 1)?;
            return Ok(());
        }
        PhotoReadiness::Failed(reason) => {
            state.db().fail_job(&job.job_id, &reason)?;
            return Ok(());
        }
    };
    let step = state.engine.submit(job, photo_ids).await;
    record(state, job, step)
}

async fn check(state: &AppState, job: &JobRow) -> Result<()> {
    let Some(engine_job) = job.remote_job_id.as_deref() else {
        state
            .db()
            .fail_job(&job.job_id, "queued without engine job id")?;
        return Ok(());
    };
    let uuid_by_photo = uuid_by_engine_photo(state, job)?;
    let step = state.engine.check(job, engine_job, &uuid_by_photo).await;
    record(state, job, written(job, step).await)
}

/// An edit job of a folder Shoot (ADR 014) ends with its results in the sidecars: written
/// here, by the Bridge, before the job counts as completed. A write that fails fails the job.
async fn written(job: &JobRow, step: Step) -> Step {
    let (Step::Completed(Some(results)), Some(shoot)) =
        (&step, job.request.get(crate::shoot::FOLDER_SHOOT))
    else {
        return step;
    };
    let (shoot, results, run) = (
        shoot.clone(),
        results.clone(),
        format!("{:012}", crate::db::now()),
    );
    let done =
        tokio::task::spawn_blocking(move || crate::shoot::write_results(&shoot, &results, &run))
            .await;
    match done {
        Ok(Ok(n)) => {
            tracing::info!(job = %job.job_id, "wrote {n} sidecars");
            step
        }
        Ok(Err(e)) => Step::Failed {
            reason: format!("cannot write the sidecars: {e:#}"),
            code: Some("folder_write_failed".into()),
        },
        Err(e) => Step::Failed {
            reason: format!("cannot write the sidecars: {e}"),
            code: Some("folder_write_failed".into()),
        },
    }
}

/// Store what the engine reported.
fn record(state: &AppState, job: &JobRow, step: Step) -> Result<()> {
    let db = state.db();
    match step {
        Step::Submitted {
            engine_job_id,
            profile_id,
        } => {
            tracing::info!(job = %job.job_id, engine = %engine_job_id, "job submitted");
            db.update_job(&job.job_id, "queued", Some(&engine_job_id), POLL_SECS)?;
            if let Some(profile) = profile_id {
                db.set_job_profile(&job.job_id, &profile)?;
            }
            Ok(())
        }
        Step::Running(status) => db.update_job(&job.job_id, &status, None, POLL_SECS),
        Step::Completed(results) => db.complete_job(&job.job_id, results.as_ref()),
        Step::Failed { reason, code } => {
            db.fail_job_with_code(&job.job_id, &reason, code.as_deref())
        }
        Step::Later(msg) => db.retry_job_later(&job.job_id, &msg),
    }
}

/// Engine photo ids → catalog UUIDs of this job's photos.
fn uuid_by_engine_photo(state: &AppState, job: &JobRow) -> Result<HashMap<String, String>> {
    let db = state.db();
    let mut by_engine = HashMap::new();
    for uuid in &job.lr_catalog_uuids {
        if let Some(engine_id) = db.photo(uuid)?.and_then(|p| p.remote_photo_id) {
            by_engine.insert(engine_id, uuid.clone());
        }
    }
    Ok(by_engine)
}
