//! Consistent series (`calotype_inference_pipeline.series`): photos taken close in time *and*
//! alike are linked; per slider and connected series one small linear system keeps linked
//! photos close to each other and each photo close to its own prediction, edited photos fixed.
//!
//! ```text
//! minimise  Σ (x_i − p_i)²  +  strength · Σ w_ij (x_i − x_j)²,   x_fixed = given
//! ```

use crate::linear::cholesky_solve;
use crate::sliders::Sliders;

/// Exposure and white balance belong to the light of a scene.
pub const SLIDERS: [&str; 3] = ["exposure", "temp", "tint"];
const MAX_GAP_SECONDS: f64 = 20.0;
const TIME_SCALE_SECONDS: f64 = 6.0;
const FEATURE_SCALE: f64 = 0.6;
const MIN_WEIGHT: f64 = 0.05;
const RELATIVE_FLOOR: f64 = 0.1;
pub const STRENGTH: f64 = 4.0;

/// Pairs (i, j, weight), i < j, of photos that belong to one series.
pub fn links(features: &[Vec<f64>], times: &[f64]) -> Vec<(usize, usize, f64)> {
    let n = times.len();
    if n < 2 {
        return Vec::new();
    }
    let d = features[0].len();
    // Per feature: its spread, but never less than a share of its size.
    let scale: Vec<f64> = (0..d)
        .map(|j| {
            let col: Vec<f64> = features.iter().map(|r| r[j]).collect();
            let m = col.iter().sum::<f64>() / n as f64;
            let std = (col.iter().map(|v| (v - m) * (v - m)).sum::<f64>() / n as f64).sqrt();
            let size = col.iter().map(|v| v.abs()).sum::<f64>() / n as f64;
            std.max(RELATIVE_FLOOR * size)
        })
        .collect();
    let keep: Vec<usize> = (0..d).filter(|j| scale[*j] > 1e-9).collect();
    let z: Vec<Vec<f64>> = features
        .iter()
        .map(|r| {
            if keep.is_empty() {
                vec![0.0]
            } else {
                keep.iter().map(|j| r[*j] / scale[*j]).collect()
            }
        })
        .collect();
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|a, b| times[*a].total_cmp(&times[*b])); // stable
    let mut out = Vec::new();
    for a in 0..n {
        let i = order[a];
        for &j in &order[a + 1..] {
            let gap = times[j] - times[i];
            if gap > MAX_GAP_SECONDS {
                break;
            }
            let sq: f64 = z[i].iter().zip(&z[j]).map(|(x, y)| (x - y) * (x - y)).sum();
            let distance = (sq / z[i].len() as f64).sqrt();
            let weight =
                (-gap / TIME_SCALE_SECONDS).exp() * (-(distance / FEATURE_SCALE).powi(2)).exp();
            if weight >= MIN_WEIGHT {
                out.push((i.min(j), i.max(j), weight));
            }
        }
    }
    out
}

/// Connected series with more than one photo, members ascending, in order of their first member.
fn components(n: usize, pairs: &[(usize, usize, f64)]) -> Vec<Vec<usize>> {
    let mut parent: Vec<usize> = (0..n).collect();
    fn find(parent: &mut [usize], mut i: usize) -> usize {
        while parent[i] != i {
            parent[i] = parent[parent[i]];
            i = parent[i];
        }
        i
    }
    for &(i, j, _) in pairs {
        let (ri, rj) = (find(&mut parent, i), find(&mut parent, j));
        parent[ri] = rj;
    }
    let mut roots: Vec<usize> = Vec::new();
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for i in 0..n {
        let r = find(&mut parent, i);
        match roots.iter().position(|x| *x == r) {
            Some(k) => groups[k].push(i),
            None => {
                roots.push(r);
                groups.push(vec![i]);
            }
        }
    }
    groups.into_iter().filter(|g| g.len() > 1).collect()
}

/// The values with the sliders of each series pulled together. `fixed`: photos that keep their
/// values (edited examples); photos lacking a slider take no part for that slider.
pub fn smooth(
    values: &[Sliders],
    features: &[Vec<f64>],
    times: Option<&[f64]>,
    fixed: &[bool],
    strength: f64,
) -> Vec<Sliders> {
    let mut out = values.to_vec();
    let n = out.len();
    let Some(times) = times.filter(|t| n >= 2 && t.len() == n && features.len() == n) else {
        return out;
    };
    let pinned = |i: usize| fixed.get(i).copied().unwrap_or(false);
    let pairs = links(features, times);
    for group in components(n, &pairs) {
        let edges: Vec<_> = pairs
            .iter()
            .filter(|(i, j, _)| group.contains(i) && group.contains(j))
            .collect();
        for slider in SLIDERS {
            let nodes: Vec<usize> = group
                .iter()
                .copied()
                .filter(|i| out[*i].contains_key(slider))
                .collect();
            let free: Vec<usize> = nodes.iter().copied().filter(|i| !pinned(*i)).collect();
            if nodes.len() < 2 || free.is_empty() {
                continue;
            }
            let index = |node: usize| nodes.iter().position(|x| *x == node);
            let m = nodes.len();
            let mut lap = vec![0.0; m * m];
            for &&(i, j, w) in &edges {
                if let (Some(a), Some(b)) = (index(i), index(j)) {
                    lap[a * m + a] += w;
                    lap[b * m + b] += w;
                    lap[a * m + b] -= w;
                    lap[b * m + a] -= w;
                }
            }
            let current: Vec<f64> = nodes.iter().map(|i| out[*i][slider]).collect();
            let f: Vec<usize> = free.iter().map(|i| index(*i).unwrap()).collect();
            let c: Vec<usize> = nodes
                .iter()
                .filter(|i| pinned(**i))
                .map(|i| index(*i).unwrap())
                .collect();
            let k = f.len();
            let mut system = vec![0.0; k * k];
            for (r, &fr) in f.iter().enumerate() {
                for (s, &fs) in f.iter().enumerate() {
                    system[r * k + s] =
                        strength * lap[fr * m + fs] + if r == s { 1.0 } else { 0.0 };
                }
            }
            let target: Vec<f64> = f
                .iter()
                .map(|&fr| {
                    current[fr]
                        - c.iter()
                            .map(|&cc| strength * lap[fr * m + cc] * current[cc])
                            .sum::<f64>()
                })
                .collect();
            let solved = &cholesky_solve(system, k, &[target])[0];
            for (node, v) in free.iter().zip(solved) {
                out[*node].insert(slider.to_owned(), *v);
            }
        }
    }
    out
}
