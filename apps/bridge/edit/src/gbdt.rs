//! Histogram gradient boosting for one slider — scikit-learn's `HistGradientBoostingRegressor`
//! (squared error) rebuilt, so a profile trained in Rust predicts like one trained in Python
//! (ADR 009). Followed closely (scikit-learn 1.9 sources):
//!
//! - bin thresholds: midpoints of distinct values (≤ 255), else `averaged_inverted_cdf`
//!   percentiles, duplicates removed; a value goes to the first bin whose threshold it is ≤;
//! - baseline = mean target; per iteration float32 gradients (prediction − target), constant
//!   hessians;
//! - best-first growth up to 31 leaves: the root's value is 0, a node's value
//!   −G / (H + λ + 1e-15), gain = loss(node) − loss(left) − loss(right) with loss = G · value;
//!   left-to-right bin scan per feature, the first feature wins a tie; a child under
//!   2 × `min_samples_leaf` samples is a leaf; shrinkage applied to the leaves at the end.
//!
//! Not rebuilt: early stopping on a random validation split, which scikit-learn switches on
//! above 10,000 samples — there the two differ and are compared by quality.

use serde::{Deserialize, Serialize};

const MAX_BINS: usize = 255;
const MAX_LEAF_NODES: usize = 31;
const MIN_HESSIAN_TO_SPLIT: f64 = 1e-3;

#[derive(Debug, Clone, Copy)]
pub struct BoostParams {
    pub max_iter: usize,
    pub learning_rate: f64,
    pub l2_regularization: f64,
    pub min_samples_leaf: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TreeNode {
    /// Leaf: `feature` unused.
    pub leaf: bool,
    pub feature: usize,
    /// Go left when the feature value is ≤ this.
    pub threshold: f64,
    pub left: usize,
    pub right: usize,
    pub value: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Booster {
    pub baseline: f64,
    pub trees: Vec<Vec<TreeNode>>,
}

impl Booster {
    pub fn predict(&self, x: &[f64]) -> f64 {
        let mut out = self.baseline;
        for tree in &self.trees {
            let mut i = 0;
            while !tree[i].leaf {
                let n = &tree[i];
                i = if x[n.feature] <= n.threshold {
                    n.left
                } else {
                    n.right
                };
            }
            out += tree[i].value;
        }
        out
    }
}

/// numpy's percentile with `method="averaged_inverted_cdf"` on sorted data.
fn averaged_inverted_cdf(sorted: &[f64], q: f64) -> f64 {
    let n = sorted.len();
    let g = n as f64 * q;
    let j = g.floor();
    let at = |i: f64| sorted[(i as usize).min(n - 1)];
    if g - j > 0.0 {
        at(j)
    } else if j < 1.0 {
        at(0.0)
    } else {
        (at(j - 1.0) + at(j)) / 2.0
    }
}

/// Bin thresholds of one feature.
pub fn bin_thresholds(column: &[f64]) -> Vec<f64> {
    let mut sorted = column.to_vec();
    sorted.sort_by(f64::total_cmp);
    let mut distinct = sorted.clone();
    distinct.dedup();
    if distinct.len() <= 1 {
        return Vec::new();
    }
    let mut thresholds: Vec<f64> = if distinct.len() <= MAX_BINS {
        distinct.windows(2).map(|w| (w[0] + w[1]) / 2.0).collect()
    } else {
        (1..MAX_BINS)
            .map(|i| {
                let pct = 100.0 * i as f64 / MAX_BINS as f64; // np.linspace(0, 100, 256)[1:-1]
                averaged_inverted_cdf(&sorted, pct / 100.0)
            })
            .collect()
    };
    thresholds.dedup();
    thresholds
}

fn bin_of(thresholds: &[f64], x: f64) -> u8 {
    thresholds.partition_point(|t| *t < x) as u8
}

#[derive(Clone, Copy, Default)]
struct Bin {
    g: f64,
    count: u32,
}

#[derive(Clone, Copy)]
struct Split {
    gain: f64,
    feature: usize,
    bin: usize,
    g_left: f64,
    h_left: f64,
    g_right: f64,
    h_right: f64,
}

struct Grow {
    samples: Vec<usize>,
    g: f64,
    h: f64,
    value: f64,
    hist: Vec<Vec<Bin>>,
    split: Option<Split>,
    /// Index in the finished tree.
    at: usize,
}

fn node_value(g: f64, h: f64, l2: f64) -> f64 {
    -g / (h + l2 + 1e-15)
}

struct Data<'a> {
    /// Column-major bins: `bins[feature][sample]`.
    bins: &'a [Vec<u8>],
    thresholds: &'a [Vec<f64>],
}

fn histogram(data: &Data, samples: &[usize], gradients: &[f32]) -> Vec<Vec<Bin>> {
    data.bins
        .iter()
        .zip(data.thresholds)
        .map(|(col, th)| {
            let mut hist = vec![Bin::default(); th.len() + 1];
            for &s in samples {
                let b = &mut hist[col[s] as usize];
                b.g += f64::from(gradients[s]);
                b.count += 1;
            }
            hist
        })
        .collect()
}

fn subtract(parent: &[Vec<Bin>], child: &[Vec<Bin>]) -> Vec<Vec<Bin>> {
    parent
        .iter()
        .zip(child)
        .map(|(p, c)| {
            p.iter()
                .zip(c)
                .map(|(p, c)| Bin {
                    g: p.g - c.g,
                    count: p.count - c.count,
                })
                .collect()
        })
        .collect()
}

fn best_split(node: &Grow, params: &BoostParams) -> Option<Split> {
    let l2 = params.l2_regularization;
    let loss_node = node.g * node.value;
    let n = node.samples.len() as u32;
    let mut best: Option<Split> = None;
    for (feature, hist) in node.hist.iter().enumerate() {
        let (mut g_left, mut h_left, mut n_left) = (0.0, 0.0, 0u32);
        let mut best_gain = -1.0;
        let mut found: Option<Split> = None;
        for (bin, b) in hist.iter().enumerate().take(hist.len().saturating_sub(1)) {
            n_left += b.count;
            let n_right = n - n_left;
            h_left += f64::from(b.count);
            let h_right = node.h - h_left;
            g_left += b.g;
            let g_right = node.g - g_left;
            if (n_left as usize) < params.min_samples_leaf {
                continue;
            }
            if (n_right as usize) < params.min_samples_leaf {
                break;
            }
            if h_left < MIN_HESSIAN_TO_SPLIT {
                continue;
            }
            if h_right < MIN_HESSIAN_TO_SPLIT {
                break;
            }
            let v_left = node_value(g_left, h_left, l2);
            let v_right = node_value(g_right, h_right, l2);
            let gain = loss_node - g_left * v_left - g_right * v_right;
            if gain > best_gain && gain > 0.0 {
                best_gain = gain;
                found = Some(Split {
                    gain,
                    feature,
                    bin,
                    g_left,
                    h_left,
                    g_right,
                    h_right,
                });
            }
        }
        if let Some(f) = found {
            if best.is_none_or(|b| f.gain > b.gain) {
                best = Some(f);
            }
        }
    }
    best
}

fn grow_tree(data: &Data, gradients: &[f32], n: usize, params: &BoostParams) -> Vec<TreeNode> {
    let mut tree: Vec<TreeNode> = Vec::new();
    let new_node = |tree: &mut Vec<TreeNode>| {
        tree.push(TreeNode {
            leaf: true,
            feature: 0,
            threshold: 0.0,
            left: 0,
            right: 0,
            value: 0.0,
        });
        tree.len() - 1
    };
    let samples: Vec<usize> = (0..n).collect();
    let g: f64 = gradients.iter().map(|x| f64::from(*x)).sum();
    let mut root = Grow {
        hist: histogram(data, &samples, gradients),
        samples,
        g,
        h: n as f64,
        value: 0.0,
        split: None,
        at: new_node(&mut tree),
    };
    let mut leaves: Vec<Grow> = Vec::new();
    let mut splittable: Vec<Grow> = Vec::new();
    if root.samples.len() < 2 * params.min_samples_leaf {
        leaves.push(root);
    } else {
        root.split = best_split(&root, params);
        if root.split.is_some() {
            splittable.push(root);
        } else {
            leaves.push(root);
        }
    }
    while !splittable.is_empty() {
        // Highest gain first (the first one on a tie).
        let pick = splittable.iter().enumerate().fold(0, |best, (i, node)| {
            if node.split.unwrap().gain > splittable[best].split.unwrap().gain {
                i
            } else {
                best
            }
        });
        let node = splittable.remove(pick);
        let split = node.split.unwrap();
        let (left_samples, right_samples): (Vec<usize>, Vec<usize>) = node
            .samples
            .iter()
            .partition(|&&s| (data.bins[split.feature][s] as usize) <= split.bin);
        let l2 = params.l2_regularization;
        let (li, ri) = (new_node(&mut tree), new_node(&mut tree));
        tree[node.at] = TreeNode {
            leaf: false,
            feature: split.feature,
            threshold: data.thresholds[split.feature][split.bin],
            left: li,
            right: ri,
            value: 0.0,
        };
        let n_leaves = leaves.len() + splittable.len() + 2;
        // Histograms: build the smaller child's, subtract for the larger one.
        let (left_hist, right_hist) = if left_samples.len() <= right_samples.len() {
            let l = histogram(data, &left_samples, gradients);
            let r = subtract(&node.hist, &l);
            (l, r)
        } else {
            let r = histogram(data, &right_samples, gradients);
            let l = subtract(&node.hist, &r);
            (l, r)
        };
        let mut children = [
            Grow {
                samples: left_samples,
                g: split.g_left,
                h: split.h_left,
                value: node_value(split.g_left, split.h_left, l2),
                hist: left_hist,
                split: None,
                at: li,
            },
            Grow {
                samples: right_samples,
                g: split.g_right,
                h: split.h_right,
                value: node_value(split.g_right, split.h_right, l2),
                hist: right_hist,
                split: None,
                at: ri,
            },
        ];
        if n_leaves == MAX_LEAF_NODES {
            leaves.extend(children);
            leaves.append(&mut splittable);
            break;
        }
        for child in &mut children {
            if child.samples.len() >= 2 * params.min_samples_leaf {
                child.split = best_split(child, params);
            }
        }
        for child in children {
            if child.split.is_some() {
                splittable.push(child);
            } else {
                leaves.push(child);
            }
        }
    }
    for leaf in leaves {
        tree[leaf.at].value = leaf.value * params.learning_rate;
    }
    tree
}

/// Fit one slider: `x` rows of features, `y` targets.
pub fn fit(x: &[Vec<f64>], y: &[f64], params: &BoostParams) -> Booster {
    let n = x.len();
    let d = x.first().map_or(0, Vec::len);
    let thresholds: Vec<Vec<f64>> = (0..d)
        .map(|j| bin_thresholds(&x.iter().map(|r| r[j]).collect::<Vec<_>>()))
        .collect();
    let bins: Vec<Vec<u8>> = (0..d)
        .map(|j| x.iter().map(|r| bin_of(&thresholds[j], r[j])).collect())
        .collect();
    let data = Data {
        bins: &bins,
        thresholds: &thresholds,
    };
    let baseline = y.iter().sum::<f64>() / n as f64;
    let mut raw = vec![baseline; n];
    let mut gradients = vec![0f32; n];
    let mut trees = Vec::with_capacity(params.max_iter);
    for _ in 0..params.max_iter {
        for i in 0..n {
            gradients[i] = (raw[i] - y[i]) as f32;
        }
        let tree = grow_tree(&data, &gradients, n, params);
        // Update the training predictions (bin ≤ b exactly when value ≤ threshold b).
        let booster = Booster {
            baseline: 0.0,
            trees: vec![tree],
        };
        for (r, row) in raw.iter_mut().zip(x) {
            *r += booster.predict(row);
        }
        trees.extend(booster.trees);
    }
    Booster { baseline, trees }
}
