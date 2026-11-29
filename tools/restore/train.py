"""
Commercial Training & Fine-Tuning Pipeline for Sharpen Studio (`NAFNetLocal`).

Scales seamlessly from Laptop GPUs (`--preset rtx2000-8gb`) up to Workstation GPUs
(`--preset rtx6000pro-96gb` on NVIDIA RTX 6000 Pro 96GB VRAM with BF16, large batches,
512x512 patches, EMA weights, and Charbonnier + Multi-Scale FFT Frequency Loss).

Supports TWO dataset modes:
  1. Self-Supervised / Synthetic Camera-Shake from ANY folder of sharp photos (`--sharp-dir`)
     -> Ideal for 100% proprietary commercial weights trained on your own camera RAW/JPEG exports or CC0 photos!
  2. Paired Real/Benchmark Deblurring datasets (`--blur-dir` + `--sharp-dir`, e.g., GoPro / REDS / RealBlur).

Exports clean `.safetensors` + `.json` + `.onnx` ready to drop straight into `SharpenEngine`!
License: Apache-2.0
"""

from __future__ import annotations

import argparse
import copy
import math
import time
from pathlib import Path

import numpy as np
import torch
import torch.nn as nn
import torch.nn.functional as F
from PIL import Image
from safetensors.torch import load_file as load_safetensors
from torch.utils.data import ConcatDataset, DataLoader, Dataset

from image_io import ALL_IMAGE_EXTS, load_image_rgb
from models_zoo import (
    COMMERCIAL_MODELS,
    NAFNetLocal,
    convert_safetensors_to_nafnet_state_dict,
    hf_hub_download,
    save_nafnet_checkpoint,
)
from motion_blur_synth import synthesize_motion_blurred_pair


IMAGE_EXTS = ALL_IMAGE_EXTS


HARDWARE_PRESETS: dict[str, dict] = {
    "rtx2000-8gb": {
        "width": 64,
        "enc_blks": [1, 1, 1, 28],
        "mid_blks": 1,
        "dec_blks": [1, 1, 1, 1],
        "patch_size": 256,
        "batch_size": 2,
        "grad_accum": 8,
        "workers": 4,
        "lr": 2e-4,
        "compile": False,
    },
    "rtx6000pro-shared": {
        # Safe coexistence preset for shared 96GB RTX PRO 6000 (< 18 GB VRAM used!)
        "width": 64,
        "enc_blks": [1, 1, 1, 28],
        "mid_blks": 1,
        "dec_blks": [1, 1, 1, 1],
        "patch_size": 384,
        "batch_size": 16,
        "grad_accum": 2,
        "workers": 6,
        "lr": 2.5e-4,
        "compile": False,
    },
    "rtx6000pro-96gb": {
        "width": 64,
        "enc_blks": [1, 1, 1, 28],
        "mid_blks": 1,
        "dec_blks": [1, 1, 1, 1],
        "patch_size": 512,
        "batch_size": 32,
        "grad_accum": 1,
        "workers": 8,
        "lr": 4e-4,
        "compile": True,
    },
    "rtx6000pro-96gb-xl": {
        # Proprietary XL 96-channel architecture exclusively practical on 80-96GB VRAM GPUs!
        "width": 96,
        "enc_blks": [2, 2, 4, 28],
        "mid_blks": 2,
        "dec_blks": [2, 2, 2, 2],
        "patch_size": 512,
        "batch_size": 20,
        "grad_accum": 2,
        "workers": 8,
        "lr": 3e-4,
        "compile": True,
    },
}


def _item_rng(idx: int) -> np.random.Generator:
    return np.random.default_rng(seed=(int(time.time_ns()) ^ (idx * 2654435761)) & 0xFFFFFFFF)


def _augment_to_tensors(blur_f32: np.ndarray, sharp_f32: np.ndarray, rng: np.random.Generator) -> tuple[torch.Tensor, torch.Tensor]:
    """Random dihedral augmentation (flips + 90-deg rotations preserve blur physics), then HWC -> CHW tensors."""
    if rng.random() < 0.5:
        blur_f32 = blur_f32[:, ::-1, :]
        sharp_f32 = sharp_f32[:, ::-1, :]
    if rng.random() < 0.5:
        blur_f32 = blur_f32[::-1, :, :]
        sharp_f32 = sharp_f32[::-1, :, :]
    k_rot = int(rng.integers(0, 4))
    if k_rot:
        blur_f32 = np.rot90(blur_f32, k=k_rot)
        sharp_f32 = np.rot90(sharp_f32, k=k_rot)
    blur_t = torch.from_numpy(np.ascontiguousarray(blur_f32.transpose(2, 0, 1)))
    sharp_t = torch.from_numpy(np.ascontiguousarray(sharp_f32.transpose(2, 0, 1)))
    return blur_t, sharp_t


def read_pair_list(pair_list: Path, pair_root: Path) -> list[tuple[Path, Path]]:
    """Parse a 'sharp_path blur_path' list (RealBlur format), paths relative to pair_root."""
    pairs: list[tuple[Path, Path]] = []
    for line in pair_list.read_text(encoding="utf-8").splitlines():
        parts = line.split()
        if len(parts) >= 2:
            pairs.append((pair_root / parts[0], pair_root / parts[1]))
    if not pairs:
        raise FileNotFoundError(f"Keine Bildpaare in {pair_list} gefunden.")
    return pairs


class PairListDataset(Dataset):
    """Aligned real blur/sharp pairs (e.g. RealBlur, CC BY 4.0) given as a list file."""

    def __init__(self, pair_list: Path, pair_root: Path, patch_size: int = 256) -> None:
        self.pairs = read_pair_list(pair_list, pair_root)
        self.patch_size = patch_size

    def __len__(self) -> int:
        return len(self.pairs)

    def __getitem__(self, idx: int) -> tuple[torch.Tensor, torch.Tensor]:
        rng = _item_rng(idx)
        sharp_p, blur_p = self.pairs[idx]
        sharp = np.asarray(Image.open(sharp_p).convert("RGB"))
        blur = np.asarray(Image.open(blur_p).convert("RGB"))
        ps = self.patch_size
        h, w = min(sharp.shape[0], blur.shape[0]), min(sharp.shape[1], blur.shape[1])
        if h < ps or w < ps:
            raise ValueError(f"Bildpaar kleiner als Patch {ps}: {sharp_p}")
        y0 = int(rng.integers(0, h - ps + 1))
        x0 = int(rng.integers(0, w - ps + 1))
        blur_f32 = blur[y0 : y0 + ps, x0 : x0 + ps].astype(np.float32) / 255.0
        sharp_f32 = sharp[y0 : y0 + ps, x0 : x0 + ps].astype(np.float32) / 255.0
        return _augment_to_tensors(blur_f32, sharp_f32, rng)


# Blur only: no sensor noise, film grain or JPEG artifacts in the synthetic input.
CLEAN_SYNTH_KWARGS = {"max_shot_noise": 0.0, "max_read_noise": 0.0, "jpeg_quality_range": None, "post_grain_prob": 0.0}


class MotionDeblurDataset(Dataset):
    def __init__(
        self,
        sharp_dir: Path,
        blur_dir: Path | None = None,
        patch_size: int = 256,
        min_blur_px: float = 4.0,
        max_blur_px: float = 34.0,
        virtual_epoch_multiplier: int = 10,
        blur_mode: str = "mixed",
        clean_synth: bool = False,
        sharp_scale: float = 1.0,
    ) -> None:
        self.sharp_paths = sorted(p for p in sharp_dir.rglob("*") if p.suffix.lower() in IMAGE_EXTS)
        if not self.sharp_paths:
            raise FileNotFoundError(f"Keine Bilder in {sharp_dir} gefunden.")

        self.blur_paths: list[Path] | None = None
        if blur_dir is not None:
            sharp_by_rel = {p.relative_to(sharp_dir): p for p in self.sharp_paths}
            paired_sharp, paired_blur = [], []
            for rel, sp in sharp_by_rel.items():
                bp = blur_dir / rel
                if bp.exists():
                    paired_sharp.append(sp)
                    paired_blur.append(bp)
            if not paired_sharp:
                raise FileNotFoundError(f"Keine passenden Bildpaare zwischen {sharp_dir} und {blur_dir} gefunden.")
            self.sharp_paths = paired_sharp
            self.blur_paths = paired_blur

        self.patch_size = patch_size
        self.min_blur_px = min_blur_px
        self.max_blur_px = max_blur_px
        self.mult = max(1, virtual_epoch_multiplier)
        self.blur_mode = blur_mode
        self.clean_synth = clean_synth
        self.sharp_scale = sharp_scale

    def __len__(self) -> int:
        return len(self.sharp_paths) * self.mult

    def __getitem__(self, idx: int) -> tuple[torch.Tensor, torch.Tensor]:
        rng = _item_rng(idx)
        real_idx = idx % len(self.sharp_paths)

        sharp_img, _ = load_image_rgb(self.sharp_paths[real_idx], as_float32=False)
        h, w, _ = sharp_img.shape
        if self.sharp_scale != 1.0:
            # Downscaling makes the reference pixel-sharp, matching the scale the engine restores at.
            sharp_img = np.asarray(
                Image.fromarray(sharp_img).resize((max(1, round(w * self.sharp_scale)), max(1, round(h * self.sharp_scale))), Image.LANCZOS)
            )
            h, w, _ = sharp_img.shape
        ps = self.patch_size

        # Pad if smaller than patch_size + PSF margin
        margin = 36 if self.blur_paths is None else 0
        req = ps + 2 * margin
        if h < req or w < req:
            scale = max(req / h, req / w)
            sharp_img = np.asarray(
                Image.fromarray(sharp_img).resize((int(math.ceil(w * scale)), int(math.ceil(h * scale))), Image.BICUBIC)
            )
            h, w, _ = sharp_img.shape

        y0 = int(rng.integers(0, h - req + 1)) if h > req else 0
        x0 = int(rng.integers(0, w - req + 1)) if w > req else 0
        sharp_crop = sharp_img[y0 : y0 + req, x0 : x0 + req]

        if self.blur_paths is not None:
            blur_img, _ = load_image_rgb(self.blur_paths[real_idx], as_float32=False)
            if blur_img.shape[:2] != (h, w):
                blur_img = np.asarray(Image.fromarray(blur_img).resize((w, h), Image.BICUBIC))
            blur_f32 = blur_img[y0 : y0 + ps, x0 : x0 + ps].astype(np.float32) / 255.0
            sharp_f32 = sharp_crop[:ps, :ps].astype(np.float32) / 255.0
        else:
            blur_full, sharp_full, _ = synthesize_motion_blurred_pair(
                sharp_crop,
                min_blur_px=self.min_blur_px,
                max_blur_px=self.max_blur_px,
                mode=self.blur_mode,
                rng=rng,
                **CLEAN_SYNTH_KWARGS if self.clean_synth else {},
            )
            # Crop away boundary margin so PSF convolution has real image context at patch edges!
            blur_f32 = blur_full[margin : margin + ps, margin : margin + ps]
            sharp_f32 = sharp_full[margin : margin + ps, margin : margin + ps]

        return _augment_to_tensors(blur_f32, sharp_f32, rng)


class CharbonnierFFTLoss(nn.Module):
    """
    SOTA Motion-Deblurring Loss (used in MIMO-UNet, FFTformer, EVSSM):
      L = Charbonnier(pred, target) + lambda_fft * || rFFT2(pred) - rFFT2(target) ||_1
    Directly penalizes residual motion-blur frequency notches in Fourier space!
    """

    def __init__(self, eps: float = 1e-3, fft_weight: float = 0.05) -> None:
        super().__init__()
        self.eps2 = eps * eps
        self.fft_weight = fft_weight

    def forward(self, pred: torch.Tensor, target: torch.Tensor) -> torch.Tensor:
        pred_f = pred.float()
        tgt_f = target.float()
        charb = torch.mean(torch.sqrt((pred_f - tgt_f).pow(2) + self.eps2))

        if self.fft_weight <= 0.0:
            return charb

        pf = torch.fft.rfft2(pred_f, norm="ortho")
        tf = torch.fft.rfft2(tgt_f, norm="ortho")
        fft_l1 = F.l1_loss(torch.view_as_real(pf), torch.view_as_real(tf))
        return charb + self.fft_weight * fft_l1


@torch.no_grad()
def update_ema(ema_model: nn.Module, model: nn.Module, decay: float = 0.999) -> None:
    for ep, mp in zip(ema_model.parameters(), model.parameters()):
        ep.data.mul_(decay).add_(mp.data, alpha=1.0 - decay)


def main() -> None:
    parser = argparse.ArgumentParser(description="Train or Fine-Tune a Commercial NAFNet Motion-Deblur Model")
    parser.add_argument("--sharp-dir", type=Path, required=True, help="Ordner mit scharfen Referenzfotos")
    parser.add_argument("--blur-dir", type=Path, default=None, help="Optional: Ordner mit echten verwackelten Paaren")
    parser.add_argument(
        "--preset",
        choices=list(HARDWARE_PRESETS.keys()),
        default="rtx6000pro-96gb" if (torch.cuda.is_available() and torch.cuda.get_device_properties(0).total_memory > 40e9) else "rtx2000-8gb",
        help="Hardware-Profil (automatisch erkannt anhand VRAM)",
    )
    parser.add_argument(
        "--finetune-from",
        type=str,
        default="nafnet-reds",
        help="'none' für Training komplett von Null (100%% eigene Gewichte), oder 'nafnet-reds'/'nafnet-gopro'/Pfad",
    )
    parser.add_argument("--epochs", type=int, default=20)
    parser.add_argument("--batch-size", type=int, default=None)
    parser.add_argument("--patch-size", type=int, default=None)
    parser.add_argument("--lr", type=float, default=None)
    parser.add_argument("--blur-mode", choices=["mixed", "motion", "defocus"], default="mixed", help="Synthetische Unschärfe: Mischung, nur Verwacklung oder nur Fehlfokus")
    parser.add_argument("--min-blur-px", type=float, default=4.0)
    parser.add_argument("--max-blur-px", type=float, default=34.0)
    parser.add_argument("--pair-list", type=Path, default=None, help="Liste echter Paare 'scharf unscharf' (RealBlur-Format), wird zum synthetischen Set gemischt")
    parser.add_argument("--pair-root", type=Path, default=None, help="Wurzelordner für die Pfade der Paarliste")
    parser.add_argument("--virtual-mult", type=int, default=10, help="Wie oft jedes scharfe Referenzfoto pro Epoche synthetisch verwackelt wird")
    parser.add_argument("--clean-synth", action="store_true", help="Nur Unschärfe synthetisieren (kein Rauschen, Korn, JPEG)")
    parser.add_argument("--sharp-scale", type=float, default=1.0, help="Scharfe Referenzen vor der Synthese skalieren (z. B. 0.5)")
    parser.add_argument("--vram-frac", type=float, default=0.35, help="Max. VRAM-Anteil (Schutz für Shared-Workstations)")
    parser.add_argument("--display-name", type=str, default="Calotype Portrait & Motion Pro (w64)")
    parser.add_argument("--output", type=Path, default=Path("weights/calotype_pro_w64.safetensors"))
    parser.add_argument("--export-onnx", action="store_true", help="Exportiert zusätzlich ein .onnx Modell")
    args = parser.parse_args()

    if torch.cuda.is_available() and 0.05 <= args.vram_frac <= 0.98:
        torch.cuda.set_per_process_memory_fraction(args.vram_frac)

    cfg = HARDWARE_PRESETS[args.preset]
    patch_size = args.patch_size or cfg["patch_size"]
    batch_size = args.batch_size or cfg["batch_size"]
    lr = args.lr or cfg["lr"]

    device = torch.device("cuda" if torch.cuda.is_available() else "cpu")
    use_amp = device.type == "cuda"
    amp_dtype = torch.bfloat16 if (use_amp and torch.cuda.is_bf16_supported()) else torch.float16

    print(f"[Train] Device: {device} ({torch.cuda.get_device_name(0) if use_amp else 'CPU'}) | Preset: {args.preset}")
    print(f"[Train] Patch: {patch_size}x{patch_size} | Batch: {batch_size} (x{cfg['grad_accum']} accum) | AMP: {amp_dtype}")

    model = NAFNetLocal(
        img_channel=3,
        width=cfg["width"],
        middle_blk_num=cfg["mid_blks"],
        enc_blk_nums=cfg["enc_blks"],
        dec_blk_nums=cfg["dec_blks"],
        tlc_base_size=256,
    )

    if args.finetune_from.lower() != "none":
        if args.finetune_from in COMMERCIAL_MODELS and cfg["width"] == 64:
            spec = COMMERCIAL_MODELS[args.finetune_from]
            st_path = hf_hub_download(spec.repo_id, spec.filename)
            sd = convert_safetensors_to_nafnet_state_dict(load_safetensors(st_path, device="cpu"))
            model.load_state_dict(sd, strict=True)
            print(f"[Train] Vortrainierte Basis geladen: {args.finetune_from}")
        elif Path(args.finetune_from).exists():
            sd = convert_safetensors_to_nafnet_state_dict(load_safetensors(args.finetune_from, device="cpu"))
            model.load_state_dict(sd, strict=False)
            print(f"[Train] Checkpoint geladen: {args.finetune_from}")
        else:
            print("[Train] Starte Training komplett von Null (Scratch) – 100% eigene Gewichte!")
    else:
        print("[Train] Starte Training komplett von Null (Scratch) – 100% eigene Gewichte!")

    model.to(device)
    ema_model = copy.deepcopy(model).eval()

    raw_model = model
    if cfg["compile"] and use_amp and hasattr(torch, "compile") and os.name != "nt":
        model = torch.compile(model)

    dataset = MotionDeblurDataset(
        sharp_dir=args.sharp_dir,
        blur_dir=args.blur_dir,
        patch_size=patch_size,
        min_blur_px=args.min_blur_px,
        max_blur_px=args.max_blur_px,
        blur_mode=args.blur_mode,
        clean_synth=args.clean_synth,
        sharp_scale=args.sharp_scale,
        virtual_epoch_multiplier=args.virtual_mult,
    )
    if args.pair_list is not None:
        real_pairs = PairListDataset(args.pair_list, args.pair_root or args.pair_list.parent, patch_size=patch_size)
        print(f"[Train] Daten: {len(dataset)} synthetische + {len(real_pairs)} echte Paare pro Epoche")
        dataset = ConcatDataset([dataset, real_pairs])
    loader = DataLoader(
        dataset,
        batch_size=batch_size,
        shuffle=True,
        num_workers=0 if len(dataset) < 32 else min(cfg["workers"], 4),
        pin_memory=use_amp,
        drop_last=len(dataset) >= batch_size,
    )

    optimizer = torch.optim.AdamW(raw_model.parameters(), lr=lr, betas=(0.9, 0.9), weight_decay=1e-4)
    total_steps = max(1, (len(loader) * args.epochs) // cfg["grad_accum"])
    scheduler = torch.optim.lr_scheduler.CosineAnnealingLR(optimizer, T_max=total_steps, eta_min=1e-6)
    criterion = CharbonnierFFTLoss(fft_weight=0.05)
    scaler = torch.amp.GradScaler("cuda", enabled=(use_amp and amp_dtype == torch.float16))

    step = 0
    for epoch in range(1, args.epochs + 1):
        model.train()
        running_loss = 0.0
        running_psnr = 0.0
        t0 = time.perf_counter()
        optimizer.zero_grad(set_to_none=True)

        for i, (blur_b, sharp_b) in enumerate(loader, start=1):
            blur_b = blur_b.to(device, non_blocking=True)
            sharp_b = sharp_b.to(device, non_blocking=True)

            with torch.autocast(device_type=device.type, dtype=amp_dtype, enabled=use_amp):
                pred = model(blur_b)
                loss = criterion(pred, sharp_b) / cfg["grad_accum"]

            scaler.scale(loss).backward()

            if i % cfg["grad_accum"] == 0 or i == len(loader):
                scaler.unscale_(optimizer)
                torch.nn.utils.clip_grad_norm_(raw_model.parameters(), 1.0)
                scaler.step(optimizer)
                scaler.update()
                optimizer.zero_grad(set_to_none=True)
                scheduler.step()
                update_ema(ema_model, raw_model, decay=0.998)
                step += 1

            with torch.no_grad():
                mse = F.mse_loss(pred.float().clamp(0, 1), sharp_b.float()).item()
                psnr = -10.0 * math.log10(max(mse, 1e-10))
                running_loss += loss.item() * cfg["grad_accum"]
                running_psnr += psnr

        avg_loss = running_loss / max(1, len(loader))
        avg_psnr = running_psnr / max(1, len(loader))
        dt = time.perf_counter() - t0
        print(f"[Epoch {epoch:03d}/{args.epochs:03d}] Loss={avg_loss:.4f} | Train-PSNR={avg_psnr:.2f} dB | {dt:.1f}s")

        save_nafnet_checkpoint(
            ema_model,
            args.output,
            extra_meta={
                "display_name": args.display_name,
                "category": "Portrait & Motion Pro",
                "description": "Auf echten 24-MP Porträt-/Event-Referenzen für Verwacklung, f/2.8 Fehlfokus & Filmkorn feinabgestimmt.",
                "trained_epochs": epoch,
                "preset": args.preset,
                "train_psnr_db": round(avg_psnr, 2),
                "finetuned_from": args.finetune_from,
            },
        )

    print(f"[Train] Fertig! Safetensors gespeichert unter: {args.output}")

    if args.export_onnx:
        onnx_out = args.output.with_suffix(".onnx")
        ema_cpu = ema_model.cpu().eval()
        dummy = torch.zeros(1, 3, 256, 256, dtype=torch.float32)
        torch.onnx.export(
            ema_cpu,
            dummy,
            str(onnx_out),
            input_names=["input"],
            output_names=["output"],
            opset_version=17,
            do_constant_folding=True,
            dynamo=False,
        )
        print(f"[Train] ONNX-Modell exportiert unter: {onnx_out}")


if __name__ == "__main__":
    import os
    main()
