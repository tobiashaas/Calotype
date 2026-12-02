# CLAUDE.md — Calotype

> **Convention:** Keep this file up to date. After every session that changes architecture,
> adds endpoints, or completes a phase — update the relevant sections here and in `TODO.md`.

## Project Overview

Calotype — *an open darkroom that learns your style* — is an open-source system for AI-assisted
editing, culling, retouch and straightening, inside Lightroom Classic and on plain RAW + XMP
folders (renamed from LR-FrameFlow, see ADR 006; website `calotype.xyz`, repo
`github.com/tobiashaas/Calotype`). It uses an async job-orchestration architecture:

1. **LR Plugin** (Lua, `apps/lr-plugin/Calotype.lrplugin`) — Lightroom Classic SDK, only UI; DE/EN
2. **Bridge** (Rust, `apps/bridge/`) — local service on 127.0.0.1 (previews, outbox, XMP, presets, `calotype-folder`) + Tauri desktop shell
3. **API** (FastAPI, `services/api/`) — thin HTTP gateway, returns 202 immediately, no blocking
4. **Workers** (`services/workers/`) — four independent workers: feature, train, inference, cull
5. **Shared Libs** (`libs/`) — domain, persistence, queue, observability, inference-pipeline, edit-serializer, culling, io, worker-runtime

---

## Current Implementation Status

| Phase | Status | Summary |
|-------|--------|---------|
| Phase 1 — Domain Foundation | ✅ Done | DB models (Photo, Profile, FeatureVector, EditResult), migrations 002–006, API endpoints |
| Phase 2 — Real Data Flow | ✅ Done | Workers download/upload MinIO, feature extraction, model artifact lifecycle |
| Phase 3 — Real ML Pipeline | ✅ Done | Pillow histogram features (128-dim), Ridge regression, joblib serialization |
| Phase 4 — Production Hardening | ✅ Done | Redis AOF, stuck-job reaper, at-least-once, heartbeat, CI lint+tests, contracts, JSON logs, rate limiting |
| Phase 5 — Bridge & Plugin | ✅ Done | Bridge, LR plugin, folder mode (RAW+XMP); automated end-to-end tests in real Lightroom 15.6 (`tools/lr_e2e/`: apply, train, straighten, culling, retouch); open: tray mode, JPEG/TIFF smoke test, more RAW formats |
| Phase 6 — Culling | ✅ First version | Cull job end to end (plugin menu → Bridge → API → `cull_worker` → collections Keep / Check / Sort out in Lightroom): learns from the stars/flags among the selected photos, else starter rules; verified in Lightroom 15.6 (80 photos in 14 s, 85 % agreement with existing stars). Measured against a photographer's real exports: ROC-AUC 0.654 — see ADR 005 |

| Phase 7 — Retouch, looks, straighten | ✅ Done | AI-mask retouch via presets + `updateAISettings`; eighteen own looks (CC0, one with Lightroom 16 glow) installed by the Bridge; straighten with Lightroom-exact crop — all verified in Lightroom |
| Next | 🔜 | **The Calotype app** ([`docs/plan/desktop-app.md`](docs/plan/desktop-app.md), ADR 008–012): local-only, Rust-only Bridge with a Svelte window — Phase 0 wireframes + frozen yardstick, Phase 1 Edit ported to Rust, Phase 2 window, Phase 3 Windows release; then Culling, Restore, Library, macOS, folder mode in the window + Linux |

See `TODO.md` for the detailed task breakdown.

---

## Monorepo Layout

```
apps/
  bridge/              # Rust workspace: core/ (axum local API, SQLite outbox, previews, XMP, presets, calotype-folder) + src-tauri/ (desktop shell) + ui/
  lr-plugin/           # Calotype.lrplugin (Lua 5.1): Train / Apply (+ straighten, retouch) / Cull / Bridge status; tests/run.lua with faked SDK
packages/
  contracts/           # OpenAPI spec + JSON Schemas (source of truth for contracts)
  domain-types/        # Optional shared DTOs (placeholder)
libs/
  domain/              # JobKind, JobStatus, ProfileStatus enums — no infra deps
  persistence/         # SQLAlchemy ORM: Job, Photo, Profile, FeatureVector, EditResult, CullResult
  queue/               # Redis Lists publisher/consumer + DLQ
  observability/       # get_logger() — stdlib logging wrapper
  inference-pipeline/  # versioned features, models (boosting/Ridge), model registry, straighten
  edit-serializer/     # internal params ↔ Lightroom develop settings (names, ranges), style layer
  culling/             # culling features (sharpness, faces, expressions, series, people) + rules + learned scorer
  io/                  # Blob store: previews + models in S3 (or memory), owns the key layout (ADR 007)
  worker-runtime/      # The loop around every worker: envelope, DLQ, job status, heartbeat, reaper; FeatureStore (ADR 007)
services/
  api/                 # FastAPI: all routes (photos, profiles, jobs, results)
  workers/
    feature_worker/    # calotype:jobs:feature → extract features → calotype:jobs:inference
    train_worker/      # calotype:jobs:train → train model (boosting; < 30 photos Ridge) → Profile READY
    inference_worker/  # calotype:jobs:inference → run inference → EditResult
    cull_worker/       # calotype:jobs:cull → culling features (cached in photos.analysis) → CullResult
infra/
  compose/             # docker-compose.yml: Postgres 16+pgvector, Redis 7, RustFS (S3)
  migrations/          # Alembic migrations (001–017)
presets/               # own looks + retouch presets (generated by tools/presets/build.py, CC0)
tools/
  eval/                # offline benchmarks (hold-out, model lab, culling vs. real decisions, straighten)
  lr_e2e/              # end-to-end tests in a real Lightroom through the opt-in automation channel
  presets/             # preset generator
  restore/             # prototype of the pixel step (sharpen, denoise, upscale 2x): training, ONNX export, reference runner — not wired into the product, own environment (see its README)
docs/
  adr/                 # Architecture Decision Records
  plan/                # mvp.md — phased plan
scripts/
  validate_contracts.py
TODO.md                # Completed + open work items — keep up to date
```

---

## Architecture Principles

- **API is fire-and-forget:** All endpoints return 202. Never add blocking work to the API.
- **Strict module import boundaries** (enforced per ADR-003):
  - `domain` imports nothing
  - `queue` imports: domain, pydantic, redis — owns the job requests / queue payloads (`payloads.py`) the API and the workers share
  - `persistence` imports: domain, sqlalchemy, psycopg
  - `io` imports: stdlib, boto3 — owns the blob store (S3 config, key layout, bucket creation)
  - `worker-runtime` imports: domain, persistence, queue, observability, io — imported by the workers only, never the API
  - `observability` imports: stdlib only
  - `inference-pipeline` imports: Pillow, numpy, scikit-learn, joblib, opencv-python-headless (YuNet face box) — no DB/Redis; owns the model registry (`models.py`)
  - `services/api` imports: domain, persistence, queue, io — NOT workers, NOT worker-runtime, NOT torch
  - `edit-serializer` imports: stdlib only
  - `culling` imports: inference-pipeline (model registry), numpy, Pillow, opencv-python-headless, mediapipe, scikit-learn — no DB/Redis; models only via the registry (SHA-256, `THIRD_PARTY_MODELS.md`)
  - `services/workers/*` import: domain, persistence, queue, observability, io, worker-runtime, inference-pipeline, edit-serializer; `cull_worker` also culling
  - **Workers CANNOT import `calotype_api`**
  - **API CANNOT import worker modules**
- **Versioned contracts:** Every queue message and API schema has a `schema_version` field. Never break existing schema versions; add new ones.
- **Tolerant reader:** request models ignore (and log) unknown *optional* fields instead of rejecting them — a newer Bridge must work with an older server. New *required* fields need a new schema version. (Found when an updated Bridge sent `lr_metadata` to a not-yet-restarted API: every upload failed with 422.)
- **Idempotency:** Use the `idempotency_key` DB column (unique partial index) for safe retries.
- **Photo upload is idempotent:** Uploading the same `lr_catalog_uuid` twice returns the existing record.

---

## Key Files

| File | Purpose |
|------|---------|
| `libs/domain/src/calotype_domain/jobs.py` | `JobKind` & `JobStatus` enums |
| `libs/domain/src/calotype_domain/profiles.py` | `ProfileStatus` enum |
| `libs/persistence/src/calotype_persistence/models.py` | All SQLAlchemy models |
| `libs/persistence/src/calotype_persistence/repositories/` | One repo file per model |
| `libs/persistence/src/calotype_persistence/stores.py` | `Store` interface (jobs, photos, profiles, feature vectors, edit/cull results) the API routes (`Depends(get_store)`) and the workers (`ctx.store()`) use; `SqlStore` = the repositories in one session, `store_scope(factory)` = one unit of work |
| `libs/persistence/src/calotype_persistence/memory.py` | `MemoryStore`: the same interface over real ORM records in dicts — for API and worker tests (`MemoryStore.scope` stands in for `store_scope`); `tests/test_store_contract.py` runs one suite against both (Postgres only with `CALOTYPE_TEST_DATABASE_URL`) |
| `libs/worker-runtime/src/calotype_worker_runtime/runner.py` | `Worker`, `run_worker`, `process_one`, `JobContext`: envelope / wrong kind / payload → DLQ, RUNNING → COMPLETED or FAILED (reason + failure code, worker's `on_failure`), progress, heartbeat, reaper, Redis retry (ADR 007); tests on `fakeredis` + `MemoryStore` + `MemoryBlobStore` |
| `libs/worker-runtime/src/calotype_worker_runtime/features.py` | `FeatureStore.vector(store, photo, version)`: stored vector, or computed from the preview and stored (never a zero vector) — feature + train worker |
| `libs/worker-runtime/src/calotype_worker_runtime/reaper.py` | Stuck-job reaper over the `Store`: RUNNING jobs without progress for 10 min back to their first queue, per owned job kind |
| `libs/io/src/calotype_io/blobs.py` | `BlobStore` (`preview`, `put_preview`, `model`, `put_model`), `S3BlobStore.from_env()` (S3_* env, defaults `127.0.0.1:9000` / `calotype-photos`), `MemoryBlobStore`; the key layout `photos/{id}.jpg`, `models/{profile}/model-{version}.joblib` |
| `libs/inference-pipeline/src/calotype_inference_pipeline/features.py` | `extract_features()` — 128-dim histogram |
| `libs/inference-pipeline/src/calotype_inference_pipeline/model.py` | `train_model()` / `run_inference()` |
| `libs/edit-serializer/src/calotype_edit_serializer/sliders.py` | `from_lightroom()` / `to_lightroom()` — LR names, ranges, RAW vs JPEG white balance |
| `libs/queue/src/calotype_queue/envelope.py` | `JobEnvelopeV1` — canonical queue message |
| `libs/queue/src/calotype_queue/payloads.py` | **One source per request field**: `TrainJobRequestV1` / `TrainPayloadV1` (+ `retrain`), `EditJobRequestV1` = `EditPayloadV1` (the rule "profile_id, or learn_from_edits + format_type"), `CullJobRequestV1` = `CullPayloadV1`; the API validates with them, the workers read `envelope.payload` through them; tolerant (unknown fields ignored). `libs/queue/tests/test_payloads.py` keeps the JSON schemas equal to them |
| `libs/domain/src/calotype_domain/failures.py` | `FailureCode` + `JobFailure` exceptions (`ProfileNotReadyError`, `TooFewPhotosError`; `NoExamplesError` in `plan.py`); workers store `failure_code(exc)` in `jobs.failure_code` |
| `libs/queue/src/calotype_queue/constants.py` | Queue keys: `calotype:jobs:train`, `:feature`, `:inference`, `:cull` |
| `libs/queue/src/calotype_queue/publisher.py` | `enqueue()`, `forward_to_inference()` |
| `libs/queue/src/calotype_queue/consumer.py` | `blpop_envelope()`, `push_dead_letter()` |
| `services/api/src/calotype_api/main.py` | FastAPI app + all routes |
| `services/api/src/calotype_api/schemas.py` | Pydantic request/response models |
| `services/api/src/calotype_api/deps.py` | FastAPI dependencies (store over a DB session, publisher, blob store) — tests override them via `app.dependency_overrides` (`MemoryStore`, `MemoryBlobStore`), never by patching import paths |
| `services/api/src/calotype_api/storage.py` | `blob_store()`: the `S3BlobStore` from the environment |
| `packages/contracts/openapi/bridge-api.yaml` | OpenAPI spec (Bridge ↔ API contract) |
| `packages/contracts/openapi/plugin-bridge-api.yaml` | OpenAPI spec (LR plugin ↔ Bridge, local, `X-Calotype-Token`) |
| `apps/bridge/ui/` | The window (ADR 011): Svelte 5 + TS, a client of the Bridge's local API like the plugin (`src/lib/api.ts`; address + token from the Tauri command `bridge_endpoint`, CORS only for the window's origins `server::WINDOW_ORIGINS`); header with Shoots / Profiles / Looks / Settings (wireframe 3b, no sidebar); Shoots (catalog folders via the plugin command `folders`), a Shoot (`/v1/shoots/photos`: grid with Lightroom's previews via `thumbnails`, the Bridge's state per photo, apply, Finish with the Bridge's learning plan `/v1/shoots/plan`, progress mirrored from Lightroom), Profiles (list, rename, delete) and Settings (`GET /v1/status`); the window decides nothing itself; texts in `src/lib/strings.ts` |
| `apps/bridge/core/src/outbox.rs` | Background loop: preview → `engine.prepare` → `engine.submit` → `engine.check`; owns the SQLite queue, retries / backoff and offline or broken photos |
| `apps/bridge/edit/` | Crate `calotype-edit` (ADR 009 / 013): the edit pipeline in Rust, pure (no I/O) — so far `sliders` (Lightroom names, clamping, Python's round-half-to-even), `edits` (edited photos, no self-learning, training targets), `style`, `masks` (retouch kinds read from `presets/retouch/retouch.json`), `compose`, `models` (Ridge < 30 photos, recipe constants, the white-balance rule; serde model) and `gbdt` (scikit-learn's HistGradientBoostingRegressor rebuilt — predictions equal Python's to 1e-16), `linear` (StandardScaler, Ridge, Cholesky), `shoot` (calibration: same / mean / blend / blend+scene), `series` (consistent series), `straighten` (tilt from segments, crop keys), `plan` (`plan_edit`: the whole edit job); `tests/parity.rs` checks every case of `tools/parity/fixtures` — the complete edit logic matches Python |
| `apps/bridge/models/` | Crate `calotype-models`: model store (same registry and cache folder as Python, SHA-256 checked downloads), features `histogram-v1` / `histstats-face-v2` with the `image` crate (within ~0.001 of Python on real previews; profiles are retrained on Rust features), YuNet faces through ONNX Runtime (`ort`, telemetry off) with OpenCV's `FaceDetectorYN` post-processing — same faces as Python on 30 / 30 previews; `examples/features_compare.rs` + `tools/parity/compare_features.py` compare on local photos. Building it on Windows needs the **VS 2022** Build Tools (the prebuilt static ONNX Runtime does not link with VS 2019) |
| `apps/bridge/core/src/local.rs`, `local_store.rs` | The **local engine** (ADR 008 / 013, `bridge.json` `"engine": "local"`): train and edit jobs in the Bridge itself — features (`calotype-models`, version `histstats-face-v2-rs`), `plan_edit` / `train` (`calotype-edit`), state in `engine.sqlite3` (photos with vectors, profiles with serde models, train jobs merged on retrain, edit results for the no-self-learning guard, jobs). Answers like the server (profile JSON, failure codes). A train job's end settles job and Profile in one place (`run_train`; a stop during training is recovered on open); `submit` takes the outbox's idempotency key as its job id. Not yet local: culling (`not_supported`), straighten (no line detector). Switching engines prepares every photo again (`Db::use_engine`) |
| `apps/bridge/core/src/migrate.rs`, `bin/migrate.rs`, `tools/migrate/export_server.py` | Once from the server to the local engine (ADR 008): `export_server.py` writes a folder (`export.json` `server-export-v1`: profiles incl. failed / deleted with their ids, train jobs, photos by catalog UUID with settings + EXIF, edit results; `previews/<n>.jpg` from S3); `calotype-migrate <dir>` computes the Rust features on all cores, fills an empty `engine.sqlite3` and retrains every ready profile in Rust (models are never taken over) |
| `apps/bridge/core/src/shoot.rs`, `workspace.rs`, `markers.rs` | A Shoot for the window (ADR 013 update, ADR 014): `GET /v1/shoots/photos?path=` — the Bridge asks the `Workspace` (today `Lightroom`: plugin command `folder_photos` with the develop keys Rust names, `state_keys()`), the engine decides each Photo's state (open / applied / accepted / corrected / unsupported); `GET /v1/shoots/plan?path=&profile_id=` — the learning plan, per Photo none or a `Skip` reason, from `local::lesson`, the one rule training uses too (`the_learning_plan_is_what_training_learns_from`). `Marker` (label / rating 1–5) is the only accepted-marker rule: shoot state, plan and `queue_train` (the Bridge adds the photos carrying it to `accepted_lr_catalog_uuids`; a broken marker is 422). Local engine only (`ViewError::NotOnServerEngine`, code `not_on_server_engine`); the Bridge waits for Lightroom with `AutomationQueue::run` |
| `apps/bridge/core/src/shoot.rs` (`finish`), `db.rs` (`shoots`) | **Finish** is one operation of the Bridge: `POST /v1/shoots/finish {path, profile_id}` reads the Shoot once (`Workspace::shoot_photos(path, Detail::Full)`), decides the learning plan, registers the Photos that teach and inserts the train job over exactly those (accepted = the Marker's); the Finish (date, Profile, job, count) is kept in `bridge.sqlite3` `shoots` and answered with a Shoot's Photos and by `GET /v1/shoots/finished`. The window follows the job with `GET /v1/jobs/{id}` |
| `apps/bridge/core/src/workspace.rs` (`Workspace::Folder`), `shoot.rs` (`apply`, `undo`, `write_results`) | **Folder Shoots** (ADR 014) through the same seam as Lightroom ones: `POST /v1/shoots {path}` adds a folder (kept in `shoots.workspace`), and from then on `/v1/shoots/photos`, `/plan` and `/finish` read that path from disk (`folder::scan`, identity `folder::file_id`, a sidecar's label text as its colour — `markers::colour_name`). `POST /v1/shoots/apply` is computed and written by the Bridge: `folder::plan_apply`, an edit job carrying `folder_shoot`, and the outbox writes the results into the sidecars when the job ends (`outbox::written`, failure code `folder_write_failed`); `POST /v1/shoots/undo` restores the last run. `GET /v1/shoots` lists them. The window has the `api.ts` calls, no view yet |
| `apps/bridge/edit/src/plan.rs` (`EditRequest.fresh`, `EditPlan.no_result`) | The plan knows a Fresh start (nothing the Photos hold counts: no Example, no Own crop) and names every Photo without a result as `example` or `no_preview`; the local engine returns those rows (`no_result`) next to the results, the plugin reports each reason |
| `apps/bridge/core/src/engine.rs` (`ProfileAnswer`), `local.rs` (`TrainRequest`) | Profile upkeep answers in the Bridge's own type (the server's HTTP answer is converted once, the local engine builds none); the local engine reads a train request once into `TrainRequest` and fails with codes (`profile_not_found`, `invalid_request`) |
| `apps/bridge/core/src/folder.rs` | A folder Shoot's rules, used by `calotype-folder`: `plan_apply` (Example / target / kept — a sidecar Calotype wrote is told by `calotype:Profile`, `xmp::calotype_profile`), `registered_settings` (a target shows only its crop), `Run` (per-run backup of every sidecar in `.calotype/backup/<run>`) and `undo_last_run` (`calotype-folder undo <dir>`) |
| `apps/bridge/core/src/exif.rs` (`camera_record`) | The one place a Photo's EXIF snapshot is put together: the Workspace's values completed from the file (capture time, exposure settings, Measured colour temperature); the outbox calls it before `engine.prepare` |
| `apps/bridge/core/src/engine.rs` (`State`, `FAILURE_CODES`) | The one list of Photo states and of failure codes; tests in `shoot.rs` keep `ui/src/lib/api.ts`, `strings.ts` (`failure` = the window's hints per code) and `plugin-bridge-api.yaml` in step |
| `apps/bridge/core/src/engine.rs` | The `Engine` seam (ADR 013): `prepare` / `submit` / `check` a job; `RemoteEngine` = the server path (upload, idempotent submit, poll, server ids → catalog UUIDs, profile calls); the Rust `LocalEngine` joins as a second variant |
| `apps/bridge/core/src/server.rs` | Local API for the plugin (127.0.0.1:47600); train / edit / cull requests: typed only `schema_version` + `lr_catalog_uuids` (+ cull `catalog_path`), every other field passed to the server unchanged (`#[serde(flatten)]`) — a new server option needs no Bridge change (`every_server_request_field_passes_through_the_bridge`); a photo registration's unknown top-level fields are stored with the photo and forwarded into the upload metadata (`unknown_photo_fields_reach_the_server`) |
| `apps/bridge/core/src/preview.rs` | Unedited preview: smallest embedded RAW JPEG ≥ 1200 px (else largest) / original JPEG/TIFF, orientation applied; reads only the first 4 MB when the preview is there (CR3: 2.7x faster from USB, ~85 % less data over a NAS) |
| `apps/bridge/core/src/whitebalance.rs` | The camera's measured colour temperature from the RAW (Canon ColorData: CR2 MakerNotes, CR3 `CMT3` / `CTMD` track) → `exif_snapshot.wb_measured_kelvin`; a feature for temperature in shoot calibration |
| `apps/lr-plugin/Calotype.lrplugin/BridgeClient.lua` | Plugin → Bridge HTTP, reads `bridge.json` |
| `apps/bridge/core/src/exif.rs` | EXIF snapshot of a RAW for folder mode: capture time (Exif `DateTimeOriginal`, else IFD0 `DateTime`), ISO / shutter / aperture / exposure compensation (Exif IFD of TIFF RAWs incl. ORF / RW2, CR3 `CMT2`; IFDs beyond the first MiB through a window — Lightroom-saved DNGs), measured colour temperature; `examples/exif_check.rs` compares it with exiftool on real files |
| `apps/bridge/core/src/looks.rs` | A Look from a Lightroom / Camera Raw preset for folder mode (`apply --look`, `train --style`): `.xmp` file or installed preset name → `base_preset`, by the plugin's `LookPresets.lua` rules |
| `services/workers/inference_worker/src/calotype_inference_worker/plan.py` | **Edit plan**: `plan_edit(request, profile, photos)` — the edit job's domain logic (examples vs. targets, shoot calibration, as-shot handling, series smoothing, look / crop / mask precedence); `ShootPhoto`, `ExifSnapshot.from_snapshot` (the one EXIF parser), `EditProfile`, `EditRequest`. No Redis / DB / S3 — the worker loads and saves around it, `tools/eval/shoot_lab.py` / `shoot_pool.py` call it directly |
| `libs/edit-serializer/src/calotype_edit_serializer/compose.py` | `compose()`: prediction → profile preset or chosen Look → the shoot's look → straighten crop; a photo with its own crop keeps it (`kept_crop`) |
| `packages/contracts/json-schema/exif-snapshot-v1.schema.json` | The `exif_snapshot` keys the plugin, the Bridge and folder mode send |
| `apps/bridge/core/src/xmp.rs` | Read/write Adobe `crs:` XMP sidecars (ProcessVersion 15.4, `calotype:Profile`) |
| `apps/bridge/core/src/bin/folder.rs` | `calotype-folder train/apply/cull/profiles` — folder mode without Lightroom; `train --recursive --catalogs` reads whole archives |
| `apps/bridge/core/src/catalog.rs` | Read-only Lightroom catalog reader (`.lrcat`): develop settings (Lua table → XMP-like values), ratings, "edited" = last history step (exports ignored) neither import nor reset |
| `libs/inference-pipeline/src/calotype_inference_pipeline/shoot.py` | Shoot calibration: `calibrate()` learns the look from the selection's already edited photos — `same` for a slider two thirds of the examples share, else `blend` (half in-shoot ridge, half the three examples closest in content), and with capture times a photo within two minutes of an edited one takes its values (`blend+scene`) — white balance for ten minutes, exposure with a weight that fades with the time between; a profile's prediction, the camera's measured colour temperature and its exposure settings are extra features, not methods |
| `libs/inference-pipeline/src/calotype_inference_pipeline/series.py` | Consistent series: `smooth()` pulls exposure / white balance of photos close in time and alike together (edited examples fixed), `spread()` is the yardstick; edit request `consistent_series` |
| `libs/edit-serializer/src/calotype_edit_serializer/edits.py` | `edited_photos()`: which photos of a selection differ from its untouched state |
| `libs/culling/src/calotype_culling/scoring.py` | Series + explainable baseline (keep/uncertain/reject with reasons) |
| `libs/culling/src/calotype_culling/identity.py` | SFace face embeddings + grouping photos by person |
| `libs/inference-pipeline/src/calotype_inference_pipeline/straighten.py` | Tilt from the photo's own lines (keystone-aware) + Lightroom crop keys |
| `libs/culling/src/calotype_culling/cull.py` | `cull()`: learned from decided photos (≥ 8 per class) else rules; `decision_from_metadata` |
| `apps/lr-plugin/Calotype.lrplugin/CullPhotos.lua` | Menu: sort selected photos into collections (stars/flags untouched) |
| `apps/lr-plugin/Calotype.lrplugin/Retouch.lua` | AI-mask retouch: find our presets by correction name, snapshot, apply, `updateAISettings`, remove empty masks; the kinds come from the generated `RetouchKinds.lua` |
| `apps/lr-plugin/Calotype.lrplugin/Fresh.lua` | Start from zero: reset the selected photos (neutral sliders, curves, colors, crop, no masks) before a profile is applied; dated snapshot of the state before |
| `apps/bridge/core/src/presets.rs` | Embeds `presets/` and installs them into Camera Raw's settings folder on start |
| `tools/presets/build.py` | Generates the looks and retouch presets (CC0); its `RETOUCH` list is the one definition of the retouch kinds and also writes the manifest `presets/retouch/retouch.json`, `calotype_edit_serializer/retouch_kinds.py`, the plugin's `RetouchKinds.lua` and the kinds' German titles in `TranslatedStrings_de.txt` (a test fails when any is out of sync) |
| `tools/lr_e2e/retouch_check.py` | Retouch end-to-end in Lightroom (masks computed, own masks kept, no duplicates, restore) |
| `libs/edit-serializer/src/calotype_edit_serializer/masks.py` | Learned mask strengths: AI-mask kind per correction (subject, sky, background, skin, eyes, teeth — `AI_KINDS` from the generated `retouch_kinds.py`), `shared_masks()` = median local values the edited photos share |
| `tools/lr_e2e/mask_strength_check.py` | Learned mask strengths end-to-end in Lightroom (examples' subject mask → targets, computed, values exact, restore) |
| `tools/lr_e2e/cull_check.py` | Culling end-to-end in a real Lightroom (collections, nothing else touched, cleanup) |
| `tools/lr_e2e/straighten_check.py` | Straighten end-to-end in a real Lightroom (angle + crop arrive, own crops stay, restore) |
| `tools/eval/cull_lightroom.py` | Lightroom's assisted-culling scores vs. our features, measured against your own decisions in a catalog |
| `tools/eval/cull_report.py` | Culling prototype on a preview folder → local HTML contact sheet + timing |
| `THIRD_PARTY_MODELS.md` | Every downloaded model with license and SHA-256 — permissive only |
| `tools/eval/shoot_lab.py`, `shoot_pool.py` | Few-shot shoot calibration on a prepared pool through the production `plan_edit` (k examples spread over a shoot, the rest predicted, per slider and all together); `shoot_pool.py` builds a pool from the Bridge example `pool` (previews + a catalog's edits, read-only). Pools stay local |
| `tools/eval/synthetic.py` | Synthetic-rule test: make rule XMPs, score predictions vs. rule and vs. guessing |
| `apps/lr-plugin/Calotype.lrplugin/ApplyProfile.lua` | Apply dialog (profile, look, straighten, retouch); the flow itself is `Actions.apply` |
| `apps/lr-plugin/Calotype.lrplugin/TrainProfile.lua` | Train dialog: a new profile or "keep training" a ready one (`profile_id`), the photographer's marker for accepted photos (preselected from the profile), an import preset whose slider values become `untouched` (`LookPresets.placeholders`); the flow itself is `Actions.train` |
| `apps/lr-plugin/Calotype.lrplugin/Markers.lua` | Accepted photos: the marker choices of the train dialog (none / colour label / minimum stars) only; which photos carry the marker is decided by the Bridge (`markers.rs`) from the rating and label registered with each photo |
| `apps/lr-plugin/Calotype.lrplugin/ManageProfiles.lua` | Menu "Manage profiles": rename or delete (soft) a profile via the Bridge (`PATCH` / `DELETE /v1/profiles/{id}`) |
| `apps/lr-plugin/Calotype.lrplugin/LookPresets.lua` | The photographer's installed develop presets as a look (`base_preset` for train and apply); masks and nested settings left out, nothing stored in the project |
| `apps/lr-plugin/Calotype.lrplugin/Actions.lua` | Train / apply / cull without dialogs — shared by menu items and the automation channel |
| `apps/lr-plugin/Calotype.lrplugin/Automation.lua`, `AutomationCommands.lua`, `apps/bridge/core/src/automation.rs` | The **plugin channel**: the plugin polls `GET /v1/plugin/next` every 2 s while Lightroom runs (always; backs off when the Bridge is away) and runs whitelisted commands; the window sends them via `POST /v1/plugin/commands` (503 while Lightroom is not connected; `lightroom` in `/v1/status`). A running command keeps Lightroom connected (the plugin does not poll meanwhile; progress and results are signs of life, `PLUGIN_BUSY_GONE_SECS`). Window commands `PLUGIN_COMMANDS` / `Commands.PLUGIN` (ping, folders, folder_photos, thumbnails, select, apply, train, look_presets) always; test commands (`TEST_COMMANDS`: develop settings, probes …) only with `"automation": true` — checked by Bridge and plugin; `/v1/automation/*` stays for `tools/lr_e2e` |
| `docs/adr/006-rename-to-calotype.md` | Every name and how old installations migrate |
| `packages/contracts/json-schema/job-envelope-v1.schema.json` | Queue envelope schema |
| `packages/contracts/json-schema/photo-upload-v1.schema.json` | Photo upload metadata schema |
| `infra/compose/docker-compose.yml` | Local infra (Postgres, Redis, RustFS) |
| `infra/compose/.env` | Local port overrides (Postgres 5433, S3 9100) |
| `infra/migrations/versions/` | Migrations 001–017 (010 job progress + unique edit results, 011 `photos.analysis`, 012 `cull_results`, 013 `edit_results.profile_id` nullable, 014 learned mask strengths `profiles.retouch` / `edit_results.retouch`, 015 `edit_results.kept_crop`, 016 `jobs.failure_code`, 017 `profiles.accepted_marker` + `profiles.deleted_at`) |

---

## API Endpoints

| Method | Path | Description |
|--------|------|-------------|
| GET | `/health` | Health check |
| POST | `/v1/photos` | Upload JPEG preview + metadata (idempotent by `lr_catalog_uuid`) |
| GET | `/v1/profiles` | List all profiles (deleted ones hidden), each with its `accepted_marker` |
| GET | `/v1/profiles/{id}` | Get single profile with status (404 when deleted) |
| PATCH | `/v1/profiles/{id}` | `profile-update-v1`: rename (`name`) and/or change `accepted_marker` (null / `{"kind": "none"}` removes it); only the fields sent change |
| DELETE | `/v1/profiles/{id}` | Soft delete (`deleted_at`): hidden from the list, from apply (edit 422) and from retraining (404); jobs, results and the model artifacts in S3 stay; 204, again 204 |
| POST | `/v1/jobs/train` | Enqueue train job (creates Profile in DRAFT, returns `profile_id`); with `profile_id` retrains that profile (earlier photos + new, same id); `untouched` = a preset's placeholder values not to learn; `accepted_lr_catalog_uuids` = the selection's accepted photos (the API resolves them to `accepted` photo ids in the payload); `accepted_marker` = the photographer's marker, kept on the profile (a retrain without it keeps the profile's) |
| POST | `/v1/jobs/edit` | Enqueue edit job (profile must be READY, photo_ids must exist; without `profile_id`: `learn_from_edits` + `format_type`, the look comes from the selection's edited photos only) |
| GET | `/v1/jobs/{id}` | Get job status snapshot (incl. `profile_id`, short `failure_reason`, `failure_code` — `no_examples`, `profile_not_ready`, `too_few_photos`, `processing_error`) |
| GET | `/v1/jobs/{id}/result` | Get edit results (only when job is COMPLETED); per result `lr_settings`, `retouch`, `kept_crop` |
| POST | `/v1/jobs/cull` | Enqueue cull job (`cull-request-v1`: photo_ids; photos with stars/flags teach the scorer) |
| GET | `/v1/jobs/{id}/cull-result` | Culling decisions (bucket keep/uncertain/reject, score, reason, method) |

---

## Job Pipeline

```
Edit job:   API → calotype:jobs:feature → feature_worker → calotype:jobs:inference → inference_worker
Train job:  API → calotype:jobs:train   → train_worker   → COMPLETED
Cull job:   API → calotype:jobs:cull    → cull_worker    → CullResult → COMPLETED
```

Train flow detail:
1. API creates Profile (DRAFT) + Job, enqueues to `calotype:jobs:train`; a retrain merges the earlier jobs' photos, placeholders and accepted photos (`calotype_api.training.merged_training`)
2. `train_worker`: Profile → TRAINING (a retrain stays READY); per photo: **no self-learning** — a photo whose current settings still hold Calotype's latest `EditResult` for it (`edit_results.latest_for_photo`, any job and any profile: whichever profile set the values, they are not the photographer's) on the sliders that result set (`unchanged_since`, Lightroom precision) is skipped unless it is in `accepted`; a photo changed since is a Correction, one never edited a normal training photo; then `training_target` maps `lr_develop_settings` to internal params, leaving out sliders that hold a preset placeholder (`untouched`) — each slider learns only from photos that decided it; photos on the camera's white balance teach their Kelvin and are flagged as shot; computes the feature vector if missing (download preview from S3); photos without usable preview or settings are skipped; needs ≥ 3 usable photos; trains the current model (boosting, < 30 photos Ridge), saves `.joblib` to S3, Profile → READY

Edit flow detail:
1. API validates Profile is READY (if given) + all photo_ids exist, enqueues to `calotype:jobs:feature`
2. `feature_worker`: downloads JPEG from S3, extracts the feature vectors of every supported version, saves FeatureVector (skips photos whose preview is missing/undecodable — never stores zero vectors); measures the tilt once per photo (`photos.analysis.straighten`); forwards to `calotype:jobs:inference`
3. `inference_worker`: loads the photos (settings, feature vector, EXIF snapshot, analysis) and the profile, runs `plan_edit` (`plan.py`), saves one EditResult per planned photo. The plan: with `learn_from_edits` the selection's already edited photos (`edited_photos`) become examples: no result for them, the others are calibrated to the shoot (`shoot.calibrate`) and get the look settings the examples share (`shared_style`); without a profile only that calibration runs (current feature version, no model, no style layer, results without `profile_id`); loads `.joblib` from S3 (missing artifact → job FAILED), predicts 10 params per photo, composes the develop settings with `compose` (clamped LR keys, style layer, the shoot's look and — if the request has `straighten: true` and the photo has clear reference lines — Lightroom crop keys, left out with `kept_crop: true` when the photo has its own crop); upserts EditResult (one per photo and job); photos without feature vector get no result
4. Workers touch `jobs.last_progress_at` per photo; the reaper re-runs only jobs without progress for 10 min, each kind from its first queue (edit → feature, train → train, cull → cull)

Cull flow detail: `cull_worker` computes the culling features once per photo (cached in `photos.analysis.cull`), takes the decisions from `lr_metadata` (pick flag, else 4–5 ★ keep / 1–3 ★ not), learns with ≥ 8 per class else uses the rules, upserts one CullResult per photo (bucket, score, reason, method). The plugin turns them into collections *Calotype > Culling <date> > Keep / Check / Sort out*; `calotype-folder cull` writes a color label + `calotype:Cull` into the sidecar.

On error at any stage: Job → FAILED with `failure_reason` (text) and `failure_code` (from the exception, `calotype_domain.FailureCode`), envelope pushed to `{queue}:dlq`. Workers read the payload through `calotype_queue.payloads`; one that does not validate goes to the DLQ as `invalid_payload`. All of this — and RUNNING / COMPLETED, progress, heartbeat, reaper — is `calotype_worker_runtime` (`run_worker`); each worker's `cli.py` is only its handler (ADR 007).

---

## ML Pipeline

- **Feature versions** (one vector per photo *and* version, migration 009; `compute_features(bytes, version)`):
  - `histogram-v1`: 128 floats — R/G/B/Brightness histograms, 32 bins each (old profiles)
  - `histstats-face-v2` (**current**): v1 + 20 tone/color stats + 5 face values (YuNet largest face: brightness, color) = 153 floats
- **Models** (artifact records `feature_version`; inference uses exactly that version, refuses wrong vector sizes):
  - v1: `MultiOutputRegressor(Ridge)` + `StandardScaler` (`ridge_v1`)
  - v2: `HistGradientBoostingRegressor` per slider (`gbr_v2`); < 30 photos → Ridge (`ridge_v2`)
- **Benchmark** (1,837 edited Canon R6 photos from another tool, 367 held out, end-to-end through the pipeline): v1 → v2: exposure MAE 0.33 → 0.20 EV, temperature 258 → 163 K, all sliders within tolerance 14 % → 32 % (`tools/eval/holdout.py`, `model_lab.py`)
- **More internal yardsticks** (2026-11-07, other tools' edits, never shipped): through real Lightroom (`tools/lr_e2e/train_eval.py`) R6 33 % all-within (exposure 54 %, temperature 58 %); wedding (Aftershoot look, 620/155) 54 %; kindergarten portraits vs. Neurapix (495/123, edits exported from the catalog, `calotype-folder train --sidecars`) 49 %, exposure 88 %
- **Straighten** (`straighten.py`): only nearly plumb verticals and long horizons vote, keystone modelled (lean grows with distance from the centre, tilt = value at the centre); < 5 agreeing lines or no lines on both sides → no rotation. Crop = largest aspect-keeping rectangle, stored like Lightroom: corners of the rotated rectangle in the unrotated sensor frame (verified in Lightroom via `straighten_probe`). Rotates 3–6 % of event/wedding photos; there median 0.2–0.3° from another tool's angle (never rotating: 0.6–0.7°). Plugin keeps photos with an own crop.
- **Rust vs. Python** (`tools/eval/engine_holdout.py` + example `engine_holdout`, 2026-11-29): same split, same targets, each engine its own features — Marryween 1,300 train / 321 held out in blocks: all within 39.6 % (Python) vs. 38.9 % (Rust), exposure MAE 0.198 vs. 0.203 EV; Rust trains in 25 s
- **Honest benchmark note:** random splits put near-identical neighbours into training. By contiguous blocks R6 drops to 9 % all-within, across shoots (R6 → 5D) exposure keeps half of the gain over guessing, absolute white balance does not transfer (→ as-shot-relative target, TODO). A pooled base model from other shoots helps new users with few edits on white balance (R6: 14 → 32 % with 20 own photos)
- **Shoot calibration** (`shoot.py`, request `learn_from_edits`): a profile does not transfer the look to an unseen shoot (weddings and client jobs: model alone 0–1 % all sliders within tolerance); ~20 edited photos of the same shoot do (one client job: 12 %, 50 edits 22 %; weddings 3–33 %). Shoots where every photo is edited on its own stay hard (~1 %)
- **Culling** (`libs/culling`): Lightroom's assisted-culling scores (read from the open catalog by the Bridge → `lr_metadata.lr_culling`) are extra features of the learned scorer; ROC-AUC against a photographer's real exports (leave-one-group-out) rules 0.53 → learned 0.654 (series-relative expression features); learning from other shoots beats a few in-shoot ratings (10+10: 0.56)
- **Retouch:** presets `presets/retouch` add one AI-mask correction named `Calotype <id>`; plugin applies them with `applyDevelopPreset`, runs `photo:updateAISettings()`, removes masks with `ErrorReason`, keeps the user's masks, snapshot "Calotype: before". `applyDevelopSettings` with new masks hangs — never create masks that way; removing and adding masks must be separate transactions. Own values on a mask: apply the preset, compute, then change only the correction values of the existing mask with `applyDevelopSettings` (verified, `mask_probe`); a runtime preset (`addDevelopPresetForPlugin`) holding only a mask reset the white balance — don't. Settings from JSON go through `PhotoData.plainCopy` (Lightroom's deepCopy rejects metatables)
- **Learned mask strengths** (`masks.py`): the local values of the photographer's AI masks (median per kind used on ≥ half the photos) — per profile at training (`profiles.retouch`), per shoot with `learn_from_edits` (the examples' masks replace the profile's); returned as `retouch` per result, the plugin adds our mask of that kind (even unticked) and sets exactly those values (unused sliders 0). Yardstick (maintainer's catalog, another tool's per-photo subject masks): the shoot median is 3.9 slider points off the photo's own shadows (no mask: 16.5). Only the plugin path carries masks; folder mode / catalog reader not yet
- **White balance** (`model.py`): photos on the camera's white balance teach their Kelvin too. A profile whose training photos kept the camera's white balance (≥ 30 %, `AS_SHOT_SHARE`) keeps it on new photos — except in a **Scene the profile saw corrected**: a training photo with the photographer's own white balance taken within 10 min (`SCENE_SECONDS`; the artifact stores those capture times) and a prediction > 15 mired from the camera's Kelvin. Measured on 3 unseen weddings (`tools/eval/wb_decision.py`): per-photo without that gate 38 % vs. 67.6 % within 150 K — predicted Kelvin does not transfer to unseen light; on the Marryween hut it brought 2,624 → 491 K
- **Style layer:** profile `base_preset` adds the look (curve, HSL, grading, glow …) on top of each prediction (`calotype_edit_serializer.style`); with `learn_from_edits` the look the shoot's edited photos share (`shared_style`) wins over it. The plugin's "Look" popup takes one of the photographer's own Lightroom presets: at training it becomes the profile's `base_preset`, at apply (`base_preset` in the edit request) it replaces the profile's for that job and is used as by hand (`apply_preset`): its tone sliders too (many presets carry their look in contrast/highlights/whites), exposure and white balance per photo, a fixed-Kelvin preset shifting the predicted Kelvin by its mired offset from 5500 K. Third-party presets are never bundled — only the photographer's installed ones are read
- **Lightroom 16 (Nov 2026):** glow keys `Glow*` (verified via the SDK); history cleanup may hide edits from the catalog reader (TODO)
- **10 LR params predicted:** `exposure, temp, tint, contrast, highlights, shadows, whites, blacks, vibrance, saturation`
- **Minimum:** train worker refuses < 3 usable photos (Profile FAILED); `run_inference` raises on unreadable artifacts instead of returning zeros (zeros would reset the user's photos)
- **Output names:** model works with internal names (`exposure`, `temp` …); `libs/edit-serializer` maps to/from LR (`Exposure2012`, `Temperature`/`IncrementalTemperature` …)
- **Artifact path:** `models/{profile_id}/model-{feature_version}.joblib` in the S3 bucket

---

## Tech Stack

| Layer | Tech |
|-------|------|
| API | FastAPI 0.115+, Pydantic 2.10+, Uvicorn 0.32+ |
| Database | PostgreSQL 16 + pgvector, SQLAlchemy 2.0+, Alembic 1.14+ |
| Queue | Redis 7, redis-py 5.2+ |
| Object Storage | S3-compatible: RustFS 1.0 (Apache-2.0) in compose (MinIO publishes no community images anymore), boto3 1.35+ |
| Workers | Python 3.11+, blocking BLPOP loop |
| ML | scikit-learn 1.4+, Pillow 10+, numpy 1.26+, joblib 1.3+ |
| Desktop Bridge | Rust (axum 0.8, rusqlite, reqwest, image) + Tauri 2; window: Svelte 5 + TypeScript + Vite (`apps/bridge/ui`), Hugeicons (free) |
| LR Plugin | Lightroom Classic SDK (Lua) |
| Linting | Ruff 0.8+ |
| Testing | pytest 8+ |
| CI | GitHub Actions (`.github/workflows/ci.yml`) |

---

## Local Development

```bash
# Everything at once (Windows): one venv for all packages, then the whole stack
uv sync                                   # root pyproject.toml = uv workspace of libs/* + services/*
powershell scripts/dev.ps1                # compose + migrations + API + 4 workers + Bridge; -Stop, -NoBridge
# Ports/credentials: infra/compose/.env (COMPOSE_PROJECT_NAME, LR_FF_*); API port from bridge.json api_base_url
# Logs: %LOCALAPPDATA%\Calotype\dev-logs

# Step by step:
# Start infrastructure
cp infra/compose/env.example infra/compose/.env
# Edit .env to set port overrides if needed (Postgres 5433, S3 9100/9101)
cd infra/compose && docker compose -p calotype up -d

# Install Python libs (order matters due to dependencies)
pip install -e libs/domain -e libs/queue -e libs/persistence -e libs/observability
pip install -e libs/inference-pipeline -e libs/edit-serializer -e libs/culling -e libs/io -e libs/worker-runtime
pip install -e services/api -e services/workers/feature_worker -e services/workers/train_worker \
            -e services/workers/inference_worker -e services/workers/cull_worker
# Workers: calotype-feature-worker, calotype-train-worker, calotype-inference-worker, calotype-cull-worker
# A database / bucket created before the rename keeps its name: point DATABASE_URL / S3_BUCKET at it

# Run database migrations
cd infra/migrations
DATABASE_URL="postgresql+psycopg://calotype:calotype@127.0.0.1:5433/calotype" alembic upgrade head

# Start API
cd services/api
DATABASE_URL="postgresql+psycopg://calotype:calotype@127.0.0.1:5433/calotype" \
  uvicorn calotype_api.main:app --reload

# Windows: always use 127.0.0.1, never "localhost" (IPv6 ::1 is tried first and Docker's
# port forward hangs there → ~21 s per connection). Code defaults follow this.

# Validate contracts (also runs in CI)
python scripts/validate_contracts.py

# Bridge (Rust; rustup in ~/.cargo/bin)
cd apps/bridge
cargo test -p calotype-bridge-core                            # fast, no Tauri
cargo run -p calotype-bridge-core --bin calotype-bridge-headless  # bridge without window (installs presets)
cargo run --release -p calotype-bridge-core --bin calotype-folder -- cull <dir> --out <dir>  # folder mode
npm install && npm run dev                                        # desktop app: Tauri + Vite (window in ui/, Svelte 5 + TS); npm run ui:check / ui:build
cargo run --release -p calotype-bridge-core --example preview -- <out> <raw files>  # preview check on real RAWs

# Lightroom plugin tests (LuaJIT = Lua 5.1 like Lightroom; `scoop install luajit`)
luajit apps/lr-plugin/tests/run.lua

# Real Lightroom: "automation": true in %APPDATA%\Calotype\bridge.json, plugin added once
python tools/lr_e2e/run.py --profile "<ready profile>" --photos 5 [--train 20]
python tools/lr_e2e/straighten_check.py | cull_check.py | retouch_check.py   (see --help)
```

---

## CI

Ten jobs on push/PR to `main` (the branch itself does not trigger CI — run the commands locally):
1. **contracts** — validates OpenAPI spec + all JSON schemas + examples
2. **lint** — Ruff check across all Python source dirs
3. **inference-pipeline** — `pytest libs/inference-pipeline/tests/` (incl. straighten)
4. **edit-serializer** — `pytest libs/edit-serializer/tests/` (incl. presets in sync with the generator)
5. **api-tests** — `pytest services/api/tests/` (in-memory store and blob store via dependency overrides, no Postgres / S3 needed)
6. **worker-tests** — `pytest` for `libs/worker-runtime` (runner on `fakeredis`), `libs/io`, the four workers (each handler through the runner on `MemoryStore` + `MemoryBlobStore`) + `libs/persistence/tests` + `libs/queue/tests` (payloads, schema drift) + `libs/domain/tests` (no DB/S3/Redis; the store contract's Postgres half is skipped without `CALOTYPE_TEST_DATABASE_URL`)
7. **bridge-core** — `cargo fmt --check`, `clippy -D warnings`, `cargo test -p calotype-bridge-core` (incl. end-to-end against a fake API)
8. **bridge-ui** — `npm ci`, `npm run ui:check` (svelte-check), `npm run ui:build` in `apps/bridge`
9. **lr-plugin** — `luajit apps/lr-plugin/tests/run.lua` (Lightroom SDK faked)
10. **culling** — `pytest libs/culling/tests/` (synthetic images, no models needed)

---

## ADRs (key decisions)

| ADR | Decision |
|-----|----------|
| 001 | Redis Lists for async queuing; API returns 202 immediately |
| 002 | Tauri (Rust) for Bridge instead of Electron |
| 003 | Redis DLQ per primary queue; strict module import matrix |
| 004 | Bridge = local Rust/axum service on 127.0.0.1 with SQLite outbox; LR plugin = UI, talks only to Bridge; model input = unedited image (embedded RAW JPEG / original) |
| 005 | Culling: many explainable features, weights learned from the photographer's decisions, three buckets with reasons |
| 006 | The project is called Calotype (formerly LR-FrameFlow, briefly Tarsier); every name and the migration of old installations |
| 007 | Worker runtime (`libs/worker-runtime`: job lifecycle, DLQ, heartbeat, reaper, feature store), blob store in `libs/io`; workers on the `Store` interface |
| 008 | The app runs everything locally: no server, Docker or account; SQLite, one machine; the maintainer's Postgres data migrates once |
| 009 | Only Rust ships in the app; Python stays as reference / measuring lab; port module by module (Edit → Culling → Restore) against a frozen yardstick |
| 010 | Restore is the one place Calotype writes pixels: developed input, Restored file next to the original, local, never unasked, last step; Denoise only if it beats Lightroom's |
| 011 | The window's UI is Svelte 5 + TypeScript (Vite) in Tauri; logic stays in Rust behind the Bridge's local API |
| 012 | The Library is a public GitHub repo (pull requests, upload relay for photographers without GitHub); sharing opt-in per item, CC BY 4.0; Exchange files from the first release |
| 013 | Two seams carry the port: `Engine` (`RemoteEngine` = server path, `LocalEngine` = Rust; same job through both = parity check) and `Workspace` (Lightroom catalog + plugin channel, or folder + sidecars); `edit` (no I/O), `Models`, `Store` behind them. Update 2026-11-30: `Workspace` comes in phase 2; Photo state and learning plan only in Rust; new features local engine only |
| 014 | Shoots live in folders or Lightroom, no Calotype catalog format: add / copy / move into a root folder, RAW only for now, XMP sidecars, per-run backup + undo, hand-over to Lightroom (then Lightroom is master), one list with a Cover per Shoot |

Full docs in `docs/adr/`.

---

## Environment Variables

Key vars (see `infra/compose/env.example` for full list):

| Variable | Default | Used by |
|----------|---------|---------|
| `DATABASE_URL` | `postgresql+psycopg://calotype:calotype@127.0.0.1:5433/calotype` | API, workers, migrations |
| `REDIS_URL` | `redis://127.0.0.1:6379/0` | API, workers |
| `S3_ENDPOINT` | `http://127.0.0.1:9100` | workers, API |
| `S3_BUCKET` | `calotype-photos` | workers, API |
| `S3_ACCESS_KEY` | `minio` | workers, API |
| `S3_SECRET_KEY` | `miniosecret_changeme` | workers, API |
| `LOG_FORMAT` | `json` | all services — set to `text` for human-readable local output |
| `RATE_LIMIT_REQUESTS` | `60` | API — max requests per window per IP on job endpoints |
| `RATE_LIMIT_WINDOW_SECONDS` | `60` | API — sliding window length in seconds |
| `MAX_QUEUE_DEPTH` | `500` | API — max queue length before 429 backpressure |
| `CALOTYPE_BRIDGE_DATA_DIR` | `%APPDATA%\Calotype` / `~/Library/Application Support/Calotype` | Bridge, plugin, `tools/lr_e2e` |
| `CALOTYPE_MODEL_DIR` | `%LOCALAPPDATA%\Calotype\models` / `~/.cache/Calotype/models` | inference-pipeline, culling (model downloads) |
