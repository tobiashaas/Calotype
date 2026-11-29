# Parity — the yardstick for the Rust port

ADR 009 ports the Python edit pipeline to Rust, module by module; ADR 013 runs the same job
through `RemoteEngine` (Python) and `LocalEngine` (Rust). This folder freezes what the Python
side answers today, at two levels.

## 1. Parity fixtures (in the repository, in CI)

`generate.py` writes `fixtures/*.json` (+ `fixtures/images/`): synthetic inputs and today's
outputs. **Nothing from a client photo** — seeded vectors, generated images, hand-written
Lightroom settings.

| File | Covers | Rust must |
|---|---|---|
| `sliders.json` | `from_lightroom`, `to_lightroom` (clamping, Python's round-half-to-even), `keeps_as_shot` | match exactly |
| `edits.json` | `edited_photos`, `training_target` (placeholders), `unchanged_since` (no self-learning, earlier results) | match exactly |
| `style.json` | `shared_style`, `shared_masks`, `apply_style`, `apply_preset`, `compose` (preset, chosen Look, shoot look, crop, own crop) | match exactly |
| `models.json` | Ridge (`ridge_v2`, 20 photos: scaler, coefficients, predictions) and gradient boosting (`gbr_v2`, 160 photos) incl. the white-balance rule (as-shot share, corrected Scenes) | Ridge: match within 1e-6; boosting: at least as good on the same split (it is a different implementation) |
| `shoot.json` | `calibrate` (`same`, `blend`, `blend+scene`, with / without profile, measured light, camera exposure), `series.smooth` | match within 1e-6 |
| `straighten.json` | `crop_settings`, `tilt_from_segments` | match within 1e-6 |
| `features.json` | `histstats-face-v2` and `histogram-v1` vectors of four generated images | within a tolerance per block (Pillow / OpenCV resamplers differ); profiles are retrained on Rust features anyway |
| `plan.json` | `plan_edit` end to end with a Ridge profile: default, learn from edits, consistent series, straighten, chosen Look | match within 1e-6 |

Capture times are stored as seconds; parsing `date_time_original` has its own small cases in
the Rust tests (naive ISO times, differences only).

`test_fixtures_current.py` (CI, worker-tests job) regenerates the deterministic files and fails
when Python's answers moved: regenerate, look at the diff, commit it with the change.

```bash
uv run python tools/parity/generate.py
uv run pytest tools/parity
```

## 2. Quality yardstick (local only)

Real shoots stay on the maintainer's machine. The numbers the Rust side has to reach, measured
with the Python pipeline (see `TODO.md` for how each was measured):

| Yardstick | Tool | Python today |
|---|---|---|
| White balance within 150 K, 3 held-out weddings (3,191 photos), profile from 10,154 photos | `tools/eval/wb_decision.py` | 67.6 % |
| Marryween hut, unseen photos 323–340 | `tools/eval/wb_decision.py` | 18 / 18 own Kelvin, 491 K off |
| Shoot calibration, 32 cases on 13 own shoots, all sliders within tolerance | `tools/eval/shoot_lab.py` | 33.2 % (weddings 30.7 %) |
| Hold-out, 1,837 Canon R6 photos, all sliders within tolerance | `tools/eval/holdout.py` | 32 % (exposure MAE 0.20 EV, temperature 163 K) |

The Rust pipeline is run through the same tools once `LocalEngine` exists; a module ships when
it is at least as good.
