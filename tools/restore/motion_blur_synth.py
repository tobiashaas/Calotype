"""
Physically grounded Camera-Shake (Motion Blur) & Sensor Degradation Synthesizer.

Operates in LINEAR light (sRGB -> Linear -> PSF Convolution + Poisson-Gaussian Noise -> sRGB -> JPEG)
so specular highlights, bokeh balls, and low-light streaks behave like real camera physics.
License: Apache-2.0
"""

from __future__ import annotations

import io
import math
import numpy as np
import cv2
from PIL import Image


def srgb_to_linear(img: np.ndarray) -> np.ndarray:
    """Convert float32 sRGB [0, 1] to linear light [0, 1]."""
    img = np.clip(img, 0.0, 1.0)
    return np.where(img <= 0.04045, img / 12.92, ((img + 0.055) / 1.055) ** 2.4).astype(np.float32)


def linear_to_srgb(img: np.ndarray) -> np.ndarray:
    """Convert float32 linear light [0, 1] to sRGB [0, 1]."""
    img = np.clip(img, 0.0, 1.0)
    return np.where(img <= 0.0031308, img * 12.92, 1.055 * (np.maximum(img, 1e-8) ** (1.0 / 2.4)) - 0.055).astype(
        np.float32
    )


def generate_camera_shake_psf(
    kernel_size: int = 45,
    anxiety: float = 0.008,
    num_steps: int = 160,
    max_length: float | None = None,
    rng: np.random.Generator | None = None,
) -> np.ndarray:
    """
    Generate a realistic non-uniform 2D camera-shake Point Spread Function (PSF)
    inspired by Boracchi & Foi ("Modeling the Performance of Image Restoration from Motion Blur").

    Simulates realistic shutter-time hand movement (smooth inertial arc with optional shutter-press hook)
    rather than an isotropic Gaussian blob.
    Returns a float32 2D kernel of shape (kernel_size, kernel_size) summing to 1.0.
    """
    if rng is None:
        rng = np.random.default_rng()

    if kernel_size % 2 == 0:
        kernel_size += 1

    if max_length is None:
        max_length = rng.uniform(6.0, kernel_size * 0.85)

    pos = np.zeros((num_steps, 2), dtype=np.float64)
    angle = rng.uniform(0.0, 2.0 * math.pi)
    vel = np.array([math.cos(angle), math.sin(angle)], dtype=np.float64)
    perp = np.array([-vel[1], vel[0]], dtype=np.float64)
    curvature = rng.normal(0.0, 0.035) * anxiety * 100.0
    jerk_step = int(rng.integers(num_steps // 3, (2 * num_steps) // 3)) if rng.random() < 0.35 else -1

    for t in range(1, num_steps):
        # Smooth angular drift + slight hand tremor along shutter exposure
        acc = perp * curvature + rng.normal(0.0, 0.06, size=2) * (anxiety * 50.0)
        vel = 0.97 * vel + acc
        vel /= max(np.linalg.norm(vel), 1e-6)
        if t == jerk_step:
            # Shutter-button release micro-hook
            hook_angle = rng.uniform(-1.1, 1.1)
            c, s = math.cos(hook_angle), math.sin(hook_angle)
            vel = np.array([c * vel[0] - s * vel[1], s * vel[0] + c * vel[1]])
        pos[t] = pos[t - 1] + vel

    # Center and scale trajectory to desired pixel excursion length
    pos -= pos.mean(axis=0, keepdims=True)
    current_diam = max(np.ptp(pos[:, 0]), np.ptp(pos[:, 1]), 1e-6)
    scale = min(max_length / current_diam, (kernel_size - 3) / current_diam)
    pos *= scale

    # Bilinear sub-pixel splatting onto PSF grid
    psf = np.zeros((kernel_size, kernel_size), dtype=np.float64)
    center = (kernel_size - 1) / 2.0
    xs = pos[:, 0] + center
    ys = pos[:, 1] + center

    x0 = np.floor(xs).astype(np.int32)
    y0 = np.floor(ys).astype(np.int32)
    dx = xs - x0
    dy = ys - y0

    valid = (x0 >= 0) & (x0 < kernel_size - 1) & (y0 >= 0) & (y0 < kernel_size - 1)
    x0, y0, dx, dy = x0[valid], y0[valid], dx[valid], dy[valid]

    np.add.at(psf, (y0, x0), (1.0 - dx) * (1.0 - dy))
    np.add.at(psf, (y0, x0 + 1), dx * (1.0 - dy))
    np.add.at(psf, (y0 + 1, x0), (1.0 - dx) * dy)
    np.add.at(psf, (y0 + 1, x0 + 1), dx * dy)

    total = psf.sum()
    if total <= 1e-8:
        psf[kernel_size // 2, kernel_size // 2] = 1.0
    else:
        psf /= total

    return psf.astype(np.float32)


def generate_defocus_disk_psf(radius: float = 3.5, rng: np.random.Generator | None = None) -> np.ndarray:
    """
    Generate an anti-aliased wide-aperture optical Circle-of-Confusion (bokeh/defocus disk) PSF
    with realistic slight spherical-aberration edge roll-off in linear light.
    """
    if rng is None:
        rng = np.random.default_rng()
    r = max(1.0, float(radius))
    ksize = (int(math.ceil(r * 2.6)) | 1)
    ksize = max(5, min(ksize, 45))
    c = (ksize - 1) / 2.0
    yy, xx = np.mgrid[0:ksize, 0:ksize].astype(np.float32)
    dist = np.sqrt((xx - c) ** 2 + (yy - c) ** 2)
    softness = float(rng.uniform(0.45, 1.15))
    disk = np.clip((r + 0.5 * softness - dist) / max(softness, 1e-4), 0.0, 1.0)
    # Slight optical edge ring / apodization variation
    ring = float(rng.uniform(-0.15, 0.20))
    if abs(ring) > 0.02:
        disk = disk * (1.0 + ring * (dist / max(r, 1.0)) ** 2)
    disk = np.maximum(disk, 0.0)
    s = float(disk.sum())
    return (disk / max(s, 1e-8)).astype(np.float32)


def synthesize_motion_blurred_pair(
    sharp_srgb_u8: np.ndarray,
    min_blur_px: float = 4.0,
    max_blur_px: float = 32.0,
    max_shot_noise: float = 0.008,
    max_read_noise: float = 0.003,
    jpeg_quality_range: tuple[int, int] | None = (72, 98),
    mode: str = "mixed",  # "motion", "defocus", or "mixed" (camera shake + f/2.8 focus miss + film grain)
    post_grain_prob: float = 0.35,
    rng: np.random.Generator | None = None,
) -> tuple[np.ndarray, np.ndarray, np.ndarray]:
    """
    Given an HxWx3 uint8 RGB sharp image, synthesize a realistic degraded blurry image in LINEAR light:
      - Handheld camera shake / subject motion trajectory (`generate_camera_shake_psf`)
      - Wide-aperture (`f/2.8`) slight focus miss (`generate_defocus_disk_psf`) or combined motion + defocus
      - Sensor Poisson-Gaussian ISO shot/read noise
      - Optional post-blur analog film grain (simulating Lightroom `GrainAmount=25..35` on exported JPEGs!)

    Returns:
      (blurry_rgb_float32 [0,1], sharp_rgb_float32 [0,1], psf_kernel_float32)
    """
    if rng is None:
        rng = np.random.default_rng()

    sharp_f32 = sharp_srgb_u8.astype(np.float32) / 255.0
    sharp_lin = srgb_to_linear(sharp_f32)

    roll = rng.random()
    if mode == "motion" or (mode == "mixed" and roll < 0.45):
        blur_len = float(rng.uniform(min_blur_px, max_blur_px))
        ksize = max(7, min(int(math.ceil(blur_len * 1.35)) | 1, 65))
        psf = generate_camera_shake_psf(
            kernel_size=ksize,
            anxiety=float(rng.uniform(0.003, 0.02)),
            max_length=blur_len,
            rng=rng,
        )
    elif mode == "defocus" or (mode == "mixed" and roll < 0.70):
        rad = float(rng.uniform(max(1.4, min_blur_px * 0.35), min(8.5, max_blur_px * 0.28)))
        psf = generate_defocus_disk_psf(radius=rad, rng=rng)
    else:
        # Combined wedding f/2.8 focus softness + handheld/subject shutter motion!
        rad = float(rng.uniform(1.2, 3.8))
        blur_len = float(rng.uniform(max(3.5, min_blur_px * 0.8), max_blur_px * 0.65))
        k_mot = max(7, min(int(math.ceil(blur_len * 1.35)) | 1, 51))
        psf_mot = generate_camera_shake_psf(
            kernel_size=k_mot,
            anxiety=float(rng.uniform(0.003, 0.016)),
            max_length=blur_len,
            rng=rng,
        )
        psf_def = generate_defocus_disk_psf(radius=rad, rng=rng)
        pad = psf_def.shape[0] // 2
        psf_pad = np.pad(psf_mot, pad, mode="constant")
        psf = cv2.filter2D(psf_pad, ddepth=cv2.CV_32F, kernel=psf_def, borderType=cv2.BORDER_CONSTANT)
        psf /= max(float(psf.sum()), 1e-8)

    # Convolve in linear light with reflection border (exact physical optics integration)
    blurred_lin = cv2.filter2D(sharp_lin, ddepth=cv2.CV_32F, kernel=psf, borderType=cv2.BORDER_REFLECT_101)

    # Add realistic Poisson-Gaussian sensor noise in linear light (low-light shutter shake!)
    if rng.random() < 0.8:
        shot_sigma = float(rng.uniform(0.0, max_shot_noise))
        read_sigma = float(rng.uniform(0.0, max_read_noise))
        variance = np.maximum(blurred_lin, 1e-6) * (shot_sigma**2) + (read_sigma**2)
        noise = rng.normal(0.0, 1.0, size=blurred_lin.shape).astype(np.float32) * np.sqrt(variance)
        blurred_lin = np.clip(blurred_lin + noise, 0.0, 1.0)

    blurred_srgb = linear_to_srgb(blurred_lin)

    # Optional post-process Lightroom-style film grain (`GrainAmount=25..35, GrainSize=25`):
    # Teaches the network to deblur facial features *underneath* post-export film grain without amplifying grit!
    if post_grain_prob > 0.0 and rng.random() < post_grain_prob:
        g_sigma = float(rng.uniform(0.010, 0.028))
        raw_grain = rng.normal(0.0, 1.0, size=blurred_srgb.shape[:2]).astype(np.float32)
        corr_grain = cv2.GaussianBlur(raw_grain, (0, 0), sigmaX=float(rng.uniform(0.55, 0.95)))
        corr_grain /= max(float(np.std(corr_grain)), 1e-5)
        # Midtone-weighted luminance film grain (fades in pure blacks/whites just like Adobe Camera Raw)
        lum = 0.299 * blurred_srgb[:, :, 0] + 0.587 * blurred_srgb[:, :, 1] + 0.114 * blurred_srgb[:, :, 2]
        midtone_env = 4.0 * lum * (1.0 - lum)
        grain_delta = (corr_grain * g_sigma * (0.35 + 0.65 * midtone_env))[:, :, None]
        blurred_srgb = np.clip(blurred_srgb + grain_delta, 0.0, 1.0)
        # Keep natural subtle grain in target (55%) so skin retains organic editorial texture, never plastic!
        sharp_f32 = np.clip(sharp_f32 + 0.55 * grain_delta, 0.0, 1.0)

    # Optional realistic camera ISP / export JPEG compression artifacts
    if jpeg_quality_range is not None and rng.random() < 0.7:
        q = int(rng.integers(jpeg_quality_range[0], jpeg_quality_range[1] + 1))
        pil_img = Image.fromarray(np.clip(blurred_srgb * 255.0 + 0.5, 0, 255).astype(np.uint8))
        buf = io.BytesIO()
        pil_img.save(buf, format="JPEG", quality=q, subsampling=0 if q >= 90 else 2)
        buf.seek(0)
        blurred_srgb = np.asarray(Image.open(buf).convert("RGB"), dtype=np.float32) / 255.0

    return blurred_srgb, sharp_f32, psf
