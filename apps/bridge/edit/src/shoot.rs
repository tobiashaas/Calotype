//! Shoot calibration (`calotype_inference_pipeline.shoot`): learning a shoot's look from its
//! already edited photos (the references) and applying it to the others.
//!
//! Per slider: `same` when two thirds of the references share one value; with fewer than eight
//! references their `mean`; otherwise `blend` — half a ridge regression on the photo's features
//! (around the references' mean), half the three references closest in content — and with
//! capture times `blend+scene`: a photo close in time to an edited one takes its value (white
//! balance for ten minutes; exposure fading after a minute; other sliders two minutes).

use std::collections::BTreeMap;

use crate::linear::{dot, ridge, Matrix, Scaler};
use crate::sliders::Sliders;

/// The sliders calibration works on, in this order (the benchmarks' tolerance table).
pub const SLIDERS: [&str; 10] = [
    "exposure",
    "temp",
    "tint",
    "contrast",
    "highlights",
    "shadows",
    "whites",
    "blacks",
    "vibrance",
    "saturation",
];
const RIDGE_ALPHA: f64 = 50.0;
const MIN_FOR_CHOICE: usize = 8;
const SCENE_SECONDS: f64 = 120.0;
const LIGHT_SCENE_SECONDS: f64 = 600.0;
const LIGHT_SCENE_SLIDERS: [&str; 2] = ["temp", "tint"];
const EXPOSURE_FADE_SECONDS: f64 = 60.0;
const NEIGHBOURS: usize = 3;
const LIGHT_SLIDERS: [&str; 1] = ["temp"];
const LIGHT_COPIES: usize = 16;
const CAMERA_SLIDERS: [&str; 1] = ["exposure"];
const CAMERA_COPIES: usize = 8;
const MODEL_COPIES: usize = 8;
const SHARED_SHARE: f64 = 2.0 / 3.0;

/// How a slider was calibrated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Same,
    Mean,
    Blend,
    BlendScene,
}

impl Method {
    pub fn as_str(self) -> &'static str {
        match self {
            Method::Same => "same",
            Method::Mean => "mean",
            Method::Blend => "blend",
            Method::BlendScene => "blend+scene",
        }
    }
}

/// The same thing for the edited photos and for the others.
pub type Pair<'a, T> = (&'a [T], &'a [T]);

/// What calibration needs; optional parts come in pairs (references, others) or not at all.
pub struct Calibration<'a> {
    /// The photographer's values of the edited photos.
    pub references: &'a [Sliders],
    pub reference_features: &'a [Vec<f64>],
    /// The other photos' features.
    pub features: &'a [Vec<f64>],
    /// The profile's predictions for (edited, other) photos.
    pub model: Option<Pair<'a, Sliders>>,
    /// Capture times in seconds.
    pub times: Option<Pair<'a, f64>>,
    /// The camera's measured colour temperature in Kelvin.
    pub light: Option<Pair<'a, f64>>,
    /// The camera's exposure settings (rows of equal length).
    pub camera: Option<Pair<'a, Vec<f64>>>,
}

/// Predictions for the other photos and the method chosen per slider.
pub fn calibrate(c: &Calibration) -> (Vec<Sliders>, BTreeMap<String, Method>) {
    assert!(
        !c.references.is_empty(),
        "calibration needs at least one edited photo"
    );
    let n_new = c.features.len();
    let with_light = |x: &[Vec<f64>], k: &[f64]| -> Matrix {
        x.iter()
            .zip(k)
            .map(|(r, k)| {
                let mut row = r.clone();
                row.extend(std::iter::repeat_n(k / 1000.0, LIGHT_COPIES));
                row
            })
            .collect()
    };
    let with_camera = |x: &[Vec<f64>], cam: &[Vec<f64>]| -> Matrix {
        x.iter()
            .zip(cam)
            .map(|(r, cam)| {
                let mut row = r.clone();
                for _ in 0..CAMERA_COPIES {
                    row.extend_from_slice(cam);
                }
                row
            })
            .collect()
    };
    let mut out: Vec<Sliders> = match c.model {
        Some((_, model)) => model.to_vec(),
        None => vec![Sliders::new(); n_new],
    };
    let mut methods = BTreeMap::new();
    for p in SLIDERS {
        if !c.references.iter().all(|r| r.contains_key(p)) {
            continue;
        }
        let truth: Vec<f64> = c.references.iter().map(|r| r[p]).collect();
        // A profile may predict only some sliders: the others come from the references alone.
        let modelled = c.model.filter(|(m_ref, m_new)| {
            m_ref.iter().all(|m| m.contains_key(p)) && m_new.iter().all(|m| m.contains_key(p))
        });
        let mut f_ref: Matrix = c.reference_features.to_vec();
        let mut f_new: Matrix = c.features.to_vec();
        if n_new > 0 {
            if let Some((l_ref, l_new)) = c.light.filter(|_| LIGHT_SLIDERS.contains(&p)) {
                f_ref = with_light(&f_ref, l_ref);
                f_new = with_light(&f_new, l_new);
            }
            if let Some((c_ref, c_new)) = c.camera.filter(|_| CAMERA_SLIDERS.contains(&p)) {
                f_ref = with_camera(c.reference_features, c_ref);
                f_new = with_camera(c.features, c_new);
            }
            if let Some((m_ref, m_new)) = modelled {
                for (row, m) in f_ref.iter_mut().zip(m_ref) {
                    row.extend(std::iter::repeat_n(m[p], MODEL_COPIES));
                }
                for (row, m) in f_new.iter_mut().zip(m_new) {
                    row.extend(std::iter::repeat_n(m[p], MODEL_COPIES));
                }
            }
        }
        let (shared, share) = shared_value(&truth);
        if truth.len() >= 3 && share >= SHARED_SHARE {
            methods.insert(p.to_owned(), Method::Same);
            for row in &mut out {
                row.insert(p.to_owned(), shared);
            }
            continue;
        }
        let method = if truth.len() < MIN_FOR_CHOICE {
            Method::Mean
        } else if c.times.is_some() {
            Method::BlendScene
        } else {
            Method::Blend
        };
        methods.insert(p.to_owned(), method);
        if out.is_empty() {
            continue;
        }
        let values = predict(method, &truth, &f_ref, &f_new, c.times, p);
        for (row, v) in out.iter_mut().zip(values) {
            row.insert(p.to_owned(), v);
        }
    }
    (out, methods)
}

/// The most common value among the references (numpy rounding to 3 decimals; the smallest on a
/// tie) and the share of them that carry it.
fn shared_value(truth: &[f64]) -> (f64, f64) {
    let mut counts: BTreeMap<i64, (f64, usize)> = BTreeMap::new();
    for v in truth {
        let r = (v * 1000.0).round_ties_even() / 1000.0;
        counts
            .entry((r * 1000.0).round() as i64)
            .or_insert((r, 0))
            .1 += 1;
    }
    let (value, n) = counts.values().fold(
        (0.0, 0),
        |best, &(v, n)| if n > best.1 { (v, n) } else { best },
    );
    (value, n as f64 / truth.len() as f64)
}

fn mean(v: &[f64]) -> f64 {
    v.iter().sum::<f64>() / v.len() as f64
}

/// Ridge fitted on the residual to the mean, applied to the new rows.
fn ridge_predict(x_ref: &[Vec<f64>], truth: &[f64], x_new: &[Vec<f64>]) -> Vec<f64> {
    let scaler = Scaler::fit(x_ref);
    let m = mean(truth);
    let residual: Vec<f64> = truth.iter().map(|t| t - m).collect();
    let (coef, intercept) = ridge(&scaler.transform(x_ref), &[residual], RIDGE_ALPHA);
    x_new
        .iter()
        .map(|r| intercept[0] + dot(&coef[0], &scaler.transform_row(r)))
        .collect()
}

/// Per new photo the mean of its nearest references in feature space, weighted by closeness.
fn similar(x_ref: &[Vec<f64>], truth: &[f64], x_new: &[Vec<f64>]) -> Vec<f64> {
    let all: Matrix = x_ref.iter().chain(x_new).cloned().collect();
    let scaler = Scaler::fit(&all);
    let z_ref = scaler.transform(x_ref);
    let k = NEIGHBOURS.min(truth.len());
    x_new
        .iter()
        .map(|r| {
            let z = scaler.transform_row(r);
            let mut d: Vec<(f64, usize)> = z_ref
                .iter()
                .enumerate()
                .map(|(i, zr)| {
                    let sq = zr
                        .iter()
                        .zip(&z)
                        .map(|(a, b)| (a - b) * (a - b))
                        .sum::<f64>();
                    ((sq / z.len() as f64).sqrt(), i)
                })
                .collect();
            d.sort_by(|a, b| a.0.total_cmp(&b.0));
            let (mut num, mut den) = (0.0, 0.0);
            for &(dist, i) in d.iter().take(k) {
                let w = 1.0 / (dist + 1e-6);
                num += w * truth[i];
                den += w;
            }
            num / den
        })
        .collect()
}

fn scene(slider: &str) -> (f64, Option<f64>) {
    if slider == "exposure" {
        (LIGHT_SCENE_SECONDS, Some(EXPOSURE_FADE_SECONDS))
    } else if LIGHT_SCENE_SLIDERS.contains(&slider) {
        (LIGHT_SCENE_SECONDS, None)
    } else {
        (SCENE_SECONDS, None)
    }
}

fn predict(
    method: Method,
    truth: &[f64],
    x_ref: &[Vec<f64>],
    x_new: &[Vec<f64>],
    times: Option<(&[f64], &[f64])>,
    slider: &str,
) -> Vec<f64> {
    let m = mean(truth);
    if method == Method::Mean {
        return vec![m; x_new.len()];
    }
    let ridge = ridge_predict(x_ref, truth, x_new);
    let near = similar(x_ref, truth, x_new);
    let mut out: Vec<f64> = ridge
        .iter()
        .zip(&near)
        .map(|(r, s)| 0.5 * (m + r) + 0.5 * s)
        .collect();
    if let (Method::BlendScene, Some((t_ref, t_new))) = (method, times) {
        let (limit, fade) = scene(slider);
        for (o, t) in out.iter_mut().zip(t_new) {
            // The closest edited photo in time (the first one on a tie).
            let (nearest, gap) = t_ref
                .iter()
                .enumerate()
                .map(|(i, r)| (i, (t - r).abs()))
                .fold((0, f64::INFINITY), |b, x| if x.1 < b.1 { x } else { b });
            if gap <= limit {
                let w = fade.map_or(1.0, |f| (-gap / f).exp());
                *o = w * truth[nearest] + (1.0 - w) * *o;
            }
        }
    }
    out
}
