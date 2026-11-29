//! The Look on top of the prediction (`calotype_edit_serializer.style`): a preset carries the
//! look (curve, HSL, grading, grain, glow …); the photo-dependent sliders stay predicted.

use std::collections::HashMap;

use serde_json::Value;

use crate::sliders::round_to;
use crate::Settings;

/// Never taken from a preset: these depend on the individual photo.
pub const PHOTO_DEPENDENT: [&str; 11] = [
    "Exposure2012",
    "Contrast2012",
    "Highlights2012",
    "Shadows2012",
    "Whites2012",
    "Blacks2012",
    "Temperature",
    "Tint",
    "IncrementalTemperature",
    "IncrementalTint",
    "WhiteBalance",
];

const STYLE_PREFIXES: [&str; 12] = [
    "ToneCurve",
    "Parametric",
    "HueAdjustment",
    "SaturationAdjustment",
    "LuminanceAdjustment",
    "ColorGrade",
    "SplitToning",
    "GrainAmount",
    "GrainSize",
    "GrainFrequency",
    "PostCropVignette",
    "Glow", // Lightroom 16 (Nov 2026), effect "Glow"
];

const STYLE_KEYS: [&str; 21] = [
    "Texture",
    "Clarity2012",
    "Dehaze",
    "Vibrance",
    "Saturation",
    "ConvertToGrayscale",
    "CameraProfile",
    "Sharpness",
    "SharpenRadius",
    "SharpenDetail",
    "SharpenEdgeMasking",
    "LuminanceSmoothing",
    "ColorNoiseReduction",
    "GrayMixerRed",
    "GrayMixerOrange",
    "GrayMixerYellow",
    "GrayMixerGreen",
    "GrayMixerAqua",
    "GrayMixerBlue",
    "GrayMixerPurple",
    "GrayMixerMagenta",
];

/// Predicted per photo, so never part of a shoot's shared look.
const PREDICTED: [&str; 2] = ["Vibrance", "Saturation"];

/// Tone sliders: many presets carry their whole look in them.
pub const TONE_SLIDERS: [&str; 5] = [
    "Contrast2012",
    "Highlights2012",
    "Shadows2012",
    "Whites2012",
    "Blacks2012",
];

/// The white balance a preset with a fixed Kelvin value is assumed to be made for (daylight).
pub const NEUTRAL_KELVIN: f64 = 5500.0;

pub fn is_style_key(key: &str) -> bool {
    !PHOTO_DEPENDENT.contains(&key)
        && (STYLE_KEYS.contains(&key) || STYLE_PREFIXES.iter().any(|p| key.starts_with(p)))
}

/// A number the way Python's `isinstance(v, (int, float))` sees one (booleans count as 0 / 1).
fn py_number(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::Bool(b) => Some(f64::from(u8::from(*b))),
        _ => None,
    }
}

/// The look part of a preset, ready to merge: scalar look settings, and tone curves as flat
/// point lists (x0, y0, x1, y1 … as floats).
pub fn style_settings(preset: Option<&Settings>) -> Settings {
    let mut out = Settings::new();
    let Some(preset) = preset else {
        return out;
    };
    for (k, v) in preset {
        if !is_style_key(k) {
            continue;
        }
        match v {
            Value::Null | Value::Object(_) => {}
            Value::Bool(_) | Value::Number(_) | Value::String(_) => {
                out.insert(k.clone(), v.clone());
            }
            Value::Array(items) => {
                let points: Option<Vec<f64>> = items.iter().map(py_number).collect();
                if let Some(points) =
                    points.filter(|p| k.starts_with("ToneCurve") && p.len() % 2 == 0)
                {
                    out.insert(k.clone(), Value::from(points));
                }
            }
        }
    }
    out
}

/// Equality as Python's `==` / hash sees it: 1 == 1.0, lists as tuples.
fn value_key(v: Option<&Value>) -> String {
    fn norm(v: &Value) -> Value {
        match v {
            Value::Number(n) => Value::from(n.as_f64().unwrap_or(f64::NAN)),
            Value::Array(a) => Value::Array(a.iter().map(norm).collect()),
            other => other.clone(),
        }
    }
    v.map_or_else(|| "null".to_owned(), |v| norm(v).to_string())
}

/// The look the photographer gave a whole shoot: per look setting, the value most of the edited
/// photos share (at least `min_share` of them, and no tie). Vibrance and saturation are left out;
/// a missing setting counts as a value of its own.
pub fn shared_style(settings: &[Settings], min_share: f64) -> Settings {
    let looks: Vec<Settings> = settings.iter().map(|s| style_settings(Some(s))).collect();
    let mut out = Settings::new();
    if looks.is_empty() {
        return out;
    }
    let mut keys: Vec<&String> = looks.iter().flat_map(|l| l.keys()).collect();
    keys.sort();
    keys.dedup();
    for key in keys {
        if PREDICTED.contains(&key.as_str()) {
            continue;
        }
        // Counter.most_common: highest count first, ties in first-seen order.
        let mut counts: HashMap<String, usize> = HashMap::new();
        let mut order: Vec<String> = Vec::new();
        for look in &looks {
            let k = value_key(look.get(key));
            let c = counts.entry(k.clone()).or_insert(0);
            if *c == 0 {
                order.push(k);
            }
            *c += 1;
        }
        let mut ranked: Vec<(usize, &String)> = order.iter().map(|k| (counts[k], k)).collect();
        ranked.sort_by_key(|r| std::cmp::Reverse(r.0)); // stable: ties keep first-seen order
        let (n, value) = ranked[0];
        let second = ranked.get(1).map_or(0, |r| r.0);
        if value != "null" && n as f64 >= min_share * looks.len() as f64 && n > second {
            if let Some(v) = looks
                .iter()
                .find(|l| value_key(l.get(key)) == *value)
                .and_then(|l| l.get(key))
            {
                out.insert(key.clone(), v.clone());
            }
        }
    }
    out
}

/// Prediction + look: photo-dependent sliders stay predicted, the look comes from the preset.
pub fn apply_style(predicted: &Settings, preset: Option<&Settings>) -> Settings {
    let mut merged = predicted.clone();
    merged.extend(style_settings(preset));
    for k in PHOTO_DEPENDENT {
        if let Some(v) = predicted.get(k) {
            merged.insert(k.to_owned(), v.clone());
        }
    }
    merged
}

/// A preset chosen for the job, used as by hand: its look *and* tone sliders; exposure and white
/// balance stay per photo. A fixed-Kelvin preset shifts the predicted Kelvin by its mired offset
/// from daylight; tint stays predicted.
pub fn apply_preset(predicted: &Settings, preset: Option<&Settings>) -> Settings {
    let mut merged = apply_style(predicted, preset);
    let Some(preset) = preset else {
        return merged;
    };
    for k in TONE_SLIDERS {
        if let Some(v @ Value::Number(_)) = preset.get(k) {
            merged.insert(k.to_owned(), v.clone());
        }
    }
    let kelvin = preset.get("Temperature").and_then(py_number);
    let temp = predicted.get("Temperature").and_then(py_number);
    if preset.get("WhiteBalance").and_then(Value::as_str) == Some("Custom") {
        if let (Some(kelvin), Some(temp)) = (kelvin, temp) {
            if kelvin > 0.0 && temp > 0.0 {
                let mired = 1e6 / temp - (1e6 / NEUTRAL_KELVIN - 1e6 / kelvin);
                let k = round_to((1e6 / mired.max(20.0)).clamp(2000.0, 50000.0), 0);
                merged.insert("Temperature".into(), Value::from(k as i64));
            }
        }
    }
    merged
}
