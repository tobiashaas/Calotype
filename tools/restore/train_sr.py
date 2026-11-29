"""
Training pipeline for Calotype's own upscaler (RRDBNet, non-generative, fidelity-oriented).

Trains from scratch on a folder of sharp HR crops: each sample is a random HR patch plus a low-resolution
input synthesised from it (optional mild lens blur, downscale, sensor noise, JPEG). After every epoch the EMA
weights are scored on held-out crops against plain bicubic and Lanczos upscaling.
License: Apache-2.0
"""

from __future__ import annotations

import argparse
import copy
import math
import time
from pathlib import Path

import cv2
import numpy as np
import torch
from torch.utils.data import DataLoader, Dataset

from image_io import ALL_IMAGE_EXTS
from sr_model import RRDBNet, save_sr_checkpoint
from train import CharbonnierFFTLoss, _augment_to_tensors, _item_rng, update_ema

_DOWN_INTERPS = (cv2.INTER_AREA, cv2.INTER_CUBIC, cv2.INTER_LINEAR)


def list_images(folder: Path) -> list[Path]:
    paths = sorted(p for p in folder.rglob("*") if p.suffix.lower() in ALL_IMAGE_EXTS)
    if not paths:
        raise FileNotFoundError(f"Keine Bilder in {folder} gefunden.")
    return paths


def read_rgb(path: Path, shrink: float = 1.0) -> np.ndarray:
    """Read an image as RGB uint8; `shrink` < 1 area-downscales it (averages residual grain out of targets)."""
    bgr = cv2.imdecode(np.fromfile(path, dtype=np.uint8), cv2.IMREAD_COLOR)
    if bgr is None:
        raise ValueError(f"Bild nicht lesbar: {path}")
    if shrink < 1.0:
        bgr = cv2.resize(bgr, (round(bgr.shape[1] * shrink), round(bgr.shape[0] * shrink)), interpolation=cv2.INTER_AREA)
    return cv2.cvtColor(bgr, cv2.COLOR_BGR2RGB)


def _jpeg_roundtrip(img_f32: np.ndarray, quality: int) -> np.ndarray:
    u8 = cv2.cvtColor((np.clip(img_f32, 0.0, 1.0) * 255.0 + 0.5).astype(np.uint8), cv2.COLOR_RGB2BGR)
    _, buf = cv2.imencode(".jpg", u8, [cv2.IMWRITE_JPEG_QUALITY, quality])
    return cv2.cvtColor(cv2.imdecode(buf, cv2.IMREAD_COLOR), cv2.COLOR_BGR2RGB).astype(np.float32) / 255.0


# Shot-noise gains of the two fixed validation levels (about 8/255 and 20/255 at mid grey, the range
# measured in flat areas of developed ISO 6400-25600 photos).
NOISE_GAIN_LIGHT = 4e-3
NOISE_GAIN_STRONG = 2.4e-2
# Developed photos carry almost pure luminance noise (raw converters remove colour noise): measured chroma share.
_CHROMA_SHARE_DEVELOPED = 0.15


def _noise_field(shape: tuple[int, ...], rng: np.random.Generator, blur_sigma: float) -> np.ndarray:
    field = rng.standard_normal(shape, dtype=np.float32)
    if blur_sigma > 0:
        field = cv2.GaussianBlur(field, (0, 0), blur_sigma)
    return field / (field.std() + 1e-8)


def add_camera_noise(img_f32: np.ndarray, rng: np.random.Generator, gain: float | None = None) -> np.ndarray:
    """Signal-dependent sensor noise applied in linear light, spatially correlated like demosaiced noise.

    The field mixes a luminance part (shared by all channels) with a colour part. With an explicit `gain`
    the recipe is fixed (used for validation); otherwise gain, correlation, colour share, capture
    sharpening of the grain and an optional JPEG round trip are drawn at random.
    """
    fixed = gain is not None
    a = gain if fixed else float(np.exp(rng.uniform(np.log(2e-4), np.log(5e-2))))
    b = a * (0.01 if fixed else float(rng.uniform(0.002, 0.05)))
    lin = np.power(img_f32, 2.2)
    h, w = lin.shape[:2]
    sigma = 0.6 if fixed else (float(rng.uniform(0.4, 1.0)) if rng.random() < 0.85 else 0.0)
    luma = _noise_field((h, w), rng, sigma)[..., None]
    chroma = _noise_field((h, w, 3), rng, sigma)
    if not fixed and rng.random() < 0.5:
        coarse = cv2.resize(rng.standard_normal((h // 2, w // 2, 3), dtype=np.float32), (w, h), interpolation=cv2.INTER_LINEAR)
        chroma = chroma + float(rng.uniform(0.3, 1.0)) * coarse / (coarse.std() + 1e-8)
    chroma -= chroma.mean(axis=2, keepdims=True)
    chroma /= chroma.std() + 1e-8
    # Half of the random draws are developed-photo-like (little colour noise), the rest covers up to per-channel noise.
    share = _CHROMA_SHARE_DEVELOPED if fixed else float(rng.uniform(0.05, 0.3) if rng.random() < 0.5 else rng.uniform(0.3, 0.85))
    noise = np.sqrt(1.0 - share**2) * luma + share * chroma
    if not fixed and rng.random() < 0.3:
        amount = float(rng.uniform(0.3, 1.0))
        noise = noise + amount * (noise - cv2.GaussianBlur(noise, (0, 0), float(rng.uniform(0.8, 1.5))))
        noise /= noise.std() + 1e-8
    noisy = np.power(np.clip(lin + np.sqrt(a * lin + b) * noise, 0.0, 1.0), 1.0 / 2.2).astype(np.float32)
    if not fixed and rng.random() < 0.4:
        noisy = _jpeg_roundtrip(noisy, int(rng.integers(75, 99)))
    return noisy


def load_noise_bank(path: Path) -> np.ndarray:
    """Real noise patches (N x P x P x 3, int8 residuals in 8-bit steps) harvested from flat areas of noisy photos."""
    return np.load(path)["patches"]


def add_real_noise(img_f32: np.ndarray, rng: np.random.Generator, bank: np.ndarray, strength: float) -> np.ndarray:
    """Add one harvested noise patch, randomly flipped/rotated and mirror-tiled over the image, scaled by `strength`."""
    patch = bank[int(rng.integers(0, len(bank)))]
    if rng.random() < 0.5:
        patch = patch[:, ::-1]
    patch = np.rot90(patch, k=int(rng.integers(0, 4)))
    h, w = img_f32.shape[:2]
    ps = patch.shape[0]
    oy, ox = int(rng.integers(0, ps)), int(rng.integers(0, ps))
    tiled = np.pad(patch, ((0, oy + h), (0, ox + w), (0, 0)), mode="symmetric")[oy : oy + h, ox : ox + w]
    return np.clip(img_f32 + tiled.astype(np.float32) * (strength / 255.0), 0.0, 1.0)


# Strength factors of the two fixed validation levels when a real-noise bank is used.
REAL_NOISE_LIGHT = 0.5
REAL_NOISE_STRONG = 1.2


def make_noisy(img_f32: np.ndarray, rng: np.random.Generator, bank: np.ndarray | None) -> np.ndarray:
    """Random training degradation for denoising: mostly real harvested noise when a bank is given, else synthetic."""
    if bank is not None and rng.random() < 0.7:
        noisy = add_real_noise(img_f32, rng, bank, float(np.exp(rng.uniform(np.log(0.3), np.log(1.8)))))
        return _jpeg_roundtrip(noisy, int(rng.integers(80, 99))) if rng.random() < 0.3 else noisy
    return add_camera_noise(img_f32, rng)


def make_lowres(hr_f32: np.ndarray, scale: int, rng: np.random.Generator, degrade: bool, bank: np.ndarray | None = None) -> np.ndarray:
    """Synthesise the network input for an HR patch (RGB float32 in 0..1).

    Scale 2/4: low-resolution image, clean (`degrade=False`) or with blur, noise and JPEG.
    Scale 1 (denoising): same size with noise; `degrade=False` is the fixed light level, `True` the random
    training mix. With a `bank` the noise is real harvested noise, otherwise the synthetic camera model.
    """
    if scale == 1:
        if degrade:
            return make_noisy(hr_f32, rng, bank)
        if bank is not None:
            return add_real_noise(hr_f32, rng, bank, REAL_NOISE_LIGHT)
        return add_camera_noise(hr_f32, rng, gain=NOISE_GAIN_LIGHT)
    h, w = hr_f32.shape[:2]
    size = (w // scale, h // scale)
    if not degrade:
        return cv2.resize(hr_f32, size, interpolation=cv2.INTER_AREA)
    img = hr_f32
    if rng.random() < 0.6:
        img = cv2.GaussianBlur(img, (0, 0), sigmaX=float(rng.uniform(0.3, 1.6)), sigmaY=float(rng.uniform(0.3, 1.6)))
    lr = cv2.resize(img, size, interpolation=_DOWN_INTERPS[int(rng.integers(0, len(_DOWN_INTERPS)))])
    if rng.random() < 0.5:
        lr = lr + rng.normal(0.0, rng.uniform(0.5, 5.0) / 255.0, lr.shape).astype(np.float32)
    lr = np.clip(lr, 0.0, 1.0)
    if rng.random() < 0.5:
        lr = _jpeg_roundtrip(lr, int(rng.integers(60, 99)))
    return lr


class SuperResDataset(Dataset):
    def __init__(self, hr_dir: Path, scale: int, hr_patch: int, virtual_mult: int, degrade: bool, shrink: float = 1.0, bank: np.ndarray | None = None) -> None:
        self.shrink = shrink
        self.bank = bank
        self.paths = list_images(hr_dir)
        self.scale = scale
        self.hr_patch = hr_patch
        self.virtual_mult = virtual_mult
        self.degrade = degrade

    def __len__(self) -> int:
        return len(self.paths) * self.virtual_mult

    def __getitem__(self, idx: int) -> tuple[torch.Tensor, torch.Tensor]:
        rng = _item_rng(idx)
        hr = read_rgb(self.paths[idx % len(self.paths)], self.shrink)
        ps = self.hr_patch
        if hr.shape[0] < ps or hr.shape[1] < ps:
            raise ValueError(f"Bild kleiner als Patch {ps}: {self.paths[idx % len(self.paths)]}")
        y0 = int(rng.integers(0, hr.shape[0] - ps + 1))
        x0 = int(rng.integers(0, hr.shape[1] - ps + 1))
        hr_f32 = hr[y0 : y0 + ps, x0 : x0 + ps].astype(np.float32) / 255.0
        # Square patches: the dihedral augmentation is applied to the HR patch before the LR input is derived.
        hr_t, _ = _augment_to_tensors(hr_f32, hr_f32, rng)
        hr_aug = np.ascontiguousarray(hr_t.numpy().transpose(1, 2, 0))
        lr = make_lowres(hr_aug, self.scale, rng, self.degrade, self.bank)
        return torch.from_numpy(np.ascontiguousarray(lr.transpose(2, 0, 1))), hr_t


def psnr(a: np.ndarray, b: np.ndarray) -> float:
    return -10.0 * math.log10(max(float(np.mean((a - b) ** 2)), 1e-10))


class Validator:
    """Fixed held-out set: centre crops with an easy and a hard seeded input each (denoising: light and strong noise)."""

    def __init__(self, val_dir: Path, scale: int, crop: int = 512, shrink: float = 1.0, bank: np.ndarray | None = None) -> None:
        self.scale = scale
        self.items: list[tuple[np.ndarray, np.ndarray, np.ndarray]] = []
        for i, p in enumerate(list_images(val_dir)):
            hr = read_rgb(p, shrink)
            crop = min(crop, hr.shape[0] // 4 * 4, hr.shape[1] // 4 * 4)
            y0, x0 = (hr.shape[0] - crop) // 2, (hr.shape[1] - crop) // 2
            hr_f32 = hr[y0 : y0 + crop, x0 : x0 + crop].astype(np.float32) / 255.0
            clean = make_lowres(hr_f32, scale, np.random.default_rng(i), degrade=False, bank=bank)
            if scale == 1 and bank is not None:
                rough = add_real_noise(hr_f32, np.random.default_rng(1000 + i), bank, REAL_NOISE_STRONG)
            elif scale == 1:
                rough = add_camera_noise(hr_f32, np.random.default_rng(1000 + i), gain=NOISE_GAIN_STRONG)
            else:
                rough = make_lowres(hr_f32, scale, np.random.default_rng(1000 + i), degrade=True)
            self.items.append((hr_f32, clean, rough))

    def _mean(self, upscale) -> tuple[float, float]:
        clean = [psnr(upscale(c), hr) for hr, c, _ in self.items]
        rough = [psnr(upscale(r), hr) for hr, _, r in self.items]
        return float(np.mean(clean)), float(np.mean(rough))

    def baseline(self, interp: int) -> tuple[float, float]:
        s = self.scale
        return self._mean(lambda lr: np.clip(cv2.resize(lr, (lr.shape[1] * s, lr.shape[0] * s), interpolation=interp), 0, 1))

    @torch.inference_mode()
    def model(self, net: torch.nn.Module, device: torch.device) -> tuple[float, float]:
        def run(lr: np.ndarray) -> np.ndarray:
            t = torch.from_numpy(np.ascontiguousarray(lr.transpose(2, 0, 1)))[None].to(device)
            return net(t)[0].float().clamp(0, 1).cpu().numpy().transpose(1, 2, 0)

        return self._mean(run)


def main() -> None:
    ap = argparse.ArgumentParser(description="Train Calotype's own upscaler (RRDBNet) from scratch")
    ap.add_argument("--hr-dir", type=Path, required=True, help="Ordner mit scharfen HR-Ausschnitten")
    ap.add_argument("--val-dir", type=Path, required=True, help="Zurückgehaltene HR-Ausschnitte zur Messung")
    ap.add_argument("--scale", type=int, choices=[1, 2, 4], default=2, help="2/4 = Hochskalieren, 1 = Entrauschen")
    ap.add_argument("--epochs", type=int, default=40)
    ap.add_argument("--batch-size", type=int, default=16)
    ap.add_argument("--hr-patch", type=int, default=256, help="Kantenlänge der HR-Patches (LR = HR / Faktor)")
    ap.add_argument("--virtual-mult", type=int, default=4, help="Zufällige Patches pro Ausschnitt und Epoche")
    ap.add_argument("--lr", type=float, default=2e-4)
    ap.add_argument("--num-block", type=int, default=23)
    ap.add_argument("--no-degrade", action="store_true", help="Nur sauberes Herunterskalieren (kein Blur, Rauschen, JPEG)")
    ap.add_argument("--shrink", type=float, default=1.0, help="Zielbilder vor dem Training verkleinern (z. B. 0.5 mittelt Restkorn heraus)")
    ap.add_argument("--noise-bank", type=Path, default=None, help="Nur Entrauschen: .npz mit echten Rauschmustern (harvest)")
    ap.add_argument("--workers", type=int, default=8)
    ap.add_argument("--vram-frac", type=float, default=0.16, help="Max. VRAM-Anteil (Schutz für Shared-Workstations)")
    ap.add_argument("--max-steps", type=int, default=0, help="Nur für Probeläufe: nach so vielen Schritten abbrechen")
    ap.add_argument("--output", type=Path, default=Path("weights/calotype_sr_x2.safetensors"))
    args = ap.parse_args()

    if args.hr_patch % max(4, args.scale * 2):
        raise SystemExit(f"--hr-patch muss durch {max(4, args.scale * 2)} teilbar sein.")
    easy, hard = ("leicht", "stark") if args.scale == 1 else ("sauber", "degradiert")
    device = torch.device("cuda" if torch.cuda.is_available() else "cpu")
    use_amp = device.type == "cuda"
    if use_amp and 0.05 <= args.vram_frac <= 0.98:
        torch.cuda.set_per_process_memory_fraction(args.vram_frac)
    amp_dtype = torch.bfloat16 if (use_amp and torch.cuda.is_bf16_supported()) else torch.float16

    model = RRDBNet(scale=args.scale, num_block=args.num_block).to(device).to(memory_format=torch.channels_last)
    ema_model = copy.deepcopy(model).eval()
    bank = load_noise_bank(args.noise_bank) if (args.scale == 1 and args.noise_bank) else None
    dataset = SuperResDataset(args.hr_dir, args.scale, args.hr_patch, args.virtual_mult, degrade=not args.no_degrade, shrink=args.shrink, bank=bank)
    loader = DataLoader(
        dataset,
        batch_size=args.batch_size,
        shuffle=True,
        num_workers=args.workers,
        pin_memory=use_amp,
        drop_last=True,
        persistent_workers=args.workers > 0,
    )
    validator = Validator(args.val_dir, args.scale, shrink=args.shrink, bank=bank)
    params = sum(p.numel() for p in model.parameters()) / 1e6
    print(f"[SR] {device} | x{args.scale} | {params:.1f} M Parameter | {len(dataset.paths)} Ausschnitte, {len(loader)} Schritte/Epoche | AMP {amp_dtype}")
    baselines = (("verrauscht", cv2.INTER_NEAREST),) if args.scale == 1 else (("bicubic", cv2.INTER_CUBIC), ("lanczos", cv2.INTER_LANCZOS4))
    for name, interp in baselines:
        c, r = validator.baseline(interp)
        print(f"[SR] Basis {name:10s} Val-PSNR {easy}={c:.2f} dB | {hard}={r:.2f} dB", flush=True)

    optimizer = torch.optim.AdamW(model.parameters(), lr=args.lr, betas=(0.9, 0.99), weight_decay=0.0)
    scheduler = torch.optim.lr_scheduler.CosineAnnealingLR(optimizer, T_max=len(loader) * args.epochs, eta_min=1e-6)
    criterion = CharbonnierFFTLoss(fft_weight=0.05)
    scaler = torch.amp.GradScaler("cuda", enabled=(use_amp and amp_dtype == torch.float16))

    step = 0
    best = -1.0
    for epoch in range(1, args.epochs + 1):
        model.train()
        running = 0.0
        t0 = time.perf_counter()
        for lr_b, hr_b in loader:
            lr_b = lr_b.to(device, non_blocking=True).contiguous(memory_format=torch.channels_last)
            hr_b = hr_b.to(device, non_blocking=True)
            with torch.autocast(device_type=device.type, dtype=amp_dtype, enabled=use_amp):
                loss = criterion(model(lr_b), hr_b)
            optimizer.zero_grad(set_to_none=True)
            scaler.scale(loss).backward()
            scaler.unscale_(optimizer)
            torch.nn.utils.clip_grad_norm_(model.parameters(), 1.0)
            scaler.step(optimizer)
            scaler.update()
            scheduler.step()
            update_ema(ema_model, model, decay=0.999)
            running += loss.item()
            step += 1
            if args.max_steps and step >= args.max_steps:
                break
        n = step - (epoch - 1) * len(loader)
        with torch.autocast(device_type=device.type, dtype=amp_dtype, enabled=use_amp):
            clean, rough = validator.model(ema_model, device)
        peak = torch.cuda.max_memory_allocated() / 2**30 if use_amp else 0.0
        print(
            f"[Epoch {epoch:03d}/{args.epochs:03d}] Loss={running / max(1, n):.4f} | Val-PSNR {easy}={clean:.2f} dB | "
            f"{hard}={rough:.2f} dB | {time.perf_counter() - t0:.0f}s | VRAM {peak:.1f} GB",
            flush=True,
        )
        meta = {
            "display_name": "Calotype Denoise" if args.scale == 1 else f"Calotype Upscale x{args.scale}",
            "license": "Proprietary weights (own photos), architecture code MIT",
            "trained_epochs": epoch,
            "val_psnr_clean_db": round(clean, 2),
            "val_psnr_degraded_db": round(rough, 2),
        }
        save_sr_checkpoint(ema_model, args.output.with_name(args.output.stem + "_last.safetensors"), meta)
        if clean + rough > best:
            best = clean + rough
            save_sr_checkpoint(ema_model, args.output, meta)
        if args.max_steps and step >= args.max_steps:
            break
    print(f"[SR] Fertig. Bestes Modell: {args.output}")


if __name__ == "__main__":
    main()
