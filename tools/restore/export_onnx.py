"""
Export the restore checkpoints to ONNX for the Bridge (fixed tiles, opset 17) and write a manifest.

    python export_onnx.py --out weights/onnx calotype_v4 calotype_sr_x2 calotype_denoise_v3

The manifest (`manifest.json`) lists per model: file, SHA-256, kind, scale, tile size and the
context margin a runner must discard — what a model store entry needs.
License: Apache-2.0
"""

from __future__ import annotations

import argparse
import hashlib
import json
from pathlib import Path

import torch

from models_zoo import WEIGHTS_DIR, ModelRegistry
from sr_model import load_sr_checkpoint

TILE = 256
# Context pixels around a tile that the runner throws away (see enhance.MARGIN / engine tiling).
MARGIN = 16


def load_net(key: str) -> tuple[torch.nn.Module, dict]:
    """The PyTorch module of a checkpoint in the weights folder and what kind of model it is."""
    meta = json.loads((WEIGHTS_DIR / f"{key}.json").read_text(encoding="utf-8"))
    if meta.get("arch") == "RRDBNet":
        net = load_sr_checkpoint(WEIGHTS_DIR / f"{key}.safetensors")
        return net, {"kind": "denoise" if net.scale == 1 else "upscale", "scale": net.scale}
    loaded = ModelRegistry().load_restoration_model(key, tile_size=TILE)
    return loaded.pt_model.to("cpu").float(), {"kind": "sharpen", "scale": 1}


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as fh:
        for chunk in iter(lambda: fh.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def main() -> None:
    ap = argparse.ArgumentParser(description="Export restore checkpoints to ONNX")
    ap.add_argument("keys", nargs="+", help="checkpoint names in the weights folder (without extension)")
    ap.add_argument("--out", type=Path, default=WEIGHTS_DIR / "onnx")
    args = ap.parse_args()

    args.out.mkdir(parents=True, exist_ok=True)
    manifest = {}
    for key in args.keys:
        net, info = load_net(key)
        dst = args.out / f"{key}.onnx"
        with torch.no_grad():
            torch.onnx.export(
                net.eval(),
                torch.zeros(1, 3, TILE, TILE),
                str(dst),
                input_names=["input"],
                output_names=["output"],
                opset_version=17,
                do_constant_folding=True,
                dynamo=False,
            )
        manifest[key] = {
            "file": dst.name,
            "sha256": sha256(dst),
            "bytes": dst.stat().st_size,
            **info,
            "tile": TILE,
            "margin": MARGIN,
            "input": "float32 NCHW RGB 0..1",
        }
        print(f"{key}: {dst} ({dst.stat().st_size / 1e6:.0f} MB) sha256 {manifest[key]['sha256']}")
    (args.out / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
