//! The plugin channel: commands for Lightroom from the window (and, opt-in, from end-to-end
//! tests).
//!
//! Lightroom cannot be driven from outside, but the plugin can poll: the window puts a command
//! here, the plugin fetches it (`GET /v1/plugin/next`), runs it in Lightroom with the same code
//! the menu items use, and posts the result back.
//!
//! Safety: loopback + token like every `/v1` call, and only fixed lists of commands — no code
//! is ever executed from a command. The window's commands ([`PLUGIN_COMMANDS`]) are always on;
//! the test commands ([`TEST_COMMANDS`]: write settings, probe Develop …) only with
//! `"automation": true` in bridge.json — the Bridge and the plugin both check.

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;

use serde::Serialize;
use serde_json::Value;

use crate::db::now;

/// Commands the window may send (AutomationCommands.lua: `Commands.PLUGIN`).
pub const PLUGIN_COMMANDS: &[&str] = &[
    "ping",
    "folders",
    "folder_photos",
    "thumbnails",
    "select",
    "apply",
    "train",
    "look_presets",
];

/// Seconds without a poll after which the plugin counts as gone (it polls every 2 s).
pub const PLUGIN_GONE_SECS: i64 = 10;

/// The plugin runs one command at a time and does not poll meanwhile: while a command runs,
/// its progress and result are the signs of life, and it may stay silent this long (reading
/// a large Shoot reports no progress) before the plugin counts as gone.
pub const PLUGIN_BUSY_GONE_SECS: i64 = 600;

/// Finished commands are kept this long for their sender to read the result.
const KEEP_DONE_SECS: i64 = 600;

/// Commands only for end-to-end tests (`"automation": true`).
pub const TEST_COMMANDS: &[&str] = &[
    "list_photos",
    "develop_settings",
    "set_develop_settings",
    "straighten_probe",
    "cull",
    "remove_cull_set",
    "retouch_state",
    "remove_retouch",
    "mask_probe",
    "set_mask_strength",
    "virtual_copies",
    "fresh",
];

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Command {
    pub id: u64,
    pub command: String,
    pub args: Value,
    /// pending → running (picked up by the plugin) → done
    pub status: String,
    pub ok: Option<bool>,
    pub result: Option<Value>,
    /// While running: what the plugin last reported (`done`, `total`, `caption`).
    pub progress: Option<Value>,
    pub created_at: i64,
    pub finished_at: Option<i64>,
}

#[derive(Default)]
struct Inner {
    next_id: u64,
    pending: VecDeque<u64>,
    commands: HashMap<u64, Command>,
    plugin_last_poll: Option<i64>,
}

#[derive(Default)]
pub struct AutomationQueue {
    inner: Mutex<Inner>,
    /// Woken whenever a command finishes, for [`AutomationQueue::run`].
    finished: tokio::sync::Notify,
}

/// Why a command the Bridge sent to Lightroom brought no result.
#[derive(Debug, thiserror::Error)]
pub enum ChannelError {
    #[error("Lightroom is not connected (open Lightroom Classic with the Calotype plugin)")]
    NotConnected,
    #[error("Lightroom: {0}")]
    Failed(String),
    #[error("Lightroom did not answer within {0} s")]
    Timeout(u64),
}

impl AutomationQueue {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Queue a command; test commands only when `tests` (automation on).
    pub fn enqueue(&self, command: &str, args: Value, tests: bool) -> Result<Command, String> {
        let known =
            PLUGIN_COMMANDS.contains(&command) || (tests && TEST_COMMANDS.contains(&command));
        if !known {
            return Err(format!(
                "unknown command {command:?}; known: {}",
                if tests {
                    [PLUGIN_COMMANDS, TEST_COMMANDS].concat().join(", ")
                } else {
                    PLUGIN_COMMANDS.join(", ")
                }
            ));
        }
        let mut inner = self.lock();
        let cutoff = now() - KEEP_DONE_SECS;
        inner
            .commands
            .retain(|_, c| c.finished_at.is_none_or(|t| t >= cutoff));
        inner.next_id += 1;
        let cmd = Command {
            id: inner.next_id,
            command: command.to_string(),
            args,
            status: "pending".into(),
            ok: None,
            result: None,
            progress: None,
            created_at: now(),
            finished_at: None,
        };
        inner.pending.push_back(cmd.id);
        inner.commands.insert(cmd.id, cmd.clone());
        Ok(cmd)
    }

    /// Next pending command for the plugin (marked running), or None.
    pub fn next(&self) -> Option<Command> {
        let mut inner = self.lock();
        inner.plugin_last_poll = Some(now());
        let id = inner.pending.pop_front()?;
        let cmd = inner.commands.get_mut(&id)?;
        cmd.status = "running".into();
        Some(cmd.clone())
    }

    pub fn finish(&self, id: u64, ok: bool, result: Value) -> Option<Command> {
        let done = {
            let mut inner = self.lock();
            inner.plugin_last_poll = Some(now());
            let cmd = inner.commands.get_mut(&id)?;
            cmd.status = "done".into();
            cmd.ok = Some(ok);
            cmd.result = Some(result);
            cmd.finished_at = Some(now());
            cmd.clone()
        };
        self.finished.notify_waiters();
        Some(done)
    }

    /// Send a window command to Lightroom from the Bridge itself and wait for its result (the
    /// Bridge asks Lightroom, ADR 013 update 2026-11-30).
    pub async fn run(
        &self,
        command: &str,
        args: Value,
        timeout_secs: u64,
    ) -> Result<Value, ChannelError> {
        if !self.plugin_connected() {
            return Err(ChannelError::NotConnected);
        }
        let cmd = self
            .enqueue(command, args, false)
            .map_err(ChannelError::Failed)?;
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(timeout_secs);
        loop {
            // Register before checking, so a finish between the check and the wait is not lost.
            let notified = self.finished.notified();
            if let Some(done) = self.get(cmd.id).filter(|c| c.status == "done") {
                let result = done.result.unwrap_or(Value::Null);
                return if done.ok == Some(true) {
                    Ok(result)
                } else {
                    Err(ChannelError::Failed(
                        result["error"].as_str().unwrap_or("failed").to_owned(),
                    ))
                };
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                return Err(ChannelError::Timeout(timeout_secs));
            }
        }
    }

    /// The plugin's progress on a running command (shown by the window).
    pub fn set_progress(&self, id: u64, progress: Value) -> Option<Command> {
        let mut inner = self.lock();
        inner.plugin_last_poll = Some(now());
        let cmd = inner.commands.get_mut(&id)?;
        if cmd.status == "running" {
            cmd.progress = Some(progress);
        }
        Some(cmd.clone())
    }

    pub fn get(&self, id: u64) -> Option<Command> {
        self.lock().commands.get(&id).cloned()
    }

    /// The plugin gave a sign of life — a poll, a progress report, a result — within the last
    /// [`PLUGIN_GONE_SECS`], or within [`PLUGIN_BUSY_GONE_SECS`] while it runs a command (it
    /// does not poll then).
    pub fn plugin_connected(&self) -> bool {
        let inner = self.lock();
        let busy = inner.commands.values().any(|c| c.status == "running");
        let limit = if busy {
            PLUGIN_BUSY_GONE_SECS
        } else {
            PLUGIN_GONE_SECS
        };
        inner.plugin_last_poll.is_some_and(|t| now() - t <= limit)
    }

    /// Seconds since the plugin's last sign of life (None: never).
    pub fn plugin_idle_secs(&self) -> Option<i64> {
        self.lock().plugin_last_poll.map(|t| now() - t)
    }
}

/// Longest side of a thumbnail the window gets; Lightroom answers `requestJpegThumbnail` with
/// far larger previews (~290 KB each, measured), which a grid of thousands cannot hold.
pub const THUMBNAIL_SIDE: u32 = 400;

/// A `thumbnails` result with every preview scaled down to [`THUMBNAIL_SIDE`] and re-encoded
/// (~10x smaller). A preview that cannot be decoded is left as it came.
pub fn shrink_thumbnails(mut result: Value) -> Value {
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine as _;
    let Some(map) = result.get_mut("thumbnails").and_then(Value::as_object_mut) else {
        return result;
    };
    for value in map.values_mut() {
        let Some(smaller) = value
            .as_str()
            .and_then(|b64| STANDARD.decode(b64).ok())
            .and_then(|jpeg| image::load_from_memory(&jpeg).ok())
            .and_then(|img| {
                let img = if img.width().max(img.height()) > THUMBNAIL_SIDE {
                    img.thumbnail(THUMBNAIL_SIDE, THUMBNAIL_SIDE)
                } else {
                    img
                };
                let mut out = Vec::new();
                image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 82)
                    .encode_image(&img.to_rgb8())
                    .ok()?;
                Some(STANDARD.encode(out))
            })
        else {
            continue;
        };
        *value = Value::String(smaller);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn commands_flow_through_in_order() {
        let q = AutomationQueue::default();
        assert!(!q.plugin_connected());
        assert!(q.enqueue("rm -rf", json!({}), true).is_err());
        let a = q.enqueue("ping", json!({}), false).unwrap();
        let b = q.enqueue("list_photos", json!({"limit": 5}), true).unwrap();
        assert_eq!(q.next().unwrap().id, a.id);
        assert_eq!(q.get(a.id).unwrap().status, "running");
        q.set_progress(a.id, json!({"done": 1, "total": 4}))
            .unwrap();
        assert_eq!(
            q.get(a.id).unwrap().progress,
            Some(json!({"done": 1, "total": 4}))
        );
        q.finish(a.id, true, json!({"lr": "15.1"})).unwrap();
        q.set_progress(a.id, json!({"done": 9})).unwrap();
        assert_eq!(
            q.get(a.id).unwrap().progress,
            Some(json!({"done": 1, "total": 4})),
            "not after done"
        );
        assert_eq!(q.get(a.id).unwrap().result, Some(json!({"lr": "15.1"})));
        assert_eq!(q.next().unwrap().id, b.id);
        assert!(q.next().is_none());
        assert_eq!(q.plugin_idle_secs(), Some(0));
        assert!(q.plugin_connected());
    }

    /// The plugin's `Commands.PLUGIN` must list exactly the Bridge's window commands, else the
    /// Bridge refuses what the plugin could run (found when `folder_photos` was added to one).
    #[test]
    fn window_commands_match_the_plugin() {
        let lua = include_str!("../../../lr-plugin/Calotype.lrplugin/AutomationCommands.lua");
        let start = lua
            .find("Commands.PLUGIN = {")
            .expect("Commands.PLUGIN in the plugin");
        let block = &lua[start..start + lua[start..].find('}').unwrap()];
        let mut plugin: Vec<&str> = block
            .split(['{', ',', '\n'])
            .filter_map(|part| part.trim().strip_suffix("= true"))
            .map(str::trim)
            .collect();
        let mut bridge = PLUGIN_COMMANDS.to_vec();
        plugin.sort_unstable();
        bridge.sort_unstable();
        assert_eq!(plugin, bridge);
    }

    #[test]
    fn thumbnails_are_scaled_down() {
        use base64::engine::general_purpose::STANDARD;
        use base64::Engine as _;
        let img = image::RgbImage::from_fn(1600, 1067, |x, y| {
            image::Rgb([(x % 251) as u8, (y % 241) as u8, 90])
        });
        let mut jpeg = Vec::new();
        img.write_to(
            &mut std::io::Cursor::new(&mut jpeg),
            image::ImageFormat::Jpeg,
        )
        .unwrap();
        let result = json!({ "thumbnails": { "a": STANDARD.encode(&jpeg), "b": "not base64 !" } });
        let small = shrink_thumbnails(result);
        let out = STANDARD
            .decode(small["thumbnails"]["a"].as_str().unwrap())
            .unwrap();
        let back = image::load_from_memory(&out).unwrap();
        assert_eq!((back.width(), back.height()), (400, 267));
        assert!(out.len() < jpeg.len() / 4);
        assert_eq!(
            small["thumbnails"]["b"], "not base64 !",
            "undecodable left as it was"
        );
    }

    #[tokio::test]
    async fn the_bridge_waits_for_lightroom_s_answer() {
        let q = std::sync::Arc::new(AutomationQueue::default());
        assert!(matches!(
            q.run("folders", json!({}), 1).await,
            Err(ChannelError::NotConnected)
        ));
        q.next(); // the plugin polls
        let plugin = {
            let q = q.clone();
            tokio::spawn(async move {
                loop {
                    if let Some(cmd) = q.next() {
                        q.finish(cmd.id, true, json!({"folders": [1]}));
                        break;
                    }
                    tokio::task::yield_now().await;
                }
            })
        };
        let r = q.run("folders", json!({}), 5).await.unwrap();
        assert_eq!(r, json!({"folders": [1]}));
        plugin.await.unwrap();

        // Refused in Lightroom: the plugin's error message.
        let failing = {
            let q = q.clone();
            tokio::spawn(async move {
                loop {
                    if let Some(cmd) = q.next() {
                        q.finish(cmd.id, false, json!({"error": "no folder X"}));
                        break;
                    }
                    tokio::task::yield_now().await;
                }
            })
        };
        let err = q.run("folder_photos", json!({}), 5).await.unwrap_err();
        assert!(err.to_string().contains("no folder X"));
        failing.await.unwrap();
    }

    /// A long command (apply, train, reading a large Shoot) keeps the plugin from polling:
    /// Lightroom still counts as connected, and the next command is queued, not refused.
    #[test]
    fn lightroom_stays_connected_while_a_command_runs() {
        let q = AutomationQueue::default();
        let cmd = q.enqueue("apply", json!({}), false).unwrap();
        q.next();
        let ago = |q: &AutomationQueue, secs: i64| {
            q.lock().plugin_last_poll = Some(now() - secs);
        };
        ago(&q, PLUGIN_GONE_SECS + 5);
        assert!(q.plugin_connected(), "busy, not gone");
        ago(&q, PLUGIN_BUSY_GONE_SECS + 5);
        assert!(!q.plugin_connected(), "silent too long: gone");
        q.set_progress(cmd.id, json!({"done": 1})).unwrap();
        assert!(q.plugin_connected(), "progress is a sign of life");
        ago(&q, PLUGIN_GONE_SECS + 5);
        q.finish(cmd.id, true, json!({})).unwrap();
        assert!(q.plugin_connected(), "so is a result");
        ago(&q, PLUGIN_GONE_SECS + 5);
        assert!(!q.plugin_connected(), "idle and silent: gone");
    }

    #[test]
    fn test_commands_need_automation() {
        let q = AutomationQueue::default();
        let err = q
            .enqueue("set_develop_settings", json!({}), false)
            .unwrap_err();
        assert!(err.contains("unknown command") && !err.contains("set_develop_settings,"));
        assert!(q.enqueue("set_develop_settings", json!({}), true).is_ok());
        assert!(q.enqueue("folders", json!({}), false).is_ok());
    }
}
