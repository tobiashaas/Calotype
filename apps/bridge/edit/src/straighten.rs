//! Straighten maths (`calotype_inference_pipeline.straighten`): the tilt from line segments, and
//! Lightroom's crop keys for a straighten angle. Finding the segments in a picture (OpenCV's line
//! segment detector) is not here — it needs pixels and moves with the feature extraction.

use serde_json::Value;

use crate::sliders::round_to;
use crate::Settings;

const MAX_TILT: f64 = 4.0;
const MIN_VERTICAL: f64 = 0.12;
const MIN_HORIZONTAL: f64 = 0.30;
const AGREE: f64 = 0.75;
pub const MIN_LINES: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tilt {
    /// Lightroom `CropAngle` that levels the photo (0 = no change).
    pub crop_angle: f64,
    /// Agreeing reference lines (0 when there is no clear reference).
    pub lines: usize,
    /// Weighted std of the agreeing votes in degrees.
    pub spread: f64,
}

const NONE: Tilt = Tilt {
    crop_angle: 0.0,
    lines: 0,
    spread: 0.0,
};

/// Weighted least squares dev = tilt + slope·u (slope only for verticals), like numpy's `lstsq`
/// (minimum norm: no vertical lines → slope 0). Returns tilt, slope and the residuals.
fn fit(dev: &[f64], u: &[f64], w: &[f64], is_v: &[bool]) -> (f64, f64, Vec<f64>) {
    let x2: Vec<f64> = u
        .iter()
        .zip(is_v)
        .map(|(u, v)| if *v { *u } else { 0.0 })
        .collect();
    let (mut s11, mut s12, mut s22, mut b1, mut b2) = (0.0, 0.0, 0.0, 0.0, 0.0);
    for i in 0..dev.len() {
        s11 += w[i];
        s12 += w[i] * x2[i];
        s22 += w[i] * x2[i] * x2[i];
        b1 += w[i] * dev[i];
        b2 += w[i] * x2[i] * dev[i];
    }
    let det = s11 * s22 - s12 * s12;
    let (tilt, slope) = if s22 == 0.0 || det.abs() <= 1e-12 * s11 * s22.max(1.0) {
        (b1 / s11, 0.0)
    } else {
        ((s22 * b1 - s12 * b2) / det, (s11 * b2 - s12 * b1) / det)
    };
    let res = dev
        .iter()
        .zip(&x2)
        .map(|(d, x)| d - (tilt + slope * x))
        .collect();
    (tilt, slope, res)
}

/// The tilt from line segments (x1, y1, x2, y2) of an upright photo of this size; verticals lean
/// with their distance from the centre (keystone), the tilt is the value at the centre.
pub fn tilt_from_segments(segments: &[[f64; 4]], width: f64, height: f64) -> Tilt {
    if segments.is_empty() {
        return NONE;
    }
    let diag = width.hypot(height);
    let mut dev = Vec::new();
    let mut u = Vec::new();
    let mut w = Vec::new();
    let mut is_v = Vec::new();
    for s in segments {
        let (dx, dy) = (s[2] - s[0], s[3] - s[1]);
        let length = dx.hypot(dy);
        let theta = (dy.atan2(dx).to_degrees() + 90.0).rem_euclid(180.0) - 90.0;
        let vertical = ((theta.abs() - 90.0).abs() <= MAX_TILT) && length >= MIN_VERTICAL * diag;
        let horizontal = theta.abs() <= MAX_TILT && length >= MIN_HORIZONTAL * diag;
        if !(vertical || horizontal) {
            continue;
        }
        dev.push(if horizontal {
            theta
        } else if theta > 0.0 {
            theta - 90.0
        } else {
            theta + 90.0
        });
        u.push((s[0] + s[2]) / 2.0 / width - 0.5);
        w.push(length);
        is_v.push(vertical && !horizontal);
    }
    if dev.len() < MIN_LINES {
        return Tilt {
            lines: dev.len(),
            ..NONE
        };
    }
    let pick = |keep: &[bool], v: &[f64]| -> Vec<f64> {
        v.iter()
            .zip(keep)
            .filter(|(_, k)| **k)
            .map(|(x, _)| *x)
            .collect()
    };
    let pick_b = |keep: &[bool]| -> Vec<bool> {
        is_v.iter()
            .zip(keep)
            .filter(|(_, k)| **k)
            .map(|(x, _)| *x)
            .collect()
    };
    let mut keep = vec![true; dev.len()];
    for _ in 0..3 {
        let n = keep.iter().filter(|k| **k).count();
        if n < MIN_LINES {
            return Tilt { lines: n, ..NONE };
        }
        let (_, _, res) = fit(
            &pick(&keep, &dev),
            &pick(&keep, &u),
            &pick(&keep, &w),
            &pick_b(&keep),
        );
        let mut new = vec![false; keep.len()];
        let mut r = res.iter();
        for (i, k) in keep.iter().enumerate() {
            if *k {
                new[i] = r.next().unwrap().abs() <= AGREE;
            }
        }
        if new == keep {
            break;
        }
        keep = new;
    }
    let n = keep.iter().filter(|k| **k).count();
    if n < MIN_LINES {
        return Tilt { lines: n, ..NONE };
    }
    let wk = pick(&keep, &w);
    let (tilt, _, res) = fit(&pick(&keep, &dev), &pick(&keep, &u), &wk, &pick_b(&keep));
    let uv: Vec<f64> = (0..keep.len())
        .filter(|i| keep[*i] && is_v[*i])
        .map(|i| u[i])
        .collect();
    let has_horizon = (0..keep.len()).any(|i| keep[i] && !is_v[i]);
    let both_sides = !uv.is_empty()
        && uv.iter().copied().fold(f64::INFINITY, f64::min) < -0.1
        && uv.iter().copied().fold(f64::NEG_INFINITY, f64::max) > 0.1;
    if !(has_horizon || both_sides) || tilt.abs() > MAX_TILT {
        return NONE;
    }
    let spread =
        (res.iter().zip(&wk).map(|(r, w)| r * r * w).sum::<f64>() / wk.iter().sum::<f64>()).sqrt();
    Tilt {
        crop_angle: round_to(tilt, 2),
        lines: n,
        spread: round_to(spread, 2),
    }
}

/// Lightroom crop keys for a straighten angle: the largest crop with the photo's aspect ratio
/// inside the rotated photo, corners normalised to the unrotated sensor image.
pub fn crop_settings(crop_angle: f64, sensor_width: f64, sensor_height: f64) -> Settings {
    let mut out = Settings::new();
    let mut put = |k: &str, v: Value| {
        out.insert(k.to_owned(), v);
    };
    if crop_angle == 0.0 {
        for (k, v) in [
            ("CropAngle", 0.0),
            ("CropLeft", 0.0),
            ("CropTop", 0.0),
            ("CropRight", 1.0),
            ("CropBottom", 1.0),
        ] {
            put(k, Value::from(v));
        }
        return out;
    }
    let (w, h) = (sensor_width, sensor_height);
    let t = crop_angle.to_radians();
    let (c, s) = (t.cos(), t.sin());
    let k = (w / (w * c + h * s.abs())).min(h / (w * s.abs() + h * c));
    let (half_w, half_h) = (k * w / 2.0, k * h / 2.0);
    let x = -half_w * c + half_h * s;
    let y = -half_w * s - half_h * c;
    put("CropAngle", Value::from(round_to(crop_angle, 2)));
    put("CropLeft", Value::from(round_to(0.5 + x / w, 6)));
    put("CropTop", Value::from(round_to(0.5 + y / h, 6)));
    put("CropRight", Value::from(round_to(0.5 - x / w, 6)));
    put("CropBottom", Value::from(round_to(0.5 - y / h, 6)));
    put("HasCrop", Value::Bool(true));
    out
}
