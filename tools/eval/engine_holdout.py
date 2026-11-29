"""Hold-out: the server's (Python) and the local engine's (Rust) training of one profile, measured
on the same photos the photographer corrected.

    python tools/eval/engine_holdout.py <export-dir> <work-dir> --profile Marryween
        [--block 25] [--every 5]
    cargo run --release -p calotype-bridge-core --example engine_holdout -- <work-dir>/split.json \
        <export-dir>/export.json %APPDATA%/Calotype/engine.sqlite3

The training photos are the profile's merged train jobs minus the photos that still hold
Calotype's own result (the no-self-learning guard, unless accepted). Sorted by capture time,
cut into blocks of `--block`; every `--every`-th block is held out — whole stretches of a
shoot, so a held-out photo has no near-identical neighbour in training (random splits flatter).

Python trains `train_model_v2` on the server's vectors (`histstats-face-v2`, from the exported previews), Rust trains on its
own (`histstats-face-v2-rs`, from engine.sqlite3); targets, untouched placeholders and capture
times are the same for both (written to split.json). Scored per slider: mean absolute error and
share within tolerance (`shoot.TOLERANCE`), and all sliders within tolerance per photo.
Temperature / tint count only where both prediction and target carry them.
The work dir holds client data: keep it local.
"""

from __future__ import annotations

import argparse
import json
import sys
from datetime import datetime
from pathlib import Path

import numpy as np
from calotype_edit_serializer.edits import unchanged_since
from calotype_edit_serializer.sliders import FormatType
from calotype_edit_serializer.training import training_target
from calotype_inference_pipeline import compute_features
from calotype_inference_pipeline.model import run_inference, train_model_v2
from calotype_inference_pipeline.shoot import TOLERANCE

def seconds(exif: dict) -> float | None:
    raw = exif.get("date_time_original")
    if not raw:
        return None
    try:
        return datetime.fromisoformat(str(raw)).replace(tzinfo=None).timestamp()
    except ValueError:
        return None


def score(preds: list[dict], targets: list[dict]) -> dict:
    out, all_within = {}, []
    for p in TOLERANCE:
        err = [abs(pr[p] - t[p]) for pr, t in zip(preds, targets) if p in pr and p in t]
        if err:
            e = np.array(err)
            out[p] = {"n": len(e), "mae": float(e.mean()), "within": float((e <= TOLERANCE[p]).mean())}
    for pr, t in zip(preds, targets):
        all_within.append(all(abs(pr[p] - t[p]) <= TOLERANCE[p] for p in TOLERANCE if p in pr and p in t))
    out["all"] = {"n": len(all_within), "within": float(np.mean(all_within))}
    return out


def print_score(name: str, s: dict) -> None:
    print(f"\n{name}")
    for p, v in s.items():
        if p == "all":
            print(f"  {'all sliders':12s} within {v['within']:6.1%}   (n={v['n']})")
        else:
            print(f"  {p:12s} MAE {v['mae']:8.3f}   within {v['within']:6.1%}   (n={v['n']})")


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("export", type=Path)
    ap.add_argument("work", type=Path)
    ap.add_argument("--profile", required=True)
    ap.add_argument("--block", type=int, default=25)
    ap.add_argument("--every", type=int, default=5)
    args = ap.parse_args()

    export = json.loads((args.export / "export.json").read_text(encoding="utf-8"))
    profile = next(p for p in export["profiles"] if p["name"] == args.profile and not p["deleted"])
    fmt: FormatType = profile["format_type"]
    photos = {p["uuid"]: p for p in export["photos"]}
    results: dict[str, list[dict]] = {}
    for r in export["edit_results"]:
        results.setdefault(r["photo"], []).append(r["lr_settings"])

    ids: dict[str, None] = {}
    accepted: set[str] = set()
    untouched: dict = {}
    for job in export["train_jobs"]:
        if job["profile_id"] == profile["id"]:
            ids.update(dict.fromkeys(job["photos"]))
            accepted.update(job["accepted"])
            untouched.update(job["untouched"] or {})

    rows = []
    for uuid in ids:
        photo = photos.get(uuid)
        if photo is None:
            continue
        mine = results.get(uuid, [])
        if uuid not in accepted and mine and unchanged_since(mine[-1], photo["settings"], fmt, mine[:-1][::-1]):
            continue
        target = training_target(photo["settings"], fmt, untouched)
        if not target.sliders:
            continue
        rows.append({"uuid": uuid, "target": target.sliders, "as_shot": target.as_shot,
                     "time": seconds(photo["exif"])})
    rows.sort(key=lambda r: (r["time"] is None, r["time"] or 0.0, r["uuid"]))
    for i, r in enumerate(rows):
        r["test"] = (i // args.block) % args.every == args.every - 1

    # The server's vectors, computed again from the exported previews (the same images it used):
    # no database needed.
    vectors = {}
    for r in rows:
        rel = photos[r["uuid"]].get("preview")
        if rel:
            vectors[r["uuid"]] = compute_features((args.export / rel).read_bytes(), "histstats-face-v2")
    rows = [r for r in rows if r["uuid"] in vectors]

    train = [r for r in rows if not r["test"]]
    test = [r for r in rows if r["test"]]
    print(f"{args.profile}: {len(rows)} corrected photos — {len(train)} train, {len(test)} held out "
          f"(blocks of {args.block}, every {args.every}th)")
    model = train_model_v2([vectors[r["uuid"]] for r in train], [r["target"] for r in train],
                           "histstats-face-v2", as_shot=[r["as_shot"] for r in train],
                           capture_times=[r["time"] for r in train])
    preds = [run_inference(model, vectors[r["uuid"]], capture_time=r["time"]) for r in test]
    print_score("Python (server)", score(preds, [r["target"] for r in test]))

    args.work.mkdir(parents=True, exist_ok=True)
    (args.work / "split.json").write_text(json.dumps({
        "profile": args.profile, "format_type": profile["format_type"],
        "rows": [{"uuid": r["uuid"], "target": r["target"], "as_shot": r["as_shot"], "time": r["time"],
                  "test": r["test"]} for r in rows],
        "tolerance": TOLERANCE,
    }), encoding="utf-8")
    return 0


if __name__ == "__main__":
    sys.exit(main())
