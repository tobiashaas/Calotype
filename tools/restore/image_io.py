"""
Unified Image & Camera RAW I/O for Calotype Sharpen Studio.
  - Automatically applies EXIF Orientation (`exif_transpose`) and normalizes EXIF Orientation tag to 1
    so saved JPEGs are never double-rotated.
  - Supports 16-bit linear/sRGB Camera RAW decoding (`.CR3`, `.CR2`, `.NEF`, `.ARW`, `.DNG`, `.RAF`, `.ORF`, `.RW2`)
    via `rawpy` (optional `[raw]` extra) and lossless 16-bit TIFF export for Lightroom round-tripping.

License: Apache-2.0
"""

from __future__ import annotations

from pathlib import Path
from typing import Any

import cv2
import numpy as np
from PIL import Image, ImageOps


RAW_EXTS = {".cr3", ".cr2", ".nef", ".arw", ".dng", ".raf", ".orf", ".rw2", ".pef", ".srw"}
STD_EXTS = {".jpg", ".jpeg", ".png", ".webp", ".tif", ".tiff", ".bmp"}
ALL_IMAGE_EXTS = RAW_EXTS | STD_EXTS

_EXIF_ORIENTATION_TAG = 274


def _normalized_exif_bytes(pil_img: Image.Image) -> bytes | None:
    """Extract EXIF bytes with Orientation reset to 1 (top-left) after pixel transposition."""
    try:
        exif = pil_img.getexif()
        if not exif:
            return None
        if _EXIF_ORIENTATION_TAG in exif:
            exif[_EXIF_ORIENTATION_TAG] = 1
        return exif.tobytes()
    except Exception:
        return None


def load_image_rgb(
    path: Path | str,
    max_edge: int = 0,
    as_float32: bool = False,
) -> tuple[np.ndarray, dict[str, Any]]:
    """
    Load any standard image or Camera RAW file into RGB (EXIF-oriented).
    Returns:
      - `rgb`: `float32` in `[0, 1]` if `as_float32=True`, else `uint8` in `[0, 255]`.
      - `meta`: dict with `is_raw`, `exif_bytes`, `orig_width`, `orig_height`.
    """
    p = Path(path)
    ext = p.suffix.lower()

    if ext in RAW_EXTS:
        try:
            import rawpy
        except ImportError as exc:
            raise RuntimeError(
                f"RAW-Datei '{p.name}' benötigt 'rawpy' (`pip install rawpy`)."
            ) from exc

        with rawpy.imread(str(p)) as raw:
            rgb16 = raw.postprocess(
                use_camera_wb=True,
                no_auto_bright=False,
                output_bps=16,
                demosaic_algorithm=rawpy.DemosaicAlgorithm.AHD,
            )
        oh, ow = int(rgb16.shape[0]), int(rgb16.shape[1])
        rgb_f32 = (rgb16.astype(np.float32) / 65535.0).clip(0.0, 1.0)
        if max_edge > 0 and max(oh, ow) > max_edge:
            sc = max_edge / max(oh, ow)
            nw, nh = int(round(ow * sc)), int(round(oh * sc))
            rgb_f32 = cv2.resize(rgb_f32, (nw, nh), interpolation=cv2.INTER_AREA)

        meta = {"is_raw": True, "exif_bytes": None, "orig_width": ow, "orig_height": oh}
        if as_float32:
            return rgb_f32, meta
        return np.clip(rgb_f32 * 255.0 + 0.5, 0, 255).astype(np.uint8), meta

    # Check 16-bit TIFF via OpenCV first when float32 precision is requested
    if as_float32 and ext in {".tif", ".tiff"}:
        bgr16 = cv2.imread(str(p), cv2.IMREAD_UNCHANGED)
        if bgr16 is not None and bgr16.dtype == np.uint16 and bgr16.ndim == 3:
            rgb16 = cv2.cvtColor(bgr16[:, :, :3], cv2.COLOR_BGR2RGB)
            oh, ow = int(rgb16.shape[0]), int(rgb16.shape[1])
            rgb_f32 = (rgb16.astype(np.float32) / 65535.0).clip(0.0, 1.0)
            if max_edge > 0 and max(oh, ow) > max_edge:
                sc = max_edge / max(oh, ow)
                rgb_f32 = cv2.resize(
                    rgb_f32, (int(round(ow * sc)), int(round(oh * sc))), interpolation=cv2.INTER_AREA
                )
            return rgb_f32, {"is_raw": False, "exif_bytes": None, "orig_width": ow, "orig_height": oh}

    pil_raw = Image.open(p)
    pil = ImageOps.exif_transpose(pil_raw)
    exif_bytes = _normalized_exif_bytes(pil)
    pil = pil.convert("RGB")
    ow, oh = pil.size
    if max_edge > 0 and max(ow, oh) > max_edge:
        sc = max_edge / max(ow, oh)
        pil = pil.resize((int(round(ow * sc)), int(round(oh * sc))), Image.LANCZOS)

    arr_u8 = np.asarray(pil, dtype=np.uint8)
    meta = {"is_raw": False, "exif_bytes": exif_bytes, "orig_width": ow, "orig_height": oh}
    if as_float32:
        return arr_u8.astype(np.float32) / 255.0, meta
    return arr_u8, meta


def save_image_rgb(
    rgb: np.ndarray,
    out_path: Path | str,
    exif_bytes: bytes | None = None,
    sixteen_bit_tiff: bool = False,
    jpeg_quality: int = 96,
) -> None:
    """
    Save `uint8 [0..255]` or `float32 [0..1]` RGB image to disk.
    Supports 16-bit TIFF output (`sixteen_bit_tiff=True` when extension is `.tif`/`.tiff`).
    """
    p = Path(out_path)
    p.parent.mkdir(parents=True, exist_ok=True)
    ext = p.suffix.lower()

    if sixteen_bit_tiff and ext in {".tif", ".tiff"}:
        if rgb.dtype == np.uint8:
            rgb16 = (rgb.astype(np.uint16) * 257)
        else:
            rgb16 = np.clip(rgb.astype(np.float32) * 65535.0 + 0.5, 0, 65535).astype(np.uint16)
        bgr16 = cv2.cvtColor(rgb16, cv2.COLOR_RGB2BGR)
        cv2.imwrite(str(p), bgr16)
        return

    if rgb.dtype != np.uint8:
        rgb_u8 = np.clip(rgb.astype(np.float32) * 255.0 + 0.5, 0, 255).astype(np.uint8)
    else:
        rgb_u8 = rgb

    pil = Image.fromarray(rgb_u8)
    save_kwargs: dict[str, Any] = {}
    if ext in {".jpg", ".jpeg"}:
        save_kwargs["quality"] = jpeg_quality
        save_kwargs["subsampling"] = 0
    if exif_bytes:
        save_kwargs["exif"] = exif_bytes
    pil.save(p, **save_kwargs)
