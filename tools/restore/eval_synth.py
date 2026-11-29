"""
Ground-truth validation for deblur checkpoints: synthesizes seeded blur on held-out sharp crops
and reports mean PSNR against the sharp reference for the blurred input and every model.
License: Apache-2.0
"""

from __future__ import annotations

import argparse
import math
from pathlib import Path

import numpy as np
import torch
from PIL import Image
from safetensors.torch import load_file as load_safetensors

from image_io import ALL_IMAGE_EXTS, load_image_rgb
from models_zoo import COMMERCIAL_MODELS, NAFNetLocal, convert_safetensors_to_nafnet_state_dict, hf_hub_download
from motion_blur_synth import synthesize_motion_blurred_pair
from train import CLEAN_SYNTH_KWARGS, read_pair_list

PATCH, MARGIN = 256, 36


def load_net(path: str, device: torch.device) -> NAFNetLocal:
    net = NAFNetLocal(img_channel=3, width=64, middle_blk_num=1, enc_blk_nums=[1, 1, 1, 28], dec_blk_nums=[1, 1, 1, 1], tlc_base_size=256)
    net.load_state_dict(convert_safetensors_to_nafnet_state_dict(load_safetensors(path, device="cpu")), strict=True)
    return net.to(device).eval()


def psnr(a: np.ndarray, b: np.ndarray) -> float:
    return -10.0 * math.log10(max(float(np.mean((np.clip(a, 0, 1) - b) ** 2)), 1e-10))


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--val-dir", type=Path, default=None, help="Scharfe Crops für synthetische Verwacklung")
    ap.add_argument("--pair-list", type=Path, default=None, help="Echte Paare (scharf unscharf) statt Synthese")
    ap.add_argument("--pair-root", type=Path, default=None)
    ap.add_argument("--max-pairs", type=int, default=200)
    ap.add_argument("--weights", type=Path, nargs="*", default=[])
    ap.add_argument("--sharp-scale", type=float, default=1.0)
    ap.add_argument("--clean-synth", action="store_true")
    ap.add_argument("--min-blur-px", type=float, default=6.0)
    ap.add_argument("--max-blur-px", type=float, default=30.0)
    ap.add_argument("--repeats", type=int, default=4)
    args = ap.parse_args()

    device = torch.device("cuda" if torch.cuda.is_available() else "cpu")
    spec = COMMERCIAL_MODELS["nafnet-reds"]
    nets = {"nafnet-reds": load_net(hf_hub_download(spec.repo_id, spec.filename), device)}
    for w in args.weights:
        nets[w.stem] = load_net(str(w), device)

    scores: dict[str, list[float]] = {"blurred_input": [], **{k: [] for k in nets}}

    def score(blur: np.ndarray, sharp: np.ndarray) -> None:
        scores["blurred_input"].append(psnr(blur, sharp))
        t = torch.from_numpy(np.ascontiguousarray(blur.transpose(2, 0, 1)))[None].to(device)
        for k, net in nets.items():
            with torch.inference_mode():
                out = net(t)[0].float().cpu().numpy().transpose(1, 2, 0)
            scores[k].append(psnr(out, sharp))

    def report(header: str) -> None:
        print(header)
        for k, v in scores.items():
            print(f"  {k:28s} PSNR={np.mean(v):.2f} dB")

    if args.pair_list is not None:
        pairs = read_pair_list(args.pair_list, args.pair_root or args.pair_list.parent)
        step = max(1, len(pairs) // args.max_pairs)
        for sharp_p, blur_p in pairs[::step][: args.max_pairs]:
            sharp = np.asarray(Image.open(sharp_p).convert("RGB"), dtype=np.float32) / 255.0
            blur = np.asarray(Image.open(blur_p).convert("RGB"), dtype=np.float32) / 255.0
            h, w = min(sharp.shape[0], blur.shape[0], 512), min(sharp.shape[1], blur.shape[1], 512)
            y0, x0 = (sharp.shape[0] - h) // 2, (sharp.shape[1] - w) // 2
            score(blur[y0 : y0 + h, x0 : x0 + w], sharp[y0 : y0 + h, x0 : x0 + w])
        report(f"real pairs={args.pair_list} samples={len(scores['blurred_input'])}")
        return

    paths = sorted(p for p in args.val_dir.rglob("*") if p.suffix.lower() in ALL_IMAGE_EXTS)
    req = PATCH + 2 * MARGIN
    for i, p in enumerate(paths):
        img, _ = load_image_rgb(p, as_float32=False)
        if args.sharp_scale != 1.0:
            h, w, _ = img.shape
            img = np.asarray(Image.fromarray(img).resize((round(w * args.sharp_scale), round(h * args.sharp_scale)), Image.LANCZOS))
        h, w, _ = img.shape
        for r in range(args.repeats):
            rng = np.random.default_rng(1000 * i + r)
            y0 = int(rng.integers(0, h - req + 1))
            x0 = int(rng.integers(0, w - req + 1))
            blur, sharp, _ = synthesize_motion_blurred_pair(
                img[y0 : y0 + req, x0 : x0 + req], min_blur_px=args.min_blur_px, max_blur_px=args.max_blur_px,
                mode="motion", rng=rng, **(CLEAN_SYNTH_KWARGS if args.clean_synth else {}),
            )
            blur = blur[MARGIN:-MARGIN, MARGIN:-MARGIN]
            sharp = sharp[MARGIN:-MARGIN, MARGIN:-MARGIN]
            score(blur, sharp)

    report(f"val={args.val_dir} crops={len(paths)} samples={len(scores['blurred_input'])} scale={args.sharp_scale} clean={args.clean_synth}")


if __name__ == "__main__":
    main()
