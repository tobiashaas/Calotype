//! The edit plan (`calotype_inference_worker.plan`): what every photo of an edit job gets.
//!
//! Order, later steps building on earlier ones:
//! 1. the profile's prediction per photo (a RAW photo still on the camera's white balance passes
//!    its as-shot Kelvin, so it can keep it);
//! 2. with `learn_from_edits`: the selection's edited photos become examples (no result for
//!    them), the others are calibrated to the shoot; without a profile the examples are the only
//!    source of the look — none is an error;
//! 3. with `consistent_series`: exposure and white balance of a series pulled together;
//! 4. the look (`compose`): preset → the shoot's shared look → straighten crop;
//! 5. mask strengths: the profile's, or the ones the examples share.

use std::collections::HashMap;

use serde::Deserialize;
use serde_json::Value;

use crate::compose::{compose, ComposeOptions};
use crate::edits::{edited_photos, keeps_as_shot};
use crate::masks::{shared_masks, MaskStrengths};
use crate::models::{Model, PredictError};
use crate::series::{smooth, STRENGTH};
use crate::shoot::{calibrate, Calibration};
use crate::sliders::{from_lightroom, FormatType, Sliders};
use crate::straighten::{crop_settings, MIN_LINES};
use crate::style::shared_style;
use crate::Settings;

/// What the camera recorded for a photo (`exif-snapshot-v1`), parsed.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct Exif {
    /// Seconds; only differences within a shoot matter.
    pub capture_time: Option<f64>,
    pub measured_kelvin: Option<f64>,
    pub iso: Option<f64>,
    pub shutter_speed: Option<f64>,
    pub aperture: Option<f64>,
    pub exposure_bias: Option<f64>,
}

impl Exif {
    /// log2 of ISO, shutter time and f-number plus the exposure compensation — None unless ISO,
    /// time and aperture are known and positive.
    pub fn camera_exposure(&self) -> Option<Vec<f64>> {
        let (iso, shutter, aperture) = (self.iso?, self.shutter_speed?, self.aperture?);
        if iso <= 0.0 || shutter <= 0.0 || aperture <= 0.0 {
            return None;
        }
        Some(vec![
            iso.log2(),
            shutter.log2(),
            aperture.log2(),
            self.exposure_bias.unwrap_or(0.0),
        ])
    }
}

/// One photo of the selection.
#[derive(Debug, Clone)]
pub struct ShootPhoto {
    pub photo_id: String,
    pub settings: Settings,
    /// None: no usable preview — neither example nor target.
    pub vector: Option<Vec<f64>>,
    pub exif: Exif,
    /// `straighten` and `preview_size`.
    pub analysis: Option<Value>,
}

/// What the job edits with: a profile (model, base preset, mask strengths), or with no model only
/// the selection's edited photos.
#[derive(Debug, Clone)]
pub struct EditProfile {
    pub format: FormatType,
    pub model: Option<Model>,
    pub base_preset: Settings,
    pub retouch: MaskStrengths,
}

/// The options of an edit job (`job-edit-request-v1`).
#[derive(Debug, Clone, Default)]
pub struct EditRequest {
    pub learn_from_edits: bool,
    pub consistent_series: bool,
    pub straighten: bool,
    /// A Look chosen for the job: replaces the profile's.
    pub look: Option<Settings>,
}

impl EditRequest {
    pub fn from_payload(payload: &Value) -> Self {
        let flag = |k: &str| payload.get(k).and_then(Value::as_bool).unwrap_or(false);
        EditRequest {
            learn_from_edits: flag("learn_from_edits"),
            consistent_series: flag("consistent_series"),
            straighten: flag("straighten"),
            look: payload
                .get("base_preset")
                .and_then(Value::as_object)
                .filter(|o| !o.is_empty())
                .cloned(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PhotoResult {
    pub photo_id: String,
    pub lr_settings: Settings,
    /// Mask strengths to add; None when none learned.
    pub retouch: Option<MaskStrengths>,
    /// Straightened, but the photo's own crop stays.
    pub kept_crop: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EditPlan {
    pub results: Vec<PhotoResult>,
    /// What was decided, for the job's log.
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum PlanError {
    /// Without a profile, the selection holds no edited photo to learn the look from.
    NoExamples,
    Predict(PredictError),
}

/// Lightroom crop keys that level the photo — only with clear reference lines.
pub fn straighten_settings(analysis: Option<&Value>) -> Settings {
    let Some(a) = analysis else {
        return Settings::new();
    };
    let tilt = &a["straighten"];
    let size: Vec<f64> = a["preview_size"]
        .as_array()
        .map(|s| s.iter().filter_map(Value::as_f64).collect())
        .unwrap_or_default();
    let angle = tilt["crop_angle"].as_f64().unwrap_or(0.0);
    let lines = tilt["lines"].as_f64().unwrap_or(0.0);
    if angle == 0.0 || lines < MIN_LINES as f64 || size.len() != 2 {
        return Settings::new();
    }
    crop_settings(angle, size[0].max(size[1]), size[0].min(size[1]))
}

/// An edited photo's sliders as an example; still on the camera's white balance, its Kelvin
/// belongs to that photo only.
fn example_values(photo: &ShootPhoto, format: FormatType) -> Sliders {
    let mut values = from_lightroom(&photo.settings, format);
    if keeps_as_shot(&photo.settings, format) {
        values.remove("temp");
        values.remove("tint");
    }
    values
}

/// A value for every photo, or None as soon as one lacks it.
fn all_or_none<T>(
    photos: &[&ShootPhoto],
    value: impl Fn(&ShootPhoto) -> Option<T>,
) -> Option<Vec<T>> {
    photos.iter().map(|p| value(p)).collect()
}

fn number(v: Option<&Value>) -> Option<f64> {
    v.and_then(Value::as_f64) // Python: int / float, not bool or string
}

pub fn plan_edit(
    request: &EditRequest,
    profile: &EditProfile,
    photos: &[ShootPhoto],
) -> Result<EditPlan, PlanError> {
    let fmt = profile.format;
    let mut notes = Vec::new();
    let usable: Vec<&ShootPhoto> = photos.iter().filter(|p| p.vector.is_some()).collect();
    let mut predictions: HashMap<&str, Sliders> = HashMap::new();
    for p in &usable {
        // The camera's Kelvin of a photo still on it decides whether it keeps it.
        let as_shot = if keeps_as_shot(&p.settings, fmt) {
            number(p.settings.get("Temperature"))
        } else {
            None
        };
        let values = match &profile.model {
            Some(m) => m
                .predict(p.vector.as_deref().unwrap(), as_shot, p.exif.capture_time)
                .map_err(PlanError::Predict)?,
            None => Sliders::new(),
        };
        predictions.insert(p.photo_id.as_str(), values);
    }

    let mut targets: Vec<&ShootPhoto> = usable.clone();
    let mut shoot_look = Settings::new();
    let mut retouch = profile.retouch.clone();
    if request.learn_from_edits {
        targets = calibrate_shoot(&mut predictions, &usable, photos, profile, &mut notes)?;
        let wanted: Vec<&str> = targets.iter().map(|p| p.photo_id.as_str()).collect();
        let examples: Vec<&ShootPhoto> = usable
            .iter()
            .copied()
            .filter(|p| !wanted.contains(&p.photo_id.as_str()))
            .collect();
        let example_settings: Vec<Settings> = examples.iter().map(|p| p.settings.clone()).collect();
        // The shoot's own look wins over the profile's preset; its masks replace the profile's.
        shoot_look = shared_style(&example_settings, 0.5);
        notes.push(format!(
            "shoot look from the edited photos: {} settings",
            shoot_look.len()
        ));
        if !examples.is_empty() {
            retouch = shared_masks(&example_settings, 0.5);
            notes.push(format!(
                "mask strengths from the edited photos: {} kinds",
                retouch.len()
            ));
        }
    }

    if request.consistent_series {
        smooth_series(&mut predictions, &usable, &targets, fmt, &mut notes);
    }

    let preset = request.look.as_ref().unwrap_or(&profile.base_preset);
    let mut results = Vec::with_capacity(targets.len());
    for p in &targets {
        let crop = request
            .straighten
            .then(|| straighten_settings(p.analysis.as_ref()));
        let composed = compose(
            &predictions[p.photo_id.as_str()],
            fmt,
            &ComposeOptions {
                preset: Some(preset),
                chosen_look: request.look.is_some(),
                shoot_look: Some(&shoot_look),
                crop: crop.as_ref(),
                own_settings: Some(&p.settings),
            },
        );
        let mut settings = composed.settings;
        // The profile kept the camera's white balance: say so, or an earlier Kelvin stays.
        if fmt == FormatType::Raw
            && profile.model.is_some()
            && !["Temperature", "Tint", "WhiteBalance"]
                .iter()
                .any(|k| settings.contains_key(*k))
        {
            settings.insert("WhiteBalance".into(), Value::from("As Shot"));
        }
        results.push(PhotoResult {
            photo_id: p.photo_id.clone(),
            lr_settings: settings,
            retouch: (!retouch.is_empty()).then(|| retouch.clone()),
            kept_crop: composed.kept_crop,
        });
    }
    Ok(EditPlan { results, notes })
}

/// Learn the shoot's look from the edited photos; rewrites the others' predictions and returns
/// them (the targets).
fn calibrate_shoot<'a>(
    predictions: &mut HashMap<&'a str, Sliders>,
    usable: &[&'a ShootPhoto],
    photos: &'a [ShootPhoto],
    profile: &EditProfile,
    notes: &mut Vec<String>,
) -> Result<Vec<&'a ShootPhoto>, PlanError> {
    let fmt = profile.format;
    let with_model = profile.model.is_some();
    let all_settings: Vec<Settings> = photos.iter().map(|p| p.settings.clone()).collect();
    let edited: HashMap<&str, bool> = photos
        .iter()
        .map(|p| p.photo_id.as_str())
        .zip(edited_photos(&all_settings, fmt))
        .collect();
    let refs: Vec<&ShootPhoto> = usable
        .iter()
        .copied()
        .filter(|p| edited[p.photo_id.as_str()])
        .collect();
    let rest: Vec<&ShootPhoto> = usable
        .iter()
        .copied()
        .filter(|p| !edited[p.photo_id.as_str()])
        .collect();
    if !with_model && refs.is_empty() {
        return Err(PlanError::NoExamples);
    }
    if refs.is_empty() || rest.is_empty() {
        notes.push(format!(
            "no shoot calibration (examples={}, to edit={})",
            refs.len(),
            rest.len()
        ));
        return Ok(usable.to_vec());
    }
    let references: Vec<Sliders> = refs
        .iter()
        .map(|p| {
            if with_model {
                from_lightroom(&p.settings, fmt)
            } else {
                example_values(p, fmt)
            }
        })
        .collect();
    let both: Vec<&ShootPhoto> = refs.iter().chain(&rest).copied().collect();
    let n = refs.len();
    let times = all_or_none(&both, |p| p.exif.capture_time);
    let light = all_or_none(&both, |p| p.exif.measured_kelvin);
    let camera = all_or_none(&both, |p| p.exif.camera_exposure());
    let m_ref: Vec<Sliders> = refs
        .iter()
        .map(|p| predictions[p.photo_id.as_str()].clone())
        .collect();
    let m_new: Vec<Sliders> = rest
        .iter()
        .map(|p| predictions[p.photo_id.as_str()].clone())
        .collect();
    let f_ref: Vec<Vec<f64>> = refs.iter().map(|p| p.vector.clone().unwrap()).collect();
    let f_new: Vec<Vec<f64>> = rest.iter().map(|p| p.vector.clone().unwrap()).collect();
    let (calibrated, methods) = calibrate(&Calibration {
        references: &references,
        reference_features: &f_ref,
        features: &f_new,
        model: with_model.then_some((m_ref.as_slice(), m_new.as_slice())),
        times: times.as_ref().map(|t| (&t[..n], &t[n..])),
        light: light.as_ref().map(|t| (&t[..n], &t[n..])),
        camera: camera.as_ref().map(|t| (&t[..n], &t[n..])),
    });
    for (p, values) in rest.iter().zip(calibrated) {
        predictions.insert(p.photo_id.as_str(), values);
    }
    let methods: Vec<String> = methods
        .iter()
        .map(|(k, m)| format!("{k}: {}", m.as_str()))
        .collect();
    notes.push(format!(
        "shoot calibration from {} edited photos, {} to edit, capture times {}, camera light {}, \
         camera exposure {}, methods {}",
        refs.len(),
        rest.len(),
        times.is_some(),
        light.is_some(),
        camera.is_some(),
        methods.join(", ")
    ));
    Ok(rest)
}

/// Pull exposure and white balance of each series together (the targets' predictions); the
/// other usable photos are the photographer's examples: fixed, they anchor their series.
fn smooth_series(
    predictions: &mut HashMap<&str, Sliders>,
    usable: &[&ShootPhoto],
    targets: &[&ShootPhoto],
    fmt: FormatType,
    notes: &mut Vec<String>,
) {
    let times = all_or_none(usable, |p| p.exif.capture_time);
    let Some(times) = times.filter(|_| usable.len() >= 2) else {
        notes.push(format!(
            "no series consistency (photos={}, capture times missing)",
            usable.len()
        ));
        return;
    };
    let wanted: Vec<&str> = targets.iter().map(|p| p.photo_id.as_str()).collect();
    let values: Vec<Sliders> = usable
        .iter()
        .map(|p| {
            if wanted.contains(&p.photo_id.as_str()) {
                predictions[p.photo_id.as_str()].clone()
            } else {
                example_values(p, fmt)
            }
        })
        .collect();
    let features: Vec<Vec<f64>> = usable.iter().map(|p| p.vector.clone().unwrap()).collect();
    let fixed: Vec<bool> = usable
        .iter()
        .map(|p| !wanted.contains(&p.photo_id.as_str()))
        .collect();
    let smoothed = smooth(&values, &features, Some(&times), &fixed, STRENGTH);
    for (p, row) in usable.iter().zip(smoothed) {
        if let Some(slot) = predictions.get_mut(p.photo_id.as_str()) {
            if wanted.contains(&p.photo_id.as_str()) {
                *slot = row;
            }
        }
    }
    notes.push(format!(
        "series consistency over {} photos ({} fixed examples)",
        usable.len(),
        usable.len() - wanted.len()
    ));
}
