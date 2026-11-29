//! Which photos the photographer has edited, whether a photo still holds what Calotype set,
//! and what a training photo teaches (`calotype_edit_serializer.edits` / `.training`).

use std::collections::HashMap;

use serde_json::Value;

use crate::sliders::{as_float, from_lightroom, round_to, slider_specs, FormatType, Sliders};
use crate::Settings;

/// `WhiteBalance` values that mean "the camera's" (null and missing count too).
fn is_as_shot_name(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => true,
        Some(Value::String(s)) => matches!(s.as_str(), "" | "As Shot" | "AsShot" | "Wie Aufnahme"),
        _ => false,
    }
}

/// RAW photo whose white balance is still the camera's: its Kelvin belongs to this photo only.
/// A sidecar without `WhiteBalance` but with a Kelvin value has its own white balance.
pub fn keeps_as_shot(settings: &Settings, format: FormatType) -> bool {
    if format != FormatType::Raw {
        return false;
    }
    match settings.get("WhiteBalance") {
        None => settings.get("Temperature").is_none_or(Value::is_null),
        wb => is_as_shot_name(wb),
    }
}

/// The slider state that tells edited from untouched photos (as-shot Kelvin ignored), as a key.
pub fn edit_signature(settings: &Settings, format: FormatType) -> String {
    let white_balance = settings.get("WhiteBalance");
    let as_shot = is_as_shot_name(white_balance);
    let mut sig: Vec<Value> = vec![if as_shot {
        Value::Null
    } else {
        white_balance.cloned().unwrap_or(Value::Null)
    }];
    for spec in slider_specs(format) {
        if as_shot && format == FormatType::Raw && matches!(spec.internal, "temp" | "tint") {
            continue;
        }
        let value = as_float(settings.get(spec.lr_key)).or(spec.default);
        sig.push(value.map_or(Value::Null, |v| Value::from(round_to(v, 2))));
    }
    serde_json::to_string(&sig).expect("signature serializes")
}

/// Per photo: edited (differs from the selection's most common state)? All false when no state
/// is shared by at least two photos — then there is no baseline to tell edits from.
pub fn edited_photos(settings: &[Settings], format: FormatType) -> Vec<bool> {
    let sigs: Vec<String> = settings.iter().map(|s| edit_signature(s, format)).collect();
    if sigs.is_empty() {
        return Vec::new();
    }
    // Lightroom's defaults win when present; otherwise the most common state (first seen on a
    // tie, like Python's Counter.most_common).
    let default = edit_signature(&Settings::new(), format);
    let mut counts: HashMap<&str, usize> = HashMap::new();
    let mut order: Vec<&str> = Vec::new();
    for s in &sigs {
        let c = counts.entry(s.as_str()).or_insert(0);
        if *c == 0 {
            order.push(s.as_str());
        }
        *c += 1;
    }
    let baseline: &str = if counts.contains_key(default.as_str()) {
        default.as_str()
    } else {
        let best = order.iter().map(|s| counts[s]).max().unwrap_or(0);
        order
            .iter()
            .find(|s| counts[**s] == best)
            .copied()
            .unwrap_or("")
    };
    if baseline != default && counts.get(baseline).copied().unwrap_or(0) < 2 {
        return vec![false; sigs.len()];
    }
    sigs.iter().map(|s| s != baseline).collect()
}

fn same_value(a: Option<&Value>, b: Option<&Value>, decimals: u32) -> bool {
    match (as_float(a), as_float(b)) {
        (Some(x), Some(y)) => (x - y).abs() <= 0.5 * 10f64.powi(-(decimals as i32)) + 1e-9,
        _ => false,
    }
}

/// Does a photo still hold the sliders Calotype applied to it (`applied` = its result's
/// Lightroom settings)? Compared at Lightroom's precision on the sliders the result set. A
/// result without any slider proves nothing (false), as does any slider moved since. A RAW
/// photo with its own white balance where the result kept the camera's is a Correction too,
/// unless one of the `earlier` results set exactly that white balance.
pub fn unchanged_since(
    applied: &Settings,
    current: &Settings,
    format: FormatType,
    earlier: &[Settings],
) -> bool {
    let wb: Vec<_> = slider_specs(format)
        .filter(|s| matches!(s.internal, "temp" | "tint"))
        .collect();
    if format == FormatType::Raw
        && !wb.iter().any(|s| applied.contains_key(s.lr_key))
        && !keeps_as_shot(current, format)
    {
        let set_earlier = earlier.iter().any(|e| {
            wb.iter()
                .all(|s| same_value(e.get(s.lr_key), current.get(s.lr_key), s.decimals))
        });
        if !set_earlier {
            return false;
        }
    }
    let mut compared = 0;
    for spec in slider_specs(format) {
        if !applied.contains_key(spec.lr_key) {
            continue;
        }
        let want = as_float(applied.get(spec.lr_key));
        let have = as_float(current.get(spec.lr_key)).or(spec.default);
        let (Some(want), Some(have)) = (want, have) else {
            return false;
        };
        if (want - have).abs() > 0.5 * 10f64.powi(-(spec.decimals as i32)) + 1e-9 {
            return false;
        }
        compared += 1;
    }
    compared > 0
}

/// What a training photo teaches: the sliders the photographer decided (a slider holding a
/// preset's placeholder from `untouched` is left out) and whether it kept the camera's white
/// balance.
#[derive(Debug, Clone, PartialEq)]
pub struct TrainingTarget {
    pub sliders: Sliders,
    pub as_shot: bool,
}

pub fn training_target(
    settings: &Settings,
    format: FormatType,
    untouched: Option<&Settings>,
) -> TrainingTarget {
    let mut sliders = from_lightroom(settings, format);
    for spec in slider_specs(format) {
        let placeholder = untouched.and_then(|u| as_float(u.get(spec.lr_key)));
        if let (Some(p), Some(v)) = (placeholder, sliders.get(spec.internal)) {
            if (v - p).abs() < 1e-6 {
                sliders.remove(spec.internal);
            }
        }
    }
    TrainingTarget {
        sliders,
        as_shot: keeps_as_shot(settings, format),
    }
}
