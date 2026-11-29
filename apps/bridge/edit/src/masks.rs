//! Mask strengths (`calotype_edit_serializer.masks`): how the photographer sets Lightroom's AI
//! masks (subject, sky, skin …) — values that transfer to other photos of a shoot.
//!
//! Lightroom's AI mask types → our retouch ids come from `presets/retouch/retouch.json`, written
//! by `tools/presets/build.py` (the one definition of the retouch kinds).

use std::collections::BTreeMap;
use std::sync::LazyLock;

use serde_json::Value;

use crate::sliders::round_to;
use crate::Settings;

/// Local corrections learned per mask (all 0 when untouched).
pub const LOCAL_KEYS: [&str; 14] = [
    "LocalExposure2012",
    "LocalContrast2012",
    "LocalHighlights2012",
    "LocalShadows2012",
    "LocalWhites2012",
    "LocalBlacks2012",
    "LocalTexture",
    "LocalClarity2012",
    "LocalDehaze",
    "LocalSaturation",
    "LocalTemperature",
    "LocalTint",
    "LocalSharpness",
    "LocalLuminanceNoise",
];

/// Below this a learned value is no adjustment (slider ±0.5).
const MIN_VALUE: f64 = 0.005;

/// Values per mask kind (retouch id → local key → value).
pub type MaskStrengths = BTreeMap<String, BTreeMap<String, f64>>;

/// (MaskSubType, MaskSubCategoryID or None) → retouch id.
static AI_KINDS: LazyLock<BTreeMap<(i64, Option<i64>), String>> = LazyLock::new(|| {
    let manifest: Value =
        serde_json::from_str(include_str!("../../../../presets/retouch/retouch.json"))
            .expect("presets/retouch/retouch.json is JSON");
    let mut kinds = BTreeMap::new();
    for kind in manifest.as_array().expect("a list of retouch kinds") {
        let id = kind["id"].as_str().expect("id").to_owned();
        for mask in kind["masks"].as_array().expect("masks") {
            let sub = mask["subtype"].as_i64().expect("subtype");
            kinds.insert((sub, mask["category"].as_i64()), id.clone());
        }
    }
    kinds
});

/// Python's `float(v)` without NaN: numbers, booleans, numeric strings.
fn num(v: Option<&Value>) -> Option<f64> {
    let x = match v? {
        Value::Number(n) => n.as_f64()?,
        Value::Bool(b) => f64::from(u8::from(*b)),
        Value::String(s) => s.trim().parse().ok()?,
        _ => return None,
    };
    (!x.is_nan()).then_some(x)
}

fn int(v: Option<&Value>) -> Option<i64> {
    num(v).map(|x| x.trunc() as i64)
}

/// Python's truthiness, with strings meaning "true" / anything else.
fn truthy(v: Option<&Value>, default: bool) -> bool {
    match v {
        None | Some(Value::Null) => default,
        Some(Value::String(s)) => s.trim().eq_ignore_ascii_case("true"),
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|x| x != 0.0),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

/// Our retouch id for one mask correction, or None (brush, gradient, mixed or inverted masks).
/// Masks that subtract or intersect only refine the area; every adding mask must be an AI mask
/// of the same kind.
pub fn mask_kind(group: &Value) -> Option<String> {
    let group = group.as_object()?;
    if !truthy(group.get("CorrectionActive"), true) {
        return None;
    }
    let masks = group.get("CorrectionMasks")?.as_array()?;
    let mut kinds: Vec<&String> = Vec::new();
    for m in masks {
        let Some(m) = m.as_object() else { continue };
        if int(m.get("MaskBlendMode")).unwrap_or(0) != 0 {
            continue;
        }
        if m.get("What").and_then(Value::as_str) != Some("Mask/Image")
            || truthy(m.get("MaskInverted"), false)
        {
            return None;
        }
        let sub = int(m.get("MaskSubType"))?;
        let cat = int(m.get("MaskSubCategoryID"));
        let kind = AI_KINDS
            .get(&(sub, cat))
            .or_else(|| AI_KINDS.get(&(sub, None)))?;
        if !kinds.contains(&kind) {
            kinds.push(kind);
        }
    }
    (kinds.len() == 1).then(|| kinds[0].clone())
}

/// Per kind of AI mask on one photo: its local values (amount applied); with several
/// corrections of one kind, the first counts.
pub fn mask_values(settings: &Settings) -> MaskStrengths {
    let mut out = MaskStrengths::new();
    let Some(groups) = settings
        .get("MaskGroupBasedCorrections")
        .and_then(Value::as_array)
    else {
        return out;
    };
    for g in groups {
        let Some(kind) = mask_kind(g) else { continue };
        if out.contains_key(&kind) {
            continue;
        }
        let amount = num(g.get("CorrectionAmount")).unwrap_or(1.0);
        let values = LOCAL_KEYS
            .iter()
            .filter_map(|k| num(g.get(*k)).map(|v| ((*k).to_owned(), v * amount)))
            .collect();
        out.insert(kind, values);
    }
    out
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    let n = v.len();
    if n % 2 == 1 {
        v[n / 2]
    } else {
        (v[n / 2 - 1] + v[n / 2]) / 2.0
    }
}

/// The mask strengths the edited photos share: per kind used on at least `min_share` of them,
/// the median of each local value over the photos with that mask (missing = 0); kinds whose
/// values are all ~0 are left out.
pub fn shared_masks(settings: &[Settings], min_share: f64) -> MaskStrengths {
    let mut out = MaskStrengths::new();
    if settings.is_empty() {
        return out;
    }
    let per_photo: Vec<MaskStrengths> = settings.iter().map(mask_values).collect();
    let mut kinds: Vec<&String> = per_photo.iter().flat_map(|p| p.keys()).collect();
    kinds.sort();
    kinds.dedup();
    for kind in kinds {
        let rows: Vec<&BTreeMap<String, f64>> =
            per_photo.iter().filter_map(|p| p.get(kind)).collect();
        if (rows.len() as f64) < min_share * settings.len() as f64 {
            continue;
        }
        let values: BTreeMap<String, f64> = LOCAL_KEYS
            .iter()
            .filter_map(|key| {
                let v = median(
                    rows.iter()
                        .map(|r| r.get(*key).copied().unwrap_or(0.0))
                        .collect(),
                );
                (v.abs() >= MIN_VALUE).then(|| ((*key).to_owned(), round_to(v, 3)))
            })
            .collect();
        if !values.is_empty() {
            out.insert(kind.clone(), values);
        }
    }
    out
}
