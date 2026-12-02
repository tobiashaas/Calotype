//! The Workspace seam (ADR 013 / 014): where a Shoot's Photos live and where their current
//! develop settings come from — the open Lightroom catalog through the plugin channel today;
//! folders on disk (XMP sidecars) join as the second adapter.
//!
//! The Bridge, not the window, asks: Rust names the develop keys a Photo's state is read
//! from (`state_keys`), the Workspace answers with raw data only.

use calotype_edit::sliders::{slider_specs, FormatType};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::automation::{AutomationQueue, ChannelError};

/// A Photo of a Shoot as its Workspace knows it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspacePhoto {
    pub uuid: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub copy_name: Option<String>,
    #[serde(default)]
    pub file_format: Option<String>,
    /// `raw` / `jpeg_tiff`; none for files Calotype does not edit (videos …).
    #[serde(default)]
    pub format_type: Option<FormatType>,
    #[serde(default)]
    pub rating: Option<i64>,
    #[serde(default)]
    pub pick_status: Option<i64>,
    /// Colour label name ("green" …); none without a label.
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub virtual_copy: bool,
    /// Capture time, seconds (Lightroom's own epoch; only for ordering).
    #[serde(default)]
    pub captured: Option<f64>,
    /// The develop keys of [`state_keys`], as they are now.
    #[serde(default, skip_serializing)]
    pub settings: Value,
    /// Only with [`Detail::Full`] — what a job needs of the Photo: its original file …
    #[serde(default, skip_serializing)]
    pub file_path: Option<String>,
    /// … what the camera recorded (`exif-snapshot-v1`) …
    #[serde(default, skip_serializing)]
    pub exif_snapshot: Value,
    /// … and all its Develop settings.
    #[serde(default, skip_serializing)]
    pub develop_settings: Value,
}

/// How much of each Photo a caller needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Detail {
    /// What the grid, a Photo's state and the learning plan read.
    State,
    /// Also file, EXIF snapshot and all Develop settings: what a job is run from.
    Full,
}

impl WorkspacePhoto {
    /// The photographer's decisions as a registration carries them (`lr_metadata`).
    pub fn decisions(&self) -> Value {
        let mut m = serde_json::Map::new();
        if let Some(r) = self.rating {
            m.insert("rating".into(), json!(r));
        }
        if let Some(p) = self.pick_status {
            m.insert("pick_status".into(), json!(p));
        }
        if let Some(l) = &self.label {
            m.insert("color_label".into(), json!(l));
        }
        Value::Object(m)
    }
}

/// The develop keys a Photo's state is read from: every slider Calotype sets (both formats)
/// and the white-balance choice. The plugin reads exactly these.
pub fn state_keys() -> Vec<&'static str> {
    let mut keys: Vec<&'static str> = slider_specs(FormatType::Raw)
        .chain(slider_specs(FormatType::JpegTiff))
        .map(|s| s.lr_key)
        .collect();
    keys.push("WhiteBalance");
    keys.sort_unstable();
    keys.dedup();
    keys
}

/// Where Shoots live (ADR 014): two adapters, one answer.
pub enum Workspace<'a> {
    /// The open Lightroom catalog, through the plugin channel.
    Lightroom(&'a AutomationQueue),
    /// A folder on disk: RAW files with XMP sidecars.
    Folder,
}

/// Why a Workspace could not be read.
#[derive(Debug, thiserror::Error)]
pub enum WorkspaceError {
    #[error(transparent)]
    Lightroom(#[from] ChannelError),
    #[error("cannot read the folder: {0}")]
    Folder(String),
}

/// How long a Shoot's Photos may take to read in Lightroom (2,000 Photos took ~15 s).
const READ_SECS: u64 = 300;

impl Workspace<'_> {
    /// The Photos of the Shoot at `path`, in capture order.
    pub async fn shoot_photos(
        &self,
        path: &str,
        detail: Detail,
    ) -> Result<Vec<WorkspacePhoto>, WorkspaceError> {
        match self {
            Workspace::Folder => {
                let dir = std::path::PathBuf::from(path);
                tokio::task::spawn_blocking(move || folder_photos(&dir, detail))
                    .await
                    .map_err(|e| WorkspaceError::Folder(e.to_string()))?
                    .map_err(|e| WorkspaceError::Folder(format!("{e:#}")))
            }
            Workspace::Lightroom(channel) => {
                let args = json!({
                    "path": path,
                    "keys": state_keys(),
                    "full": detail == Detail::Full,
                });
                let result = channel.run("folder_photos", args, READ_SECS).await?;
                let photos: Vec<WorkspacePhoto> = serde_json::from_value(result["photos"].clone())
                    .map_err(|e| {
                        ChannelError::Failed(format!("unreadable folder_photos answer: {e}"))
                    })?;
                Ok(photos.into_iter().map(normalized).collect())
            }
        }
    }
}

/// A folder Shoot's Photos, by file name: the RAW files with what their sidecars hold. A
/// Photo's identity is its content hash (`folder::file_id`), so a renamed file stays itself.
fn folder_photos(dir: &std::path::Path, detail: Detail) -> anyhow::Result<Vec<WorkspacePhoto>> {
    let keys = state_keys();
    crate::folder::scan(dir)?
        .into_iter()
        .map(|p| {
            let number = |k: &str| p.decisions.get(k).and_then(Value::as_i64);
            let settings: serde_json::Map<String, Value> = keys
                .iter()
                .filter_map(|k| p.settings.get(*k).map(|v| ((*k).to_owned(), v.clone())))
                .collect();
            let full = detail == Detail::Full;
            Ok(WorkspacePhoto {
                uuid: crate::folder::file_id(&p.path)?,
                name: p.path.file_name().map(|n| n.to_string_lossy().into_owned()),
                copy_name: None,
                file_format: Some("RAW".into()),
                format_type: Some(FormatType::Raw),
                rating: number("rating"),
                pick_status: number("pick_status"),
                // A sidecar holds the label's text; a Marker names the colour.
                label: p
                    .decisions
                    .get("color_label")
                    .and_then(Value::as_str)
                    .map(crate::markers::colour_name),
                virtual_copy: false,
                captured: None,
                settings: Value::Object(settings),
                file_path: full.then(|| {
                    std::path::absolute(&p.path)
                        .unwrap_or_else(|_| p.path.clone())
                        .display()
                        .to_string()
                }),
                // Read from the file when the Photo is prepared (`exif::camera_record`).
                exif_snapshot: Value::Null,
                develop_settings: if full {
                    Value::Object(p.settings.clone())
                } else {
                    Value::Null
                },
            })
        })
        .collect()
}

/// Lightroom says "none" for no colour label.
fn normalized(mut p: WorkspacePhoto) -> WorkspacePhoto {
    if p.label
        .as_deref()
        .is_some_and(|l| l.is_empty() || l == "none")
    {
        p.label = None;
    }
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_keys_cover_every_slider_and_the_white_balance() {
        let keys = state_keys();
        for k in [
            "Exposure2012",
            "Temperature",
            "IncrementalTemperature",
            "Saturation",
            "WhiteBalance",
        ] {
            assert!(keys.contains(&k), "{k}");
        }
        let mut sorted = keys.clone();
        sorted.dedup();
        assert_eq!(sorted.len(), keys.len(), "no key twice");
    }
}
