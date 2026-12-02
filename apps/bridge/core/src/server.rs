//! Local API for the Lightroom plugin (`packages/contracts/openapi/plugin-bridge-api.yaml`).

// Validation helpers return a ready `Response` as error; boxing it buys nothing here.
#![allow(clippy::result_large_err)]

use std::collections::BTreeSet;
use std::sync::Arc;

use axum::extract::{DefaultBodyLimit, Path, Request, State};
use axum::http::{header, HeaderName, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use tower_http::cors::{AllowOrigin, CorsLayer};

use crate::markers::Marker;
use crate::AppState;

pub const TOKEN_HEADER: &str = "x-calotype-token";
/// Largest result the plugin may post (a batch of thumbnails, a Shoot's photos).
pub const PLUGIN_RESULT_LIMIT: usize = 64 * 1024 * 1024;
/// Header names before the rename (ADR 006), still accepted.
pub const OLD_TOKEN_HEADERS: [&str; 2] = ["x-tarsier-token", "x-lrff-token"];

type Shared = Arc<AppState>;

pub fn router(state: Shared) -> Router {
    let v1 = Router::new()
        .route("/v1/photos", post(register_photo))
        .route("/v1/photos/batch", post(register_photos))
        .route("/v1/shoots/photos", get(shoot_photos))
        .route("/v1/shoots/plan", get(shoot_plan))
        .route("/v1/shoots", get(folder_shoots).post(add_folder_shoot))
        .route("/v1/shoots/apply", post(shoot_apply))
        .route("/v1/shoots/undo", post(shoot_undo))
        .route("/v1/shoots/finish", post(shoot_finish))
        .route("/v1/shoots/finished", get(shoots_finished))
        .route("/v1/photos/{uuid}", get(photo_state))
        .route("/v1/jobs/train", post(queue_train))
        .route("/v1/jobs/edit", post(queue_edit))
        .route("/v1/jobs/cull", post(queue_cull))
        .route("/v1/jobs/{job_id}", get(job_state))
        .route("/v1/status", get(status))
        .route("/v1/profiles", get(profiles))
        .route(
            "/v1/profiles/{profile_id}",
            patch(update_profile).delete(delete_profile),
        )
        .route("/v1/automation/status", get(automation_status))
        .route("/v1/automation/commands", post(automation_enqueue))
        .route("/v1/automation/commands/{id}", get(automation_get))
        .route(
            "/v1/automation/commands/{id}/result",
            post(automation_result),
        )
        .route("/v1/automation/next", get(automation_next))
        .route("/v1/plugin/next", get(plugin_next))
        .route("/v1/plugin/commands", post(plugin_enqueue))
        .route("/v1/plugin/commands/{id}", get(plugin_get))
        .route("/v1/plugin/commands/{id}/progress", post(plugin_progress))
        .route(
            "/v1/plugin/commands/{id}/result",
            // Thumbnails come back as base64 JPEGs: far beyond axum's 2 MB default.
            post(plugin_result).layer(DefaultBodyLimit::max(PLUGIN_RESULT_LIMIT)),
        )
        .route_layer(middleware::from_fn_with_state(state.clone(), require_token));
    Router::new()
        .route("/health", get(health))
        .merge(v1)
        .with_state(state)
        .layer(window_cors())
}

/// The window (Tauri's webview, or Vite while developing it) calls this API from its own
/// origin; only those origins may. The token still guards every `/v1` route.
fn window_cors() -> CorsLayer {
    CorsLayer::new()
        .allow_origin(AllowOrigin::list(
            WINDOW_ORIGINS.iter().map(|o| HeaderValue::from_static(o)),
        ))
        .allow_methods([Method::GET, Method::POST, Method::PATCH, Method::DELETE])
        .allow_headers([header::CONTENT_TYPE, HeaderName::from_static(TOKEN_HEADER)])
}

/// Tauri's webview origin per platform, and Vite's dev server.
pub const WINDOW_ORIGINS: [&str; 4] = [
    "http://tauri.localhost",
    "https://tauri.localhost",
    "tauri://localhost",
    "http://localhost:5173",
];

async fn status(State(state): State<Shared>) -> Response {
    match state.status().await {
        Ok(s) => Json(s).into_response(),
        Err(e) => internal(e),
    }
}

fn error(status: StatusCode, msg: impl Into<String>) -> Response {
    (status, Json(json!({ "error": msg.into() }))).into_response()
}

fn internal(e: anyhow::Error) -> Response {
    tracing::error!("internal error: {e:#}");
    error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "internal error, see bridge log",
    )
}

/// Parse with our own error body instead of axum's plain-text rejection.
fn parse<T: DeserializeOwned>(body: Value) -> Result<T, Response> {
    serde_json::from_value(body).map_err(|e| error(StatusCode::UNPROCESSABLE_ENTITY, e.to_string()))
}

fn expect_schema(actual: &str, expected: &str) -> Result<(), Response> {
    if actual == expected {
        Ok(())
    } else {
        Err(error(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!("schema_version must be '{expected}'"),
        ))
    }
}

/// Constant-time comparison so the token cannot be guessed byte by byte.
fn token_matches(given: &str, expected: &str) -> bool {
    given.len() == expected.len()
        && given
            .bytes()
            .zip(expected.bytes())
            .fold(0u8, |acc, (a, b)| acc | (a ^ b))
            == 0
}

async fn require_token(State(state): State<Shared>, req: Request, next: Next) -> Response {
    let ok = req
        .headers()
        .get(TOKEN_HEADER)
        .or_else(|| OLD_TOKEN_HEADERS.iter().find_map(|h| req.headers().get(*h)))
        .and_then(|v| v.to_str().ok())
        .is_some_and(|t| token_matches(t, &state.token()));
    if !ok {
        return error(
            StatusCode::UNAUTHORIZED,
            "missing or wrong X-Calotype-Token",
        );
    }
    next.run(req).await
}

async fn health() -> Json<Value> {
    Json(json!({ "status": "ok", "version": env!("CARGO_PKG_VERSION") }))
}

/// A photo registration. The Bridge builds the upload itself (preview, measured light), so it
/// types what it acts on; every other top-level field is kept with the photo and forwarded
/// into the upload metadata unchanged (null ones left out) — a newer plugin's field reaches
/// the server without a Bridge change, and the server, a tolerant reader, decides about it.
/// `file_path` stays local; the typed fields win over a forwarded one of the same name.
#[derive(Deserialize)]
struct PhotoReq {
    schema_version: String,
    lr_catalog_uuid: String,
    file_path: String,
    #[serde(default)]
    exif_snapshot: Map<String, Value>,
    #[serde(default)]
    lr_develop_settings: Map<String, Value>,
    /// Rating, pick/reject flag, color label (culling labels).
    #[serde(default)]
    lr_metadata: Map<String, Value>,
    #[serde(flatten)]
    extra: Map<String, Value>,
}

async fn register_photo(State(state): State<Shared>, Json(body): Json<Value>) -> Response {
    let req = match checked_photo(body) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    match store_photo(&state, req) {
        Ok(row) => (StatusCode::ACCEPTED, Json(row)).into_response(),
        Err(e) => internal(e),
    }
}

/// A photo registration, validated (`bridge-photo-v1`, uuid and path present).
fn checked_photo(body: Value) -> Result<PhotoReq, Response> {
    let req: PhotoReq = parse(body)?;
    expect_schema(&req.schema_version, "bridge-photo-v1")?;
    if req.lr_catalog_uuid.trim().is_empty() || req.file_path.trim().is_empty() {
        return Err(error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "lr_catalog_uuid and file_path are required",
        ));
    }
    Ok(req)
}

fn store_photo(state: &AppState, req: PhotoReq) -> anyhow::Result<crate::db::PhotoRow> {
    let mut extra = req.extra;
    extra.retain(|_, v| !v.is_null());
    state.db().upsert_photo(
        &req.lr_catalog_uuid,
        &req.file_path,
        &Value::Object(req.exif_snapshot),
        &Value::Object(req.lr_develop_settings),
        &Value::Object(req.lr_metadata),
        &Value::Object(extra),
    )
}

/// Most photos one batch may carry.
pub const PHOTO_BATCH_MAX: usize = 500;

#[derive(Deserialize)]
struct PhotoBatchReq {
    schema_version: String,
    photos: Vec<Value>,
}

/// Many photos in one call (`bridge-photo-batch-v1`): a Shoot of 2,000 photos took 2,000 calls
/// through Lightroom's HTTP layer. All are checked first — one invalid photo refuses the batch,
/// naming its index — then stored.
async fn register_photos(State(state): State<Shared>, Json(body): Json<Value>) -> Response {
    let req: PhotoBatchReq = match parse(body) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    if let Err(resp) = expect_schema(&req.schema_version, "bridge-photo-batch-v1") {
        return resp;
    }
    if req.photos.len() > PHOTO_BATCH_MAX {
        return error(
            StatusCode::PAYLOAD_TOO_LARGE,
            format!("at most {PHOTO_BATCH_MAX} photos per batch"),
        );
    }
    let mut checked = Vec::with_capacity(req.photos.len());
    for (i, photo) in req.photos.into_iter().enumerate() {
        match checked_photo(photo) {
            Ok(p) => checked.push(p),
            Err(_) => {
                return error(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    format!("photo {i} is not a valid bridge-photo-v1"),
                )
            }
        }
    }
    let mut stored = Vec::with_capacity(checked.len());
    for p in checked {
        match store_photo(&state, p) {
            Ok(row) => {
                stored.push(json!({ "lr_catalog_uuid": row.lr_catalog_uuid, "status": row.status }))
            }
            Err(e) => return internal(e),
        }
    }
    (StatusCode::ACCEPTED, Json(json!({ "photos": stored }))).into_response()
}

async fn photo_state(State(state): State<Shared>, Path(uuid): Path<String>) -> Response {
    match state.db().photo(&uuid) {
        Ok(Some(row)) => Json(row).into_response(),
        Ok(None) => error(StatusCode::NOT_FOUND, "unknown photo"),
        Err(e) => internal(e),
    }
}

/// A train or edit request from the plugin. The Bridge reads only what it acts on — the
/// schema and the photos, which it swaps for server photo ids — and forwards every other field
/// (profile, options, look …) to the server unchanged: a new server field needs no Bridge
/// change, and the server alone validates them (`calotype_queue.payloads`; its 422 becomes the
/// job's error). Tolerant reader: unknown fields are not rejected here.
#[derive(Deserialize)]
struct JobReq {
    schema_version: String,
    lr_catalog_uuids: Vec<String>,
    #[serde(flatten)]
    rest: Map<String, Value>,
}

/// Deduplicate, keep order, and require every photo to be registered first.
fn checked_uuids(state: &AppState, uuids: Vec<String>) -> Result<Vec<String>, Response> {
    let mut seen = BTreeSet::new();
    let uuids: Vec<String> = uuids
        .into_iter()
        .filter(|u| seen.insert(u.clone()))
        .collect();
    if uuids.is_empty() {
        return Err(error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "lr_catalog_uuids must not be empty",
        ));
    }
    let db = state.db();
    let mut unknown = Vec::new();
    for u in &uuids {
        match db.photo(u) {
            Ok(Some(_)) => {}
            Ok(None) => unknown.push(u.clone()),
            Err(e) => return Err(internal(e)),
        }
    }
    if !unknown.is_empty() {
        return Err(error(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!("register these photos first via POST /v1/photos: {unknown:?}"),
        ));
    }
    Ok(uuids)
}

fn accept_job(state: &AppState, kind: &str, request: Value, uuids: &[String]) -> Response {
    match state.db().insert_job(kind, &request, uuids) {
        Ok(row) => (StatusCode::ACCEPTED, Json(row)).into_response(),
        Err(e) => internal(e),
    }
}

/// Check the schema and the photos, then store the request for the outbox.
fn queue_job(state: &AppState, kind: &str, schema: &str, body: Value) -> Response {
    let req: JobReq = match parse(body) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    if let Err(resp) = expect_schema(&req.schema_version, schema) {
        return resp;
    }
    let uuids = match checked_uuids(state, req.lr_catalog_uuids) {
        Ok(u) => u,
        Err(resp) => return resp,
    };
    accept_job(state, kind, Value::Object(req.rest), &uuids)
}

/// A train request. The Bridge decides which photos are Accepted (ADR 013 update): those
/// carrying the Marker — the request's, else the retrained profile's — by the rating and label
/// the plugin registered, joined with any list an older plugin still sends.
async fn queue_train(State(state): State<Shared>, Json(body): Json<Value>) -> Response {
    let req: JobReq = match parse(body) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    if let Err(resp) = expect_schema(&req.schema_version, "bridge-train-v1") {
        return resp;
    }
    let mut rest = req.rest;
    let marker = match Marker::parse(rest.get("accepted_marker")) {
        Ok(Some(m)) => Some(m),
        Ok(None) if rest.get("accepted_marker").is_some_and(|v| !v.is_null()) => None,
        Ok(None) => profile_marker(&state, rest.get("profile_id").and_then(Value::as_str)).await,
        Err(msg) => {
            return error(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("accepted_marker: {msg}"),
            )
        }
    };
    let uuids = match checked_uuids(&state, req.lr_catalog_uuids) {
        Ok(u) => u,
        Err(resp) => return resp,
    };
    // The sent list stays as it is (tolerant reader); the marker's photos are added.
    let mut accepted: Vec<Value> = rest
        .get("accepted_lr_catalog_uuids")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if let Some(marker) = &marker {
        let db = state.db();
        for uuid in &uuids {
            let Ok(Some(photo)) = db.photo(uuid) else {
                continue;
            };
            let m = &photo.lr_metadata;
            let carries = marker.accepts(m["color_label"].as_str(), m["rating"].as_i64());
            if carries && !accepted.iter().any(|v| v.as_str() == Some(uuid)) {
                accepted.push(json!(uuid));
            }
        }
    }
    if accepted.is_empty() {
        rest.remove("accepted_lr_catalog_uuids");
    } else {
        rest.insert("accepted_lr_catalog_uuids".into(), Value::Array(accepted));
    }
    accept_job(&state, "train", Value::Object(rest), &uuids)
}

/// The stored Marker of a profile (none when unknown or broken).
async fn profile_marker(state: &AppState, profile_id: Option<&str>) -> Option<Marker> {
    let id = profile_id?;
    let profiles = state.engine.profiles().await.ok()?;
    let profile = profiles
        .as_array()?
        .iter()
        .find(|p| p["profile_id"].as_str() == Some(id))?;
    Marker::lenient(profile.get("accepted_marker"))
}

async fn queue_edit(State(state): State<Shared>, Json(body): Json<Value>) -> Response {
    queue_job(&state, "edit", "bridge-edit-v1", body)
}

/// Like [`JobReq`], plus the catalog the Bridge reads Lightroom's culling scores from (not
/// forwarded: the scores reach the server with the photos).
#[derive(Deserialize)]
struct CullReq {
    schema_version: String,
    /// The open catalog (`catalog:getPath()`): Lightroom's assisted-culling scores are read
    /// from it and become culling features.
    #[serde(default)]
    catalog_path: Option<String>,
    lr_catalog_uuids: Vec<String>,
    #[serde(flatten)]
    rest: Map<String, Value>,
}

async fn queue_cull(State(state): State<Shared>, Json(body): Json<Value>) -> Response {
    let req: CullReq = match parse(body) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    if let Err(resp) = expect_schema(&req.schema_version, "bridge-cull-v1") {
        return resp;
    }
    let uuids = match checked_uuids(&state, req.lr_catalog_uuids) {
        Ok(u) => u,
        Err(resp) => return resp,
    };
    if let Some(path) = req.catalog_path.filter(|p| !p.trim().is_empty()) {
        let wanted = uuids.clone();
        let read = tokio::task::spawn_blocking(move || {
            crate::catalog::culling_scores(std::path::Path::new(&path), &wanted)
        })
        .await;
        match read {
            Ok(Ok(scores)) => {
                tracing::info!(
                    scored = scores.len(),
                    photos = uuids.len(),
                    "Lightroom culling scores"
                );
                let db = state.db();
                for (uuid, s) in &scores {
                    if let Err(e) = db.set_culling_scores(uuid, s) {
                        return internal(e);
                    }
                }
            }
            // Without the scores culling still works on its own features.
            Ok(Err(e)) => tracing::warn!("cannot read Lightroom culling scores: {e:#}"),
            Err(e) => tracing::warn!("cannot read Lightroom culling scores: {e}"),
        }
    }
    accept_job(&state, "cull", Value::Object(req.rest), &uuids)
}

async fn job_state(State(state): State<Shared>, Path(job_id): Path<String>) -> Response {
    match state.db().job(&job_id) {
        Ok(Some(row)) => Json(row).into_response(),
        Ok(None) => error(StatusCode::NOT_FOUND, "unknown job"),
        Err(e) => internal(e),
    }
}

async fn profiles(State(state): State<Shared>) -> Response {
    match state.engine.profiles().await {
        Ok(v) => Json(v).into_response(),
        Err(e) => error(StatusCode::BAD_GATEWAY, format!("server API: {e}")),
    }
}

#[derive(Deserialize)]
struct ShootQuery {
    path: String,
    #[serde(default)]
    profile_id: Option<String>,
}

/// A Shoot's failure as the window gets it: a status, a short text, a fixed code.
fn shoot_failure(e: crate::shoot::ShootError) -> Response {
    use crate::automation::ChannelError;
    use crate::shoot::ShootError;
    let (status, code) = match &e {
        ShootError::Lightroom(ChannelError::NotConnected) => {
            (StatusCode::SERVICE_UNAVAILABLE, "lightroom_not_connected")
        }
        ShootError::Lightroom(ChannelError::Timeout(_)) => {
            (StatusCode::GATEWAY_TIMEOUT, "lightroom_timeout")
        }
        ShootError::Lightroom(ChannelError::Failed(_)) => {
            (StatusCode::BAD_GATEWAY, "lightroom_failed")
        }
        ShootError::Engine(v) => match v {
            crate::engine::ViewError::NotOnServerEngine => (StatusCode::CONFLICT, v.code()),
            crate::engine::ViewError::Failed(_) => (StatusCode::INTERNAL_SERVER_ERROR, v.code()),
        },
        ShootError::UnknownProfile => (StatusCode::NOT_FOUND, "profile_not_found"),
        ShootError::NothingToLearn => (StatusCode::CONFLICT, "nothing_to_learn"),
        ShootError::NothingToApply => (StatusCode::CONFLICT, "nothing_to_apply"),
        ShootError::NotAFolderShoot => (StatusCode::CONFLICT, "not_a_folder_shoot"),
        ShootError::Folder(_) => (StatusCode::UNPROCESSABLE_ENTITY, "folder_unreadable"),
    };
    (
        status,
        Json(json!({ "error": e.to_string(), "code": code })),
    )
        .into_response()
}

/// A Shoot's Photos with their state (open / applied / accepted / corrected), read from its
/// Workspace by the Bridge itself.
async fn shoot_photos(
    State(state): State<Shared>,
    axum::extract::Query(q): axum::extract::Query<ShootQuery>,
) -> Response {
    match crate::shoot::photos(&state, &q.path).await {
        Ok(photos) => {
            let finished = match state.db().finished(&q.path) {
                Ok(f) => f,
                Err(e) => return internal(e),
            };
            Json(json!({ "path": q.path, "photos": photos, "finished": finished })).into_response()
        }
        Err(e) => shoot_failure(e),
    }
}

/// What a Profile would learn from a Shoot: per Photo it teaches or why not — the rule
/// training uses.
async fn shoot_plan(
    State(state): State<Shared>,
    axum::extract::Query(q): axum::extract::Query<ShootQuery>,
) -> Response {
    let Some(profile_id) = q.profile_id else {
        return error(StatusCode::UNPROCESSABLE_ENTITY, "profile_id is required");
    };
    match crate::shoot::learning_plan(&state, &q.path, &profile_id).await {
        Ok(plan) => Json(plan).into_response(),
        Err(e) => shoot_failure(e),
    }
}

#[derive(Deserialize)]
struct FinishReq {
    path: String,
    profile_id: String,
}

/// Finish a Shoot: the Profile learns from the Photos its learning plan names. Answers with
/// the Finish, the plan and the train job to follow (`GET /v1/jobs/{job_id}`).
async fn shoot_finish(State(state): State<Shared>, Json(body): Json<Value>) -> Response {
    let req: FinishReq = match parse(body) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    match crate::shoot::finish(&state, &req.path, &req.profile_id).await {
        Ok(started) => (StatusCode::ACCEPTED, Json(started)).into_response(),
        Err(e) => shoot_failure(e),
    }
}

#[derive(Deserialize)]
struct ShootPath {
    path: String,
}

/// Add a folder on disk as a Shoot (ADR 014: *add* — the files stay where they are).
async fn add_folder_shoot(State(state): State<Shared>, Json(body): Json<Value>) -> Response {
    let req: ShootPath = match parse(body) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    if !std::path::Path::new(&req.path).is_dir() {
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({ "error": "not a folder", "code": "folder_unreadable" })),
        )
            .into_response();
    }
    match state.db().add_folder_shoot(&req.path) {
        Ok(()) => (
            StatusCode::CREATED,
            Json(json!({ "path": req.path, "workspace": "folder" })),
        )
            .into_response(),
        Err(e) => internal(e),
    }
}

/// The Shoots that live in folders on disk.
async fn folder_shoots(State(state): State<Shared>) -> Response {
    match state.db().folder_shoots() {
        Ok(paths) => Json(json!({ "folders": paths })).into_response(),
        Err(e) => internal(e),
    }
}

/// Apply on a folder Shoot: the Bridge computes and writes the sidecars; answers with the
/// edit job to follow.
async fn shoot_apply(State(state): State<Shared>, Json(body): Json<Value>) -> Response {
    let req: ShootPath = match parse(body.clone()) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    let options: crate::shoot::ApplyOptions = match parse(body) {
        Ok(o) => o,
        Err(resp) => return resp,
    };
    match crate::shoot::apply(&state, &req.path, options).await {
        Ok(job) => (StatusCode::ACCEPTED, Json(job)).into_response(),
        Err(e) => shoot_failure(e),
    }
}

/// Undo the last Apply on a folder Shoot.
async fn shoot_undo(State(state): State<Shared>, Json(body): Json<Value>) -> Response {
    let req: ShootPath = match parse(body) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    match crate::shoot::undo(&state, &req.path).await {
        Ok(restored) => Json(json!({ "path": req.path, "restored": restored })).into_response(),
        Err(e) => shoot_failure(e),
    }
}

/// Every finished Shoot, latest first.
async fn shoots_finished(State(state): State<Shared>) -> Response {
    match state.db().finished_shoots() {
        Ok(list) => Json(json!({ "finished": list })).into_response(),
        Err(e) => internal(e),
    }
}

/// A profile id goes into the server's URL: only a UUID's characters, nothing that could
/// change the path.
fn checked_profile_id(profile_id: &str) -> Result<(), Response> {
    let ok = !profile_id.is_empty()
        && profile_id.len() <= 64
        && profile_id
            .chars()
            .all(|c| c.is_ascii_hexdigit() || c == '-');
    if ok {
        Ok(())
    } else {
        Err(error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "profile_id must be a UUID",
        ))
    }
}

/// An engine's answer on a Profile for the plugin and the window: the Profile, 204 for a
/// delete, a refusal with its reason as our `error`, an engine failure as 502.
fn profile_answer(answer: crate::engine::ProfileAnswer) -> Response {
    use crate::engine::ProfileAnswer;
    match answer {
        ProfileAnswer::Profile(profile) => Json(profile).into_response(),
        ProfileAnswer::Deleted => StatusCode::NO_CONTENT.into_response(),
        ProfileAnswer::NotFound => error(StatusCode::NOT_FOUND, "profile not found"),
        ProfileAnswer::Invalid(why) => error(StatusCode::UNPROCESSABLE_ENTITY, why),
        ProfileAnswer::Refused { status, detail } => error(
            StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY),
            detail,
        ),
        ProfileAnswer::Failed(why) => error(StatusCode::BAD_GATEWAY, format!("server API: {why}")),
    }
}

/// Rename a profile and/or change its marker: the body goes to the server unchanged.
async fn update_profile(
    State(state): State<Shared>,
    Path(profile_id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    if let Err(resp) = checked_profile_id(&profile_id) {
        return resp;
    }
    if let Err(msg) = Marker::parse(body.get("accepted_marker")) {
        return error(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!("accepted_marker: {msg}"),
        );
    }
    profile_answer(state.engine.update_profile(&profile_id, &body).await)
}

/// Soft-delete a profile on the server (hidden from list and apply; nothing removed).
async fn delete_profile(State(state): State<Shared>, Path(profile_id): Path<String>) -> Response {
    if let Err(resp) = checked_profile_id(&profile_id) {
        return resp;
    }
    profile_answer(state.engine.delete_profile(&profile_id).await)
}

// ---- automation (opt-in end-to-end test channel, see automation.rs) -------------

fn automation_off() -> Response {
    error(
        StatusCode::NOT_FOUND,
        "automation is off (set \"automation\": true in bridge.json)",
    )
}

async fn automation_status(State(state): State<Shared>) -> Response {
    let enabled = state.config().automation;
    Json(json!({
        "enabled": enabled,
        "plugin_idle_secs": state.automation.plugin_idle_secs(),
        "commands": crate::automation::PLUGIN_COMMANDS
            .iter()
            .chain(crate::automation::TEST_COMMANDS)
            .collect::<Vec<_>>(),
    }))
    .into_response()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EnqueueReq {
    command: String,
    #[serde(default)]
    args: Value,
}

async fn automation_enqueue(State(state): State<Shared>, Json(body): Json<Value>) -> Response {
    if !state.config().automation {
        return automation_off();
    }
    let req: EnqueueReq = match parse(body) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    match state.automation.enqueue(&req.command, req.args, true) {
        Ok(cmd) => (StatusCode::ACCEPTED, Json(cmd)).into_response(),
        Err(msg) => error(StatusCode::UNPROCESSABLE_ENTITY, msg),
    }
}

// ---- plugin channel (the window's commands for Lightroom, see automation.rs) ----------

/// The plugin asks for work (every 2 s while Lightroom runs).
async fn plugin_next(State(state): State<Shared>) -> Response {
    match state.automation.next() {
        Some(cmd) => Json(cmd).into_response(),
        None => StatusCode::NO_CONTENT.into_response(),
    }
}

/// The window sends a command; test commands only with automation on. Refused with 503 while
/// Lightroom is not connected — nothing would pick it up.
async fn plugin_enqueue(State(state): State<Shared>, Json(body): Json<Value>) -> Response {
    let req: EnqueueReq = match parse(body) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    if !state.automation.plugin_connected() {
        return error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Lightroom is not connected (open Lightroom Classic with the Calotype plugin)",
        );
    }
    match state
        .automation
        .enqueue(&req.command, req.args, state.config().automation)
    {
        Ok(cmd) => (StatusCode::ACCEPTED, Json(cmd)).into_response(),
        Err(msg) => error(StatusCode::UNPROCESSABLE_ENTITY, msg),
    }
}

/// The plugin reports how far a running command is (at most once a second).
async fn plugin_progress(
    State(state): State<Shared>,
    Path(id): Path<u64>,
    Json(body): Json<Value>,
) -> Response {
    if !body.is_object() {
        return error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "progress must be an object",
        );
    }
    match state.automation.set_progress(id, body) {
        Some(_) => StatusCode::NO_CONTENT.into_response(),
        None => error(StatusCode::NOT_FOUND, "unknown command"),
    }
}

async fn plugin_get(State(state): State<Shared>, Path(id): Path<u64>) -> Response {
    match state.automation.get(id) {
        Some(cmd) => Json(cmd).into_response(),
        None => error(StatusCode::NOT_FOUND, "unknown command"),
    }
}

async fn plugin_result(
    State(state): State<Shared>,
    Path(id): Path<u64>,
    Json(body): Json<Value>,
) -> Response {
    let req: ResultReq = match parse(body) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    // Lightroom's previews are far larger than the window shows: scaled down here, once.
    let is_thumbnails = state
        .automation
        .get(id)
        .is_some_and(|c| c.command == "thumbnails");
    let result = if req.ok && is_thumbnails {
        tokio::task::spawn_blocking(move || crate::automation::shrink_thumbnails(req.result))
            .await
            .unwrap_or(Value::Null)
    } else {
        req.result
    };
    match state.automation.finish(id, req.ok, result) {
        Some(cmd) => Json(cmd).into_response(),
        None => error(StatusCode::NOT_FOUND, "unknown command"),
    }
}

async fn automation_next(State(state): State<Shared>) -> Response {
    if !state.config().automation {
        return automation_off();
    }
    match state.automation.next() {
        Some(cmd) => Json(cmd).into_response(),
        None => StatusCode::NO_CONTENT.into_response(),
    }
}

async fn automation_get(State(state): State<Shared>, Path(id): Path<u64>) -> Response {
    if !state.config().automation {
        return automation_off();
    }
    match state.automation.get(id) {
        Some(cmd) => Json(cmd).into_response(),
        None => error(StatusCode::NOT_FOUND, "unknown command"),
    }
}

#[derive(Deserialize)]
struct ResultReq {
    ok: bool,
    #[serde(default)]
    result: Value,
}

async fn automation_result(
    State(state): State<Shared>,
    Path(id): Path<u64>,
    Json(body): Json<Value>,
) -> Response {
    if !state.config().automation {
        return automation_off();
    }
    let req: ResultReq = match parse(body) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    match state.automation.finish(id, req.ok, req.result) {
        Some(cmd) => Json(cmd).into_response(),
        None => error(StatusCode::NOT_FOUND, "unknown command"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_comparison() {
        assert!(token_matches("abc", "abc"));
        assert!(!token_matches("abd", "abc"));
        assert!(!token_matches("ab", "abc"));
    }
}
