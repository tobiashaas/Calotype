"""
Denoise and upscale for the app: runs Calotype RRDBNet checkpoints on fixed-size tiles.

Uses PyTorch on CUDA when available, otherwise ONNX Runtime (DirectML / CUDA provider) with a cached
fixed-tile export, otherwise PyTorch on the CPU.
License: Apache-2.0
"""

from __future__ import annotations

import time
from dataclasses import dataclass
from pathlib import Path

import cv2
import numpy as np
import onnxruntime as ort
import torch

from denoise import blend_strength
from models_zoo import ONNX_CACHE_DIR, WEIGHTS_DIR, configure_safe_cuda_memory, get_best_ort_providers
from sr_model import RRDBNet, load_sr_checkpoint

TILE = 256
MARGIN = 16

# Checkpoint used per mode (file stem in weights/).
ENHANCE_WEIGHTS = {"denoise": "calotype_denoise_v3", "upscale": "calotype_sr_x2"}


@dataclass
class EnhanceResult:
    rgb_u8: np.ndarray
    elapsed_ms: float
    tiles_processed: int
    backend: str


class TileModel:
    """One RRDBNet checkpoint, callable on float32 NCHW tiles of exactly TILE x TILE."""

    def __init__(self, key: str) -> None:
        path = WEIGHTS_DIR / f"{key}.safetensors"
        if not path.exists():
            raise FileNotFoundError(f"Gewichte fehlen: {path}")
        self.key = key
        self.net: RRDBNet = load_sr_checkpoint(path)
        self.scale = self.net.scale
        self.session: ort.InferenceSession | None = None
        self.device = torch.device("cpu")
        self.backend = "pytorch-cpu"
        if torch.cuda.is_available():
            configure_safe_cuda_memory()
            self.device = torch.device("cuda")
            self.net.to(self.device)
            self.backend = f"pytorch-cuda ({torch.cuda.get_device_name(0)})"
            return
        providers = get_best_ort_providers()
        if providers[0] != "CPUExecutionProvider":
            try:
                self.session = ort.InferenceSession(str(self._onnx_path()), providers=providers)
                self.backend = f"onnxruntime-gpu ({self.session.get_providers()[0]})"
            except Exception as exc:  # export or provider failure: the CPU path still works
                print(f"[Enhance] ONNX-GPU nicht nutzbar für {key}, rechne auf der CPU: {exc}")

    def _onnx_path(self) -> Path:
        ONNX_CACHE_DIR.mkdir(parents=True, exist_ok=True)
        onnx_path = ONNX_CACHE_DIR / f"{self.key}_{TILE}x{TILE}.onnx"
        if not onnx_path.exists():
            with torch.no_grad():
                torch.onnx.export(
                    self.net,
                    torch.zeros(1, 3, TILE, TILE),
                    str(onnx_path),
                    input_names=["input"],
                    output_names=["output"],
                    opset_version=17,
                    do_constant_folding=True,
                    dynamo=False,
                )
        return onnx_path

    def __call__(self, tile_nchw: np.ndarray) -> np.ndarray:
        if self.session is not None:
            return self.session.run(["output"], {"input": tile_nchw})[0]
        with torch.inference_mode():
            t = torch.from_numpy(tile_nchw).to(self.device)
            with torch.autocast(device_type=self.device.type, dtype=torch.bfloat16, enabled=self.device.type == "cuda"):
                pred = self.net(t)
            return pred.float().cpu().numpy()


def run_fixed_tiles(model: TileModel, rgb_u8: np.ndarray) -> tuple[np.ndarray, int]:
    """Run the model over the image in TILE-sized tiles; each tile contributes only its interior (MARGIN is context)."""
    s = model.scale
    h, w = rgb_u8.shape[:2]
    core = TILE - 2 * MARGIN
    ny, nx = -(-h // core), -(-w // core)
    padded = cv2.copyMakeBorder(
        rgb_u8, MARGIN, ny * core - h + MARGIN, MARGIN, nx * core - w + MARGIN, cv2.BORDER_REFLECT_101
    )
    src = np.ascontiguousarray(padded.transpose(2, 0, 1)[None]).astype(np.float32) / 255.0
    out = np.empty((ny * core * s, nx * core * s, 3), dtype=np.uint8)
    for iy in range(ny):
        for ix in range(nx):
            y, x = iy * core, ix * core
            pred = model(np.ascontiguousarray(src[..., y : y + TILE, x : x + TILE]))[0]
            inner = pred[:, MARGIN * s : (MARGIN + core) * s, MARGIN * s : (MARGIN + core) * s]
            out[y * s : (y + core) * s, x * s : (x + core) * s] = (
                np.clip(inner, 0.0, 1.0) * 255.0 + 0.5
            ).astype(np.uint8).transpose(1, 2, 0)
    return np.ascontiguousarray(out[: h * s, : w * s]), ny * nx


class Enhancer:
    """Loads the denoise / upscale checkpoints on first use and keeps them."""

    def __init__(self) -> None:
        self._models: dict[str, TileModel] = {}

    def _model(self, mode: str) -> TileModel:
        if mode not in ENHANCE_WEIGHTS:
            raise ValueError(f"Unbekannter Modus '{mode}'. Möglich: {list(ENHANCE_WEIGHTS)}")
        if mode not in self._models:
            self._models[mode] = TileModel(ENHANCE_WEIGHTS[mode])
        return self._models[mode]

    def denoise(self, rgb_u8: np.ndarray, strength: float) -> EnhanceResult:
        t0 = time.perf_counter()
        model = self._model("denoise")
        full, tiles = run_fixed_tiles(model, rgb_u8)
        out = blend_strength(rgb_u8, full, strength)
        return EnhanceResult(out, round((time.perf_counter() - t0) * 1000.0), tiles, model.backend)

    def upscale(self, rgb_u8: np.ndarray) -> EnhanceResult:
        t0 = time.perf_counter()
        model = self._model("upscale")
        out, tiles = run_fixed_tiles(model, rgb_u8)
        return EnhanceResult(out, round((time.perf_counter() - t0) * 1000.0), tiles, model.backend)
