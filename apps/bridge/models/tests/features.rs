//! Rust features against Python's on the generated images of `tools/parity/fixtures`.
//! The resamplers differ (image vs. Pillow / OpenCV), so this measures and bounds the difference
//! per block instead of asking for equality.

use std::path::PathBuf;

use calotype_models::features::{histogram_v1, histstats_face_v2, NoFaces, HIST_DIM, STATS_DIM};
use serde_json::Value;

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../tools/parity/fixtures")
}

fn floats(v: &Value) -> Vec<f64> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|x| x.as_f64().unwrap())
        .collect()
}

fn max_abs(a: &[f64], b: &[f64]) -> f64 {
    a.iter()
        .zip(b)
        .map(|(x, y)| (x - y).abs())
        .fold(0.0, f64::max)
}

#[test]
fn features_are_close_to_python() {
    let text = std::fs::read_to_string(fixtures().join("features.json")).unwrap();
    let fx: Value = serde_json::from_str(&text).unwrap();
    for case in fx["cases"].as_array().unwrap() {
        let name = case["image"].as_str().unwrap();
        let bytes = std::fs::read(fixtures().join(name)).unwrap();
        let want = floats(&case["out"]);
        let got = histstats_face_v2(&bytes, &NoFaces).unwrap();
        assert_eq!(got.len(), want.len(), "{name}: length");
        let (hist, stats, face) = (
            max_abs(&got[..HIST_DIM], &want[..HIST_DIM]),
            max_abs(
                &got[HIST_DIM..HIST_DIM + STATS_DIM],
                &want[HIST_DIM..HIST_DIM + STATS_DIM],
            ),
            max_abs(&got[HIST_DIM + STATS_DIM..], &want[HIST_DIM + STATS_DIM..]),
        );
        let v1 = max_abs(&histogram_v1(&bytes), &floats(&case["histogram_v1"]));
        eprintln!("{name}: histogram {hist:.4}, stats {stats:.4}, face {face:.4}, v1 {v1:.4}");
        // Histogram bins are shares of pixels: a resampler difference moves pixels across a bin
        // edge. Statistics are in [0, 1] units of the picture.
        assert!(hist <= 0.02, "{name}: histogram {hist}");
        assert!(stats <= 0.01, "{name}: stats {stats}");
        assert!(face <= 0.01, "{name}: face {face}");
        assert!(v1 <= 0.02, "{name}: v1 {v1}");
    }
}

#[test]
fn undecodable_previews_are_an_error_in_v2_and_zeros_in_v1() {
    assert!(histstats_face_v2(b"not a jpeg", &NoFaces).is_err());
    assert_eq!(histogram_v1(b"not a jpeg"), vec![0.0; HIST_DIM]);
}
