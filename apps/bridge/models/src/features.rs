//! The feature vector of a photo's preview (`calotype_inference_pipeline.features` /
//! `features_v2`):
//!
//! - `histogram-v1` (128): R, G, B and brightness (max of R, G, B) histograms, 32 bins each, of
//!   the preview resized to 256 × 256 (Lanczos);
//! - `histstats-face-v2` (153): v1 + 20 tone / colour statistics (on a 400 px version,
//!   bilinear) + 5 values of the largest face (or of the whole picture when there is none).
//!
//! The resamplers are `image`'s, not Pillow's: values differ slightly from Python's
//! (`tools/parity/fixtures/features.json` holds the tolerance), so profiles are trained on the
//! features of the side that predicts with them.

use image::imageops::{resize, FilterType};
use image::RgbImage;

pub const HISTOGRAM_V1: &str = "histogram-v1";
pub const HISTSTATS_FACE_V2: &str = "histstats-face-v2";
pub const HIST_DIM: usize = 128;
pub const STATS_DIM: usize = 20;
pub const FACE_DIM: usize = 5;
const BINS: usize = 32;
const HIST_EDGE: u32 = 256;
const STATS_EDGE: f64 = 400.0;

/// A face as (x, y, width, height) in pixels of the picture it was found in.
pub type FaceBox = (i64, i64, i64, i64);

/// Finds the largest face in a picture (YuNet in production, nothing in tests).
pub trait FaceFinder {
    fn largest_face(&self, rgb: &RgbImage) -> Option<FaceBox>;
}

/// Finds no face.
pub struct NoFaces;

impl FaceFinder for NoFaces {
    fn largest_face(&self, _: &RgbImage) -> Option<FaceBox> {
        None
    }
}

#[derive(Debug)]
pub enum FeatureError {
    /// The preview cannot be decoded (never a silent zero vector in v2).
    Undecodable(String),
}

impl std::fmt::Display for FeatureError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FeatureError::Undecodable(e) => write!(f, "preview cannot be decoded: {e}"),
        }
    }
}

impl std::error::Error for FeatureError {}

pub fn decode(bytes: &[u8]) -> Result<RgbImage, FeatureError> {
    image::load_from_memory(bytes)
        .map(|img| img.to_rgb8())
        .map_err(|e| FeatureError::Undecodable(e.to_string()))
}

/// A channel value in [0, 1] the way numpy sees `uint8 / 255` in float32.
fn unit(v: u8) -> f32 {
    f32::from(v) / 255.0
}

/// numpy's `np.histogram(values, 32, range=(0, 1))`, normalised to sum 1.
fn histogram(values: impl Iterator<Item = f32>) -> Vec<f64> {
    let mut counts = [0usize; BINS];
    let mut total = 0usize;
    for v in values {
        let v = f64::from(v);
        if !(0.0..=1.0).contains(&v) {
            continue;
        }
        counts[((v * BINS as f64) as usize).min(BINS - 1)] += 1;
        total += 1;
    }
    let total = total.max(1) as f64;
    counts.iter().map(|c| *c as f64 / total).collect()
}

/// `histogram-v1` of a decoded picture.
pub fn histogram_features(rgb: &RgbImage) -> Vec<f64> {
    let img = resize(rgb, HIST_EDGE, HIST_EDGE, FilterType::Lanczos3);
    let mut out = Vec::with_capacity(HIST_DIM);
    for ch in 0..3 {
        out.extend(histogram(img.pixels().map(|p| unit(p.0[ch]))));
    }
    out.extend(histogram(
        img.pixels()
            .map(|p| unit(p.0[0]).max(unit(p.0[1])).max(unit(p.0[2]))),
    ));
    out
}

/// `histogram-v1` of preview bytes; a zero vector when they cannot be decoded (v1's contract).
pub fn histogram_v1(bytes: &[u8]) -> Vec<f64> {
    decode(bytes).map_or_else(|_| vec![0.0; HIST_DIM], |rgb| histogram_features(&rgb))
}

fn luma(p: &image::Rgb<u8>) -> f32 {
    0.299 * unit(p.0[0]) + 0.587 * unit(p.0[1]) + 0.114 * unit(p.0[2])
}

/// numpy's default (linear) percentile of unsorted values.
fn percentile(sorted: &[f64], q: f64) -> f64 {
    let pos = q / 100.0 * (sorted.len() - 1) as f64;
    let lo = pos.floor() as usize;
    let hi = (lo + 1).min(sorted.len() - 1);
    sorted[lo] + (sorted[hi] - sorted[lo]) * (pos - lo as f64)
}

fn sorted(mut v: Vec<f64>) -> Vec<f64> {
    v.sort_by(f64::total_cmp);
    v
}

fn mean(v: &[f64]) -> f64 {
    v.iter().sum::<f64>() / v.len().max(1) as f64
}

/// 20 tone and colour statistics: luma percentiles, mean and spread, mean colour and its casts,
/// saturation, clipped highlights and shadows.
pub fn tone_color_stats(rgb: &RgbImage) -> Vec<f64> {
    let l: Vec<f64> = rgb.pixels().map(|p| f64::from(luma(p))).collect();
    let sat: Vec<f64> = rgb
        .pixels()
        .map(|p| {
            let (r, g, b) = (unit(p.0[0]), unit(p.0[1]), unit(p.0[2]));
            let (mx, mn) = (r.max(g).max(b), r.min(g).min(b));
            f64::from(if mx > 0.0 {
                (mx - mn) / mx.max(1e-6)
            } else {
                0.0
            })
        })
        .collect();
    let ls = sorted(l.clone());
    let m = mean(&l);
    let std = (l.iter().map(|v| (v - m) * (v - m)).sum::<f64>() / l.len().max(1) as f64).sqrt();
    let channel = |c: usize| {
        mean(
            &rgb.pixels()
                .map(|p| f64::from(unit(p.0[c])))
                .collect::<Vec<_>>(),
        )
    };
    let (r, g, b) = (channel(0), channel(1), channel(2));
    let n = l.len().max(1) as f64;
    let mut out: Vec<f64> = [1.0, 5.0, 10.0, 25.0, 50.0, 75.0, 90.0, 95.0, 99.0]
        .iter()
        .map(|q| percentile(&ls, *q))
        .collect();
    out.extend([
        m,
        std,
        r,
        g,
        b,
        b - r,
        g - (r + b) / 2.0,
        mean(&sat),
        percentile(&sorted(sat), 90.0),
        l.iter().filter(|v| **v > 0.98).count() as f64 / n,
        l.iter().filter(|v| **v < 0.02).count() as f64 / n,
    ]);
    out
}

/// [has_face, median luma, mean luma, blue − red, green − magenta] of the face; the whole picture
/// stands in when there is none (flag 0), so the vector never has gaps.
pub fn face_stats(rgb: &RgbImage, face: Option<FaceBox>) -> Vec<f64> {
    let (w, h) = (i64::from(rgb.width()), i64::from(rgb.height()));
    if let Some((x, y, bw, bh)) = face {
        let (x0, y0) = (x.max(0), y.max(0));
        let (x1, y1) = ((x + bw).min(w), (y + bh).min(h));
        if x1 > x0 && y1 > y0 {
            let mut l = Vec::new();
            let (mut r, mut g, mut b) = (0.0, 0.0, 0.0);
            for yy in y0..y1 {
                for xx in x0..x1 {
                    let p = rgb.get_pixel(xx as u32, yy as u32);
                    l.push(f64::from(luma(p)));
                    r += f64::from(unit(p.0[0]));
                    g += f64::from(unit(p.0[1]));
                    b += f64::from(unit(p.0[2]));
                }
            }
            let n = l.len() as f64;
            let (r, g, b) = (r / n, g / n, b / n);
            let ls = sorted(l.clone());
            return vec![
                1.0,
                percentile(&ls, 50.0),
                mean(&l),
                b - r,
                g - (r + b) / 2.0,
            ];
        }
    }
    let l: Vec<f64> = rgb.pixels().map(|p| f64::from(luma(p))).collect();
    let ls = sorted(l.clone());
    vec![0.0, percentile(&ls, 50.0), mean(&l), 0.0, 0.0]
}

/// `histstats-face-v2` (153 floats) of preview bytes.
pub fn histstats_face_v2(bytes: &[u8], faces: &dyn FaceFinder) -> Result<Vec<f64>, FeatureError> {
    let rgb = decode(bytes)?;
    let face = faces.largest_face(&rgb);
    let (w, h) = (f64::from(rgb.width()), f64::from(rgb.height()));
    let scale = (STATS_EDGE / w.max(h)).min(1.0);
    let (small, face) = if scale < 1.0 {
        let small = resize(
            &rgb,
            (w * scale).round_ties_even() as u32,
            (h * scale).round_ties_even() as u32,
            FilterType::Triangle,
        );
        let s = |v: i64| (v as f64 * scale).round_ties_even() as i64;
        (small, face.map(|(x, y, bw, bh)| (s(x), s(y), s(bw), s(bh))))
    } else {
        (rgb.clone(), face)
    };
    let mut out = histogram_features(&rgb);
    out.extend(tone_color_stats(&small));
    out.extend(face_stats(&small, face));
    Ok(out)
}
