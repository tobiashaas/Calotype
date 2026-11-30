//! A Shoot as the window sees it (ADR 013 update 2026-11-30, ADR 014): its Photos with their
//! state — open, applied by Calotype, accepted, corrected — and the learning plan of a Profile
//! for it. Computed once here, from the Workspace (the Photos as they are now) and the engine
//! (Calotype's results, the no-self-learning guard); the window only shows the answers.

use std::collections::HashMap;

use serde::Serialize;
use serde_json::Value;

use crate::automation::ChannelError;
use crate::engine::ViewError;
use crate::local::{PlanPhoto, Skip};
use crate::markers::Marker;
use crate::workspace::{Workspace, WorkspacePhoto};
use crate::AppState;

/// A Photo of the Shoot with its state.
#[derive(Debug, Serialize)]
pub struct ShootPhoto {
    #[serde(flatten)]
    pub photo: WorkspacePhoto,
    /// `open`, `applied`, `accepted`, `corrected`, or `unsupported` (a file Calotype does
    /// not edit).
    pub state: &'static str,
    /// The profile of Calotype's latest result for it.
    pub profile_id: Option<String>,
}

/// What a Profile would learn from a Shoot.
#[derive(Debug, Serialize)]
pub struct LearningPlan {
    pub profile_id: String,
    /// Per Photo: none (it teaches) or why not.
    pub photos: Vec<PlannedPhoto>,
    /// How many teach, and per reason how many are skipped.
    pub learns: usize,
    pub skipped: HashMap<&'static str, usize>,
}

#[derive(Debug, Serialize)]
pub struct PlannedPhoto {
    pub uuid: String,
    pub skip: Option<Skip>,
}

#[derive(Debug, thiserror::Error)]
pub enum ShootError {
    #[error(transparent)]
    Lightroom(#[from] ChannelError),
    #[error(transparent)]
    Engine(#[from] ViewError),
    #[error("profile not found")]
    UnknownProfile,
}

/// Every live profile's Marker for Accepted photos.
async fn markers(state: &AppState) -> Result<HashMap<String, Option<Marker>>, ShootError> {
    let profiles = state
        .engine
        .profiles()
        .await
        .map_err(|e| ViewError::Failed(anyhow::anyhow!("{e}")))?;
    Ok(profiles
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| {
            let id = p["profile_id"].as_str()?.to_owned();
            Some((id, Marker::lenient(p.get("accepted_marker"))))
        })
        .collect())
}

fn accepted(marker: Option<&Marker>, photo: &WorkspacePhoto) -> bool {
    marker.is_some_and(|m| m.accepts(photo.label.as_deref(), photo.rating))
}

/// The Shoot at `path` with every Photo's state.
pub async fn photos(state: &AppState, path: &str) -> Result<Vec<ShootPhoto>, ShootError> {
    let photos = Workspace::Lightroom(&state.automation)
        .shoot_photos(path)
        .await?;
    let editable: Vec<(String, Value, calotype_edit::sliders::FormatType)> = photos
        .iter()
        .filter_map(|p| Some((p.uuid.clone(), p.settings.clone(), p.format_type?)))
        .collect();
    let mut states: HashMap<String, (&'static str, Option<String>)> = editable
        .iter()
        .map(|(uuid, _, _)| uuid.clone())
        .zip(state.engine.photo_states(&editable)?)
        .collect();
    let markers = markers(state).await?;
    Ok(photos
        .into_iter()
        .map(|photo| {
            let (mut s, profile_id) = states.remove(&photo.uuid).unwrap_or(("unsupported", None));
            if s == "applied" {
                let marker = profile_id
                    .as_ref()
                    .and_then(|p| markers.get(p))
                    .and_then(Option::as_ref);
                if accepted(marker, &photo) {
                    s = "accepted";
                }
            }
            ShootPhoto {
                photo,
                state: s,
                profile_id,
            }
        })
        .collect())
}

/// What `profile_id` would learn from the Shoot at `path` — the same rule training uses.
pub async fn learning_plan(
    state: &AppState,
    path: &str,
    profile_id: &str,
) -> Result<LearningPlan, ShootError> {
    let photos = Workspace::Lightroom(&state.automation)
        .shoot_photos(path)
        .await?;
    let markers = markers(state).await?;
    let marker = markers
        .get(profile_id)
        .ok_or(ShootError::UnknownProfile)?
        .as_ref();
    let planned: Vec<PlanPhoto> = photos
        .iter()
        .map(|p| PlanPhoto {
            uuid: p.uuid.clone(),
            settings: p.settings.clone(),
            format: p.format_type,
            accepted: accepted(marker, p),
        })
        .collect();
    let skips = state
        .engine
        .learning_plan(profile_id, &planned)?
        .ok_or(ShootError::UnknownProfile)?;
    let mut skipped: HashMap<&'static str, usize> = HashMap::new();
    let mut learns = 0;
    let photos: Vec<PlannedPhoto> = planned
        .into_iter()
        .zip(skips)
        .map(|(p, skip)| {
            match skip {
                None => learns += 1,
                Some(s) => *skipped.entry(skip_name(s)).or_default() += 1,
            }
            PlannedPhoto { uuid: p.uuid, skip }
        })
        .collect();
    Ok(LearningPlan {
        profile_id: profile_id.to_owned(),
        photos,
        learns,
        skipped,
    })
}

fn skip_name(s: Skip) -> &'static str {
    match s {
        Skip::StillCalotypes => "still_calotypes",
        Skip::NoSlider => "no_slider",
        Skip::OtherFormat => "other_format",
        Skip::NotPrepared => "not_prepared",
    }
}
