"""Parity fixtures for the Rust port (ADR 009 / ADR 013): inputs plus what today's Python
pipeline answers, as JSON the Rust tests read.

    uv run python tools/parity/generate.py            # writes tools/parity/fixtures/

Everything is synthetic (seeded vectors, generated images, hand-written Lightroom settings):
no client photo and nothing derived from one goes into the repository. The quality yardstick
on real shoots stays local (``tools/parity/README.md``).

Deterministic parts (serializer, compose, edits, style, masks, Ridge, white-balance rule,
calibration, series, straighten maths, plan_edit) must come out the same in Rust within the
tolerance in each file; features and gradient boosting are compared by tolerance / quality.
"""

from __future__ import annotations

import io
import json
import math
from pathlib import Path

import joblib
import numpy as np
from PIL import Image, ImageDraw

from calotype_edit_serializer import (
    compose,
    edited_photos,
    from_lightroom,
    keeps_as_shot,
    shared_masks,
    shared_style,
    to_lightroom,
    training_target,
    unchanged_since,
)
from calotype_edit_serializer.style import apply_preset, apply_style
from calotype_inference_pipeline import compute_features, run_inference
from calotype_inference_pipeline.features import LR_PARAMS
from calotype_inference_pipeline.model import train_model_v2
from calotype_inference_pipeline.series import smooth
from calotype_inference_pipeline.shoot import calibrate
from calotype_inference_pipeline.straighten import crop_settings, tilt_from_segments
from calotype_inference_worker.plan import EditProfile, EditRequest, ExifSnapshot, ShootPhoto, plan_edit

OUT = Path(__file__).parent / "fixtures"
DIM = 153                       # histstats-face-v2
VERSION = "histstats-face-v2"
FMTS = ("raw", "jpeg_tiff")


def write(name: str, data: dict) -> None:
    OUT.mkdir(parents=True, exist_ok=True)
    (OUT / f"{name}.json").write_text(json.dumps(data, indent=1, sort_keys=True, allow_nan=False) + "\n",
                                      encoding="utf-8")
    print(f"{name}.json: {sum(len(v) for v in data.values() if isinstance(v, list))} cases")


def clean(x):
    """JSON without NaN / numpy types."""
    if isinstance(x, dict):
        return {str(k): clean(v) for k, v in x.items()}
    if isinstance(x, np.ndarray):
        return clean(x.tolist())
    if isinstance(x, (list, tuple)):
        return [clean(v) for v in x]
    if isinstance(x, (np.floating, float)):
        return None if math.isnan(float(x)) else float(x)
    if isinstance(x, np.integer):
        return int(x)
    if isinstance(x, np.bool_):
        return bool(x)
    return x


# --- Lightroom settings used across files ------------------------------------------------------

UNTOUCHED = {"WhiteBalance": "As Shot", "Temperature": 5650, "Tint": 4, "Exposure2012": 0,
             "Highlights2012": -100}
EDITED = [
    {"WhiteBalance": "Custom", "Temperature": 3150, "Tint": 12, "Exposure2012": 0.85, "Contrast2012": -36,
     "Highlights2012": -42, "Shadows2012": 45, "Whites2012": 12, "Blacks2012": -9, "Vibrance": 18,
     "Saturation": -4, "ParametricShadows": -10, "HueAdjustmentOrange": -6, "Clarity2012": 5},
    {"WhiteBalance": "As Shot", "Temperature": 5650, "Tint": 4, "Exposure2012": 0.35, "Contrast2012": -36,
     "Highlights2012": -100, "Shadows2012": 45, "Whites2012": 12, "Blacks2012": -12,
     "ParametricShadows": -10, "HueAdjustmentOrange": -6},
    {"Temperature": 4800, "Tint": -3, "Exposure2012": -0.25, "Contrast2012": -30, "Shadows2012": 40,
     "ParametricShadows": -10, "SaturationAdjustmentBlue": -20},
]
ROUNDING = [  # half values for Python's round-half-to-even, out-of-range values for clamping
    {"exposure": 0.125, "temp": 5650.5, "tint": 2.5, "contrast": 3.5, "highlights": -120, "shadows": 0.5,
     "whites": 1.5, "blacks": -2.5, "vibrance": 99.5, "saturation": -0.5},
    {"exposure": 6.0, "temp": 60000, "tint": -200, "contrast": 101, "highlights": -101},
    {"exposure": -0.015, "temp": 2000, "tint": 150.0},
]


def sliders_and_edits() -> None:
    cases = []
    for fmt in FMTS:
        for s in [UNTOUCHED, *EDITED, {}, {"Exposure2012": True, "Temperature": None}]:
            cases.append({"fn": "from_lightroom", "format": fmt, "settings": s,
                          "out": from_lightroom(s, fmt), "keeps_as_shot": keeps_as_shot(s, fmt)})
        for p in ROUNDING:
            cases.append({"fn": "to_lightroom", "format": fmt, "params": p, "out": to_lightroom(p, fmt)})
    write("sliders", {"cases": clean(cases)})

    edits = []
    for fmt in FMTS:
        sets = [UNTOUCHED, UNTOUCHED, EDITED[0], UNTOUCHED, EDITED[1]]
        edits.append({"fn": "edited_photos", "format": fmt, "settings": sets, "out": edited_photos(sets, fmt)})
        for s in EDITED:
            untouched = {"Highlights2012": -100}
            t = training_target(s, fmt, untouched)
            edits.append({"fn": "training_target", "format": fmt, "settings": s, "untouched": untouched,
                          "sliders": t.sliders, "as_shot": t.as_shot})
        applied = to_lightroom({"exposure": 0.4, "contrast": -36, "highlights": -50}, fmt)
        for current, earlier in [(applied, []), ({**applied, "Exposure2012": 0.6}, []),
                                 ({**applied, "WhiteBalance": "Custom", "Temperature": 3200, "Tint": 10}, []),
                                 ({**applied, "WhiteBalance": "Custom", "Temperature": 3200, "Tint": 10},
                                  [{"Temperature": 3200, "Tint": 10}])]:
            edits.append({"fn": "unchanged_since", "format": fmt, "applied": applied, "current": current,
                          "earlier": earlier, "out": unchanged_since(applied, current, fmt, earlier)})
    write("edits", {"cases": clean(edits)})


def style_and_masks() -> None:
    masks = {"MaskGroupBasedCorrections": [
        {"CorrectionName": "Calotype subject", "CorrectionAmount": 1, "LocalShadows2012": 0.2,
         "LocalExposure2012": 0.1, "CorrectionMasks": [{"What": "Mask/Image", "MaskSubType": 1}]}]}
    preset = {"Contrast2012": 20, "Highlights2012": -30, "Temperature": 6500, "WhiteBalance": "Custom",
              "ParametricShadows": -5, "GrainAmount": 15, "ToneCurvePV2012": [0, 0, 64, 56, 192, 200, 255, 255]}
    predicted = {"exposure": 0.4, "temp": 5200.0, "tint": 3.0, "contrast": -10.0, "highlights": -40.0}
    cases = [
        {"fn": "shared_style", "settings": EDITED, "out": shared_style(EDITED)},
        {"fn": "shared_masks", "settings": [{**EDITED[0], **masks}, {**EDITED[1], **masks}, EDITED[2]],
         "out": shared_masks([{**EDITED[0], **masks}, {**EDITED[1], **masks}, EDITED[2]])},
        {"fn": "apply_style", "predicted": to_lightroom(predicted, "raw"), "preset": preset,
         "out": apply_style(to_lightroom(predicted, "raw"), preset)},
        {"fn": "apply_preset", "predicted": to_lightroom(predicted, "raw"), "preset": preset,
         "out": apply_preset(to_lightroom(predicted, "raw"), preset)},
    ]
    for kwargs in [{}, {"preset": preset}, {"preset": preset, "chosen_look": True},
                   {"shoot_look": shared_style(EDITED)},
                   {"crop": crop_settings(2.0, 6000, 4000), "own_settings": UNTOUCHED},
                   {"crop": crop_settings(2.0, 6000, 4000), "own_settings": {**UNTOUCHED, "HasCrop": True,
                                                                            "CropLeft": 0.1}}]:
        c = compose(predicted, "raw", **kwargs)
        cases.append({"fn": "compose", "format": "raw", "predicted": predicted, "kwargs": kwargs,
                      "settings": c.settings, "kept_crop": c.kept_crop})
    write("style", {"cases": clean(cases)})


def dataset(n: int, seed: int):
    """Vectors and slider targets with structure a model can learn (seeded)."""
    rng = np.random.RandomState(seed)
    X = rng.rand(n, DIM).astype(np.float64)
    w = rng.randn(DIM, len(LR_PARAMS)) * 0.3
    base = np.array([0.3, 5200, 4, -30, -40, 40, 10, -8, 15, -3])
    scale = np.array([0.4, 600, 6, 8, 20, 10, 6, 6, 8, 4])
    Y = base + (X - 0.5) @ w * scale
    rows = [dict(zip(LR_PARAMS, map(float, y))) for y in Y]
    return X.tolist(), rows


def models() -> None:
    cases = {}
    for name, n, seed in [("ridge", 20, 7), ("gbr", 160, 8)]:
        X, rows = dataset(n, seed)
        rows[0].pop("highlights")             # undecided values are masked per slider
        as_shot = [i % 3 != 0 for i in range(n)]
        times = [1_000_000.0 + 30.0 * i for i in range(n)]
        art_bytes = train_model_v2(X, rows, VERSION, as_shot=as_shot, capture_times=times)
        art = joblib.load(io.BytesIO(art_bytes))
        Xt, _ = dataset(12, seed + 100)
        preds = []
        for i, v in enumerate(Xt):
            for as_shot_temp, t in [(None, None), (5650.0, times[1] + 60), (5650.0, times[-1] + 5000)]:
                preds.append({"vector_index": i, "as_shot_temp": as_shot_temp, "capture_time": t,
                              "out": run_inference(art_bytes, v, as_shot_temp=as_shot_temp, capture_time=t)})
        meta = {k: art[k] for k in ("type", "n_samples", "constants", "as_shot_share", "as_shot_temp",
                                    "own_wb_times", "lr_params")}
        if art["type"] == "ridge_v2":
            meta["scaler_mean"] = art["scaler"].mean_
            meta["scaler_scale"] = art["scaler"].scale_
            meta["coef"] = [e.coef_ for e in art["model"].estimators_]
            meta["intercept"] = [e.intercept_ for e in art["model"].estimators_]
            meta["untrained"] = art["untrained"]
        cases[name] = {"train": {"vectors": X, "targets": rows, "as_shot": as_shot, "capture_times": times},
                       "artifact": meta, "test_vectors": Xt, "predictions": preds}
    write("models", clean(cases))


def calibration_and_series() -> None:
    rng = np.random.RandomState(3)
    n_ref, n_rest = 10, 8                       # >= MIN_FOR_CHOICE references: blend / blend+scene
    feats = rng.rand(n_ref + n_rest, 8).tolist()
    refs = [{"exposure": 0.2 + 0.1 * (i % 4) + 0.02 * i, "temp": 5000 + 100 * (i % 3) + 7 * i, "tint": 2 + i % 2,
             "contrast": -36, "shadows": 45} for i in range(n_ref)]
    model_refs = [{"exposure": 0.1 * (i % 5), "temp": 5200.0 + 10 * i, "tint": 0.0} for i in range(n_ref)]
    model_rest = [{"exposure": 0.05 * i, "temp": 5300.0, "tint": 1.0} for i in range(n_rest)]
    # References every 5 minutes; the rest 30 s or 4 min after a reference (inside / outside a scene).
    times = [300.0 * i for i in range(n_ref)] + [300.0 * i + (30 if i % 2 else 240) for i in range(n_rest)]
    light = [4800.0 + 40 * i for i in range(n_ref + n_rest)]
    cam = [[math.log2(800 + 100 * (i % 3)), math.log2(1 / 125), math.log2(2.8), 0.0] for i in range(n_ref + n_rest)]
    cases = []
    for label, args in [
        ("without_profile", (refs, None, feats[:n_ref], None, feats[n_ref:])),
        ("with_profile", (refs, model_refs, feats[:n_ref], model_rest, feats[n_ref:])),
    ]:
        for with_times in (False, True):
            kw = dict(reference_times=times[:n_ref], times=times[n_ref:], reference_light=light[:n_ref],
                      light=light[n_ref:], reference_camera=cam[:n_ref], camera=cam[n_ref:]) if with_times else {}
            out, methods = calibrate(*args, **kw)
            cases.append({"fn": "calibrate", "label": label, "with_times": with_times, "args": list(args),
                          "kwargs": kw, "out": out, "methods": methods})
    values = [{"exposure": 0.1 * (i % 4), "temp": 5000 + 150 * (i % 3), "tint": 2.0} for i in range(10)]
    vfeats = (np.repeat(rng.rand(2, 8), 5, axis=0) + rng.rand(10, 8) * 0.02).tolist()
    stimes = [0, 2, 4, 6, 8, 300, 302, 304, 306, 308]
    fixed = [i in (0, 5) for i in range(10)]
    cases.append({"fn": "smooth", "values": values, "features": vfeats, "times": stimes, "fixed": fixed,
                  "out": smooth(values, vfeats, stimes, fixed)})
    write("shoot", {"cases": clean(cases)})


def straighten_maths() -> None:
    cases = []
    for angle, w, h in [(0.0, 6000, 4000), (1.5, 6000, 4000), (-3.0, 4000, 6000), (8.0, 1200, 800)]:
        cases.append({"fn": "crop_settings", "angle": angle, "w": w, "h": h, "out": crop_settings(angle, w, h)})
    rng = np.random.RandomState(5)
    for tilt in (0.0, 1.2, -2.5):
        t = math.radians(tilt)
        segs = []
        for x in np.linspace(100, 900, 9):
            dx = math.tan(t) * 600 + rng.randn() * 0.5
            segs.append([x, 100, x + dx, 700])
        r = tilt_from_segments(np.array(segs), 1000, 800)
        cases.append({"fn": "tilt_from_segments", "segments": segs, "w": 1000, "h": 800,
                      "out": {"crop_angle": r.crop_angle, "lines": r.lines, "spread": r.spread}})
    write("straighten", {"cases": clean(cases)})


def images_and_features() -> None:
    """Generated images (no people, no client photos) and their feature vectors. Rust's
    resamplers differ from Pillow / OpenCV: compared by tolerance, see each case."""
    img_dir = OUT / "images"
    img_dir.mkdir(parents=True, exist_ok=True)
    rng = np.random.RandomState(11)
    cases = []
    specs = [("gradient_warm", (255, 170, 90)), ("gradient_cool", (90, 140, 255)), ("noise_dark", None),
             ("bars", (230, 230, 230))]
    for name, color in specs:
        if color is None:
            arr = (rng.rand(300, 450, 3) * 60).astype(np.uint8)
            img = Image.fromarray(arr)
        else:
            img = Image.new("RGB", (900, 600))
            px = img.load()
            for x in range(900):
                f = x / 899
                for y in range(600):
                    px[x, y] = tuple(int(c * (0.2 + 0.8 * f) * (0.7 + 0.3 * y / 599)) for c in color)
            if name == "bars":
                d = ImageDraw.Draw(img)
                for x in range(60, 900, 120):
                    d.rectangle([x, 0, x + 30, 600], fill=(20, 20, 20))
        buf = io.BytesIO()
        img.save(buf, "JPEG", quality=92)
        (img_dir / f"{name}.jpg").write_bytes(buf.getvalue())
        cases.append({"image": f"images/{name}.jpg", "version": VERSION,
                      "out": compute_features(buf.getvalue(), VERSION),
                      "histogram_v1": compute_features(buf.getvalue(), "histogram-v1")})
    write("features", {"cases": clean(cases)})


def plans() -> None:
    """plan_edit end to end with a Ridge profile (deterministic): which photos get a result and
    exactly which Lightroom settings."""
    X, rows = dataset(24, 21)
    as_shot = [i % 2 == 0 for i in range(24)]
    times = [2_000_000.0 + 40.0 * i for i in range(24)]
    profile_bytes = train_model_v2(X, rows, VERSION, as_shot=as_shot, capture_times=times)
    preset = {"ParametricShadows": -10, "HueAdjustmentOrange": -6, "Clarity2012": 5}
    profile = EditProfile.from_model(profile_bytes, "raw", base_preset=preset,
                                     retouch={"subject": {"LocalShadows2012": 0.2}})
    Xs, _ = dataset(10, 22)
    photos_json = []
    for i, v in enumerate(Xs):
        settings = dict(EDITED[i % 3]) if i in (1, 4, 7) else dict(UNTOUCHED)
        exif = {"capture_time": times[0] + 20.0 * i if i < 8 else None,
                "measured_kelvin": 3300.0 + 50 * i, "iso": 1600.0, "shutter_speed": 1 / 160,
                "aperture": 2.0, "exposure_bias": 0.0}
        analysis = {"preview_size": [1200, 800], "straighten": {"crop_angle": 1.5 if i % 4 == 0 else 0.0,
                                                                 "lines": 9, "spread": 0.1}}
        photos_json.append({"photo_id": f"p{i:02d}", "settings": settings, "vector": v, "exif": exif,
                            "analysis": analysis})
    photos = [ShootPhoto(p["photo_id"], p["settings"], p["vector"], ExifSnapshot(**p["exif"]), p["analysis"])
              for p in photos_json]
    cases = []
    for label, req in [("default", {}), ("learn_from_edits", {"learn_from_edits": True}),
                       ("series", {"consistent_series": True}),
                       ("learn_series_straighten", {"learn_from_edits": True, "consistent_series": True,
                                                    "straighten": True}),
                       ("chosen_look", {"base_preset": {"Contrast2012": 25, "GrainAmount": 10}})]:
        plan = plan_edit(EditRequest.from_payload(req), profile, photos)
        cases.append({"label": label, "request": req, "results": [
            {"photo_id": r.photo_id, "lr_settings": r.lr_settings, "retouch": r.retouch,
             "kept_crop": r.kept_crop} for r in plan.results]})
    write("plan", {"profile": {"train": {"vectors": X, "targets": rows, "as_shot": as_shot,
                                         "capture_times": times}, "base_preset": preset,
                               "retouch": {"subject": {"LocalShadows2012": 0.2}}},
                   "photos": clean(photos_json), "cases": clean(cases)})


GENERATORS = {
    "sliders": sliders_and_edits, "style": style_and_masks, "models": models,
    "shoot": calibration_and_series, "straighten": straighten_maths, "features": images_and_features,
    "plan": plans,
}
# Exact within a float tolerance, also in CI: pure Python + numpy + scikit-learn's Ridge. Features
# (Pillow / OpenCV resamplers, YuNet) and gradient boosting depend on library versions.
DETERMINISTIC = ("sliders", "edits", "style", "shoot", "straighten", "plan")


def main(out: Path | None = None, only: tuple[str, ...] | None = None) -> None:
    global OUT
    if out is not None:
        OUT = out
    for name, fn in GENERATORS.items():
        if only is None or name in only:
            fn()


if __name__ == "__main__":
    main()
