"""
Calotype Sharpen Studio Inference Pipeline v2:
  1. Autopilot Blur, Defocus vs. Motion & ISO Noise Analyzer
  2. Optional Pre-Denoise Pass (`nafnet-sidd`)
  3. Multi-Scale Coarse-to-Fine Pyramid Deblurring (`scale_mode="1.0x" | "0.65x" | "0.5x" | "pyramid"`)
     -> Solves large-radius camera shake & missed focus on high-megapixel photos!
  4. Overlapping Tile Processor with Reflection Padding, Block Discard & 2D Cosine Feathering
  5. CIE Lab Color Consistency (`clc`) + Halo-Clamped Morphological Crispness Finisher + Salient Mask Blending

License: Apache-2.0
"""

from __future__ import annotations

import time
from dataclasses import asdict, dataclass
from typing import Callable

import cv2
import numpy as np

from models_zoo import LoadedRestorationModel, ModelRegistry


@dataclass
class AutopilotReport:
    overall_blur: float
    foreground_blur: float
    background_blur: float
    estimated_noise: float
    motion_anisotropy: float     # >0.25 indicates directional motion shake; lower indicates lens/defocus blur
    subject_coverage: float
    recommended_model: str
    recommended_scale_mode: str
    recommended_strength: float
    recommended_crispness: float
    recommended_denoise: float
    recommended_subject_only: bool


@dataclass
class SharpenSettings:
    model_key: str = "nafnet-reds"
    scale_mode: str = "1.0x"           # "1.0x", "0.65x", "0.5x", or "pyramid" (0.5x coarse + 1.0x fine)
    strength: float = 1.0              # 0.0 .. 1.4
    crispness: float = 0.25            # 0.0 .. 1.0 Halo-clamped local edge acutance finisher
    pre_denoise: float = 0.0           # 0.0 .. 1.0
    subject_only: bool = False
    background_strength: float = 0.10
    mask_model: str = "u2netp"
    color_correction: bool = True
    tile_size: int = 256
    tile_overlap: int = 64
    tile_discard: int = 8


@dataclass
class SharpenResult:
    restored_rgb_u8: np.ndarray
    mask_u8: np.ndarray | None
    elapsed_ms: float
    tiles_processed: int
    backend: str
    autopilot: AutopilotReport | None = None
    applied_settings: SharpenSettings | None = None
    restored_rgb_f32: np.ndarray | None = None


def _estimate_blur_noise_and_anisotropy(
    gray_f32: np.ndarray, mask: np.ndarray | None = None
) -> tuple[float, float, float]:
    """
    Estimate:
      - blur_score [0..1] via multi-scale gradient decay
      - noise_score [0..1] via robust MAD of Laplacian
      - motion_anisotropy [0..1] via structure-tensor eigenvalue ratio of gradients
        (directional motion blur attenuates gradients along one axis -> high anisotropy;
         isotropic lens/defocus blur attenuates equally in all directions -> low anisotropy!)
    """
    lap = cv2.Laplacian(gray_f32, cv2.CV_32F, ksize=3)
    gx = cv2.Sobel(gray_f32, cv2.CV_32F, 1, 0, ksize=3)
    gy = cv2.Sobel(gray_f32, cv2.CV_32F, 0, 1, ksize=3)
    grad_mag = np.sqrt(gx * gx + gy * gy + 1e-8)

    if mask is not None:
        sel = mask > 0.45
        if np.count_nonzero(sel) < 256:
            sel = np.ones_like(gray_f32, dtype=bool)
    else:
        sel = np.ones_like(gray_f32, dtype=bool)

    vals = lap[sel]
    mad = float(np.median(np.abs(vals - np.median(vals))))
    sigma_est = mad / 0.6745
    noise_score = float(np.clip((sigma_est - 0.008) / 0.065, 0.0, 1.0))

    p95_grad = float(np.percentile(grad_mag[sel], 95))
    small = cv2.resize(
        gray_f32, (max(16, gray_f32.shape[1] // 2), max(16, gray_f32.shape[0] // 2)), interpolation=cv2.INTER_AREA
    )
    sgx = cv2.Sobel(small, cv2.CV_32F, 1, 0, ksize=3)
    sgy = cv2.Sobel(small, cv2.CV_32F, 0, 1, ksize=3)
    p95_small = float(np.percentile(np.sqrt(sgx * sgx + sgy * sgy + 1e-8), 95))

    fine_to_coarse = p95_grad / max(p95_small, 1e-4)
    blur_from_ratio = np.clip((0.98 - fine_to_coarse) / 0.45, 0.0, 1.0)
    blur_from_grad = np.clip((0.34 - p95_grad) / 0.25, 0.0, 1.0)
    blur_score = float(np.clip(0.65 * blur_from_ratio + 0.35 * blur_from_grad, 0.0, 1.0))

    # Global gradient structure tensor inside region of interest to detect directional camera shake
    jxx = float(np.mean((gx[sel]) ** 2))
    jyy = float(np.mean((gy[sel]) ** 2))
    jxy = float(np.mean(gx[sel] * gy[sel]))
    trace = jxx + jyy + 1e-8
    det_term = np.sqrt(max((jxx - jyy) ** 2 + 4.0 * (jxy**2), 0.0))
    lam1 = 0.5 * (trace + det_term)
    lam2 = max(0.5 * (trace - det_term), 1e-8)
    coherence = float(((lam1 - lam2) / (lam1 + lam2 + 1e-8)))
    return blur_score, noise_score, coherence


def _build_2d_feather_window(h: int, w: int, overlap: int, discard: int) -> np.ndarray:
    def _1d_profile(length: int) -> np.ndarray:
        prof = np.ones(length, dtype=np.float32)
        d = min(discard, length // 8)
        ov = min(max(overlap, d + 4), length // 2)
        if d > 0:
            prof[:d] = 0.0
            prof[-d:] = 0.0
        ramp_len = max(1, ov - d)
        t = np.linspace(0.0, np.pi, ramp_len, endpoint=False, dtype=np.float32)
        ramp = 0.5 * (1.0 - np.cos(t))
        prof[d : d + ramp_len] = ramp
        prof[length - d - ramp_len : length - d] = ramp[::-1]
        return np.maximum(prof, 1e-5)

    return np.outer(_1d_profile(h), _1d_profile(w)).astype(np.float32)


def _compute_tile_starts(total: int, tile: int, stride: int) -> list[int]:
    if total <= tile:
        return [0]
    starts = list(range(0, total - tile, stride))
    if not starts or starts[-1] != total - tile:
        starts.append(total - tile)
    return starts


def run_tiled_inference(
    rgb_f32: np.ndarray,
    model: LoadedRestorationModel,
    tile_size: int = 256,
    overlap: int = 64,
    discard: int = 8,
    progress_cb: Callable[[int, int], None] | None = None,
) -> tuple[np.ndarray, int]:
    orig_h, orig_w, _ = rgb_f32.shape
    margin = max(overlap // 2, discard + 8, 16)
    pad_bottom = max(margin, tile_size - (orig_h + margin) if (orig_h + 2 * margin) < tile_size else margin)
    pad_right = max(margin, tile_size - (orig_w + margin) if (orig_w + 2 * margin) < tile_size else margin)

    padded = cv2.copyMakeBorder(
        rgb_f32, top=margin, bottom=pad_bottom, left=margin, right=pad_right, borderType=cv2.BORDER_REFLECT_101
    )
    ph, pw, _ = padded.shape
    stride = max(32, tile_size - overlap)

    ys = _compute_tile_starts(ph, tile_size, stride)
    xs = _compute_tile_starts(pw, tile_size, stride)

    win2d = _build_2d_feather_window(tile_size, tile_size, overlap=overlap, discard=discard)[:, :, None]
    acc_img = np.zeros_like(padded, dtype=np.float32)
    acc_w = np.zeros((ph, pw, 1), dtype=np.float32)

    coords = [(y, x) for y in ys for x in xs]
    total_tiles = len(coords)
    done = 0
    chunk_sz = max(1, getattr(model, "max_batch_size", 1))

    for start_idx in range(0, total_tiles, chunk_sz):
        batch_coords = coords[start_idx : start_idx + chunk_sz]
        batch_patches = np.stack(
            [padded[y : y + tile_size, x : x + tile_size, :].transpose(2, 0, 1) for (y, x) in batch_coords],
            axis=0,
        ).astype(np.float32, copy=False)
        preds_nchw = model.infer_tiles_batch(np.ascontiguousarray(batch_patches))
        for (y, x), pred_chw in zip(batch_coords, preds_nchw):
            pred_hwc = pred_chw.transpose(1, 2, 0)
            acc_img[y : y + tile_size, x : x + tile_size, :] += pred_hwc * win2d
            acc_w[y : y + tile_size, x : x + tile_size, :] += win2d
        done += len(batch_coords)
        if progress_cb is not None:
            progress_cb(done, total_tiles)

    merged = acc_img / np.maximum(acc_w, 1e-6)
    cropped = merged[margin : margin + orig_h, margin : margin + orig_w, :]
    return np.clip(cropped, 0.0, 1.0), total_tiles


def run_scaled_or_pyramid_deblur(
    working_f32: np.ndarray,
    model: LoadedRestorationModel,
    scale_mode: str = "1.0x",
    tile_size: int = 256,
    overlap: int = 64,
    discard: int = 8,
    progress_cb: Callable[[int, int], None] | None = None,
) -> tuple[np.ndarray, int]:
    """
    Multi-Scale Coarse-to-Fine Restoration:
      - "1.0x": Standard native-resolution tiled pass.
      - "0.65x" / "0.5x": Downsamples so wide blur kernels (15-40 px) shrink into the network's
        optimal receptive field, restores sharp edges, and fuses back onto full-res high frequencies!
      - "pyramid": Coarse 0.5x pass (recovers wide macro-structure) + Fine 1.0x pass (recovers micro-texture)!
    """
    h, w, _ = working_f32.shape
    if scale_mode == "1.0x" or min(h, w) < 320:
        return run_tiled_inference(working_f32, model, tile_size, overlap, discard, progress_cb)

    scale_map = {"0.65x": 0.65, "0.5x": 0.5, "pyramid": 0.5, "deep_pyramid": 0.35}
    s = scale_map.get(scale_mode, 1.0)
    sh, sw = max(128, int(round(h * s))), max(128, int(round(w * s)))

    # Anti-aliased downsample -> neural restoration at matched blur-kernel scale
    coarse_in = cv2.resize(working_f32, (sw, sh), interpolation=cv2.INTER_AREA)
    coarse_out, tiles_c = run_tiled_inference(coarse_in, model, tile_size, overlap, discard)

    # Laplacian Pyramid Frequency Fusion: inject coarse structural recovery without losing native fine detail!
    coarse_in_up = cv2.resize(coarse_in, (w, h), interpolation=cv2.INTER_CUBIC)
    coarse_out_up = cv2.resize(coarse_out, (w, h), interpolation=cv2.INTER_LANCZOS4)
    native_high_freq = working_f32 - coarse_in_up
    fused = np.clip(coarse_out_up + 0.72 * native_high_freq, 0.0, 1.0)

    if scale_mode == "deep_pyramid" and min(h, w) >= 480:
        mid_h, mid_w = max(192, int(round(h * 0.65))), max(192, int(round(w * 0.65)))
        mid_in = cv2.resize(fused, (mid_w, mid_h), interpolation=cv2.INTER_AREA)
        mid_out, tiles_m = run_tiled_inference(mid_in, model, tile_size, overlap, discard)
        mid_in_up = cv2.resize(mid_in, (w, h), interpolation=cv2.INTER_CUBIC)
        mid_out_up = cv2.resize(mid_out, (w, h), interpolation=cv2.INTER_LANCZOS4)
        fused = np.clip(mid_out_up + 0.78 * (fused - mid_in_up), 0.0, 1.0)
        tiles_c += tiles_m

    if scale_mode in ("pyramid", "deep_pyramid"):
        fine_out, tiles_f = run_tiled_inference(fused, model, tile_size, overlap, discard, progress_cb)
        return fine_out, tiles_c + tiles_f

    return fused, tiles_c


def apply_halo_clamped_crispness(rgb_f32: np.ndarray, amount: float = 0.25, noise_gate: float = 0.012) -> np.ndarray:
    """
    Edge-aware multi-band micro-deconvolution with Morphological Local Min/Max Clamping:
      - Enhances real edges (fur, eyes, text, architecture) in luminance only
      - Soft deadzone `noise_gate` ignores flat sensor grain
      - Morphological 5x5 min/max envelope clamp strictly prevents bright/dark overshoot halos!
    """
    if amount <= 0.01:
        return rgb_f32

    lab = cv2.cvtColor(rgb_f32.astype(np.float32), cv2.COLOR_RGB2Lab)
    L = lab[:, :, 0]  # [0..100]

    # Multi-scale Difference of Gaussians (fine 0.9px + medium 2.0px)
    blur_fine = cv2.GaussianBlur(L, (0, 0), sigmaX=0.95)
    blur_med = cv2.GaussianBlur(L, (0, 0), sigmaX=2.1)
    detail = 0.65 * (L - blur_fine) + 0.35 * (blur_fine - blur_med)

    # Soft noise coring so smooth sky/bokeh grain is never sharpened
    gate = noise_gate * 100.0
    mag = np.abs(detail)
    weight = np.clip((mag - gate) / max(gate * 1.5, 1e-4), 0.0, 1.0)
    boosted_L = L + (amount * 1.65) * detail * weight

    # Strict Halo / Overshoot Clamp within 5x5 local neighborhood envelope!
    kernel = cv2.getStructuringElement(cv2.MORPH_ELLIPSE, (5, 5))
    l_min = cv2.erode(L, kernel) - 1.5
    l_max = cv2.dilate(L, kernel) + 1.5
    lab[:, :, 0] = np.clip(boosted_L, np.maximum(0.0, l_min), np.minimum(100.0, l_max))

    return np.clip(cv2.cvtColor(lab, cv2.COLOR_Lab2RGB), 0.0, 1.0)


def apply_color_consistency(restored_rgb: np.ndarray, reference_rgb: np.ndarray) -> np.ndarray:
    ref_lab = cv2.cvtColor(reference_rgb.astype(np.float32), cv2.COLOR_RGB2Lab)
    res_lab = cv2.cvtColor(restored_rgb.astype(np.float32), cv2.COLOR_RGB2Lab)

    sigma = max(15.0, min(reference_rgb.shape[:2]) * 0.025)
    ref_l_low = cv2.GaussianBlur(ref_lab[:, :, 0], (0, 0), sigmaX=sigma)
    res_l_low = cv2.GaussianBlur(res_lab[:, :, 0], (0, 0), sigmaX=sigma)
    corrected_l = np.clip(res_lab[:, :, 0] + (ref_l_low - res_l_low), 0.0, 100.0)

    ref_a_low = cv2.GaussianBlur(ref_lab[:, :, 1], (0, 0), sigmaX=sigma * 0.5)
    res_a_low = cv2.GaussianBlur(res_lab[:, :, 1], (0, 0), sigmaX=sigma * 0.5)
    ref_b_low = cv2.GaussianBlur(ref_lab[:, :, 2], (0, 0), sigmaX=sigma * 0.5)
    res_b_low = cv2.GaussianBlur(res_lab[:, :, 2], (0, 0), sigmaX=sigma * 0.5)

    corrected_a = res_lab[:, :, 1] + (ref_a_low - res_a_low)
    corrected_b = res_lab[:, :, 2] + (ref_b_low - res_b_low)

    out_lab = np.stack([corrected_l, corrected_a, corrected_b], axis=-1).astype(np.float32)
    return np.clip(cv2.cvtColor(out_lab, cv2.COLOR_Lab2RGB), 0.0, 1.0)


class SharpenEngine:
    def __init__(self, hf_token: str | None = None) -> None:
        self.registry = ModelRegistry(hf_token=hf_token)

    def autopilot(self, rgb_u8: np.ndarray, mask_model: str = "u2netp") -> AutopilotReport:
        h, w, _ = rgb_u8.shape
        scale = min(1.0, 1024.0 / max(h, w))
        work = cv2.resize(rgb_u8, (int(round(w * scale)), int(round(h * scale))), interpolation=cv2.INTER_AREA)
        rgb_f32 = work.astype(np.float32) / 255.0
        gray = cv2.cvtColor(rgb_f32, cv2.COLOR_RGB2GRAY)

        mask = self.registry.predict_salient_mask(rgb_f32, mask_model=mask_model)
        subj_cov = float(np.mean(mask > 0.4))

        overall_blur, est_noise, _ = _estimate_blur_noise_and_anisotropy(gray, None)
        fg_blur, _, fg_aniso = _estimate_blur_noise_and_anisotropy(gray, mask)
        bg_blur, _, _ = _estimate_blur_noise_and_anisotropy(gray, 1.0 - mask)

        # Distinguish directional camera shake vs isotropic out-of-focus / lens blur!
        if fg_aniso >= 0.24:
            rec_model = "restormer-motion" if fg_blur >= 0.42 else "nafnet-reds"
        else:
            rec_model = "restormer-defocus" if fg_blur >= 0.35 else "nafnet-reds"

        # High-megapixel photos with heavy blur need multi-scale pyramid recovery!
        rec_scale = "pyramid" if (max(h, w) >= 1100 and fg_blur >= 0.38) else "1.0x"
        rec_denoise = round(float(np.clip((est_noise - 0.22) * 0.65, 0.0, 0.55)), 2)
        rec_strength = round(float(np.clip(0.80 + fg_blur * 0.40, 0.65, 1.20)), 2)
        rec_crisp = round(float(np.clip(0.20 + fg_blur * 0.45 - est_noise * 0.20, 0.10, 0.65)), 2)
        rec_subj_only = bool(0.06 <= subj_cov <= 0.80 and (bg_blur >= 0.35 or est_noise >= 0.25))

        return AutopilotReport(
            overall_blur=round(overall_blur, 3),
            foreground_blur=round(fg_blur, 3),
            background_blur=round(bg_blur, 3),
            estimated_noise=round(est_noise, 3),
            motion_anisotropy=round(fg_aniso, 3),
            subject_coverage=round(subj_cov, 3),
            recommended_model=rec_model,
            recommended_scale_mode=rec_scale,
            recommended_strength=rec_strength,
            recommended_crispness=rec_crisp,
            recommended_denoise=rec_denoise,
            recommended_subject_only=rec_subj_only,
        )

    def process(
        self,
        rgb_u8: np.ndarray,
        settings: SharpenSettings | None = None,
        run_autopilot: bool = False,
        cached_mask_f32: np.ndarray | None = None,
        progress_cb: Callable[[int, int], None] | None = None,
    ) -> SharpenResult:
        t0 = time.perf_counter()
        if settings is None:
            settings = SharpenSettings()

        if rgb_u8.dtype == np.uint8:
            orig_f32 = rgb_u8.astype(np.float32) / 255.0
            u8_for_ap = rgb_u8
        else:
            orig_f32 = np.clip(rgb_u8.astype(np.float32), 0.0, 1.0)
            u8_for_ap = np.clip(orig_f32 * 255.0 + 0.5, 0, 255).astype(np.uint8)

        ap_report: AutopilotReport | None = None
        if run_autopilot:
            ap_report = self.autopilot(u8_for_ap, mask_model=settings.mask_model)
            settings = SharpenSettings(
                model_key=ap_report.recommended_model,
                scale_mode=ap_report.recommended_scale_mode,
                strength=ap_report.recommended_strength,
                crispness=ap_report.recommended_crispness,
                pre_denoise=ap_report.recommended_denoise,
                subject_only=ap_report.recommended_subject_only,
                background_strength=settings.background_strength,
                mask_model=settings.mask_model,
                color_correction=settings.color_correction,
                tile_size=settings.tile_size,
                tile_overlap=settings.tile_overlap,
                tile_discard=settings.tile_discard,
            )

        working = orig_f32
        total_tiles = 0

        # Stage 1: Optional Pre-Denoise
        if settings.pre_denoise > 0.02:
            dn_model = self.registry.load_restoration_model("nafnet-sidd", tile_size=settings.tile_size)
            denoised, dn_tiles = run_tiled_inference(
                working, dn_model, tile_size=settings.tile_size, overlap=settings.tile_overlap, discard=settings.tile_discard
            )
            total_tiles += dn_tiles
            alpha_dn = float(np.clip(settings.pre_denoise, 0.0, 1.0))
            working = (1.0 - alpha_dn) * working + alpha_dn * denoised

        # Stage 2: Neural Deblurring (Native or Multi-Scale Coarse-to-Fine Pyramid)
        deblur_model = self.registry.load_restoration_model(settings.model_key, tile_size=settings.tile_size)
        restored, db_tiles = run_scaled_or_pyramid_deblur(
            working,
            deblur_model,
            scale_mode=settings.scale_mode,
            tile_size=settings.tile_size,
            overlap=settings.tile_overlap,
            discard=settings.tile_discard,
            progress_cb=progress_cb,
        )
        total_tiles += db_tiles

        # Deconvolution Impulse/Speckle Guard for Defocus models:
        # Suppresses isolated 1-2px dark/bright deconvolution pits on grainy film/ISO while keeping connected edges 100% intact!
        if settings.model_key == "restormer-defocus":
            med = cv2.medianBlur(restored.astype(np.float32), 3)
            impulse = restored - med
            # Connected step edges have median == edge; isolated 1px pepper speckles deviate sharply from 3x3 median
            restored = med + np.clip(impulse, -0.045, 0.045)

        # Stage 3: CIE Lab Color & Exposure Lock (`clc`)
        if settings.color_correction:
            restored = apply_color_consistency(restored, orig_f32)

        # Stage 4: Halo-Clamped Crispness Finisher
        if settings.crispness > 0.01:
            restored = apply_halo_clamped_crispness(restored, amount=settings.crispness)

        # Stage 5: Strength Blend
        s = float(np.clip(settings.strength, 0.0, 1.4))
        if s <= 1.0:
            blended = (1.0 - s) * orig_f32 + s * restored
        else:
            boost = s - 1.0
            blended = apply_halo_clamped_crispness(restored, amount=boost * 0.7)

        # Stage 6: Salient Subject Masking
        mask_u8: np.ndarray | None = None
        if settings.subject_only:
            mask_f32 = (
                cached_mask_f32
                if (cached_mask_f32 is not None and cached_mask_f32.shape == orig_f32.shape[:2])
                else self.registry.predict_salient_mask(orig_f32, mask_model=settings.mask_model)
            )
            bg_s = float(np.clip(settings.background_strength, 0.0, 1.0))
            eff_mask = (bg_s + (1.0 - bg_s) * mask_f32)[:, :, None]
            blended = (1.0 - eff_mask) * orig_f32 + eff_mask * blended
            mask_u8 = np.clip(mask_f32 * 255.0 + 0.5, 0, 255).astype(np.uint8)

        out_u8 = np.clip(blended * 255.0 + 0.5, 0, 255).astype(np.uint8)
        elapsed_ms = (time.perf_counter() - t0) * 1000.0
        return SharpenResult(
            restored_rgb_u8=out_u8,
            mask_u8=mask_u8,
            elapsed_ms=round(elapsed_ms, 1),
            tiles_processed=total_tiles,
            backend=deblur_model.backend_name,
            autopilot=ap_report,
            applied_settings=settings,
            restored_rgb_f32=np.clip(blended, 0.0, 1.0).astype(np.float32),
        )

    @staticmethod
    def report_to_dict(report: AutopilotReport | None) -> dict | None:
        return asdict(report) if report is not None else None
