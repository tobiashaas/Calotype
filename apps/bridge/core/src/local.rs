//! The local engine (ADR 008, 009, 013): train and edit jobs run in the Bridge itself — features
//! from `calotype-models`, the edit logic from `calotype-edit`, state in `engine.sqlite3`. No
//! server, no Docker. It answers like the server API, so the outbox, the plugin and folder mode
//! cannot tell the engines apart.
//!
//! Not yet local: culling (refused with `not_supported`) and straighten (no line detector yet:
//! an edit job asking for it gets no crop).

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use anyhow::Result;
use calotype_edit::edits::{training_target, unchanged_since};
use calotype_edit::masks::{shared_masks, MaskStrengths};
use calotype_edit::models::{train, Model, TrainingRow, MIN_SAMPLES};
use calotype_edit::plan::{plan_edit, EditProfile, EditRequest, Exif, PlanError, ShootPhoto};
use calotype_edit::sliders::{FormatType, Sliders};
use calotype_edit::Settings;
use calotype_models::faces::YuNet;
use calotype_models::features::{histstats_face_v2, FaceFinder};
use serde_json::{json, Value};

use crate::db::JobRow;
use crate::engine::{PhotoInput, Prepared, ProfileAnswer, Step};
use crate::local_store::{LocalStore, StoredJob};

/// Rust's features differ slightly from Python's (resamplers): a version of their own, so they
/// are never mixed with vectors computed by the server.
pub const FEATURE_VERSION: &str = "histstats-face-v2-rs";
pub const STORE_FILE: &str = "engine.sqlite3";

/// A Photo for the learning plan: its current settings and whether it carries the marker.
pub struct PlanPhoto {
    pub uuid: String,
    pub settings: Value,
    pub format: Option<FormatType>,
    pub accepted: bool,
}

/// Why a preview gave no feature vector.
#[derive(Debug, thiserror::Error)]
enum VectorError {
    /// The face model is not there (yet): try again later.
    #[error("{0}")]
    NoFaceModel(String),
    /// The preview cannot be read: never.
    #[error("{0}")]
    Unreadable(String),
}

/// The run of a job, done on a blocking thread.
type Work = Box<dyn FnOnce(&Inner) + Send>;

/// Where faces come from: YuNet (downloaded on first use) or a stand-in (tests).
enum Faces {
    YuNet {
        model_dir: PathBuf,
        loaded: OnceLock<std::result::Result<Arc<YuNet>, String>>,
    },
    Fixed(Arc<dyn FaceFinder + Send + Sync>),
}

struct Inner {
    store: Mutex<LocalStore>,
    faces: Faces,
}

#[derive(Clone)]
pub struct LocalEngine {
    inner: Arc<Inner>,
}

fn lock(m: &Mutex<LocalStore>) -> MutexGuard<'_, LocalStore> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

fn failed(reason: impl Into<String>, code: Option<&str>) -> Step {
    Step::Failed {
        reason: reason.into(),
        code: code.map(str::to_owned),
    }
}

/// Seconds of an ISO 8601 capture time ("2024-06-14T15:42:08", offset ignored), as if UTC —
/// only differences within a shoot matter.
fn capture_time(raw: Option<&Value>) -> Option<f64> {
    let s = raw?.as_str()?;
    let s = s.get(..19)?;
    let num = |a: usize, b: usize| s.get(a..b)?.parse::<i64>().ok();
    let (y, mo, d) = (num(0, 4)?, num(5, 7)?, num(8, 10)?);
    let (h, mi, se) = (num(11, 13)?, num(14, 16)?, num(17, 19)?);
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || se > 60 {
        return None;
    }
    // Days from the civil date (Howard Hinnant's algorithm).
    let y = if mo <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if mo > 2 { mo - 3 } else { mo + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some((days * 86_400 + h * 3600 + mi * 60 + se) as f64)
}

fn number(v: Option<&Value>) -> Option<f64> {
    v.and_then(Value::as_f64)
}

/// The EXIF snapshot (`exif-snapshot-v1`) as the edit plan reads it.
pub fn exif(snapshot: &Value) -> Exif {
    let kelvin = number(snapshot.get("wb_measured_kelvin")).filter(|k| *k > 0.0);
    Exif {
        capture_time: capture_time(snapshot.get("date_time_original")),
        measured_kelvin: kelvin,
        iso: number(snapshot.get("iso")),
        shutter_speed: number(snapshot.get("shutter_speed")),
        aperture: number(snapshot.get("aperture")),
        exposure_bias: number(snapshot.get("exposure_bias")),
    }
}

fn settings(v: &Value) -> Settings {
    v.as_object().cloned().unwrap_or_default()
}

fn format_type(v: Option<&Value>) -> Option<FormatType> {
    serde_json::from_value(v?.clone()).ok()
}

fn strings(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

impl LocalEngine {
    pub fn open(data_dir: &Path) -> Result<Self> {
        Ok(Self::with(
            LocalStore::open(&data_dir.join(STORE_FILE))?,
            Faces::YuNet {
                model_dir: calotype_models::store::model_dir(),
                loaded: OnceLock::new(),
            },
        ))
    }

    /// An engine with its store in memory and the given face finder (tests).
    pub fn in_memory(faces: Arc<dyn FaceFinder + Send + Sync>) -> Result<Self> {
        Ok(Self::with(
            LocalStore::open_in_memory()?,
            Faces::Fixed(faces),
        ))
    }

    fn with(store: LocalStore, faces: Faces) -> Self {
        Self {
            inner: Arc::new(Inner {
                store: Mutex::new(store),
                faces,
            }),
        }
    }

    fn face_finder(
        inner: &Inner,
    ) -> std::result::Result<Arc<dyn FaceFinder + Send + Sync>, String> {
        match &inner.faces {
            Faces::Fixed(f) => Ok(f.clone()),
            Faces::YuNet { model_dir, loaded } => loaded
                .get_or_init(|| {
                    calotype_models::store::model_path_in(model_dir, "yunet", true)
                        .map_err(|e| e.to_string())
                        .and_then(|p| YuNet::load(&p).map_err(|e| e.to_string()))
                        .map(Arc::new)
                })
                .clone()
                .map(|y| y as Arc<dyn FaceFinder + Send + Sync>),
        }
    }

    /// The feature vector of a preview (current feature version).
    fn vector(inner: &Inner, jpeg: &[u8]) -> std::result::Result<Vec<f64>, VectorError> {
        // No face model yet (offline on first use): never compute without faces — the vectors
        // of one profile must all be made the same way.
        let faces = Self::face_finder(inner)
            .map_err(|e| VectorError::NoFaceModel(format!("face model unavailable: {e}")))?;
        histstats_face_v2(jpeg, faces.as_ref()).map_err(|e| VectorError::Unreadable(e.to_string()))
    }

    /// A photo taken over from elsewhere (`migrate`): its features computed from the preview,
    /// stored under its catalog UUID with its settings and EXIF snapshot.
    pub fn import_photo(
        &self,
        uuid: &str,
        settings: &Value,
        exif: &Value,
        jpeg: &[u8],
    ) -> Result<()> {
        let vector = Self::vector(&self.inner, jpeg).map_err(|e| anyhow::anyhow!("{e}"))?;
        lock(&self.inner.store).put_photo(uuid, settings, exif, &vector, FEATURE_VERSION)
    }

    /// A photo's state for the window: `open` (no Calotype result), `applied` (still holds
    /// Calotype's latest result) or `corrected` (moved since) — the no-self-learning guard's
    /// reading of the same data — and the profile of that latest result.
    pub fn photo_state(
        &self,
        uuid: &str,
        settings: &Value,
        format: FormatType,
    ) -> Result<crate::engine::PhotoState> {
        use crate::engine::State;
        let results = lock(&self.inner.store).results_for_photo(uuid)?;
        let Some(applied) = results.first() else {
            return Ok((State::Open, None));
        };
        let earlier: Vec<Settings> = results[1..]
            .iter()
            .map(|r| self::settings(&r.lr_settings))
            .collect();
        let unchanged = unchanged_since(
            &self::settings(&applied.lr_settings),
            &self::settings(settings),
            format,
            &earlier,
        );
        let state = if unchanged {
            State::Applied
        } else {
            State::Corrected
        };
        Ok((state, applied.profile_id.clone()))
    }

    /// The learning plan: what `profile_id` would learn from these Photos (catalog UUID,
    /// current settings, format, accepted) — per Photo `None` (it teaches) or why not. The
    /// same rule as training ([`lesson`]), with the profile's merged placeholders.
    pub fn learning_plan(
        &self,
        profile_id: &str,
        photos: &[PlanPhoto],
    ) -> Result<Option<Vec<Option<Skip>>>> {
        let store = lock(&self.inner.store);
        let Some(profile) = store.profile(profile_id)?.filter(|p| !p.deleted) else {
            return Ok(None);
        };
        let format = format_type(Some(&json!(profile.format_type))).unwrap_or(FormatType::Raw);
        let (_, untouched, _) = merged_training(&store, profile_id)?;
        photos
            .iter()
            .map(|p| {
                if p.format != Some(format) {
                    return Ok(Some(Skip::OtherFormat));
                }
                let current = settings(&p.settings);
                Ok(lesson(&store, &p.uuid, &current, p.accepted, format, &untouched)?.err())
            })
            .collect::<Result<_>>()
            .map(Some)
    }

    /// The engine's store (for `migrate`).
    pub fn store(&self) -> MutexGuard<'_, LocalStore> {
        lock(&self.inner.store)
    }

    /// Train a profile from its train jobs now, on this thread; the job as it ended. The
    /// profile ends `ready` with a model, or `failed` with the reason (too few photos …).
    pub fn train_now(&self, profile_id: &str) -> Result<StoredJob> {
        let job_id = uuid::Uuid::new_v4().to_string();
        // A profile that has a model stays usable when this training fails.
        let had_model = {
            let store = lock(&self.inner.store);
            store.add_job(&job_id, "train")?;
            store.set_job_running(&job_id)?;
            let had_model = store
                .profile(profile_id)?
                .is_some_and(|p| p.model.is_some());
            store.set_profile_status(profile_id, "training", None)?;
            had_model
        };
        run_train(&self.inner, &job_id, profile_id, had_model);
        lock(&self.inner.store)
            .job(&job_id)?
            .ok_or_else(|| anyhow::anyhow!("job {job_id} vanished"))
    }

    /// Features of the preview and the photo's settings and EXIF, stored under its catalog UUID.
    pub async fn prepare(&self, input: PhotoInput) -> Prepared {
        let inner = self.inner.clone();
        let task = tokio::task::spawn_blocking(move || {
            let vector = match Self::vector(&inner, &input.jpeg) {
                Ok(v) => v,
                Err(VectorError::NoFaceModel(e)) => return Prepared::Later(e),
                Err(VectorError::Unreadable(e)) => return Prepared::Failed(e),
            };
            match lock(&inner.store).put_photo(
                &input.uuid,
                &input.photo.lr_develop_settings,
                &input.photo.exif_snapshot,
                &vector,
                FEATURE_VERSION,
            ) {
                Ok(()) => Prepared::Ready(input.uuid),
                Err(e) => Prepared::Later(e.to_string()),
            }
        });
        task.await
            .unwrap_or_else(|e| Prepared::Later(format!("feature task failed: {e}")))
    }

    pub async fn submit(&self, job: &JobRow, photo_ids: Vec<String>) -> Step {
        let request = job.request.clone();
        // The outbox's key is the job's id here: a job handed over twice (the Bridge stopped
        // before the outbox recorded it, or the first try ended `Later`) is taken once.
        let job_id = if job.idempotency_key.is_empty() {
            uuid::Uuid::new_v4().to_string()
        } else {
            job.idempotency_key.clone()
        };
        let earlier = {
            let store = lock(&self.inner.store);
            match (store.job(&job_id), store.train_job_profile(&job_id)) {
                (Ok(Some(_)), Ok(profile)) => {
                    return Step::Submitted {
                        engine_job_id: job_id,
                        profile_id: profile
                            .or_else(|| request["profile_id"].as_str().map(str::to_owned)),
                    }
                }
                (Ok(None), Ok(profile)) => profile,
                (Err(e), _) | (_, Err(e)) => return Step::Later(e.to_string()),
            }
        };
        let (profile_id, work): (Option<String>, Work) = match job.kind.as_str() {
            "train" => {
                // Accepted before, but never started: the same profile, not a second one.
                let accepted = match earlier {
                    Some(profile_id) => {
                        let retrain = request.get("profile_id").is_some_and(|v| v.is_string());
                        Ok((profile_id, retrain))
                    }
                    None => self.accept_train(&job_id, &request, &photo_ids),
                };
                match accepted {
                    Ok((profile_id, retrain)) => {
                        let (jid, pid) = (job_id.clone(), profile_id.clone());
                        (
                            Some(profile_id),
                            Box::new(move |inner: &Inner| run_train(inner, &jid, &pid, retrain)),
                        )
                    }
                    Err(step) => return step,
                }
            }
            "edit" => match self.accept_edit(&request) {
                Ok(profile) => {
                    let jid = job_id.clone();
                    let pid = request["profile_id"].as_str().map(str::to_owned);
                    (
                        pid,
                        Box::new(move |inner: &Inner| {
                            if let Err(e) = run_edit(inner, &jid, profile, &request, &photo_ids) {
                                tracing::warn!(job = %jid, "local job failed: {e:#}");
                                lock(&inner.store)
                                    .fail_job(&jid, &format!("{e:#}"), "processing_error")
                                    .ok();
                            }
                        }),
                    )
                }
                Err(step) => return step,
            },
            "cull" => {
                return failed(
                    "culling is not available in the local engine yet — set \"engine\" to \
                         \"remote\" in bridge.json for culling",
                    Some("not_supported"),
                )
            }
            other => return failed(format!("unknown job kind {other}"), None),
        };
        if let Err(e) = lock(&self.inner.store).add_job(&job_id, &job.kind) {
            return Step::Later(e.to_string());
        }
        let inner = self.inner.clone();
        let jid = job_id.clone();
        tokio::task::spawn_blocking(move || {
            lock(&inner.store).set_job_running(&jid).ok();
            work(&inner);
        });
        Step::Submitted {
            engine_job_id: job_id,
            profile_id,
        }
    }

    /// A train request: the profile it trains (new, or the one it retrains).
    fn accept_train(
        &self,
        job_id: &str,
        request: &Value,
        photo_ids: &[String],
    ) -> std::result::Result<(String, bool), Step> {
        let request = TrainRequest::read(request);
        let store = lock(&self.inner.store);
        let (profile_id, retrain) = match &request.profile_id {
            Some(id) => match store.profile(id) {
                Ok(Some(p)) if !p.deleted => (p.id, true),
                Ok(_) => return Err(failed("profile not found", Some("profile_not_found"))),
                Err(e) => return Err(Step::Later(e.to_string())),
            },
            None => {
                let id = uuid::Uuid::new_v4().to_string();
                if let Err(e) = store.create_profile(
                    &id,
                    &request.profile_name,
                    &request.genre,
                    &request.format_type,
                    &request.color_type,
                    &request.base_preset,
                    request.accepted_marker.as_ref(),
                ) {
                    return Err(Step::Later(e.to_string()));
                }
                (id, false)
            }
        };
        if retrain {
            if let Some(marker) = &request.accepted_marker {
                store.set_profile_marker(&profile_id, Some(marker)).ok();
            }
        }
        if let Err(e) = store.add_train_job(
            job_id,
            &profile_id,
            photo_ids,
            &request.untouched,
            &request.accepted,
        ) {
            return Err(Step::Later(e.to_string()));
        }
        Ok((profile_id, retrain))
    }

    /// An edit request: the profile it edits with (or none, learning from the edited photos).
    fn accept_edit(&self, request: &Value) -> std::result::Result<EditProfile, Step> {
        match request.get("profile_id").and_then(Value::as_str) {
            Some(id) => {
                let profile = match lock(&self.inner.store).profile(id) {
                    Ok(Some(p)) if !p.deleted => p,
                    Ok(_) => return Err(failed("profile not found", Some("profile_not_found"))),
                    Err(e) => return Err(Step::Later(e.to_string())),
                };
                let model: Option<Model> = profile
                    .model
                    .as_ref()
                    .and_then(|m| serde_json::from_value(m.clone()).ok());
                if profile.status != "ready" || model.is_none() {
                    return Err(failed(
                        format!("profile is not ready ({})", profile.status),
                        Some("profile_not_ready"),
                    ));
                }
                Ok(EditProfile {
                    format: format_type(Some(&json!(profile.format_type)))
                        .unwrap_or(FormatType::Raw),
                    model,
                    base_preset: settings(&profile.base_preset),
                    retouch: serde_json::from_value::<MaskStrengths>(profile.retouch.clone())
                        .unwrap_or_default(),
                })
            }
            None => {
                let learn = request["learn_from_edits"].as_bool().unwrap_or(false);
                match format_type(request.get("format_type")) {
                    Some(format) if learn => Ok(EditProfile {
                        format,
                        model: None,
                        base_preset: Settings::new(),
                        retouch: MaskStrengths::new(),
                    }),
                    _ => Err(failed(
                        "without a profile an edit job needs learn_from_edits and format_type",
                        Some("invalid_request"),
                    )),
                }
            }
        }
    }

    pub async fn check(
        &self,
        _job: &JobRow,
        engine_job_id: &str,
        uuid_by_photo: &HashMap<String, String>,
    ) -> Step {
        let stored = match lock(&self.inner.store).job(engine_job_id) {
            Ok(Some(j)) => j,
            Ok(None) => return failed("unknown local job", None),
            Err(e) => return Step::Later(e.to_string()),
        };
        match stored.status.as_str() {
            "completed" => Step::Completed(stored.outcome.map(|o| map_outcome(o, uuid_by_photo))),
            "failed" => failed(
                stored.failure_reason.unwrap_or_else(|| "failed".into()),
                stored.failure_code.as_deref(),
            ),
            other => Step::Running(other.to_owned()),
        }
    }

    pub fn profiles(&self) -> Result<Value> {
        let list = lock(&self.inner.store).profiles()?;
        Ok(Value::Array(list.iter().map(|p| p.response()).collect()))
    }

    pub fn update_profile(&self, profile_id: &str, body: &Value) -> Result<ProfileAnswer> {
        let store = lock(&self.inner.store);
        let Some(profile) = store.profile(profile_id)?.filter(|p| !p.deleted) else {
            return Ok(ProfileAnswer::NotFound);
        };
        if let Some(name) = body.get("name").and_then(Value::as_str) {
            if name.is_empty() || name.chars().count() > 256 {
                return Ok(ProfileAnswer::Invalid(
                    "name must be 1 to 256 characters".into(),
                ));
            }
            store.rename_profile(profile_id, name)?;
        }
        if let Some(marker) = body.get("accepted_marker") {
            let removes = marker.is_null() || marker["kind"] == "none";
            store.set_profile_marker(profile_id, (!removes).then_some(marker))?;
        }
        let updated = store.profile(&profile.id)?.expect("profile exists");
        Ok(ProfileAnswer::Profile(updated.response()))
    }

    pub fn delete_profile(&self, profile_id: &str) -> Result<ProfileAnswer> {
        let store = lock(&self.inner.store);
        if store.profile(profile_id)?.is_none() {
            return Ok(ProfileAnswer::NotFound);
        }
        store.delete_profile(profile_id)?;
        Ok(ProfileAnswer::Deleted)
    }
}

/// A train request (`bridge-train-v1` without its photos), read once: every field the local
/// engine acts on, with its default — the one place the request's keys are named.
struct TrainRequest {
    /// Retrain this Profile; none trains a new one.
    profile_id: Option<String>,
    profile_name: String,
    genre: String,
    format_type: String,
    color_type: String,
    /// The Look (a preset's settings) a new Profile keeps.
    base_preset: Value,
    accepted_marker: Option<Value>,
    /// Placeholders: an Import preset's values that teach nothing.
    untouched: Value,
    /// The Accepted photos of this job.
    accepted: Vec<String>,
}

impl TrainRequest {
    fn read(request: &Value) -> Self {
        let text = |k: &str, d: &str| {
            request
                .get(k)
                .and_then(Value::as_str)
                .unwrap_or(d)
                .to_owned()
        };
        let object = |k: &str| request.get(k).filter(|v| v.is_object()).cloned();
        TrainRequest {
            profile_id: request
                .get("profile_id")
                .and_then(Value::as_str)
                .map(str::to_owned),
            profile_name: text("profile_name", "Profile"),
            genre: text("genre", "general"),
            format_type: text("format_type", "raw"),
            color_type: text("color_type", "color"),
            base_preset: object("base_preset").unwrap_or(json!({})),
            accepted_marker: object("accepted_marker"),
            untouched: object("untouched").unwrap_or(json!({})),
            accepted: strings(request.get("accepted_lr_catalog_uuids")),
        }
    }
}

/// Edit results keyed by catalog UUID, like the server path.
fn map_outcome(outcome: Value, uuid_by_photo: &HashMap<String, String>) -> Value {
    let Value::Array(rows) = outcome else {
        return outcome;
    };
    Value::Array(
        rows.into_iter()
            .filter_map(|mut r| {
                let id = r["photo_id"].as_str()?.to_owned();
                let uuid = uuid_by_photo.get(&id).cloned().unwrap_or(id);
                let obj = r.as_object_mut()?;
                obj.remove("photo_id");
                obj.insert("lr_catalog_uuid".into(), json!(uuid));
                Some(r)
            })
            .collect(),
    )
}

/// Training photos, placeholders and Accepted photos of a profile: every train job so far (this
/// one included, stored on accept), photos in order and once, the newest placeholder per key.
fn merged_training(
    store: &LocalStore,
    profile_id: &str,
) -> Result<(Vec<String>, Settings, Vec<String>)> {
    let mut ids: Vec<String> = Vec::new();
    let mut untouched = Settings::new();
    let mut accepted: Vec<String> = Vec::new();
    for (photo_ids, u, acc) in store.train_jobs(profile_id)? {
        for id in photo_ids {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        for id in acc {
            if !accepted.contains(&id) {
                accepted.push(id);
            }
        }
        untouched.extend(settings(&u));
    }
    Ok((ids, untouched, accepted))
}

/// Why a Photo teaches a Profile nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Skip {
    /// Still holds Calotype's latest result and is not accepted (no-self-learning guard).
    StillCalotypes,
    /// No slider the photographer decided (none set, or only placeholders).
    NoSlider,
    /// Another file format than the profile's (RAW vs. JPEG / TIFF).
    OtherFormat,
    /// No preview / feature vector (yet).
    NotPrepared,
}

impl Skip {
    pub fn reason(self) -> &'static str {
        match self {
            Skip::StillCalotypes => "still Calotype's result, not accepted",
            Skip::NoSlider => "no slider the photographer decided",
            Skip::OtherFormat => "another file format than the profile's",
            Skip::NotPrepared => "preview unavailable",
        }
    }
}

/// What a Photo teaches a Profile: its training target, or why it teaches nothing — the
/// no-self-learning guard (a Photo still holding Calotype's latest result teaches only when
/// accepted) and the placeholders. The one rule for training and for the learning plan.
fn lesson(
    store: &LocalStore,
    uuid: &str,
    current: &Settings,
    accepted: bool,
    format: FormatType,
    untouched: &Settings,
) -> Result<std::result::Result<calotype_edit::edits::TrainingTarget, Skip>> {
    if !accepted {
        let results = store.results_for_photo(uuid)?;
        if let Some(applied) = results.first() {
            let earlier: Vec<Settings> = results[1..]
                .iter()
                .map(|r| settings(&r.lr_settings))
                .collect();
            if unchanged_since(&settings(&applied.lr_settings), current, format, &earlier) {
                return Ok(Err(Skip::StillCalotypes));
            }
        }
    }
    let target = training_target(current, format, Some(untouched));
    if target.sliders.is_empty() {
        return Ok(Err(Skip::NoSlider));
    }
    Ok(Ok(target))
}

/// What a training run reads from the store before it trains (without holding the store).
struct TrainingSet {
    /// The Photos it learns from (catalog UUIDs), in order.
    ids: Vec<String>,
    vectors: Vec<Vec<f64>>,
    targets: Vec<Sliders>,
    as_shot: Vec<bool>,
    times: Vec<Option<f64>>,
    used: Vec<Settings>,
}

/// Run a train job to its end. However it ends, the job and its Profile are settled here, in
/// one place: `completed` + `ready`, or `failed` — and the Profile `failed`, unless it has an
/// earlier model (`keeps_model`: a retrain), which stays `ready` and usable.
fn run_train(inner: &Inner, job_id: &str, profile_id: &str, keeps_model: bool) {
    let Err(e) = train_job(inner, job_id, profile_id, keeps_model) else {
        return;
    };
    tracing::warn!(job = %job_id, "local train job failed: {e:#}");
    let reason = format!("{e:#}");
    let store = lock(&inner.store);
    store.fail_job(job_id, &reason, "processing_error").ok();
    let status = if keeps_model { "ready" } else { "failed" };
    store
        .set_profile_status(profile_id, status, Some(&reason))
        .ok();
}

fn train_job(inner: &Inner, job_id: &str, profile_id: &str, retrain: bool) -> Result<()> {
    let set = read_training_set(&lock(&inner.store), job_id, profile_id)?;
    if set.vectors.len() < MIN_SAMPLES {
        let reason = format!(
            "only {} usable training photos, need at least {MIN_SAMPLES}",
            set.vectors.len()
        );
        let store = lock(&inner.store);
        // A retrained profile keeps its earlier model and stays usable.
        store.set_profile_status(
            profile_id,
            if retrain { "ready" } else { "failed" },
            Some(&reason),
        )?;
        return store.fail_job(job_id, &reason, "too_few_photos");
    }
    let rows: Vec<TrainingRow> = (0..set.vectors.len())
        .map(|i| TrainingRow {
            vector: &set.vectors[i],
            target: &set.targets[i],
            as_shot: set.as_shot[i],
            capture_time: set.times[i],
        })
        .collect();
    // The long part, without holding the store: checks and other jobs go on meanwhile.
    let model = train(&rows, FEATURE_VERSION).map_err(|e| anyhow::anyhow!("{e:?}"))?;
    let retouch: BTreeMap<String, BTreeMap<String, f64>> = shared_masks(&set.used, 0.5);
    let store = lock(&inner.store);
    store.set_profile_model(
        profile_id,
        &serde_json::to_value(&model)?,
        &serde_json::to_value(&retouch)?,
    )?;
    tracing::info!(job = %job_id, profile = %profile_id, photos = set.ids.len(), "local train job completed");
    store.complete_job(job_id, None)
}

fn read_training_set(store: &LocalStore, job_id: &str, profile_id: &str) -> Result<TrainingSet> {
    let profile = store
        .profile(profile_id)?
        .ok_or_else(|| anyhow::anyhow!("profile {profile_id} vanished"))?;
    let format = format_type(Some(&json!(profile.format_type))).unwrap_or(FormatType::Raw);
    let (photo_ids, untouched, accepted) = merged_training(store, profile_id)?;

    let mut vectors: Vec<Vec<f64>> = Vec::new();
    let mut targets: Vec<Sliders> = Vec::new();
    let mut as_shot: Vec<bool> = Vec::new();
    let mut times: Vec<Option<f64>> = Vec::new();
    let mut used: Vec<Settings> = Vec::new();
    let mut skipped: Vec<String> = Vec::new();
    let mut ids: Vec<String> = Vec::new();
    for id in &photo_ids {
        let Some(photo) = store.photo(id)? else {
            skipped.push(format!("{id}: not found"));
            continue;
        };
        let current = settings(&photo.settings);
        let target = match lesson(
            store,
            id,
            &current,
            accepted.contains(id),
            format,
            &untouched,
        )? {
            Ok(target) => target,
            Err(skip) => {
                skipped.push(format!("{id}: {}", skip.reason()));
                continue;
            }
        };
        let Some(vector) = photo.vector.clone() else {
            skipped.push(format!("{id}: {}", Skip::NotPrepared.reason()));
            continue;
        };
        ids.push(id.clone());
        vectors.push(vector);
        targets.push(target.sliders);
        as_shot.push(target.as_shot);
        times.push(exif(&photo.exif).capture_time);
        used.push(current);
    }
    if !skipped.is_empty() {
        tracing::warn!(job = %job_id, "skipped {} training photos: {}", skipped.len(),
            skipped.iter().take(20).cloned().collect::<Vec<_>>().join("; "));
    }
    Ok(TrainingSet {
        ids,
        vectors,
        targets,
        as_shot,
        times,
        used,
    })
}

fn run_edit(
    inner: &Inner,
    job_id: &str,
    profile: EditProfile,
    request: &Value,
    photo_ids: &[String],
) -> Result<()> {
    let edit = EditRequest::from_payload(request);
    if edit.straighten {
        tracing::warn!(job = %job_id, "straighten asked, but the local engine has no line detector yet");
    }
    let mut photos = Vec::with_capacity(photo_ids.len());
    {
        let store = lock(&inner.store);
        for id in photo_ids {
            if let Some(p) = store.photo(id)? {
                photos.push(ShootPhoto {
                    photo_id: p.id,
                    settings: settings(&p.settings),
                    vector: p.vector,
                    exif: exif(&p.exif),
                    analysis: None,
                });
            }
        }
    }
    let profile_id = request["profile_id"].as_str();
    let plan = plan_edit(&edit, &profile, &photos);
    let store = lock(&inner.store);
    match plan {
        Ok(plan) => {
            let mut outcome = Vec::with_capacity(plan.results.len());
            for r in plan.results {
                let settings = Value::Object(r.lr_settings);
                store.add_result(job_id, &r.photo_id, profile_id, &settings)?;
                let mut row = json!({ "photo_id": r.photo_id, "lr_settings": settings });
                if let Some(retouch) = r.retouch.filter(|m| !m.is_empty()) {
                    row["retouch"] = serde_json::to_value(retouch)?;
                }
                if r.kept_crop {
                    row["kept_crop"] = json!(true);
                }
                outcome.push(row);
            }
            // Why the others got none: the plugin and folder mode need not guess.
            for (photo_id, why) in &plan.no_result {
                outcome.push(json!({ "photo_id": photo_id, "no_result": why.name() }));
            }
            for note in &plan.notes {
                tracing::info!(job = %job_id, "{note}");
            }
            store.complete_job(job_id, Some(&Value::Array(outcome)))
        }
        Err(PlanError::NoExamples) => store.fail_job(
            job_id,
            "no edited photos in the selection to learn the look from",
            "no_examples",
        ),
        Err(PlanError::Predict(e)) => store.fail_job(job_id, &format!("{e:?}"), "processing_error"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local_store::StoredProfile;

    /// The Finish dialog shows the learning plan; training must learn from exactly those
    /// Photos (ADR 013 update: one rule, one test keeping them equal).
    #[test]
    fn the_learning_plan_is_what_training_learns_from() {
        let engine = LocalEngine::in_memory(Arc::new(calotype_models::features::NoFaces)).unwrap();
        let calotype =
            json!({ "Exposure2012": 0.35, "Contrast2012": -20, "WhiteBalance": "As Shot" });
        let photos = [
            (
                "own",
                json!({ "Exposure2012": 0.5, "Highlights2012": -100 }),
                false,
            ),
            ("kept", calotype.clone(), false),
            ("kept-accepted", calotype.clone(), true),
            (
                "moved",
                json!({ "Exposure2012": 0.9, "Contrast2012": -20, "WhiteBalance": "As Shot" }),
                false,
            ),
            ("placeholder", json!({ "Highlights2012": -100 }), false),
        ];
        let accepted: Vec<String> = photos
            .iter()
            .filter(|p| p.2)
            .map(|p| p.0.to_owned())
            .collect();
        let ids: Vec<String> = photos.iter().map(|p| p.0.to_owned()).collect();
        {
            let store = engine.store();
            store
                .import_profile(&StoredProfile {
                    id: "p".into(),
                    name: "P".into(),
                    genre: "wedding".into(),
                    format_type: "raw".into(),
                    color_type: "color".into(),
                    status: "ready".into(),
                    version: 1,
                    model: None,
                    base_preset: json!({}),
                    retouch: json!({}),
                    accepted_marker: None,
                    failure_reason: None,
                    deleted: false,
                })
                .unwrap();
            for (i, (id, settings, _)) in photos.iter().enumerate() {
                store
                    .put_photo(id, settings, &json!({}), &[i as f64; 4], FEATURE_VERSION)
                    .unwrap();
            }
            for id in ["kept", "kept-accepted", "moved"] {
                store.add_result("j0", id, Some("p"), &calotype).unwrap();
            }
            let untouched = json!({ "Highlights2012": -100 });
            store
                .add_train_job("t1", "p", &ids, &untouched, &accepted)
                .unwrap();
        }

        let trained = read_training_set(&engine.store(), "t2", "p").unwrap().ids;
        let plan: Vec<PlanPhoto> = photos
            .iter()
            .map(|(id, settings, acc)| PlanPhoto {
                uuid: (*id).to_owned(),
                settings: settings.clone(),
                format: Some(FormatType::Raw),
                accepted: *acc,
            })
            .collect();
        let skips = engine.learning_plan("p", &plan).unwrap().unwrap();
        let planned: Vec<String> = plan
            .iter()
            .zip(&skips)
            .filter(|(_, s)| s.is_none())
            .map(|(p, _)| p.uuid.clone())
            .collect();
        assert_eq!(planned, trained);
        assert_eq!(
            planned,
            vec!["own", "kept-accepted", "moved", "placeholder"]
        );
        assert_eq!(
            skips[1],
            Some(Skip::StillCalotypes),
            "still Calotype's, not accepted"
        );
    }

    fn train_job_row(key: &str) -> JobRow {
        JobRow {
            job_id: "outbox-1".into(),
            kind: "train".into(),
            request: json!({ "profile_name": "P", "format_type": "raw" }),
            lr_catalog_uuids: vec![],
            idempotency_key: key.into(),
            status: "waiting_for_photos".into(),
            remote_job_id: None,
            attempts: 0,
            last_error: None,
            failure_code: None,
            profile_id: None,
            results: None,
        }
    }

    /// The outbox may hand a job over twice (it stopped before recording the first answer):
    /// one job, one Profile.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_job_handed_over_twice_is_taken_once() {
        let engine = LocalEngine::in_memory(Arc::new(calotype_models::features::NoFaces)).unwrap();
        let job = train_job_row("train:outbox-1");
        let first = engine.submit(&job, vec![]).await;
        let second = engine.submit(&job, vec![]).await;
        let id = |s: &Step| match s {
            Step::Submitted {
                engine_job_id,
                profile_id,
            } => (engine_job_id.clone(), profile_id.clone()),
            other => panic!("{other:?}"),
        };
        assert_eq!(id(&first), id(&second));
        assert_eq!(engine.store().profiles().unwrap().len(), 1);
    }

    /// A first training that fails leaves no Profile behind in `training`.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_failed_first_training_fails_its_profile() {
        let engine = LocalEngine::in_memory(Arc::new(calotype_models::features::NoFaces)).unwrap();
        let Step::Submitted { engine_job_id, .. } = engine
            .submit(&train_job_row("train:outbox-2"), vec![])
            .await
        else {
            panic!("not submitted")
        };
        for _ in 0..200 {
            let job = engine.store().job(&engine_job_id).unwrap().unwrap();
            if job.status == "failed" {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let profiles = engine.store().profiles().unwrap();
        assert_eq!(profiles[0].status, "failed");
    }

    #[test]
    fn capture_times_differ_by_their_seconds() {
        let t = |s: &str| capture_time(Some(&json!(s))).unwrap();
        assert_eq!(t("2024-06-14T15:42:08") - t("2024-06-14T15:41:00"), 68.0);
        assert_eq!(
            t("2024-03-01T00:00:00") - t("2024-02-29T00:00:00"),
            86_400.0
        );
        assert_eq!(t("2024-06-14T15:42:08+02:00"), t("2024-06-14T15:42:08"));
        assert!(capture_time(Some(&json!("not a date"))).is_none());
    }
}
