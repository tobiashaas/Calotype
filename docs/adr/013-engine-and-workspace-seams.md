# ADR 013 — Two seams carry the port: Engine and Workspace

- **Status:** Accepted
- **Date:** 2026-11-29
- **Deciders:** Maintainer

## Context

ADR 009 ports the Python ML side to Rust module by module, checked against a yardstick, while
the maintainer keeps working with the server stack until the Rust side is done. ADR 008 makes
the app local. Today the Bridge core couples three things: `api_client` (HTTP to the Python
server), `outbox` (upload previews, submit, poll, map remote ids back to photos) and `db`
(SQLite cut by table). Folder mode (`folder`, `xmp`), the catalog reader (`catalog`) and the
plugin's automation channel (`automation`) sit next to them, each used directly by its callers.

The window (ADR 011) needs one view of Shoots and Photos whether they live in a Lightroom
catalog or in a folder, and the port needs a place where the Python pipeline can be swapped
for the Rust one without the rest of the Bridge noticing.

## Decision

Two seams, each with two real adapters:

1. **`Engine`** — runs one job (train, edit, cull) to its outcome:
   `run(job, progress) -> Outcome | JobFailure`.
   - `RemoteEngine`: today's server path; upload, submit, poll and id mapping move behind it.
   - `LocalEngine`: the Rust pipeline.
   The outbox only picks due jobs, calls `run` and stores the outcome. The same `Job` through
   both adapters is the **parity check** of ADR 009; the app stays usable at every step of
   the port because `RemoteEngine` remains until `LocalEngine` meets the yardstick.
2. **`Workspace`** — where Photos come from and where results go: Shoots, Photos of a Shoot,
   current Develop settings, writing results and labels.
   - `LightroomWorkspace`: reads the catalog (`catalog.rs`), writes through the plugin command
     channel (today's automation channel, made official and always on).
   - `FolderWorkspace`: scans folders, writes XMP sidecars.
   A Photo's status (open, applied by Calotype, corrected, accepted) is computed once in Rust
   from the Workspace and the Store, never in the window.

Behind them, deep modules without a trait (one real adapter each; tests use the same code,
SQLite in memory or a local model folder):

- **`edit`** (crate `calotype-edit`, no I/O): `plan_edit(request, profile, photos)` and
  `train(photos, options)` over feature vectors — serializer, `compose`, Ridge, gradient
  boosting, Shoot calibration, Series, the white-balance rule. Tested against the frozen
  yardstick fixtures.
- **`Models`** (crate `calotype-models`): `session(name)` hides download, SHA-256, cache and
  the execution provider (DirectML / CPU, later CoreML); `features::extract` and the Restore
  tile runner build on it.
- **`Store`**: the local SQLite store with domain-shaped methods (`latest_result`,
  `training_photos`, `finish_shoot` …), so rules like the no-self-learning guard live in one
  place.

The window is a second client of the Bridge's local API next to the plugin, contract first
(`plugin-bridge-api.yaml`), with progress as server-sent events.

## Consequences / trade-offs

- Positive: the port is incremental and measurable; the outbox, server routes and window do not
  change when the engine does; Lightroom and folder mode look the same to the window.
- Negative / risks: `RemoteEngine` keeps the HTTP code alive until the end of the port; the
  `Workspace` interface must cover the plugin's asynchronous writes (a write is done when the
  plugin reports it, not when it is queued).
- Order: (1) introduce `Engine` with `RemoteEngine` only — a refactor, no behaviour change;
  (2) freeze the yardstick; (3) build `edit` piece by piece with parity tests; (4) switch on
  `LocalEngine`; then `Workspace` and the window's API.
