//! Internal slider names ↔ Lightroom Classic develop settings (`calotype_edit_serializer.sliders`).
//!
//! Internal names (`exposure`, `temp` …) are what the model trains on and predicts; Lightroom
//! names (`Exposure2012`, `Temperature` …) are what the catalog and the plugin carry. White
//! balance differs by file type: RAW uses absolute Kelvin, JPEG / TIFF relative sliders.

use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::Value;

use crate::Settings;

/// Internal slider values by name.
pub type Sliders = BTreeMap<String, f64>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, serde::Serialize)]
pub enum FormatType {
    #[serde(rename = "raw")]
    Raw,
    #[serde(rename = "jpeg_tiff")]
    JpegTiff,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SliderSpec {
    pub internal: &'static str,
    pub lr_key: &'static str,
    pub minimum: f64,
    pub maximum: f64,
    /// Lightroom's slider precision.
    pub decimals: u32,
    /// Value when Lightroom omits the key; `None` = no safe default (RAW temperature).
    pub default: Option<f64>,
}

const fn spec(
    internal: &'static str,
    lr_key: &'static str,
    minimum: f64,
    maximum: f64,
    decimals: u32,
    default: Option<f64>,
) -> SliderSpec {
    SliderSpec {
        internal,
        lr_key,
        minimum,
        maximum,
        decimals,
        default,
    }
}

const COMMON: [SliderSpec; 8] = [
    spec("exposure", "Exposure2012", -5.0, 5.0, 2, Some(0.0)),
    spec("contrast", "Contrast2012", -100.0, 100.0, 0, Some(0.0)),
    spec("highlights", "Highlights2012", -100.0, 100.0, 0, Some(0.0)),
    spec("shadows", "Shadows2012", -100.0, 100.0, 0, Some(0.0)),
    spec("whites", "Whites2012", -100.0, 100.0, 0, Some(0.0)),
    spec("blacks", "Blacks2012", -100.0, 100.0, 0, Some(0.0)),
    spec("vibrance", "Vibrance", -100.0, 100.0, 0, Some(0.0)),
    spec("saturation", "Saturation", -100.0, 100.0, 0, Some(0.0)),
];

// As-shot Kelvin differs per photo, so a missing RAW temperature has no safe default.
const RAW_WB: [SliderSpec; 2] = [
    spec("temp", "Temperature", 2000.0, 50000.0, 0, None),
    spec("tint", "Tint", -150.0, 150.0, 0, Some(0.0)),
];
const JPEG_WB: [SliderSpec; 2] = [
    spec(
        "temp",
        "IncrementalTemperature",
        -100.0,
        100.0,
        0,
        Some(0.0),
    ),
    spec("tint", "IncrementalTint", -100.0, 100.0, 0, Some(0.0)),
];

/// The ten sliders of a format: white balance first, then the common ones.
pub fn slider_specs(format: FormatType) -> impl Iterator<Item = &'static SliderSpec> {
    let wb: &'static [SliderSpec; 2] = match format {
        FormatType::Raw => &RAW_WB,
        FormatType::JpegTiff => &JPEG_WB,
    };
    wb.iter().chain(COMMON.iter())
}

/// A settings value as a number the way Python's `float()` reads it: numbers and numeric
/// strings; booleans, null and anything else are missing.
pub fn as_float(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

/// Python's `round(x, decimals)`: the correctly rounded decimal, ties to even.
pub fn round_to(x: f64, decimals: u32) -> f64 {
    if decimals == 0 {
        return x.round_ties_even();
    }
    // Rust's fixed-precision formatting rounds the exact binary value, ties to even — as
    // CPython's `round` does through its correctly rounded decimal conversion.
    format!("{:.*}", decimals as usize, x).parse().unwrap_or(x)
}

/// Lightroom develop settings → internal parameters (training targets). Omitted keys fall back
/// to the slider's neutral default; sliders without one (RAW temperature) are left out.
pub fn from_lightroom(settings: &Settings, format: FormatType) -> Sliders {
    slider_specs(format)
        .filter_map(|spec| {
            as_float(settings.get(spec.lr_key))
                .or(spec.default)
                .map(|v| (spec.internal.to_owned(), v))
        })
        .collect()
}

/// Internal parameters (predictions) → Lightroom develop settings, clamped to the slider's
/// range and rounded to its precision. Missing parameters are not invented.
pub fn to_lightroom(params: &Sliders, format: FormatType) -> Settings {
    slider_specs(format)
        .filter_map(|spec| {
            let value = *params.get(spec.internal)?;
            let clamped = value.clamp(spec.minimum, spec.maximum);
            Some((
                spec.lr_key.to_owned(),
                Value::from(round_to(clamped, spec.decimals)),
            ))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounds_like_python() {
        assert_eq!(round_to(0.125, 2), 0.12);
        assert_eq!(round_to(0.375, 2), 0.38);
        assert_eq!(round_to(2.675, 2), 2.67); // binary value is below the half
        assert_eq!(round_to(2.5, 0), 2.0);
        assert_eq!(round_to(3.5, 0), 4.0);
        assert_eq!(round_to(-0.5, 0), -0.0);
    }
}
