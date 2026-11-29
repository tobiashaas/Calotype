//! Model files: downloaded on first use, verified by SHA-256, never stored in the repository.
//! Only permissively licensed models, each documented in `THIRD_PARTY_MODELS.md`. The registry
//! and the cache folder match `calotype_inference_pipeline.models`.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelFile {
    pub name: &'static str,
    pub filename: &'static str,
    pub url: &'static str,
    pub sha256: &'static str,
    pub license: &'static str,
}

pub const MODELS: [ModelFile; 3] = [
    ModelFile {
        name: "yunet",
        filename: "face_detection_yunet_2023mar.onnx",
        url: "https://github.com/opencv/opencv_zoo/raw/main/models/face_detection_yunet/face_detection_yunet_2023mar.onnx",
        sha256: "8f2383e4dd3cfbb4553ea8718107fc0423210dc964f9f4280604804ed2552fa4",
        license: "MIT",
    },
    ModelFile {
        name: "sface",
        filename: "face_recognition_sface_2021dec.onnx",
        url: "https://github.com/opencv/opencv_zoo/raw/main/models/face_recognition_sface/face_recognition_sface_2021dec.onnx",
        sha256: "0ba9fbfa01b5270c96627c4ef784da859931e02f04419c829e83484087c34e79",
        license: "Apache-2.0",
    },
    ModelFile {
        name: "face_landmarker",
        filename: "face_landmarker.task",
        url: "https://storage.googleapis.com/mediapipe-models/face_landmarker/face_landmarker/float16/1/face_landmarker.task",
        sha256: "64184e229b263107bc2b804c6625db1341ff2bb731874b0bcc2fe6544e0bc9ff",
        license: "Apache-2.0",
    },
];

#[derive(Debug)]
pub enum StoreError {
    Unknown(String),
    Missing(PathBuf),
    Download(String),
    Checksum { name: String, got: String },
    Io(std::io::Error),
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StoreError::Unknown(n) => write!(f, "unknown model {n}"),
            StoreError::Missing(p) => write!(f, "model not found at {}", p.display()),
            StoreError::Download(e) => write!(f, "model download failed: {e}"),
            StoreError::Checksum { name, got } => {
                write!(
                    f,
                    "model {name}: checksum mismatch ({got}), refusing to use it"
                )
            }
            StoreError::Io(e) => write!(f, "model file: {e}"),
        }
    }
}

impl std::error::Error for StoreError {}

impl From<std::io::Error> for StoreError {
    fn from(e: std::io::Error) -> Self {
        StoreError::Io(e)
    }
}

/// `CALOTYPE_MODEL_DIR`, else `%LOCALAPPDATA%\Calotype\models` / `~/.cache/Calotype/models`.
pub fn model_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("CALOTYPE_MODEL_DIR") {
        return PathBuf::from(dir);
    }
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("Calotype").join("models")
}

fn sha256(path: &Path) -> Result<String, StoreError> {
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

pub fn spec(name: &str) -> Result<&'static ModelFile, StoreError> {
    MODELS
        .iter()
        .find(|m| m.name == name)
        .ok_or_else(|| StoreError::Unknown(name.to_owned()))
}

/// Local path of a verified model file in `dir`, downloading it when `download` is set.
pub fn model_path_in(dir: &Path, name: &str, download: bool) -> Result<PathBuf, StoreError> {
    let spec = spec(name)?;
    let path = dir.join(spec.filename);
    if path.exists() && sha256(&path)? == spec.sha256 {
        return Ok(path);
    }
    if !download {
        return Err(StoreError::Missing(path));
    }
    fs::create_dir_all(dir)?;
    let tmp = path.with_extension("download");
    {
        let mut response = ureq::get(spec.url)
            .call()
            .map_err(|e| StoreError::Download(e.to_string()))?;
        let mut body = response.body_mut().as_reader();
        let mut out = fs::File::create(&tmp)?;
        std::io::copy(&mut body, &mut out)?;
        out.flush()?;
    }
    let got = sha256(&tmp)?;
    if got != spec.sha256 {
        let _ = fs::remove_file(&tmp);
        return Err(StoreError::Checksum {
            name: name.to_owned(),
            got,
        });
    }
    fs::rename(&tmp, &path)?;
    Ok(path)
}

/// Local path of a verified model file in the cache folder, downloading it if needed.
pub fn model_path(name: &str) -> Result<PathBuf, StoreError> {
    model_path_in(&model_dir(), name, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_with_the_wrong_checksum_is_not_used() {
        let dir = std::env::temp_dir().join(format!("calotype-models-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(spec("yunet").unwrap().filename), b"not the model").unwrap();
        assert!(matches!(
            model_path_in(&dir, "yunet", false),
            Err(StoreError::Missing(_))
        ));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn unknown_models_are_refused() {
        assert!(matches!(spec("nope"), Err(StoreError::Unknown(_))));
    }
}
