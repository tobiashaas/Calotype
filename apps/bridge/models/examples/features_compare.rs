//! Rust's face box and features for preview files, as JSON lines — compared with Python's by
//! `tools/parity/compare_features.py` on local photos (which never leave the machine).
//!
//!     cargo run --release -p calotype-models --example features_compare -- <jpeg files>

use calotype_models::faces::YuNet;
use calotype_models::features::{decode, histstats_face_v2, FaceFinder};
use calotype_models::store::model_path;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let yunet = YuNet::load(&model_path("yunet")?)?;
    for path in std::env::args().skip(1) {
        let bytes = std::fs::read(&path)?;
        let started = std::time::Instant::now();
        let rgb = decode(&bytes)?;
        let face = yunet.largest_face(&rgb);
        let all: Vec<_> = yunet
            .faces(&rgb)?
            .iter()
            .map(|f| {
                (
                    f.x.round(),
                    f.y.round(),
                    f.w.round(),
                    f.h.round(),
                    (f.score * 1000.0).round() / 1000.0,
                )
            })
            .collect();
        let vector = histstats_face_v2(&bytes, &yunet)?;
        let ms = started.elapsed().as_secs_f64() * 1000.0;
        println!(
            "{}",
            serde_json::json!({"path": path, "face": face, "faces": all, "vector": vector, "ms": ms})
        );
    }
    Ok(())
}
