# Plan — the Bridge window becomes a workspace for Shoots

**As of:** 2026-11-29
**Status:** Draft, nothing built. Decisions marked **open** are the maintainer's.
**Goal:** A photographer opens the Bridge window, picks a Shoot and walks it through
Import → Cull → Edit → Restore → Export — the layout photographers know from tools like
Aftershoot — with or without Lightroom. "Restore" is new: the pixel step (sharpen blurred
photos, denoise, upscale 2×) that `TODO.md` lists as an idea.

Terms follow [`GLOSSARY.md`](../../GLOSSARY.md): the app is the *Bridge with a window*, what
other tools call an album is a *Shoot*, working without Lightroom is *folder mode*.

---

## Where we start

| Piece | Today |
|---|---|
| Bridge window (`apps/bridge/ui`) | Status only: server address, queue counts, "Retry now" (60 lines of HTML, no bundler) |
| Folder mode | Works, but only on the command line (`calotype-folder train / apply / cull`) |
| Cull, Edit, Straighten, Retouch | Server jobs exist; results are sliders, labels and masks — never pixels |
| Local inference (TODO 8.1) | Not started; culling models run in Python on the worker |
| Pixel step | Idea in `TODO.md` (2026-11-22). Since then a **Python prototype** exists: [`tools/restore`](../../tools/restore/README.md) (training, ONNX export, reference runner; weights not in the repository) — see below |

### What the prototype showed (measured 2026-11-28/29, maintainer's photos)

- **Sharpen** (motion blur and missed focus): NAFNet fine-tunes; the maintainer preferred one
  variant in a side-by-side review. 30.17 dB on RealBlur-J test pairs.
- **Upscale 2×**: RRDBNet (23 blocks, 16.7 M parameters) trained from scratch on own photos,
  100 epochs. Held-out PSNR 30.72 dB clean input / 29.76 dB degraded input; bicubic 29.88 / 28.27,
  Lanczos 29.94 / 28.28. **Not yet compared** with a commercial upscaler (yardstick only, never a teacher).
- **Denoise**: same network at scale 1, predicts a correction added to the input. Synthetic
  sensor noise did not transfer to real photos (mean change ~1/255). Training on real noise
  patches cut from flat areas of own ISO ≥ 3200 photos did: luma noise in flat areas of six real
  ISO 6,400–25,600 crops, e.g. 23.9 → 4.1 (ISO 25,600), 19.3 → 8.5, 9.1 → 3.3 (steps of 255).
  A **strength** control mixes the original back (0 … 1, default 0.7).
- **Runs without PyTorch or CUDA**: exported to ONNX (opset 17, fixed 256 px tiles, 16 px context
  margin), ONNX Runtime with DirectML. A 768 × 768 crop: denoise ~0.5 s, upscale 2× ~1.6 s;
  largest difference to the PyTorch result < 0.01 of 255; no visible or measurable tile seams.

Known weaknesses, all open:

- Denoise at full strength flattens fine fabric texture and turns ISO 25,600 painterly; the
  strength control softens both but mixes evenly — it cannot keep fabric and clean flat areas at once.
- The noise patches come from one camera and one way of developing; other cameras are untested.
- Denoise and sharpen work on **developed** pixels. `TODO.md` already notes that denoising
  belongs on the RAW data, which Lightroom does. Whether our denoiser earns its place next to
  that is a question to answer on photos, not here.
- No whole photo at full resolution has been timed, only crops.

---

## Guiding principles

- **Reuse the Bridge.** The window grows; no second program, no Python on the photographer's
  machine. Everything the window shows comes from the Bridge's local API, so the Lightroom
  plugin and the window never disagree.
- **Originals are read-only.** Sliders stay sliders (sidecars / catalog). The pixel step writes
  a **new file next to the original** and never replaces one.
- **Each phase ends usable.** The window is useful after phase 1 even if Restore never ships.
- **Measure before promising.** Speed and quality figures only from real, whole photos
  (TODO 8.1 says the same).

---

## The window

```
Home: Shoots                         Inside a Shoot
┌───────────────────────────┐        ┌──────────────────────────────────────────────┐
│ + New Shoot (pick folder) │        │ Import │ Cull │ Edit │ Restore │ Export        │
│                           │        ├──────────────────────────────────┬───────────┤
│ ▢ Wedding A   812 photos  │        │ Grid · Loupe · Compare           │ Settings  │
│ ▢ Client job  240 photos  │        │ (Previews, labels, before/after) │ of the    │
│                           │        │                                  │ tab       │
│ Queue · Server · Settings │        ├──────────────────────────────────┴───────────┤
└───────────────────────────┘        │ Filmstrip · progress of running jobs         │
                                     └──────────────────────────────────────────────┘
```

| Tab | What it does | Built on |
|---|---|---|
| Import | Pick a folder; Previews and EXIF are read; the Shoot appears on Home | `folder.rs`, `preview.rs`, `exif.rs` (exist) |
| Cull | Start a cull job, review Buckets in Grid / Compare, change Decisions | cull job + sidecar labels (exist) |
| Edit | Choose Profile and Look, mark Examples, Apply, Straighten | train / edit jobs (exist) |
| Restore | Per photo: blur and noise measured, a suggestion, strength, before / after | **new** — the pixel step |
| Export | Folder mode: sidecars are already written; restored files land next to the originals; "Open in Lightroom" | sidecars (exist), pixel files (new) |

**The largest gap against Aftershoot:** Calotype has no RAW renderer. In folder mode the Loupe
shows the unedited Preview, so the Edit tab can show *values* but not the edited picture.
An approximate render of exposure and white balance on the Preview is possible later; a
faithful one is the raw converter's job. Restore is not affected: it works on JPEG / TIFF.

---

## Phases

### Phase 0 — Decisions on paper

- **ADR: the pixel step.** [`docs/RESEARCH.md`](../RESEARCH.md) states the principle "Calotype outputs editor settings,
  never pixels". The pixel step is the first exception and needs its rule: input is a developed
  JPEG / TIFF, output a new file next to it (name, bit depth, colour profile, EXIF copied), the
  original untouched, runs locally only (full-size files never go to the server).
- **ADR: the window's UI.** Stay with static HTML / JS without a bundler, or take a small
  framework. Grid + Loupe + Compare with thousands of Previews is where plain DOM code gets hard.
- **Glossary:** *Restore*, *Restored file*, *Strength*; decide whether Home lists Shoots as
  folders only or also Lightroom collections.
- **Licences** (`THIRD_PARTY_MODELS.md` rules): the sharpen model is a fine-tune of the published
  NAFNet-REDS weights on RealBlur-J pairs — NAFNet code MIT, REDS and RealBlur CC BY 4.0 as read
  from their sources (checked again 2026-11-29); the attributions are in `NOTICE`. All three
  own weights are Apache-2.0 and listed in `THIRD_PARTY_MODELS.md`.

### Phase 1 — A window worth opening

- Tray mode and autostart (open item in Phase 5 of `TODO.md`): closing the window must not stop the Bridge.
- Local API: list Shoots, list a Shoot's Photos with status, serve a Preview and a small
  thumbnail (cached on disk), start what `calotype-folder` starts today. Contract first
  (`plugin-bridge-api.yaml`).
- Home with Shoots; inside a Shoot: Import tab, Grid and Loupe, filmstrip, job progress
  (the existing queue card moves here).
- Done when: a folder of 1,000 RAWs is imported and browsable without the command line.

### Phase 2 — Cull and Edit in the window

- Cull tab: start, Buckets, Compare view, change a Decision (written to the sidecar like today).
- Edit tab: Profiles (list, train, keep training), Look, Examples (`learn_from_edits`),
  Apply, Straighten, "Keep series consistent". Shows per photo what was set.
- Done when: everything `calotype-folder` can do is reachable by mouse, and a Shoot handled in
  the window opens in Lightroom with the same result as one handled from the command line.

### Phase 3 — Local inference in the Bridge (TODO 8.1)

- `ort` crate in `calotype-bridge-core`; one execution provider per platform as listed in 8.1,
  CPU fallback; the chosen provider is shown in the window.
- Model store like the culling models: download on first use, SHA-256, cache folder, listed
  in `THIRD_PARTY_MODELS.md`.
- Tiled runner in Rust: fixed tiles, context margin, only the tile's interior is kept
  (the prototype's scheme, small enough to port directly); 8- and 16-bit input.
- **Measure first:** one whole 24-megapixel photo per mode on DirectML, CoreML and CPU. From
  the prototype's tile times, upscaling a whole photo is expected to take minutes — if a Shoot
  cannot finish overnight on ordinary hardware, the plan for Restore changes (smaller model, or
  Restore only for selected photos).
- Done when: the Rust runner reproduces the prototype's output on the same crops.

### Phase 4 — Restore tab

- Analysis pass over the Shoot: blur and noise per photo (the prototype's measure plus ISO and
  shutter time from EXIF) → suggestion *sharpen / denoise / nothing*; never applied unasked.
- Loupe with before / after divider, strength per photo or for the selection, 2× upscale as an
  option at export.
- Batch run in the background with progress, pause and cancel; results as new files.
- Done when: the maintainer runs a real Shoot's soft and noisy photos through it and keeps the results.

### Phase 5 — Restore from Lightroom

- Plugin command "Restore": Lightroom renders a TIFF, the Bridge restores it, the plugin adds
  the file to the catalog stacked with the original (what the `TODO.md` idea describes).
- End-to-end check in `tools/lr_e2e` like apply, cull and retouch.

### Phase 6 — Shipping

- Windows installer first (signed), then macOS; update channel; the starter profiles of TODO 8.9
  can ride along.

---

## Open decisions

1. **Release the own weights — decided 2026-11-29: yes.** They are trained on the maintainer's
   client photos; weights are published, the photos and the noise patches cut from them are not.
   Licence: Apache-2.0, like the project. Still open: where the download lives.
2. **Does Denoise ship?** Only if it beats what the raw converter already does on the
   photographer's real workflow; otherwise Restore starts with sharpen and upscale.
3. **Is culling in the window part of the first release**, or does the window start with Edit
   and Restore? (Culling exists as a job; the review UI is the work.)
4. **UI technology** (Phase 0 ADR).
5. **Server-less use:** today Edit and Cull need the server stack. Local training and inference
   (TODO 8.1, 8.7) would make the window self-contained; until then the window still needs a
   reachable server for those tabs, and only Restore is fully local.

## What this plan deliberately leaves out

- An own RAW renderer.
- Generative restoration (diffusion models): slow, and it invents detail.
- 4× upscaling and other cameras' noise until the 2× / one-camera versions are judged on real work.
- Accounts, cloud sync, a web version.
