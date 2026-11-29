"""
Denoise photos with a Calotype denoise checkpoint, with a strength control.

    python denoise.py --strength 0.7 --output outputs/dn foto1.jpg foto2.jpg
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
from upscale import upscale_tiled

DEFAULT_STRENGTH = 0.7


def blend_strength(original_u8: np.ndarray, denoised_u8: np.ndarray, strength: float) -> np.ndarray:
    """Mix the denoised image with the original: 0 keeps the original, 1 the full network output."""
    s = float(np.clip(strength, 0.0, 1.0))
    orig = original_u8.astype(np.float32)
    return np.clip(orig + s * (denoised_u8.astype(np.float32) - orig) + 0.5, 0, 255).astype(np.uint8)


def denoise(net: RRDBNet, rgb_u8: np.ndarray, device: torch.device, strength: float = DEFAULT_STRENGTH, tile: int = 512) -> np.ndarray:
    """Denoise an RGB uint8 image; `strength` (0..1) sets how much of the removed grain stays out."""
    if net.scale != 1:
        raise ValueError("Diese Gewichte sind ein Upscaler, kein Entrauscher.")
    return blend_strength(rgb_u8, upscale_tiled(net, rgb_u8, device, tile=tile), strength)


def main() -> None:
    ap = argparse.ArgumentParser(description="Fotos mit Calotype Denoise entrauschen")
    ap.add_argument("inputs", nargs="+", type=Path)
    ap.add_argument("--weights", type=Path, default=Path("weights/calotype_denoise_v3.safetensors"))
    ap.add_argument("--output", type=Path, default=Path("outputs/dn"))
    ap.add_argument("--strength", type=float, default=DEFAULT_STRENGTH, help="0 = Original, 1 = volle Entrauschung")
    ap.add_argument("--tile", type=int, default=512)
    ap.add_argument("--vram-frac", type=float, default=0.16)
    args = ap.parse_args()
    if not 0.0 <= args.strength <= 1.0:
        raise SystemExit("--strength muss zwischen 0 und 1 liegen.")

    device = torch.device("cuda" if torch.cuda.is_available() else "cpu")
    if device.type == "cuda" and 0.05 <= args.vram_frac <= 0.98:
        torch.cuda.set_per_process_memory_fraction(args.vram_frac)
    net = load_sr_checkpoint(args.weights).to(device)
    args.output.mkdir(parents=True, exist_ok=True)
    for path in args.inputs:
        out = denoise(net, read_rgb(path), device, strength=args.strength, tile=args.tile)
        dst = args.output / f"{path.stem}_dn.png"
        cv2.imencode(".png", cv2.cvtColor(out, cv2.COLOR_RGB2BGR))[1].tofile(dst)
        print(f"{path.name} -> {dst} (Stärke {args.strength:.2f})")


if __name__ == "__main__":
    main()
