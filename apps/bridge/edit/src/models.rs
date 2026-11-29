//! A profile's model (`calotype_inference_pipeline.model`): training on feature vectors and
//! slider targets, prediction with the recipe and the white-balance rule.
//!
//! Small sets (< 30 photos) train a Ridge regression per slider on standardised features, like
//! scikit-learn's `MultiOutputRegressor(Ridge(alpha=1))` after `StandardScaler`. Gradient
//! boosting for larger sets follows in its own step (a different implementation, checked by
//! quality, ADR 009). The model is plain data (serde) — the Exchange file can carry it.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::sliders::Sliders;

/// The ten predicted sliders, in this order.
pub const LR_PARAMS: [&str; 10] = [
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
pub const MIN_SAMPLES: usize = 3;
/// Below this, boosting overfits; Ridge on the same features is safer.
pub const BOOSTING_MIN_SAMPLES: usize = 30;
/// A slider this share of the training photos carry with the identical value is the
/// photographer's recipe: stored as a constant, it wins over the model.
pub const RECIPE_SHARE: f64 = 0.6;
/// White balance is never a recipe constant.
pub const NEVER_CONSTANT: [&str; 2] = ["temp", "tint"];
/// From this share of training photos on the camera's white balance, the profile keeps it…
pub const AS_SHOT_SHARE: f64 = 0.3;
/// …except in a Scene the profile saw corrected, and then only this far (mired) from the camera.
pub const AS_SHOT_MIRED: f64 = 15.0;
pub const SCENE_SECONDS: f64 = 600.0;
const RIDGE_ALPHA: f64 = 1.0;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Regressor {
    /// Standardise, then one linear model per slider.
    Ridge {
        mean: Vec<f64>,
        scale: Vec<f64>,
        /// Per slider of [`LR_PARAMS`]: weights on the standardised features.
        coef: Vec<Vec<f64>>,
        intercept: Vec<f64>,
        /// Sliders no training photo decided: never predicted.
        untrained: Vec<String>,
    },
    /// Histogram gradient boosting per slider decided by ≥ 30 photos; a slider decided by
    /// fewer (but ≥ 3) keeps their median.
    Boosting {
        models: BTreeMap<String, crate::gbdt::Booster>,
        fallbacks: BTreeMap<String, f64>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Model {
    pub regressor: Regressor,
    pub feature_version: String,
    pub n_features: usize,
    pub n_samples: usize,
    /// The recipe: sliders kept as they are.
    pub constants: BTreeMap<String, f64>,
    /// Share of training photos that kept the camera's white balance.
    pub as_shot_share: f64,
    /// Median camera Kelvin of those photos.
    pub as_shot_temp: Option<f64>,
    /// Capture times (seconds) of training photos with the photographer's own white balance.
    pub own_wb_times: Vec<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TrainError {
    TooFewPhotos(usize),
    MismatchedInput(String),
}

#[derive(Debug, Clone, PartialEq)]
pub enum PredictError {
    WrongVectorSize { got: usize, expected: usize },
}

/// One training photo: its feature vector, the sliders it decided, whether it kept the camera's
/// white balance, and its capture time in seconds.
pub struct TrainingRow<'a> {
    pub vector: &'a [f64],
    pub target: &'a Sliders,
    pub as_shot: bool,
    pub capture_time: Option<f64>,
}

/// numpy's `np.round(x, 3)`: scale, round half to even, scale back.
fn np_round3(x: f64) -> f64 {
    (x * 1000.0).round_ties_even() / 1000.0
}

fn median(mut v: Vec<f64>) -> Option<f64> {
    if v.is_empty() {
        return None;
    }
    v.sort_by(f64::total_cmp);
    let n = v.len();
    Some(if n % 2 == 1 {
        v[n / 2]
    } else {
        (v[n / 2 - 1] + v[n / 2]) / 2.0
    })
}

/// Sliders at least `RECIPE_SHARE` of the rows carry with the identical value (rounded to 3
/// decimals); a slider at most half of the rows decided is no constant.
pub fn recipe_constants(targets: &[&Sliders]) -> BTreeMap<String, f64> {
    let mut out = BTreeMap::new();
    for p in LR_PARAMS {
        if NEVER_CONSTANT.contains(&p) {
            continue;
        }
        let present: Vec<f64> = targets.iter().filter_map(|t| t.get(p).copied()).collect();
        if present.is_empty() || present.len() * 2 < targets.len() {
            continue;
        }
        // np.unique sorts; argmax takes the first (smallest) value on a tie.
        let mut counts: BTreeMap<i64, (f64, usize)> = BTreeMap::new();
        for v in &present {
            let r = np_round3(*v);
            counts
                .entry((r * 1000.0).round() as i64)
                .or_insert((r, 0))
                .1 += 1;
        }
        let (value, n) = counts.values().fold(
            (0.0, 0),
            |best, &(v, n)| if n > best.1 { (v, n) } else { best },
        );
        if n as f64 / present.len() as f64 >= RECIPE_SHARE {
            out.insert(p.to_owned(), value);
        }
    }
    out
}

fn f32ish(x: f64) -> f64 {
    x as f32 as f64
}

/// Solve the symmetric positive-definite system `a · x = b` (Cholesky), `a` row-major n × n.
fn cholesky_solve(mut a: Vec<f64>, n: usize, b: &[Vec<f64>]) -> Vec<Vec<f64>> {
    for j in 0..n {
        let mut d = a[j * n + j];
        for k in 0..j {
            d -= a[j * n + k] * a[j * n + k];
        }
        let d = d.max(1e-300).sqrt();
        a[j * n + j] = d;
        for i in j + 1..n {
            let mut s = a[i * n + j];
            for k in 0..j {
                s -= a[i * n + k] * a[j * n + k];
            }
            a[i * n + j] = s / d;
        }
    }
    b.iter()
        .map(|rhs| {
            let mut y = rhs.clone();
            for i in 0..n {
                for k in 0..i {
                    y[i] -= a[i * n + k] * y[k];
                }
                y[i] /= a[i * n + i];
            }
            for i in (0..n).rev() {
                for k in i + 1..n {
                    y[i] -= a[k * n + i] * y[k];
                }
                y[i] /= a[i * n + i];
            }
            y
        })
        .collect()
}

/// Ridge with intercept on already standardised features `x` (n × d) for every column of `y`.
fn ridge(x: &[Vec<f64>], y: &[Vec<f64>], alpha: f64) -> (Vec<Vec<f64>>, Vec<f64>) {
    let (n, d) = (x.len(), x[0].len());
    let x_mean: Vec<f64> = (0..d)
        .map(|j| x.iter().map(|r| r[j]).sum::<f64>() / n as f64)
        .collect();
    let xc: Vec<Vec<f64>> = x
        .iter()
        .map(|r| r.iter().zip(&x_mean).map(|(v, m)| v - m).collect())
        .collect();
    let outputs = y[0].len();
    let y_mean: Vec<f64> = (0..outputs)
        .map(|k| y.iter().map(|r| r[k]).sum::<f64>() / n as f64)
        .collect();
    let yc: Vec<Vec<f64>> = (0..outputs)
        .map(|k| y.iter().map(|r| r[k] - y_mean[k]).collect())
        .collect();
    let coef: Vec<Vec<f64>> = if n < d {
        // Dual form: w = Xᵀ (X Xᵀ + αI)⁻¹ y — the same solution, an n × n system.
        let mut k = vec![0.0; n * n];
        for i in 0..n {
            for j in 0..n {
                k[i * n + j] = xc[i].iter().zip(&xc[j]).map(|(a, b)| a * b).sum::<f64>()
                    + if i == j { alpha } else { 0.0 };
            }
        }
        cholesky_solve(k, n, &yc)
            .into_iter()
            .map(|dual| {
                (0..d)
                    .map(|j| (0..n).map(|i| xc[i][j] * dual[i]).sum())
                    .collect()
            })
            .collect()
    } else {
        let mut g = vec![0.0; d * d];
        for i in 0..d {
            for j in 0..d {
                g[i * d + j] = (0..n).map(|r| xc[r][i] * xc[r][j]).sum::<f64>()
                    + if i == j { alpha } else { 0.0 };
            }
        }
        let rhs: Vec<Vec<f64>> = yc
            .iter()
            .map(|col| {
                (0..d)
                    .map(|j| (0..n).map(|r| xc[r][j] * col[r]).sum())
                    .collect()
            })
            .collect();
        cholesky_solve(g, d, &rhs)
    };
    let intercept = (0..outputs)
        .map(|k| y_mean[k] - coef[k].iter().zip(&x_mean).map(|(w, m)| w * m).sum::<f64>())
        .collect();
    (coef, intercept)
}

/// Train a profile's model on its training photos.
pub fn train(rows: &[TrainingRow], feature_version: &str) -> Result<Model, TrainError> {
    if rows.len() < MIN_SAMPLES {
        return Err(TrainError::TooFewPhotos(rows.len()));
    }
    let d = rows[0].vector.len();
    if rows.iter().any(|r| r.vector.len() != d) {
        return Err(TrainError::MismatchedInput(
            "feature vectors of different sizes".into(),
        ));
    }
    let n = rows.len();
    // scikit-learn sees float32 features and targets.
    let x: Vec<Vec<f64>> = rows
        .iter()
        .map(|r| r.vector.iter().map(|v| f32ish(*v)).collect())
        .collect();
    let targets: Vec<Vec<Option<f64>>> = rows
        .iter()
        .map(|r| {
            LR_PARAMS
                .iter()
                .map(|p| r.target.get(*p).map(|v| f32ish(*v)))
                .collect()
        })
        .collect();
    let regressor = if n >= BOOSTING_MIN_SAMPLES {
        boosting(&x, &targets)
    } else {
        ridge_regressor(&x, &targets)
    };

    let target_refs: Vec<&Sliders> = rows.iter().map(|r| r.target).collect();
    let camera_temps: Vec<f64> = rows
        .iter()
        .filter(|r| r.as_shot)
        .filter_map(|r| r.target.get("temp").copied())
        .collect();
    let mut own_wb_times: Vec<f64> = rows
        .iter()
        .filter(|r| !r.as_shot && r.target.contains_key("temp"))
        .filter_map(|r| r.capture_time)
        .collect();
    own_wb_times.sort_by(f64::total_cmp);
    Ok(Model {
        regressor,
        feature_version: feature_version.to_owned(),
        n_features: d,
        n_samples: n,
        constants: recipe_constants(&target_refs),
        as_shot_share: rows.iter().filter(|r| r.as_shot).count() as f64 / n as f64,
        as_shot_temp: median(camera_temps),
        own_wb_times,
    })
}

/// One booster per slider decided by ≥ 30 photos, the median for sliders decided by 3–29.
fn boosting(x: &[Vec<f64>], targets: &[Vec<Option<f64>>]) -> Regressor {
    let mut models = BTreeMap::new();
    let mut fallbacks = BTreeMap::new();
    for (j, p) in LR_PARAMS.iter().enumerate() {
        let decided: Vec<usize> = (0..x.len()).filter(|i| targets[*i][j].is_some()).collect();
        let n = decided.len();
        if n >= BOOSTING_MIN_SAMPLES {
            let xs: Vec<Vec<f64>> = decided.iter().map(|i| x[*i].clone()).collect();
            let ys: Vec<f64> = decided.iter().map(|i| targets[*i][j].unwrap()).collect();
            let params = crate::gbdt::BoostParams {
                max_iter: 400,
                learning_rate: 0.05,
                l2_regularization: 1.0,
                min_samples_leaf: (n / 20).clamp(5, 20),
            };
            models.insert((*p).to_owned(), crate::gbdt::fit(&xs, &ys, &params));
        } else if n >= MIN_SAMPLES {
            let values = decided.iter().map(|i| targets[*i][j].unwrap()).collect();
            fallbacks.insert((*p).to_owned(), median(values).unwrap_or(0.0));
        }
    }
    Regressor::Boosting { models, fallbacks }
}

/// Ridge on standardised features; an undecided value becomes the slider's median.
fn ridge_regressor(x: &[Vec<f64>], targets: &[Vec<Option<f64>>]) -> Regressor {
    let (n, d) = (x.len(), x[0].len());
    let medians: Vec<Option<f64>> = (0..LR_PARAMS.len())
        .map(|j| median(targets.iter().filter_map(|t| t[j]).collect()))
        .collect();
    let y: Vec<Vec<f64>> = targets
        .iter()
        .map(|t| {
            (0..LR_PARAMS.len())
                .map(|j| t[j].or(medians[j]).unwrap_or(0.0))
                .collect()
        })
        .collect();
    let mean: Vec<f64> = (0..d)
        .map(|j| x.iter().map(|r| r[j]).sum::<f64>() / n as f64)
        .collect();
    let scale: Vec<f64> = (0..d)
        .map(|j| {
            let var = x.iter().map(|r| (r[j] - mean[j]).powi(2)).sum::<f64>() / n as f64;
            let s = var.sqrt();
            // scikit-learn: a (near) constant feature keeps scale 1.
            if s < 10.0 * f64::EPSILON * mean[j].abs().max(1.0) {
                1.0
            } else {
                s
            }
        })
        .collect();
    let xs: Vec<Vec<f64>> = x
        .iter()
        .map(|r| (0..d).map(|j| (r[j] - mean[j]) / scale[j]).collect())
        .collect();
    let (coef, intercept) = ridge(&xs, &y, RIDGE_ALPHA);
    let untrained = LR_PARAMS
        .iter()
        .enumerate()
        .filter(|(j, _)| medians[*j].is_none())
        .map(|(_, p)| (*p).to_owned())
        .collect();
    Regressor::Ridge {
        mean,
        scale,
        coef,
        intercept,
        untrained,
    }
}

fn mired(kelvin: f64) -> f64 {
    1e6 / kelvin.max(1.0)
}

impl Model {
    /// A training photo with the photographer's own white balance was taken within
    /// `SCENE_SECONDS` of this one: the profile saw this light corrected.
    fn in_corrected_scene(&self, capture_time: Option<f64>) -> bool {
        let Some(t) = capture_time else { return false };
        let times = &self.own_wb_times;
        let i = times.partition_point(|x| *x < t);
        [i.checked_sub(1), Some(i)]
            .into_iter()
            .flatten()
            .filter_map(|j| times.get(j))
            .any(|x| (x - t).abs() <= SCENE_SECONDS)
    }

    fn keeps_cameras_white_balance(
        &self,
        out: &Sliders,
        as_shot_temp: Option<f64>,
        capture_time: Option<f64>,
    ) -> bool {
        let Some(temp) = out.get("temp") else {
            return false;
        };
        if self.as_shot_share < AS_SHOT_SHARE {
            return false;
        }
        if !self.in_corrected_scene(capture_time) {
            return true; // light the profile never saw corrected: the camera's
        }
        as_shot_temp
            .or(self.as_shot_temp)
            .is_some_and(|camera| (mired(*temp) - mired(camera)).abs() <= AS_SHOT_MIRED)
    }

    /// The sliders for one photo: model, then the recipe, then the white-balance rule (no
    /// temperature and tint when the photo keeps the camera's). `as_shot_temp`: this photo's
    /// camera Kelvin if known; `capture_time`: seconds.
    pub fn predict(
        &self,
        vector: &[f64],
        as_shot_temp: Option<f64>,
        capture_time: Option<f64>,
    ) -> Result<Sliders, PredictError> {
        if vector.len() != self.n_features {
            return Err(PredictError::WrongVectorSize {
                got: vector.len(),
                expected: self.n_features,
            });
        }
        let mut out = Sliders::new();
        match &self.regressor {
            Regressor::Ridge {
                mean,
                scale,
                coef,
                intercept,
                untrained,
            } => {
                let xs: Vec<f64> = vector
                    .iter()
                    .zip(mean.iter().zip(scale))
                    .map(|(v, (m, s))| (f32ish(*v) - m) / s)
                    .collect();
                for (j, p) in LR_PARAMS.iter().enumerate() {
                    if untrained.iter().any(|u| u == p) {
                        continue;
                    }
                    let v = intercept[j] + coef[j].iter().zip(&xs).map(|(w, x)| w * x).sum::<f64>();
                    out.insert((*p).to_owned(), v);
                }
            }
            Regressor::Boosting { models, fallbacks } => {
                let x: Vec<f64> = vector.iter().map(|v| f32ish(*v)).collect();
                for (p, booster) in models {
                    out.insert(p.clone(), booster.predict(&x));
                }
                out.extend(fallbacks.iter().map(|(k, v)| (k.clone(), *v)));
            }
        }
        for (k, v) in &self.constants {
            out.insert(k.clone(), *v);
        }
        if self.keeps_cameras_white_balance(&out, as_shot_temp, capture_time) {
            for p in NEVER_CONSTANT {
                out.remove(p);
            }
        }
        Ok(out)
    }
}
