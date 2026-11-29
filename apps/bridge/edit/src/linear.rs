//! The linear algebra the edit pipeline needs: scikit-learn's `StandardScaler` and `Ridge`
//! (with intercept), and a Cholesky solve. Small dense systems only (photos × features).

/// Rows of features.
pub type Matrix = Vec<Vec<f64>>;

/// Standardise features like scikit-learn's `StandardScaler`: population standard deviation; a
/// constant feature (`_is_constant_feature`) or a tiny scale keeps scale 1.
#[derive(Debug, Clone, PartialEq)]
pub struct Scaler {
    pub mean: Vec<f64>,
    pub scale: Vec<f64>,
}

impl Scaler {
    pub fn fit(x: &[Vec<f64>]) -> Self {
        let n = x.len() as f64;
        let d = x.first().map_or(0, Vec::len);
        let mean: Vec<f64> = (0..d)
            .map(|j| x.iter().map(|r| r[j]).sum::<f64>() / n)
            .collect();
        let scale = (0..d)
            .map(|j| {
                let t: Vec<f64> = x.iter().map(|r| r[j] - mean[j]).collect();
                let correction: f64 = t.iter().sum();
                let var = (t.iter().map(|v| v * v).sum::<f64>() - correction * correction / n) / n;
                let eps = f64::EPSILON;
                let constant = var <= n * eps * var + (n * mean[j] * eps).powi(2);
                let s = var.sqrt();
                if constant || s < 10.0 * eps {
                    1.0
                } else {
                    s
                }
            })
            .collect();
        Self { mean, scale }
    }

    pub fn transform_row(&self, row: &[f64]) -> Vec<f64> {
        row.iter()
            .zip(self.mean.iter().zip(&self.scale))
            .map(|(v, (m, s))| (v - m) / s)
            .collect()
    }

    pub fn transform(&self, x: &[Vec<f64>]) -> Matrix {
        x.iter().map(|r| self.transform_row(r)).collect()
    }
}

/// Solve the symmetric positive-definite system `a · x = b` (Cholesky) for every right-hand side;
/// `a` row-major n × n.
pub fn cholesky_solve(mut a: Vec<f64>, n: usize, b: &[Vec<f64>]) -> Matrix {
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

/// Ridge with intercept (scikit-learn's `Ridge(alpha)`) on `x` (n × d) for each target column in
/// `y_cols`; returns per column the weights and the intercept.
pub fn ridge(x: &[Vec<f64>], y_cols: &[Vec<f64>], alpha: f64) -> (Matrix, Vec<f64>) {
    let (n, d) = (x.len(), x[0].len());
    let x_mean: Vec<f64> = (0..d)
        .map(|j| x.iter().map(|r| r[j]).sum::<f64>() / n as f64)
        .collect();
    let xc: Matrix = x
        .iter()
        .map(|r| r.iter().zip(&x_mean).map(|(v, m)| v - m).collect())
        .collect();
    let y_mean: Vec<f64> = y_cols
        .iter()
        .map(|c| c.iter().sum::<f64>() / n as f64)
        .collect();
    let yc: Matrix = y_cols
        .iter()
        .zip(&y_mean)
        .map(|(c, m)| c.iter().map(|v| v - m).collect())
        .collect();
    let coef: Matrix = if n < d {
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
        let rhs: Matrix = yc
            .iter()
            .map(|col| {
                (0..d)
                    .map(|j| (0..n).map(|r| xc[r][j] * col[r]).sum())
                    .collect()
            })
            .collect();
        cholesky_solve(g, d, &rhs)
    };
    let intercept = coef
        .iter()
        .zip(&y_mean)
        .map(|(w, ym)| ym - w.iter().zip(&x_mean).map(|(w, m)| w * m).sum::<f64>())
        .collect();
    (coef, intercept)
}

pub fn dot(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}
