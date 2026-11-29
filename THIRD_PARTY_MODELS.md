# Third-party models

Every machine-learning model Calotype downloads or ships is listed here. A model is only
added when **both code and weights** are under a permissive license (MIT, Apache-2.0, BSD)
— so the project stays open source and every user, including professional photographers,
may use it commercially ([ADR 005](docs/adr/005-culling-architecture.md)).

Models are **not stored in the repository**. They are downloaded on first use, checked
against the SHA-256 below and cached in `%LOCALAPPDATA%\Calotype\models`
(`~/.cache/Calotype/models` elsewhere; override with `CALOTYPE_MODEL_DIR`). The registry in
code: `libs/culling/src/calotype_culling/models.py`.

| Name | Used for | License (code / weights) | Source | SHA-256 |
|---|---|---|---|---|
| YuNet (`face_detection_yunet_2023mar.onnx`) | Face detection, also small and distant faces | MIT / MIT | [opencv_zoo](https://github.com/opencv/opencv_zoo/tree/main/models/face_detection_yunet) | `8f2383e4dd3cfbb4553ea8718107fc0423210dc964f9f4280604804ed2552fa4` |
| MediaPipe Face Landmarker (`face_landmarker.task`, float16 v1) | Face landmarks + blendshapes (eyes closed, smile, mouth open) | Apache-2.0 / Apache-2.0 | [Google AI Edge](https://ai.google.dev/edge/mediapipe/solutions/vision/face_landmarker) | `64184e229b263107bc2b804c6625db1341ff2bb731874b0bcc2fe6544e0bc9ff` |
| SFace (`face_recognition_sface_2021dec.onnx`) | Face embedding: which photos show the same person (culling per person, stays local) | Apache-2.0 / Apache-2.0 (training data: public research face datasets, see the [SFace paper](https://arxiv.org/abs/2205.12010)) | [opencv_zoo](https://github.com/opencv/opencv_zoo/tree/main/models/face_recognition_sface) | `0ba9fbfa01b5270c96627c4ef784da859931e02f04419c829e83484087c34e79` |

Libraries with built-in models: OpenCV (Apache-2.0), MediaPipe (Apache-2.0).

## Calotype's own restore models

Trained by the project ([`tools/restore`](tools/restore/README.md)), weights under **Apache-2.0**.
Not downloadable yet — the app fetches none of them; the checksums are those of the ONNX exports
of 2026-11-29. Attributions: [`NOTICE`](NOTICE).

| Name | Used for | Built on (license) | SHA-256 (ONNX) |
|---|---|---|---|
| `calotype_v4` | Sharpen blurred photos | Fine-tune of NAFNet-REDS-width64 (code and weights MIT; REDS dataset CC BY 4.0) on RealBlur-J pairs (CC BY 4.0) and synthetic shake on the maintainer's photos | `41da15870d33181011e744a9c355b5354523f09b81363397ba7a4f8fcbbac98b` |
| `calotype_sr_x2` | Upscale 2× | RRDBNet architecture, trained from scratch on the maintainer's photos | `1ca18233e9e418e3c11c0c8c3320e30d0ef0766a8e5544662f768f9264578f1c` |
| `calotype_denoise_v3` | Denoise developed photos | RRDBNet architecture, trained from scratch on the maintainer's photos and noise patches cut from them | `415cf6ff8609e78db3abd0a2fb17719b924832f7a52b1027b211e7bb97a65da6` |

The training photos and noise patches are client photos and are not published.

## Rules

- Before adding a model, check the license of the **weights**, not just the code; they often
  differ. Non-commercial (e.g. CC BY-NC, many InsightFace models) and copyleft (e.g. AGPL)
  models are not shipped. Users may plug such models in locally at their own responsibility.
- Models or parameters extracted from other products are never used.
- Compare a candidate on your own photos with `tools/eval` before it becomes a default.
