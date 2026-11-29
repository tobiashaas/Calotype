//! Calotype's edit pipeline in Rust (ADR 009, ADR 013): pure functions over Lightroom develop
//! settings and feature vectors — no files, no network, no database.
//!
//! Ported module by module from the Python reference (`libs/edit-serializer`,
//! `libs/inference-pipeline`, `plan.py`) and checked against the frozen fixtures in
//! `tools/parity/fixtures`.

pub mod compose;
pub mod edits;
pub mod gbdt;
pub mod linear;
pub mod masks;
pub mod models;
pub mod plan;
pub mod series;
pub mod shoot;
pub mod sliders;
pub mod straighten;
pub mod style;

/// Lightroom develop settings as they come from the catalog, the plugin or a sidecar.
pub type Settings = serde_json::Map<String, serde_json::Value>;
