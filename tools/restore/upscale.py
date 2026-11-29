"""
Upscale photos with a Calotype RRDBNet checkpoint (tiled, so large photos fit in little VRAM).

    python upscale.py --weights weights/calotype_sr_x2.safetensors --output outputs/sr foto1.jpg foto2.jpg
License: Apache-2.0
"""

from __future__ import annotations

import argparse
from pathlib import Path

import cv2
import numpy as np
import torch

from sr_model import RRDBNet, load_sr_checkpoint
from train_sr import read_rgb


@torch.inference_mode()
def upscale_tiled(net: RRDBNet, rgb_u8: np.ndarray, device: torch.device, tile: int = 512, margin: int = 16) -> np.ndarray:
    """Run the net on overlapping tiles and keep only each tile's interior (margin is discarded context)."""
    s = net.scale
    h, w = rgb_u8.shape[:2]
    src = torch.from_numpy(np.ascontiguousarray(rgb_u8.transpose(2, 0, 1))).float().div(255.0)[None]
    out = np.empty((h * s, w * s, 3), dtype=np.uint8)
    amp = device.type == "cuda"
    for y in range(0, h, tile):
        for x in range(0, w, tile):
            y0, x0 = max(0, y - margin), max(0, x - margin)
            y1, x1 = min(h, y + tile + margin), min(w, x + tile + margin)
            with torch.autocast(device_type=device.type, dtype=torch.bfloat16, enabled=amp):
                pred = net(src[..., y0:y1, x0:x1].to(device))
            pred = pred[0].float().clamp(0, 1).mul(255.0).round().byte().cpu().numpy().transpose(1, 2, 0)
            ty, tx = min(tile, h - y), min(tile, w - x)
            out[y * s : (y + ty) * s, x * s : (x + tx) * s] = pred[(y - y0) * s : (y - y0 + ty) * s, (x - x0) * s : (x - x0 + tx) * s]
    return out


def main() -> None:
    ap = argparse.ArgumentParser(description="Upscale photos with a Calotype SR checkpoint")
    ap.add_argument("inputs", nargs="+", type=Path)
    ap.add_argument("--weights", type=Path, default=Path("weights/calotype_sr_x2.safetensors"))
    ap.add_argument("--output", type=Path, default=Path("outputs/sr"))
    ap.add_argument("--tile", type=int, default=512)
    ap.add_argument("--vram-frac", type=float, default=0.16)
    args = ap.parse_args()

    device = torch.device("cuda" if torch.cuda.is_available() else "cpu")
    if device.type == "cuda" and 0.05 <= args.vram_frac <= 0.98:
        torch.cuda.set_per_process_memory_fraction(args.vram_frac)
    net = load_sr_checkpoint(args.weights).to(device)
    args.output.mkdir(parents=True, exist_ok=True)
    for path in args.inputs:
        up = upscale_tiled(net, read_rgb(path), device, tile=args.tile)
        dst = args.output / f"{path.stem}_x{net.scale}.png"
        cv2.imencode(".png", cv2.cvtColor(up, cv2.COLOR_RGB2BGR))[1].tofile(dst)
        print(f"{path.name} -> {dst} ({up.shape[1]}x{up.shape[0]})")


if __name__ == "__main__":
    main()
