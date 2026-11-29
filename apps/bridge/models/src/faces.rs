//! The largest face in a preview (YuNet 2023mar, MIT) through ONNX Runtime — OpenCV's
//! `FaceDetectorYN` rebuilt (`calotype_inference_pipeline.faces`): the preview at 640 px on its
//! long edge (area resampling), BGR values padded to multiples of 32, score = √(cls · obj),
//! boxes per stride 8 / 16 / 32, top 50 above 0.75, non-maximum suppression at IoU 0.3.

use std::path::Path;
use std::sync::Mutex;

use image::imageops::{resize, thumbnail, FilterType};
use image::RgbImage;
use ort::session::Session;
use ort::value::Tensor;

use crate::features::{FaceBox, FaceFinder};

const DETECT_EDGE: f64 = 640.0;
const MIN_SCORE: f32 = 0.75;
const NMS_IOU: f32 = 0.3;
const TOP_K: usize = 50;
const STRIDES: [usize; 3] = [8, 16, 32];

pub struct YuNet {
    session: Mutex<Session>,
    _env: ort::environment::Environment,
}

#[derive(Debug)]
pub struct FaceError(pub String);

impl std::fmt::Display for FaceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "face detector: {}", self.0)
    }
}

impl std::error::Error for FaceError {}

fn err(e: impl std::fmt::Display) -> FaceError {
    FaceError(e.to_string())
}

/// A face (x, y, width, height, score); in detector pixels while decoding, in pixels of the
/// picture once returned.
#[derive(Debug, Clone, Copy)]
pub struct Candidate {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub score: f32,
}

/// OpenCV's integer rectangle of a candidate (`Rect2i(int(x), …)`, truncation toward zero).
fn rect(c: &Candidate) -> (i32, i32, i32, i32) {
    (c.x as i32, c.y as i32, c.w as i32, c.h as i32)
}

fn iou(a: (i32, i32, i32, i32), b: (i32, i32, i32, i32)) -> f32 {
    let (x0, y0) = (a.0.max(b.0), a.1.max(b.1));
    let (x1, y1) = ((a.0 + a.2).min(b.0 + b.2), (a.1 + a.3).min(b.1 + b.3));
    let inter = (x1 - x0).max(0) as f32 * (y1 - y0).max(0) as f32;
    let union = (a.2 * a.3) as f32 + (b.2 * b.3) as f32 - inter;
    if union <= 0.0 {
        0.0
    } else {
        inter / union
    }
}

/// `cv::dnn::NMSBoxes`: candidates above the score threshold, best first (top K), each kept
/// when it overlaps no kept one by more than the IoU threshold.
fn nms(mut candidates: Vec<Candidate>) -> Vec<Candidate> {
    candidates.retain(|c| c.score > MIN_SCORE);
    candidates.sort_by(|a, b| b.score.total_cmp(&a.score));
    candidates.truncate(TOP_K);
    let mut kept: Vec<Candidate> = Vec::new();
    for c in candidates {
        if kept.iter().all(|k| iou(rect(k), rect(&c)) <= NMS_IOU) {
            kept.push(c);
        }
    }
    kept
}

impl YuNet {
    pub fn load(model: &Path) -> Result<Self, FaceError> {
        // Telemetry off: nothing leaves the machine (ADR 008).
        let env = ort::init().with_telemetry(false).build().map_err(err)?;
        let session = Session::builder(&env)
            .map_err(err)?
            .commit_from_file(model)
            .map_err(err)?;
        Ok(Self {
            session: Mutex::new(session),
            _env: env,
        })
    }

    /// All faces (after non-maximum suppression) in pixels of `rgb`.
    pub fn faces(&self, rgb: &RgbImage) -> Result<Vec<Candidate>, FaceError> {
        let (w, h) = (f64::from(rgb.width()), f64::from(rgb.height()));
        let scale = DETECT_EDGE / w.max(h);
        let (sw, sh) = (
            ((w * scale).round_ties_even() as u32).max(1),
            ((h * scale).round_ties_even() as u32).max(1),
        );
        let small = if scale < 1.0 {
            thumbnail(rgb, sw, sh) // area averaging, like INTER_AREA
        } else {
            resize(rgb, sw, sh, FilterType::Triangle)
        };
        // The 2023mar model has a fixed 640 × 640 input (OpenCV reshapes the net to the picture,
        // padded to multiples of 32; ONNX Runtime cannot): the picture sits top left, the rest
        // stays black — the long edge is 640, so nothing is cut.
        let (pad_w, pad_h) = (DETECT_EDGE as usize, DETECT_EDGE as usize);
        // NCHW, BGR, raw 0–255, zero padding at the right and bottom.
        let mut data = vec![0f32; 3 * pad_h * pad_w];
        for (x, y, p) in small.enumerate_pixels() {
            let (x, y) = (x as usize, y as usize);
            for (c, ch) in [2usize, 1, 0].into_iter().enumerate() {
                data[c * pad_h * pad_w + y * pad_w + x] = f32::from(p.0[ch]);
            }
        }
        let input = Tensor::from_array(([1usize, 3, pad_h, pad_w], data)).map_err(err)?;
        let mut session = self.session.lock().map_err(err)?;
        let input_name = session.inputs()[0].name().to_owned();
        let outputs = session
            .run(ort::inputs![input_name.as_str() => input])
            .map_err(err)?;
        let mut candidates = Vec::new();
        for stride in STRIDES {
            let get = |kind: &str| -> Result<Vec<f32>, FaceError> {
                let (_, values) = outputs[format!("{kind}_{stride}").as_str()]
                    .try_extract_tensor::<f32>()
                    .map_err(err)?;
                Ok(values.to_vec())
            };
            let (cls, obj, bbox) = (get("cls")?, get("obj")?, get("bbox")?);
            let (cols, rows) = (pad_w / stride, pad_h / stride);
            for r in 0..rows {
                for c in 0..cols {
                    let i = r * cols + c;
                    let score = (cls[i].clamp(0.0, 1.0) * obj[i].clamp(0.0, 1.0)).sqrt();
                    let s = stride as f32;
                    let cx = (c as f32 + bbox[i * 4]) * s;
                    let cy = (r as f32 + bbox[i * 4 + 1]) * s;
                    let bw = bbox[i * 4 + 2].exp() * s;
                    let bh = bbox[i * 4 + 3].exp() * s;
                    candidates.push(Candidate {
                        x: cx - bw / 2.0,
                        y: cy - bh / 2.0,
                        w: bw,
                        h: bh,
                        score,
                    });
                }
            }
        }
        let inv = (1.0 / scale) as f32;
        Ok(nms(candidates)
            .into_iter()
            .map(|c| Candidate {
                x: c.x * inv,
                y: c.y * inv,
                w: c.w * inv,
                h: c.h * inv,
                score: c.score,
            })
            .collect())
    }
}

impl FaceFinder for YuNet {
    fn largest_face(&self, rgb: &RgbImage) -> Option<FaceBox> {
        let faces = match self.faces(rgb) {
            Ok(f) => f,
            Err(e) => {
                eprintln!("{e}");
                return None;
            }
        };
        let best = faces
            .into_iter()
            .fold(None::<Candidate>, |best, c| match best {
                Some(b) if b.w * b.h >= c.w * c.h => Some(b),
                _ => Some(c),
            })?;
        let r = |v: f32| f64::from(v).round_ties_even() as i64;
        Some((r(best.x), r(best.y), r(best.w), r(best.h)))
    }
}
