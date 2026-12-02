//! The Engine seam (ADR 013): what runs a job — train, edit, cull — for the outbox.
//!
//! The outbox keeps what every engine needs: the queue in SQLite, retries with backoff,
//! photos that are not ready yet, the job's state for the plugin. The engine does the work:
//! it takes a photo's preview and metadata (`prepare`), accepts a job over prepared photos
//! (`submit`) and reports how it went (`check`), results keyed by catalog UUID.
//!
//! Adapters: [`RemoteEngine`] is the server path (FastAPI + Python workers, ADR 004); a
//! `LocalEngine` (the Rust pipeline, ADR 009) joins as a second variant. The same job through
//! both is the parity check of the port.

use std::collections::HashMap;

use serde_json::{json, Value};

use crate::api_client::{ApiClient, ApiError, EditResult, ServerAnswer};
use crate::db::{JobRow, PhotoRow};

/// A photo for the engine: its unedited preview and what the plugin / folder mode know about it.
pub struct PhotoInput {
    pub uuid: String,
    pub jpeg: Vec<u8>,
    /// Its `exif_snapshot` is the whole camera record (`exif::camera_record`): the
    /// Workspace's values completed from the file, the Measured colour temperature included.
    pub photo: PhotoRow,
}

/// What came of preparing a photo.
#[derive(Debug)]
pub enum Prepared {
    /// Ready for jobs, known to the engine by this id.
    Ready(String),
    /// Temporary trouble (engine unreachable …): try again later.
    Later(String),
    /// Rejected for good.
    Failed(String),
}

/// What came of one step of a job.
#[derive(Debug)]
pub enum Step {
    /// The engine took the job under this id; check back later.
    Submitted {
        engine_job_id: String,
        /// Train: the new profile; edit: the profile of the request.
        profile_id: Option<String>,
    },
    /// Still queued or running (the engine's status word, shown to the plugin).
    Running(String),
    /// Done. Edit / cull: results keyed by catalog UUID; train: none.
    Completed(Option<Value>),
    /// Failed for good, with the engine's failure code when it has one.
    Failed {
        reason: String,
        code: Option<String>,
    },
    /// Temporary trouble: try again later.
    Later(String),
}

/// Why the engine cannot answer a question of the window.
#[derive(Debug, thiserror::Error)]
pub enum ViewError {
    /// Shoot state and learning plan exist only in the local engine (ADR 013 update).
    #[error("not available on the server engine (set \"engine\": \"local\" in bridge.json)")]
    NotOnServerEngine,
    #[error(transparent)]
    Failed(#[from] anyhow::Error),
}

impl ViewError {
    /// The failure code the window shows its own hint for.
    pub fn code(&self) -> &'static str {
        match self {
            ViewError::NotOnServerEngine => "not_on_server_engine",
            ViewError::Failed(_) => "processing_error",
        }
    }
}

/// A Photo's state for the window (GLOSSARY): the one list of its names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// No result of Calotype's.
    Open,
    /// Still holds Calotype's latest result.
    Applied,
    /// Still holds it and carries the Profile's Marker.
    Accepted,
    /// Changed since Calotype's latest result: a Correction.
    Corrected,
    /// A file Calotype does not edit.
    Unsupported,
}

impl State {
    pub const ALL: [State; 5] = [
        State::Open,
        State::Applied,
        State::Accepted,
        State::Corrected,
        State::Unsupported,
    ];

    pub fn name(self) -> &'static str {
        match self {
            State::Open => "open",
            State::Applied => "applied",
            State::Accepted => "accepted",
            State::Corrected => "corrected",
            State::Unsupported => "unsupported",
        }
    }
}

/// Every failure code the Bridge hands to the plugin or the window: a job's (`failure_code`
/// of `GET /v1/jobs/{id}`) and a route's (`code` in an error body). One list; a test keeps the
/// window's hints and the contract in step with it.
pub const FAILURE_CODES: &[&str] = &[
    "no_examples",
    "profile_not_ready",
    "too_few_photos",
    "processing_error",
    "not_supported",
    "not_on_server_engine",
    "profile_not_found",
    "nothing_to_learn",
    "lightroom_not_connected",
    "lightroom_timeout",
    "lightroom_failed",
    "invalid_request",
    "nothing_to_apply",
    "not_a_folder_shoot",
    "folder_unreadable",
    "folder_write_failed",
];

/// A photo's state for the window and the profile of Calotype's latest result for it.
pub type PhotoState = (State, Option<String>);

pub enum Engine {
    Remote(RemoteEngine),
    Local(crate::local::LocalEngine),
}

impl Engine {
    pub fn remote(base_url: &str) -> Self {
        Engine::Remote(RemoteEngine::new(base_url))
    }

    /// The engine `bridge.json` names: `local` (ADR 008) or the server (default).
    pub fn from_config(
        config: &crate::config::BridgeConfig,
        data_dir: &std::path::Path,
    ) -> anyhow::Result<Self> {
        Ok(match config.engine.as_str() {
            "local" => Engine::Local(crate::local::LocalEngine::open(data_dir)?),
            _ => Engine::remote(&config.api_base_url),
        })
    }

    pub fn kind(&self) -> &'static str {
        match self {
            Engine::Remote(_) => "remote",
            Engine::Local(_) => "local",
        }
    }

    pub async fn prepare(&self, input: PhotoInput) -> Prepared {
        match self {
            Engine::Remote(e) => e.prepare(input).await,
            Engine::Local(e) => e.prepare(input).await,
        }
    }

    /// Hand a job over its prepared photos (`photo_ids` from [`Prepared::Ready`]).
    pub async fn submit(&self, job: &JobRow, photo_ids: Vec<String>) -> Step {
        match self {
            Engine::Remote(e) => e.submit(job, photo_ids).await,
            Engine::Local(e) => e.submit(job, photo_ids).await,
        }
    }

    /// How a submitted job is doing; `uuid_by_photo` maps the engine's photo ids back.
    pub async fn check(
        &self,
        job: &JobRow,
        engine_job_id: &str,
        uuid_by_photo: &HashMap<String, String>,
    ) -> Step {
        match self {
            Engine::Remote(e) => e.check(job, engine_job_id, uuid_by_photo).await,
            Engine::Local(e) => e.check(job, engine_job_id, uuid_by_photo).await,
        }
    }

    pub async fn reachable(&self) -> bool {
        match self {
            Engine::Remote(e) => e.api.health().await,
            Engine::Local(_) => true,
        }
    }

    /// Point the engine at another server address (remote only).
    pub fn set_address(&self, url: &str) {
        match self {
            Engine::Remote(e) => e.api.set_base_url(url),
            Engine::Local(_) => {}
        }
    }

    /// Per photo (catalog UUID, current settings, format) its state — `open`, `applied`,
    /// `corrected` — and the profile of Calotype's latest result for it. Local engine only.
    pub fn photo_states(
        &self,
        photos: &[(String, Value, calotype_edit::sliders::FormatType)],
    ) -> Result<Vec<PhotoState>, ViewError> {
        match self {
            Engine::Remote(_) => Err(ViewError::NotOnServerEngine),
            Engine::Local(e) => Ok(photos
                .iter()
                .map(|(uuid, settings, format)| e.photo_state(uuid, settings, *format))
                .collect::<anyhow::Result<_>>()?),
        }
    }

    /// What `profile_id` would learn from these Photos (`None` per Photo: it teaches), or
    /// `Ok(None)` for an unknown profile. Local engine only.
    pub fn learning_plan(
        &self,
        profile_id: &str,
        photos: &[crate::local::PlanPhoto],
    ) -> Result<Option<Vec<Option<crate::local::Skip>>>, ViewError> {
        match self {
            Engine::Remote(_) => Err(ViewError::NotOnServerEngine),
            Engine::Local(e) => Ok(e.learning_plan(profile_id, photos)?),
        }
    }

    pub async fn profiles(&self) -> Result<Value, ApiError> {
        match self {
            Engine::Remote(e) => e.api.list_profiles().await,
            Engine::Local(e) => e
                .profiles()
                .map_err(|e| ApiError::Transient(format!("{e:#}"))),
        }
    }

    pub async fn update_profile(&self, profile_id: &str, body: &Value) -> ProfileAnswer {
        match self {
            Engine::Remote(e) => e.api.update_profile(profile_id, body).await.into(),
            Engine::Local(e) => e
                .update_profile(profile_id, body)
                .unwrap_or_else(|e| ProfileAnswer::Failed(format!("{e:#}"))),
        }
    }

    pub async fn delete_profile(&self, profile_id: &str) -> ProfileAnswer {
        match self {
            Engine::Remote(e) => e.api.delete_profile(profile_id).await.into(),
            Engine::Local(e) => e
                .delete_profile(profile_id)
                .unwrap_or_else(|e| ProfileAnswer::Failed(format!("{e:#}"))),
        }
    }
}

/// What came of renaming, re-marking or deleting a Profile — in the Bridge's own words, so an
/// engine need not speak HTTP to answer.
#[derive(Debug, Clone, PartialEq)]
pub enum ProfileAnswer {
    /// The Profile as it is now.
    Profile(Value),
    Deleted,
    NotFound,
    /// The change was refused: why.
    Invalid(String),
    /// The server refused it with a status of its own.
    Refused {
        status: u16,
        detail: String,
    },
    /// The engine could not do it (store error, server unreachable or failing).
    Failed(String),
}

/// The server's answer in the Bridge's words.
impl From<Result<ServerAnswer, reqwest::Error>> for ProfileAnswer {
    fn from(answer: Result<ServerAnswer, reqwest::Error>) -> Self {
        let answer = match answer {
            Ok(a) => a,
            Err(e) => return ProfileAnswer::Failed(e.to_string()),
        };
        let status = answer.status;
        if status == reqwest::StatusCode::NO_CONTENT {
            return ProfileAnswer::Deleted;
        }
        if status.is_success() {
            return ProfileAnswer::Profile(answer.body);
        }
        let detail = match &answer.body["detail"] {
            Value::String(s) => s.clone(),
            Value::Null => format!("server API answered {status}"),
            other => other.to_string(),
        };
        if status.is_client_error() {
            ProfileAnswer::Refused {
                status: status.as_u16(),
                detail,
            }
        } else {
            ProfileAnswer::Failed(detail)
        }
    }
}

/// The server path: previews uploaded to `POST /v1/photos`, jobs submitted with a stable
/// `Idempotency-Key` (safe to resend after a crash) and polled until they end.
pub struct RemoteEngine {
    api: ApiClient,
}

impl RemoteEngine {
    pub fn new(base_url: &str) -> Self {
        Self {
            api: ApiClient::new(base_url),
        }
    }

    async fn prepare(&self, input: PhotoInput) -> Prepared {
        let metadata = upload_metadata(&input.uuid, input.photo);
        match self.api.upload_photo(input.jpeg, &metadata).await {
            Ok(created) => Prepared::Ready(created.photo_id),
            Err(ApiError::Transient(msg)) => Prepared::Later(msg),
            Err(ApiError::Permanent(msg)) => Prepared::Failed(msg),
        }
    }

    async fn submit(&self, job: &JobRow, photo_ids: Vec<String>) -> Step {
        let body = server_body(job, photo_ids);
        match self
            .api
            .create_job(&job.kind, &body, &job.idempotency_key)
            .await
        {
            Ok(accepted) => Step::Submitted {
                engine_job_id: accepted.job_id,
                profile_id: accepted
                    .profile_id
                    .or_else(|| job.request["profile_id"].as_str().map(str::to_owned)),
            },
            Err(ApiError::Transient(msg)) => Step::Later(msg),
            Err(ApiError::Permanent(msg)) => Step::Failed {
                reason: msg,
                code: None,
            },
        }
    }

    async fn check(
        &self,
        job: &JobRow,
        remote: &str,
        uuid_by_photo: &HashMap<String, String>,
    ) -> Step {
        let snapshot = match self.api.get_job(remote).await {
            Ok(s) => s,
            Err(e) => return failure(e),
        };
        match snapshot.status.as_str() {
            "completed" if job.kind == "edit" => match self.api.get_results(remote).await {
                Ok(results) => Step::Completed(Some(map_results(results, uuid_by_photo))),
                Err(e) => failure(e),
            },
            "completed" if job.kind == "cull" => match self.api.get_cull_results(remote).await {
                Ok(results) => Step::Completed(Some(map_cull_results(results, uuid_by_photo))),
                Err(e) => failure(e),
            },
            "completed" => Step::Completed(None),
            "failed" => Step::Failed {
                reason: format!(
                    "server job failed: {}",
                    snapshot
                        .failure_reason
                        .as_deref()
                        .unwrap_or("no reason given")
                ),
                code: snapshot.failure_code,
            },
            other => Step::Running(other.to_owned()),
        }
    }
}

fn failure(e: ApiError) -> Step {
    match e {
        ApiError::Transient(msg) => Step::Later(msg),
        ApiError::Permanent(msg) => Step::Failed {
            reason: msg,
            code: None,
        },
    }
}

/// The upload metadata (photo-upload-v1): the plugin's extra fields, then the Bridge's own
/// (they win over an extra field of the same name).
fn upload_metadata(uuid: &str, photo: PhotoRow) -> Value {
    let mut metadata = photo.extra.as_object().cloned().unwrap_or_default();
    for (key, value) in [
        ("schema_version", json!("photo-upload-v1")),
        ("lr_catalog_uuid", json!(uuid)),
        ("exif_snapshot", photo.exif_snapshot),
        ("lr_develop_settings", photo.lr_develop_settings),
        ("lr_metadata", photo.lr_metadata),
    ] {
        metadata.insert(key.into(), value);
    }
    Value::Object(metadata)
}

/// Bridge request → server request: the fields the plugin sent (null ones left out, so the
/// server's defaults apply), catalog UUIDs swapped for photo ids.
fn server_body(job: &JobRow, photo_ids: Vec<String>) -> Value {
    let mut body = job.request.as_object().cloned().unwrap_or_default();
    body.remove("lr_catalog_uuids");
    body.retain(|_, v| !v.is_null());
    let schema = match job.kind.as_str() {
        "cull" => "cull-request-v1",
        "train" => "train-request-v1",
        _ => "edit-request-v1",
    };
    body.insert("schema_version".into(), json!(schema));
    body.insert("photo_ids".into(), json!(photo_ids));
    Value::Object(body)
}

/// Culling decisions with catalog UUIDs instead of server photo ids.
fn map_cull_results(results: Vec<Value>, uuid_by_photo: &HashMap<String, String>) -> Value {
    let mapped: Vec<Value> = results
        .into_iter()
        .filter_map(|r| {
            let uuid = uuid_by_photo.get(r["photo_id"].as_str()?)?;
            Some(json!({
                "lr_catalog_uuid": uuid,
                "bucket": r["bucket"],
                "score": r["score"],
                "reason": r["reason"],
                "method": r["method"],
            }))
        })
        .collect();
    Value::Array(mapped)
}

/// Edit results with catalog UUIDs; empty mask strengths and a false `kept_crop` left out.
fn map_results(results: Vec<EditResult>, uuid_by_photo: &HashMap<String, String>) -> Value {
    let mapped: Vec<Value> = results
        .into_iter()
        .filter_map(|r| {
            let uuid = uuid_by_photo.get(&r.photo_id)?;
            let mut out = json!({ "lr_catalog_uuid": uuid, "lr_settings": r.lr_settings });
            if let Some(retouch) = r
                .retouch
                .filter(|v| v.as_object().is_some_and(|m| !m.is_empty()))
            {
                out["retouch"] = retouch;
            }
            if r.kept_crop == Some(true) {
                out["kept_crop"] = json!(true);
            }
            Some(out)
        })
        .collect();
    Value::Array(mapped)
}
