# Restore — prototype of the pixel step

Sharpen blurred photos, denoise and upscale 2×. This is the **Python prototype** the plan in
[`docs/plan/desktop-app.md`](../../docs/plan/desktop-app.md) builds on: training, evaluation,
ONNX export and a reference runner. It is not wired into the Bridge, the API or the workers, and
it is not part of the uv workspace — the Bridge will run the exported ONNX files itself (Rust).

Everything here works on **developed** pixels (JPEG / TIFF), never on RAW data, and never
overwrites an input file.

## Files

| File | What it is |
|---|---|
| `sr_model.py` | RRDBNet for upscale 2× / 4× and, at scale 1, denoise (predicts a correction added to the input) |
| `train_sr.py` | Trains upscale and denoise on own photos; synthetic degradation, optional bank of real noise patches (`--noise-bank`) |
| `models_zoo.py` | NAFNet / Restormer definitions, loading, registry of published checkpoints, tile inference backends |
| `train.py`, `motion_blur_synth.py` | Fine-tunes the sharpen model: synthetic camera shake in linear light, optionally mixed with real blur / sharp pairs (`--pair-list`) |
| `eval_synth.py`, `blend_weights.py` | PSNR against known truth (synthetic or real pairs); interpolate two checkpoints |
| `engine.py` | Sharpen pipeline: blur / noise measure per photo, tiled inference with feathered seams, strength, colour lock |
| `upscale.py`, `denoise.py` | Command line for upscale and denoise (`--strength 0..1` mixes the original back) |
| `enhance.py` | **Reference runner for the Bridge port:** fixed 256 px tiles, 16 px context margin, only the interior of each tile is kept; ONNX Runtime (DirectML / CUDA) or PyTorch |
| `export_onnx.py` | Exports checkpoints to ONNX (opset 17) and writes `manifest.json` with SHA-256, kind, scale, tile and margin |
| `cli.py`, `image_io.py` | Command line for sharpen; reading / writing with EXIF, 16-bit TIFF |

## Checkpoints

Not in the repository (`weights/` is ignored; `CALOTYPE_RESTORE_WEIGHTS` points elsewhere).
Each checkpoint is `<name>.safetensors` + `<name>.json`.

| Name | Kind | Network | Trained on |
|---|---|---|---|
| `calotype_v4` | sharpen | NAFNet width 64 | fine-tune of the published NAFNet-REDS weights on RealBlur-J pairs + synthetic shake on the maintainer's photos |
| `calotype_sr_x2` | upscale 2× | RRDBNet, 23 blocks | from scratch on the maintainer's photos |
| `calotype_denoise_v3` | denoise | RRDBNet at scale 1 | from scratch on the maintainer's photos + real noise patches cut from flat areas of own ISO ≥ 3200 photos |

ONNX exports of 2026-11-29 (`python export_onnx.py calotype_v4 calotype_sr_x2 calotype_denoise_v3`):

| File | SHA-256 |
|---|---|
| `calotype_v4.onnx` (272 MB) | `41da15870d33181011e744a9c355b5354523f09b81363397ba7a4f8fcbbac98b` |
| `calotype_sr_x2.onnx` (67 MB) | `1ca18233e9e418e3c11c0c8c3320e30d0ef0766a8e5544662f768f9264578f1c` |
| `calotype_denoise_v3.onnx` (67 MB) | `415cf6ff8609e78db3abd0a2fb17719b924832f7a52b1027b211e7bb97a65da6` |

Checked on a 256 px tile: ONNX Runtime (DirectML and CPU) differs from PyTorch by < 0.005 of 255.

**Before these ship** (they are not downloadable anywhere yet):

- Licence of the own weights: **Apache-2.0**, like the project (decided 2026-11-29). They are
  listed in [`THIRD_PARTY_MODELS.md`](../../THIRD_PARTY_MODELS.md); what is missing is a download.
- `calotype_v4` descends from the NAFNet-REDS weights (MIT), the REDS dataset and the RealBlur
  dataset (both CC BY 4.0, read from their sources again on 2026-11-29). The attributions are in
  [`NOTICE`](../../NOTICE) and must travel with the weights wherever they are offered.
- Training photos and the noise patches are client photos and stay private; only weights leave.

## Measured (maintainer's photos, 2026-11-28/29)

- Upscale 2×, 40 held-out crops: 30.72 dB (clean input) / 29.76 dB (degraded input); bicubic 29.88 / 28.27.
- Denoise, six real ISO 6,400–25,600 crops, luma noise in flat areas at full strength:
  23.9 → 4.1, 19.3 → 8.5, 18.1 → 15.4 (fabric, not noise), 10.2 → 6.4, 9.1 → 3.3, 9.1 → 4.0.
- Sharpen: 30.17 dB on RealBlur-J test pairs; chosen by the maintainer in a side-by-side review.
- Speed on DirectML, 768 × 768 crop, model already loaded: denoise ~0.5 s, upscale ~1.6 s.
  No whole photo at full resolution has been timed.

## Running it

Own environment (not the workspace one): Python ≥ 3.11 with `torch`, `safetensors`,
`huggingface-hub`, `spandrel`, `onnxruntime-directml` (Windows) or `onnxruntime-gpu`,
`opencv-python-headless`, `pillow`, `numpy`, `scipy`, `einops`, `tqdm`; `rawpy` only for RAW input.

```bash
python denoise.py --strength 0.7 --output outputs/dn photo.jpg
python upscale.py --output outputs/sr photo.jpg
python cli.py photo.jpg -o outputs/sharp.png -m calotype_v4
python export_onnx.py calotype_v4 calotype_sr_x2 calotype_denoise_v3
```

## What was left out on purpose

- The prototype's web page and its automatic choice among model variants: the choice used
  `pyiqa` (CLIPIQA), whose licence is not permissive as far as we know — check before any use.
- `models_zoo.py` can download published checkpoints (NAFNet, Restormer, mask models) from
  Hugging Face. None of them is a Calotype default; each needs its line in
  `THIRD_PARTY_MODELS.md` before the app may fetch it.
- Comments and messages are partly German; they get translated when code moves into the product.
