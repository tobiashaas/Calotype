"""Rust features against Python's on real previews (local only, nothing is written to the repo).

    cargo run --release -p calotype-models --example features_compare -- <jpegs> > rust.jsonl
    uv run python tools/parity/compare_features.py rust.jsonl

Prints per photo whether both found a face, the overlap of the face boxes, and the largest
difference per feature block (histograms, tone statistics, face values).
"""

from __future__ import annotations

import json
import sys
from pathlib import Path

import numpy as np
from PIL import Image

from calotype_inference_pipeline import compute_features
from calotype_inference_pipeline.faces import largest_face_box


def iou(a, b) -> float:
    ax, ay, aw, ah = a
    bx, by, bw, bh = b
    x0, y0, x1, y1 = max(ax, bx), max(ay, by), min(ax + aw, bx + bw), min(ay + ah, by + bh)
    inter = max(0, x1 - x0) * max(0, y1 - y0)
    return inter / (aw * ah + bw * bh - inter)


def main() -> None:
    rows = [json.loads(line) for line in Path(sys.argv[1]).read_text(encoding="utf-8").splitlines() if line]
    agree, ious, blocks = 0, [], {"hist": [], "stats": [], "face": []}
    for r in rows:
        data = Path(r["path"]).read_bytes()
        py_box = largest_face_box(np.asarray(Image.open(r["path"]).convert("RGB")))
        py_vec = np.array(compute_features(data, "histstats-face-v2"))
        rs_vec = np.array(r["vector"])
        rs_box = r["face"]
        same = (py_box is None) == (rs_box is None)
        agree += same
        overlap = iou(py_box, rs_box) if py_box and rs_box else None
        if overlap is not None:
            ious.append(overlap)
        d = np.abs(py_vec - rs_vec)
        for k, sl in (("hist", slice(0, 128)), ("stats", slice(128, 148)), ("face", slice(148, 153))):
            blocks[k].append(float(d[sl].max()))
        print(f"{Path(r['path']).name}: face py={py_box} rs={rs_box} iou={overlap and round(overlap, 3)} "
              f"hist={d[:128].max():.4f} stats={d[128:148].max():.4f} face={d[148:].max():.4f} rust={r['ms']:.0f} ms")
    print(f"\n{len(rows)} photos: face found / not found the same in {agree}; "
          f"box IoU median {np.median(ious) if ious else float('nan'):.3f} (min {min(ious) if ious else float('nan'):.3f})")
    for k, v in blocks.items():
        print(f"{k}: max difference median {np.median(v):.4f}, worst {max(v):.4f}")


if __name__ == "__main__":
    main()
