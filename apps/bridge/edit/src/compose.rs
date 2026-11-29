//! Look composition (`calotype_edit_serializer.compose`): the one place that decides what goes
//! into a photo's develop settings. Later wins where they overlap:
//!
//! 1. the predicted sliders, as Lightroom settings;
//! 2. the preset: the profile's base preset adds only its look; a Look chosen for the job is
//!    used as by hand, its tone sliders too;
//! 3. the shoot's shared look;
//! 4. straighten crop keys — unless the photo has a crop of its own (`kept_crop`).

use serde_json::Value;

use crate::sliders::{to_lightroom, FormatType, Sliders};
use crate::style::{apply_preset, apply_style};
use crate::Settings;

/// The keys of a crop / straighten in Lightroom's develop settings.
pub const CROP_KEYS: [&str; 6] = [
    "CropAngle",
    "CropLeft",
    "CropTop",
    "CropRight",
    "CropBottom",
    "HasCrop",
];

fn number(v: Option<&Value>, default: f64) -> f64 {
    match v {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(default),
        Some(Value::String(s)) => s.trim().parse().unwrap_or(default),
        _ => default,
    }
}

/// The photo is already cropped or straightened (an angle, or a crop smaller than the frame).
pub fn has_own_crop(settings: Option<&Settings>) -> bool {
    let empty = Settings::new();
    let s = settings.unwrap_or(&empty);
    let full = number(s.get("CropLeft"), 0.0) == 0.0
        && number(s.get("CropTop"), 0.0) == 0.0
        && number(s.get("CropRight"), 1.0) == 1.0
        && number(s.get("CropBottom"), 1.0) == 1.0;
    number(s.get("CropAngle"), 0.0) != 0.0 || !full
}

/// A photo's develop settings, and whether its own crop was kept instead of ours.
#[derive(Debug, Clone, PartialEq)]
pub struct Composition {
    pub settings: Settings,
    pub kept_crop: bool,
}

/// What goes on top of a prediction (all optional).
#[derive(Debug, Clone, Default)]
pub struct ComposeOptions<'a> {
    /// The profile's base preset or, with `chosen_look`, the Look chosen for the job.
    pub preset: Option<&'a Settings>,
    pub chosen_look: bool,
    /// The look the shoot's edited photos share.
    pub shoot_look: Option<&'a Settings>,
    /// Straighten crop keys (None / empty: no straighten).
    pub crop: Option<&'a Settings>,
    /// The photo's current develop settings (does it keep its own crop?).
    pub own_settings: Option<&'a Settings>,
}

pub fn compose(predicted: &Sliders, format: FormatType, options: &ComposeOptions) -> Composition {
    let lr = to_lightroom(predicted, format);
    let mut settings = if options.chosen_look {
        apply_preset(&lr, options.preset)
    } else {
        apply_style(&lr, options.preset)
    };
    if let Some(look) = options.shoot_look {
        settings.extend(look.clone());
    }
    let Some(crop) = options.crop.filter(|c| !c.is_empty()) else {
        return Composition {
            settings,
            kept_crop: false,
        };
    };
    if has_own_crop(options.own_settings) {
        return Composition {
            settings,
            kept_crop: true,
        };
    }
    settings.extend(crop.clone());
    Composition {
        settings,
        kept_crop: false,
    }
}
