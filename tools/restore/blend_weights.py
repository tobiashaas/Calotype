"""
Weight-space interpolation between the pretrained base and a fine-tuned checkpoint:
theta = (1 - alpha) * base + alpha * finetuned. Keeps the base's robustness on real blur
while moving towards the fine-tuned look.
License: Apache-2.0
"""

from __future__ import annotations

import argparse
from pathlib import Path

import torch
from safetensors.torch import load_file as load_safetensors

from models_zoo import COMMERCIAL_MODELS, NAFNetLocal, convert_safetensors_to_nafnet_state_dict, hf_hub_download, save_nafnet_checkpoint


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--finetuned", type=Path, required=True)
    ap.add_argument("--base", type=str, default="nafnet-reds")
    ap.add_argument("--alpha", type=float, required=True)
    ap.add_argument("--output", type=Path, required=True)
    args = ap.parse_args()

    spec = COMMERCIAL_MODELS[args.base]
    base = convert_safetensors_to_nafnet_state_dict(load_safetensors(hf_hub_download(spec.repo_id, spec.filename), device="cpu"))
    ft = convert_safetensors_to_nafnet_state_dict(load_safetensors(str(args.finetuned), device="cpu"))
    net = NAFNetLocal(img_channel=3, width=64, middle_blk_num=1, enc_blk_nums=[1, 1, 1, 28], dec_blk_nums=[1, 1, 1, 1], tlc_base_size=256)
    blended = {k: torch.lerp(base[k].float(), ft[k].float(), args.alpha) for k in ft}
    net.load_state_dict(blended, strict=True)
    save_nafnet_checkpoint(
        net,
        args.output,
        extra_meta={
            "display_name": f"Calotype Blend a={args.alpha:.2f} (w64)",
            "category": "Portrait & Motion Pro",
            "description": f"Gewichts-Interpolation: {1 - args.alpha:.0%} {args.base} + {args.alpha:.0%} {args.finetuned.stem}.",
            "blend_alpha": args.alpha,
            "blend_base": args.base,
            "blend_finetuned": args.finetuned.stem,
        },
    )
    print(f"saved {args.output}")


if __name__ == "__main__":
    main()
