# ADR 010 — Restore: the one place Calotype writes pixels

- **Status:** Accepted
- **Date:** 2026-11-29
- **Deciders:** Maintainer

## Context

`docs/RESEARCH.md` states the principle "Calotype outputs editor settings, never pixels":
every result is something the photographer can read and change in Lightroom. Some problems
have no slider: motion blur, missed focus, a photo too small for print. The prototype in
`tools/restore` sharpens and upscales 2× well enough on the maintainer's photos to be worth
offering (measured 2026-11-28/29).

## Decision

Restore is the single, deliberate exception to "never pixels", under these rules:

1. Input is a **developed** Photo (JPEG / TIFF, from Lightroom or a folder), never RAW data.
2. Output is a **Restored file next to the original** — same colour profile, EXIF copied, a
   name that shows what was done; the original is never changed or replaced.
3. Restore runs **locally only**; full-size files never leave the machine (ADR 008).
4. It is never applied unasked: the app suggests it per photo, the photographer starts it,
   with a Strength.
5. It comes **last** in the workflow (Cull → Edit → Restore) and is optional.
6. It starts with sharpen and upscale 2×. Denoise ships only after it beats Lightroom's own
   (RAW-level) denoise on the maintainer's real photos; until then it stays in the prototype.

## Consequences / trade-offs

- Positive: covers what sliders cannot, without touching the parametric workflow.
- Negative / risks: large models (sharpen 272 MB ONNX) to download; whole-photo speed is not
  measured yet — if a Shoot cannot finish overnight on ordinary hardware, Restore narrows to
  selected photos or a smaller model.
