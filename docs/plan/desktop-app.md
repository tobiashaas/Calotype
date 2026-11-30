# Plan — the Calotype app: the Bridge window as a workspace for Shoots

**As of:** 2026-11-29 (decisions from the design review of the same day)
**Status:** Decided, nothing built yet. Decisions: [ADR 008](../adr/008-local-only-app.md)
local only, [ADR 009](../adr/009-rust-only-app.md) Rust only, [ADR 010](../adr/010-pixel-step.md)
Restore, [ADR 011](../adr/011-window-ui-svelte.md) Svelte UI,
[ADR 012](../adr/012-library-on-github.md) Library.
**Goal:** An installable app for photographers — open source, free, everything on their own
machine — that walks a Shoot through **Cull → Edit → Restore** next to Lightroom, with a
Profile that learns from every Finished shoot.

Terms follow [`GLOSSARY.md`](../../GLOSSARY.md): the app is the *Bridge with a window*, a
*Shoot* is one folder, *Finish* is the photographer declaring a Shoot done.

---

## Decisions in short

| Topic | Decision |
|---|---|
| Audience | Other photographers from the first release on (installer, no command line) |
| Platforms | Windows first; macOS afterwards as its own step; Linux supported too (decided 2026-11-29) — CI builds `.deb` and AppImage from the first release on, but without Lightroom Classic (no Linux version) it is folder mode only, so it becomes useful with the RAW preview (phase 8) |
| Lightroom | Lightroom first. The window is the brain (decides, shows), the plugin the hand (only it writes the catalog while Lightroom is open). The app installs and updates the plugin |
| Shoot | One folder in the Lightroom catalog (collections later); the same thing as a folder in folder mode |
| Workflow | Cull → Edit → Restore. The living Profile is the core; Restore is optional and last |
| Living Profile | First Profile trained from a few already finished Shoots in the catalog. Apply edits all kept Photos of a new Shoot, later runs only Photos the photographer has not touched; snapshot before, undo per run. **Finish** a Shoot → the app asks "teach Profile X from this Shoot? n accepted, m corrected"; unchanged Photos count as Accepted photos, changed ones as Corrections. "Train now" by hand for special cases. The Marker stays for single Photos before Finish |
| Runtime | Everything local, one machine, SQLite, no server / Docker / account (ADR 008) |
| Language | Only Rust ships; Python stays as reference and measuring lab; port module by module against a frozen yardstick (ADR 009) |
| UI | Svelte 5 + TypeScript in Tauri's webview; logic stays in Rust behind the Bridge's local API (ADR 011) |
| RAW preview | Later: an approximate render (exposure, white balance, tone, curve) with `rawler` (pure Rust, reads CR3; LGPL-2.1, satisfied by the open repository); LibRaw (CDDL option) as fallback. Never a Lightroom-identical renderer |
| Restore | Sharpen and upscale 2× first; Denoise only if it beats Lightroom's on real photos (ADR 010) |
| Sharing | Exchange files (one Look or Profile, author, licence, checksum) from the first release; the Library on GitHub in a later phase, opt-in per item, CC BY 4.0, upload relay for photographers without GitHub (ADR 012) |
| Updates | GitHub Releases through Tauri's updater (own signing key); the plugin is updated with the app |
| Signing | No paid certificates: Windows builds signed through the SignPath Foundation (free for open source); macOS unsigned with instructions and a Homebrew cask |
| Telemetry | None. Local logs and a "Copy diagnostics" button (no photos, no paths) for GitHub issues |
| Website | `calotype.xyz` static at first: download (GitHub Releases), short guide, what stays local |

---

## Where we start

| Piece | Today |
|---|---|
| Bridge window (`apps/bridge/ui`) | Status only (60 lines of HTML, no bundler) |
| Edit, Train, Cull, Straighten, Retouch | Work through the server stack (FastAPI + Python workers + Postgres / Redis / S3 in Docker) |
| Plugin ↔ Bridge | Local API on 127.0.0.1:47600; the opt-in automation channel already carries commands from the Bridge to Lightroom |
| Catalog reader | `catalog.rs` reads a `.lrcat` read-only (Develop settings, ratings, edited or not) |
| Folder mode | Command line only (`calotype-folder`) |
| Restore | Python prototype in [`tools/restore`](../../tools/restore/README.md) |

### What the Restore prototype showed (2026-11-28/29, maintainer's photos)

- **Sharpen:** NAFNet fine-tune, 30.17 dB on RealBlur-J test pairs, preferred in a side-by-side review.
- **Upscale 2×:** RRDBNet from scratch, held-out 30.72 / 29.76 dB (clean / degraded input) vs. bicubic 29.88 / 28.27. Not yet compared with a commercial upscaler.
- **Denoise:** trained on real noise patches; flat-area luma noise e.g. 23.9 → 4.1 at ISO 25,600; flattens fabric at full strength; one camera only.
- **ONNX** (opset 17, 256 px tiles, 16 px margin) on DirectML: 768 × 768 crop denoise ~0.5 s, upscale ~1.6 s; < 0.01 of 255 from PyTorch.

### What a real delivery showed (2026-11-29, Marryween, 1,979 exported JPEGs)

- **Whole photo timed:** sharpen (`calotype_v4`) on a 24-megapixel JPEG took 90–310 s on a
  laptop RTX 2000 Ada (DirectML) — a whole Shoot is days, not a night. Restore must suggest
  Photos, not run over a Shoot.
- **Too subtle:** the photographer's verdict on 6 soft photos at 100 %: "not that much
  sharper"; the look's grain gets smoother. Wanted: removing camera shake (motion deblur),
  not only crisper edges.
- **Denoise belongs before the look:** the exports carry the look's grain (GrainAmount 29);
  denoising finished JPEGs wipes it. Denoise runs on the RAW / before grain — Lightroom's AI
  Denoise cannot be started by a plugin (no develop key, checked), so the photographer
  starts it on the Photos Calotype selected (ISO ≥ 3200: 486 of 1,979).
- **Suggestions come from the RAW:** exported JPEGs had no ISO / shutter time in their
  EXIF; the Bridge's EXIF snapshot of the RAW had them.

---

## Phases

Each phase ends with something that works. Phases 0–3 make the first release.

### Phase 0 — Groundwork

- Wireframes of the screens (Home with Shoots, a Shoot with Cull / Edit / Restore, the
  Profile view, Finish dialog, settings) as a clickable sketch; refined design later.
- **Freeze the yardstick:** from real shoots (Marryween as test data, the three weddings of
  the white-balance measurement), store inputs and the Python results — feature vectors,
  predictions, `compose` output, benchmark scores — as fixtures the Rust port is checked
  against.
- Seams in the Bridge ([ADR 013](../adr/013-engine-and-workspace-seams.md)): `Engine`
  (`RemoteEngine` = today's server path, `LocalEngine` = Rust) and `Workspace`
  (`LightroomWorkspace`, `FolderWorkspace`); behind them `edit` (no I/O), `Models`, `Store`.
  First step: `Engine` with `RemoteEngine` only — a refactor without behaviour change.
- Wireframes: Paper file "Calotype", page "Wireframes · App v1" (2026-11-29): app header with
  Shoots / Profiles / Looks / Settings, inside a Shoot a header with ← and the switch
  Photos / Cull / Edit / Restore, no sidebar.

### Phase 1 — The local core in Rust (Edit)

- SQLite store in the Bridge for Profiles, Photos, feature vectors, results, Shoots.
- Port with parity tests, in this order: Sliders / Looks serializer and `compose`; feature
  extraction (incl. YuNet face values via ONNX Runtime); Ridge; gradient boosting with a
  pure-Rust crate (`perpetual` first); inference with the white-balance rule; Shoot
  calibration; Series; Straighten (Hough lines instead of LSD, re-measured).
- Model store like today's culling models: download on first use, SHA-256, cache folder,
  listed in `THIRD_PARTY_MODELS.md`.
- Migration tool: the maintainer's Postgres data (Profiles, Training photos, vectors,
  EditResults) → SQLite; Profiles retrained in Rust.
- Done when: train + apply in Rust meet the yardstick, and the maintainer's catalog works
  without the server stack.

### Phase 2 — The window (first release scope)

- Plugin command channel made official (no `automation` switch), the window as its client. ✅
- Shoots in two Workspaces ([ADR 014](../adr/014-shoots-in-folders-and-lightroom.md)): folders
  of the open Lightroom catalog, and folders on disk (add, or copy / move from a card into the
  root folder, with an optional backup copy). One list with a Cover per Shoot and status (new /
  culled / applied / finished); "In Lightroom übernehmen" for folder Shoots.
- Inside a Shoot: grid, loupe, filmstrip, per-photo status (open, applied by Calotype,
  corrected, accepted), job progress.
- Profiles: create from finished Shoots, choose per Shoot, Apply (kept Photos, snapshot,
  undo per run), **Finish** with the learning dialog, "Train now".
- Exchange file export / import for Looks and Profiles.
- Order of the work (architecture review 2026-11-30, ADR 013 update): (1) Photo state and
  learning plan in the Bridge over the `Workspace` seam; (2) folder Shoots (add); (3) copy /
  move; (4) hand-over to Lightroom; (5) training from the window directly in the Bridge;
  (6) split `Engine`'s job run from its read view; (7) one catalog for the plugin commands.
- Done when: a new Shoot goes from import to Finished in the window (plus Lightroom, or with
  folders only), and the Profile has learned from it — without the command line and without
  the server.

### Phase 3 — Shipping the first release (Windows)

- CI builds the Linux packages (`.deb`, AppImage) next to the Windows installer — unadvertised
  until phase 8, but kept building so the platform does not rot.
- Installer with the plugin (installed into Lightroom's modules folder), tray mode and
  autostart (closing the window keeps the Bridge running), updater on GitHub Releases.
- SignPath application and signed builds; third-party notices (incl. LGPL of `rawler` once
  used, NOTICE of the models).
- "Copy diagnostics"; first-start guide (plugin check, first Profile from finished Shoots,
  opt-in question for the Library).
- Website: download page and guide.

### Phase 4 — Culling

- Port Culling with parity (sharpness, faces via YuNet / SFace on ONNX Runtime, person
  grouping, learned scorer); decide the expression features by measurement (ADR 009).
- Cull tab: start, Buckets, compare view, change Decisions (written by the plugin).

### Phase 5 — Restore

- Tiled ONNX runner in Rust (the prototype's scheme), DirectML / CPU; reproduce the
  prototype's output on the same crops.
- **Measure first:** one whole 24-megapixel photo per mode; if a Shoot cannot finish
  overnight on ordinary hardware, Restore narrows to selected Photos or a smaller model.
- Restore tab: suggestion per Photo (blur, ISO, shutter time), Strength, before / after,
  batch with pause / cancel; Restored files next to the originals; from Lightroom: the
  plugin renders a TIFF and stacks the Restored file with the original.

### Phase 6 — Library

- Public GitHub repository with an index; share from the app by pull request (GitHub login
  in the browser) or through the upload relay; gallery on the website; review before merge.

### Phase 7 — macOS

- CoreML execution provider, macOS build, unsigned distribution with instructions and a
  Homebrew cask; plugin install path for Lightroom on macOS.

### Phase 8 — RAW preview and Linux

- Approximate RAW preview with `rawler`, so folder Shoots show their edits (until then they
  show the camera's preview): exposure, white balance, tone, curve on the decoded
  RAW — never Lightroom-identical.
- Linux as a full platform: `.deb` and AppImage from CI (built since the first release),
  folder mode as its workflow (Lightroom Classic has no Linux version), ONNX Runtime on the CPU,
  CUDA where available. Local builds and tries work in WSL (WSLg shows the window).
- GPUs on Linux (open): the prebuilt ONNX Runtime of `ort` is CPU only there. AMD needs the
  ROCm / MIGraphX execution provider, Intel (integrated, Arc, NPU) OpenVINO — both mean building
  and shipping our own ONNX Runtime; NVIDIA via CUDA. Until then Linux runs on the CPU. (On
  Windows DirectML covers AMD, Intel and NVIDIA; on macOS CoreML / Metal covers them too.)
- Not here: darktable / RawTherapee, which Linux photographers use — they read XMP but keep
  their own develop settings; writing for them is the separate "other raw converters" item.

### Later

- Collections as Shoots; starter Profiles riding along with the installer (TODO 8.9).

---

## Open questions (to measure, not to decide)

- ~~Training speed in Rust~~ measured 2026-11-29: Marryween 1,300 photos trained in 25 s, the whole migration (10,335 photos' features + 3 profiles) in 3.5 min on the maintainer's laptop.
- ~~Rust's quality vs. scikit-learn~~ measured 2026-11-29 (`tools/eval/engine_holdout.py` + example `engine_holdout`, Marryween, 321 photos held out in blocks): all sliders within tolerance Python 39.6 % / Rust 38.9 %, exposure MAE 0.198 / 0.203 EV, temperature 324 / 302 K — equal within noise.
- Expression features for Culling without MediaPipe (Phase 4).
- Whole-photo Restore time (Phase 5).
- Where the Restore weights are downloaded from (GitHub Release assets are the default
  candidate; 272 MB for sharpen).

## Deliberately left out

- A Lightroom-identical RAW renderer.
- Generative restoration (diffusion): slow, invents detail.
- Accounts, cloud sync, a web version, telemetry.
- Bundling third-party presets or weights the photographer has not chosen.
