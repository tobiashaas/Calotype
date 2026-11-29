//! Model files and image features (ADR 009, ADR 013).
//!
//! - [`store`]: model files are downloaded on first use, verified by SHA-256 and cached — the
//!   same registry and cache folder as the Python side (`calotype_inference_pipeline.models`),
//!   so a model is fetched once per machine.
//! - [`features`]: the feature vector a profile learns from (`histstats-face-v2`), computed from
//!   a photo's preview. Pillow's and OpenCV's resamplers are not reproduced bit for bit: Rust
//!   features differ slightly from Python's, which is why profiles are retrained (ADR 009).

pub mod faces;
pub mod features;
pub mod store;
