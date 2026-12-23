//! The local engine's store (ADR 008): photos with their features, profiles with their models,
//! train jobs (what a retrain merges), edit results (what the no-self-learning guard compares
//! against) and job states — one SQLite file next to the Bridge's own (`engine.sqlite3`).

use std::path::Path;

use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::Value;

use crate::db::now;

const SCHEMA_VERSION: i64 = 1;

pub struct LocalStore {
    conn: Connection,
}

/// A photo as the engine knows it.
#[derive(Debug, Clone)]
pub struct StoredPhoto {
    pub id: String,
    pub settings: Value,
    pub exif: Value,
    pub vector: Option<Vec<f64>>,
}

#[derive(Debug, Clone)]
pub struct StoredProfile {
    pub id: String,
    pub name: String,
    pub genre: String,
    pub format_type: String,
    pub color_type: String,
    pub status: String,
    pub version: i64,
    pub model: Option<Value>,
    pub base_preset: Value,
    pub retouch: Value,
    pub accepted_marker: Option<Value>,
    pub failure_reason: Option<String>,
    pub deleted: bool,
}

impl StoredProfile {
    /// The server's `ProfileResponse`, so the plugin cannot tell the engines apart — plus what
    /// only the local engine knows: how many photos it learned from and its maturity.
    pub fn response(&self) -> Value {
        let learned = self
            .model
            .as_ref()
            .and_then(|m| m.get("n_samples"))
            .and_then(Value::as_u64)
            .map(|n| n as usize);
        serde_json::json!({
            "profile_id": self.id,
            "name": self.name,
            "genre": self.genre,
            "format_type": self.format_type,
            "color_type": self.color_type,
            "status": self.status,
            "version": self.version,
            "model_artifact_key": self.model.as_ref().map(|_| format!("local/{}", self.id)),
            "failure_reason": self.failure_reason,
            "accepted_marker": self.accepted_marker,
            "learned_photos": learned,
            "maturity": learned.map(crate::maturity::of),
        })
    }
}

/// One train job: its photo ids, placeholders and accepted photos.
pub type TrainJob = (Vec<String>, Value, Vec<String>);

/// A Calotype result for a photo (newest first when listed).
#[derive(Debug, Clone)]
pub struct StoredResult {
    pub job_id: String,
    /// The profile that made it (none: learned from the shoot's own edits).
    pub profile_id: Option<String>,
    pub lr_settings: Value,
}

#[derive(Debug, Clone)]
pub struct StoredJob {
    pub status: String,
    pub outcome: Option<Value>,
    pub failure_reason: Option<String>,
    pub failure_code: Option<String>,
}

fn json(text: Option<String>) -> Value {
    text.and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or(Value::Null)
}

impl LocalStore {
    pub fn open(path: &Path) -> Result<Self> {
        Self::init(Connection::open(path)?)
    }

    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Self> {
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "busy_timeout", 5000)?;
        let version: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
        if version < 1 {
            conn.execute_batch(
                "CREATE TABLE photos (
                    id              TEXT PRIMARY KEY,
                    settings_json   TEXT NOT NULL,
                    exif_json       TEXT NOT NULL,
                    vector_json     TEXT,
                    feature_version TEXT,
                    updated_at      INTEGER NOT NULL
                );
                CREATE TABLE profiles (
                    id              TEXT PRIMARY KEY,
                    name            TEXT NOT NULL,
                    genre           TEXT NOT NULL,
                    format_type     TEXT NOT NULL,
                    color_type      TEXT NOT NULL,
                    status          TEXT NOT NULL,   -- training | ready | failed
                    version         INTEGER NOT NULL DEFAULT 0,
                    model_json      TEXT,
                    base_preset_json TEXT NOT NULL DEFAULT '{}',
                    retouch_json    TEXT NOT NULL DEFAULT '{}',
                    marker_json     TEXT,
                    failure_reason  TEXT,
                    created_at      INTEGER NOT NULL,
                    deleted_at      INTEGER
                );
                CREATE TABLE train_jobs (
                    job_id          TEXT PRIMARY KEY,
                    profile_id      TEXT NOT NULL,
                    photo_ids_json  TEXT NOT NULL,
                    untouched_json  TEXT NOT NULL,
                    accepted_json   TEXT NOT NULL,
                    created_at      INTEGER NOT NULL
                );
                CREATE TABLE edit_results (
                    seq             INTEGER PRIMARY KEY AUTOINCREMENT,
                    job_id          TEXT NOT NULL,
                    photo_id        TEXT NOT NULL,
                    profile_id      TEXT,
                    lr_settings_json TEXT NOT NULL,
                    created_at      INTEGER NOT NULL
                );
                CREATE INDEX edit_results_photo ON edit_results(photo_id, seq);
                CREATE TABLE jobs (
                    job_id          TEXT PRIMARY KEY,
                    kind            TEXT NOT NULL,
                    status          TEXT NOT NULL,   -- queued | running | completed | failed
                    outcome_json    TEXT,
                    failure_reason  TEXT,
                    failure_code    TEXT,
                    created_at      INTEGER NOT NULL
                );",
            )?;
        }
        if version < SCHEMA_VERSION {
            conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        }
        // A job that was running when the Bridge stopped will not finish any more.
        conn.execute(
            "UPDATE jobs SET status = 'failed', failure_reason = 'interrupted: the Bridge stopped \
             while the job ran', failure_code = 'processing_error'
             WHERE status IN ('queued', 'running')",
            [],
        )?;
        // Nor will its Profile: one with an earlier model stays usable, a new one failed.
        conn.execute(
            "UPDATE profiles SET failure_reason = 'interrupted: the Bridge stopped while the \
             profile trained', status = CASE WHEN model_json IS NULL THEN 'failed' ELSE 'ready' END
             WHERE status = 'training'",
            [],
        )?;
        Ok(Self { conn })
    }

    // ---- photos ----------------------------------------------------------------------------

    pub fn put_photo(
        &self,
        id: &str,
        settings: &Value,
        exif: &Value,
        vector: &[f64],
        feature_version: &str,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT INTO photos (id, settings_json, exif_json, vector_json, feature_version, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(id) DO UPDATE SET settings_json = ?2, exif_json = ?3, vector_json = ?4,
                 feature_version = ?5, updated_at = ?6",
            params![
                id,
                settings.to_string(),
                exif.to_string(),
                serde_json::to_string(vector)?,
                feature_version,
                now()
            ],
        )?;
        Ok(())
    }

    pub fn photo(&self, id: &str) -> Result<Option<StoredPhoto>> {
        Ok(self
            .conn
            .query_row(
                "SELECT id, settings_json, exif_json, vector_json FROM photos WHERE id = ?1",
                [id],
                |r| {
                    let vector: Option<String> = r.get(3)?;
                    Ok(StoredPhoto {
                        id: r.get(0)?,
                        settings: json(r.get(1)?),
                        exif: json(r.get(2)?),
                        vector: vector.and_then(|v| serde_json::from_str(&v).ok()),
                    })
                },
            )
            .optional()?)
    }

    // ---- profiles --------------------------------------------------------------------------

    #[allow(clippy::too_many_arguments)]
    pub fn create_profile(
        &self,
        id: &str,
        name: &str,
        genre: &str,
        format_type: &str,
        color_type: &str,
        base_preset: &Value,
        marker: Option<&Value>,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT INTO profiles (id, name, genre, format_type, color_type, status, base_preset_json,
                 marker_json, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, 'training', ?6, ?7, ?8)",
            params![
                id,
                name,
                genre,
                format_type,
                color_type,
                base_preset.to_string(),
                marker.map(Value::to_string),
                now()
            ],
        )?;
        Ok(())
    }

    /// A profile taken over from elsewhere (the server, `migrate`): its id, name, settings and
    /// state as they were, without a model — the local engine trains its own.
    pub fn import_profile(&self, p: &StoredProfile) -> Result<()> {
        self.conn.execute(
            "INSERT INTO profiles (id, name, genre, format_type, color_type, status, version,
                 base_preset_json, retouch_json, marker_json, failure_reason, created_at, deleted_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            params![
                p.id,
                p.name,
                p.genre,
                p.format_type,
                p.color_type,
                p.status,
                p.version,
                p.base_preset.to_string(),
                p.retouch.to_string(),
                p.accepted_marker.as_ref().map(Value::to_string),
                p.failure_reason,
                now(),
                p.deleted.then(now),
            ],
        )?;
        Ok(())
    }

    /// True while the store holds no profile and no photo (deleted profiles count).
    pub fn is_empty(&self) -> Result<bool> {
        let n: i64 = self.conn.query_row(
            "SELECT (SELECT COUNT(*) FROM profiles) + (SELECT COUNT(*) FROM photos)",
            [],
            |r| r.get(0),
        )?;
        Ok(n == 0)
    }

    pub fn profile(&self, id: &str) -> Result<Option<StoredProfile>> {
        Ok(self
            .conn
            .query_row(
                "SELECT id, name, genre, format_type, color_type, status, version, model_json,
                        base_preset_json, retouch_json, marker_json, failure_reason, deleted_at
                 FROM profiles WHERE id = ?1",
                [id],
                Self::profile_from_row,
            )
            .optional()?)
    }

    fn profile_from_row(r: &rusqlite::Row) -> rusqlite::Result<StoredProfile> {
        let model: Option<String> = r.get(7)?;
        let marker: Option<String> = r.get(10)?;
        Ok(StoredProfile {
            id: r.get(0)?,
            name: r.get(1)?,
            genre: r.get(2)?,
            format_type: r.get(3)?,
            color_type: r.get(4)?,
            status: r.get(5)?,
            version: r.get(6)?,
            model: model.map(|m| json(Some(m))),
            base_preset: json(r.get(8)?),
            retouch: json(r.get(9)?),
            accepted_marker: marker.map(|m| json(Some(m))).filter(|m| !m.is_null()),
            failure_reason: r.get(11)?,
            deleted: r.get::<_, Option<i64>>(12)?.is_some(),
        })
    }

    /// Live profiles, oldest first.
    pub fn profiles(&self) -> Result<Vec<StoredProfile>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, name, genre, format_type, color_type, status, version, model_json,
                    base_preset_json, retouch_json, marker_json, failure_reason, deleted_at
             FROM profiles WHERE deleted_at IS NULL ORDER BY created_at, id",
        )?;
        let rows = stmt.query_map([], Self::profile_from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn set_profile_model(&self, id: &str, model: &Value, retouch: &Value) -> Result<()> {
        self.conn.execute(
            "UPDATE profiles SET model_json = ?2, retouch_json = ?3, status = 'ready',
                 version = version + 1, failure_reason = NULL WHERE id = ?1",
            params![id, model.to_string(), retouch.to_string()],
        )?;
        Ok(())
    }

    pub fn set_profile_status(&self, id: &str, status: &str, reason: Option<&str>) -> Result<()> {
        self.conn.execute(
            "UPDATE profiles SET status = ?2, failure_reason = ?3 WHERE id = ?1",
            params![id, status, reason],
        )?;
        Ok(())
    }

    pub fn rename_profile(&self, id: &str, name: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE profiles SET name = ?2 WHERE id = ?1",
            params![id, name],
        )?;
        Ok(())
    }

    pub fn set_profile_marker(&self, id: &str, marker: Option<&Value>) -> Result<()> {
        self.conn.execute(
            "UPDATE profiles SET marker_json = ?2 WHERE id = ?1",
            params![id, marker.map(Value::to_string)],
        )?;
        Ok(())
    }

    pub fn delete_profile(&self, id: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE profiles SET deleted_at = COALESCE(deleted_at, ?2) WHERE id = ?1",
            params![id, now()],
        )?;
        Ok(())
    }

    // ---- train jobs ------------------------------------------------------------------------

    pub fn add_train_job(
        &self,
        job_id: &str,
        profile_id: &str,
        photo_ids: &[String],
        untouched: &Value,
        accepted: &[String],
    ) -> Result<()> {
        self.conn.execute(
            "INSERT INTO train_jobs (job_id, profile_id, photo_ids_json, untouched_json, accepted_json,
                 created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                job_id,
                profile_id,
                serde_json::to_string(photo_ids)?,
                untouched.to_string(),
                serde_json::to_string(accepted)?,
                now()
            ],
        )?;
        Ok(())
    }

    /// The profile a train job was accepted for (none: no such train job).
    pub fn train_job_profile(&self, job_id: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row(
                "SELECT profile_id FROM train_jobs WHERE job_id = ?1",
                [job_id],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// Earlier train jobs of a profile, oldest first: (photo ids, untouched, accepted).
    pub fn train_jobs(&self, profile_id: &str) -> Result<Vec<TrainJob>> {
        let mut stmt = self.conn.prepare(
            "SELECT photo_ids_json, untouched_json, accepted_json FROM train_jobs
             WHERE profile_id = ?1 ORDER BY created_at, rowid",
        )?;
        let rows = stmt.query_map([profile_id], |r| {
            let ids: String = r.get(0)?;
            let accepted: String = r.get(2)?;
            Ok((
                serde_json::from_str(&ids).unwrap_or_default(),
                json(r.get(1)?),
                serde_json::from_str(&accepted).unwrap_or_default(),
            ))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    // ---- edit results ----------------------------------------------------------------------

    pub fn add_result(
        &self,
        job_id: &str,
        photo_id: &str,
        profile_id: Option<&str>,
        lr_settings: &Value,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT INTO edit_results (job_id, photo_id, profile_id, lr_settings_json, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![job_id, photo_id, profile_id, lr_settings.to_string(), now()],
        )?;
        Ok(())
    }

    /// Calotype's results for a photo, newest first (any job, any profile).
    pub fn results_for_photo(&self, photo_id: &str) -> Result<Vec<StoredResult>> {
        let mut stmt = self.conn.prepare(
            "SELECT job_id, profile_id, lr_settings_json FROM edit_results WHERE photo_id = ?1
             ORDER BY seq DESC",
        )?;
        let rows = stmt.query_map([photo_id], |r| {
            Ok(StoredResult {
                job_id: r.get(0)?,
                profile_id: r.get(1)?,
                lr_settings: json(r.get(2)?),
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    // ---- jobs ------------------------------------------------------------------------------

    pub fn add_job(&self, job_id: &str, kind: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO jobs (job_id, kind, status, created_at) VALUES (?1, ?2, 'queued', ?3)",
            params![job_id, kind, now()],
        )?;
        Ok(())
    }

    pub fn set_job_running(&self, job_id: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE jobs SET status = 'running' WHERE job_id = ?1",
            [job_id],
        )?;
        Ok(())
    }

    pub fn complete_job(&self, job_id: &str, outcome: Option<&Value>) -> Result<()> {
        self.conn.execute(
            "UPDATE jobs SET status = 'completed', outcome_json = ?2 WHERE job_id = ?1",
            params![job_id, outcome.map(Value::to_string)],
        )?;
        Ok(())
    }

    pub fn fail_job(&self, job_id: &str, reason: &str, code: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE jobs SET status = 'failed', failure_reason = ?2, failure_code = ?3 WHERE job_id = ?1",
            params![job_id, reason, code],
        )?;
        Ok(())
    }

    pub fn job(&self, job_id: &str) -> Result<Option<StoredJob>> {
        Ok(self
            .conn
            .query_row(
                "SELECT status, outcome_json, failure_reason, failure_code FROM jobs WHERE job_id = ?1",
                [job_id],
                |r| {
                    let outcome: Option<String> = r.get(1)?;
                    Ok(StoredJob {
                        status: r.get(0)?,
                        outcome: outcome.map(|o| json(Some(o))),
                        failure_reason: r.get(2)?,
                        failure_code: r.get(3)?,
                    })
                },
            )
            .optional()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The Bridge stopped while a Profile trained: on the next start the job is failed, a new
    /// Profile too, and one with an earlier model is usable again.
    #[test]
    fn a_stop_during_training_leaves_no_profile_in_training() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("engine.sqlite3");
        {
            let store = LocalStore::open(&path).unwrap();
            for id in ["new", "trained"] {
                store
                    .create_profile(id, id, "wedding", "raw", "color", &json!({}), None)
                    .unwrap();
            }
            store
                .set_profile_model("trained", &json!({"m": 1}), &json!({}))
                .unwrap();
            store
                .set_profile_status("trained", "training", None)
                .unwrap();
            store.add_job("j", "train").unwrap();
            store.set_job_running("j").unwrap();
        }
        let store = LocalStore::open(&path).unwrap();
        assert_eq!(store.job("j").unwrap().unwrap().status, "failed");
        assert_eq!(store.profile("new").unwrap().unwrap().status, "failed");
        assert_eq!(store.profile("trained").unwrap().unwrap().status, "ready");
    }
}
