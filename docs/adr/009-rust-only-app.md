# ADR 009 — Only Rust ships in the app; Python stays as the reference

- **Status:** Accepted
- **Date:** 2026-11-29
- **Deciders:** Maintainer

## Context

The ML side is about 6,700 lines of Python (scikit-learn, numpy, OpenCV, MediaPipe). With a
local app (ADR 008) it has to run on the photographer's machine. Three ways were measured
(2026-11-29):

- **Bundle Python as a Tauri sidecar:** fastest to ship, but 100–150 MB more installer, slow
  cold starts of frozen Python, known antivirus false positives of PyInstaller builds on
  Windows (the project buys no code signing, see the plan), and every nested library signed
  on macOS — on every release.
- **Hybrid:** inference in Rust via ONNX, training in a Python sidecar. It helps tools where
  training is rare; here the living Profile retrains after every Finished shoot, so Python
  would ship anyway.
- **Port to Rust:** the most work, with two real risks — no Rust crate reproduces
  scikit-learn's gradient boosting exactly, and MediaPipe's face blendshapes have no Rust
  binding.

## Decision

1. The shipped app contains Rust only (plus ONNX Runtime and model files). No Python in the
   installer, ever.
2. Python stays in the repository as the **reference and measuring lab**: `tools/eval`,
   `tools/restore`, the libraries the benchmarks run on.
3. The port goes module by module — Edit first (Sliders and Looks serializer, `compose`,
   features, training, inference, Shoot calibration, Series), then Culling, then Restore.
4. Every module is checked against a frozen yardstick from real shoots: deterministic parts
   (serializer, `compose`, features, Ridge) must give the same result within a tolerance;
   learned parts (gradient boosting via a pure-Rust crate such as `perpetual`) must score at
   least as well on the existing benchmarks (e.g. white balance within 150 K), not identically.
   Features matter most: a drifted feature silently breaks every Profile.
5. Profiles saved by Python (pickled scikit-learn objects) are not read by Rust; they are
   retrained from their stored Training photos.
6. Culling's expression features are decided by measurement when Culling is ported: rebuild
   MediaPipe's pipeline on ONNX, use another model, or do without.

## Update 2026-11-29: gradient boosting rebuilt, not replaced

Instead of a different crate (`perpetual`), scikit-learn's `HistGradientBoostingRegressor` is
rebuilt in `calotype-edit` (`gbdt.rs`, from the scikit-learn 1.9 sources): on the parity
fixture its predictions equal Python's to 2·10⁻¹⁶. Profiles therefore predict the same in Rust
and Python below 10,000 training photos; above, scikit-learn's early stopping on a random
validation split is not rebuilt and the two are compared by quality. Training speed on large
sets is still to be measured and tuned.

## Consequences / trade-offs

- Positive: small installer, instant start, no antivirus trouble, plain signing on macOS;
  one language from model to window.
- Negative / risks: the first release comes later than with a sidecar; a Rust result that
  misses the yardstick blocks its module; two implementations live side by side until the
  port is done.
