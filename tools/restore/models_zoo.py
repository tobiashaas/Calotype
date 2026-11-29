"""
Commercially Permissive Model Zoo for Calotype Sharpen Studio:
  - NAFNetLocal (MIT, width=64, REDS / GoPro / SIDD) with Test-time Local Converter (TLC)
  - Restormer (MIT, Motion Deblurring & Defocus/Lens Deblurring Transformers)
  - Spandrel universal loader for custom checkpoints
  - ONNX Runtime GPU Accelerator (CUDA / DirectML) with Tile Sanity Guard
  - Salient Subject Masking (U²-Netp Apache-2.0 & BiRefNet-Lite MIT)

License: Apache-2.0
"""

from __future__ import annotations

import json
import os
from dataclasses import dataclass
from pathlib import Path
from typing import Any

import cv2
import numpy as np
import onnxruntime as ort
import torch
import torch.nn as nn
import torch.nn.functional as F
from huggingface_hub import hf_hub_download
from safetensors.torch import load_file as load_safetensors, save_file as save_safetensors


# Checkpoints are not in the repository: `weights/` next to this file, or CALOTYPE_RESTORE_WEIGHTS.
WEIGHTS_DIR = Path(os.environ.get("CALOTYPE_RESTORE_WEIGHTS") or Path(__file__).resolve().parent / "weights")
ONNX_CACHE_DIR = WEIGHTS_DIR / "onnx_cache"


def configure_safe_cuda_memory(default_frac_on_shared_workstation: float = 0.35) -> None:
    """Cap per-process CUDA memory if CALOTYPE_VRAM_FRAC is set (protects shared workstations)."""
    if not torch.cuda.is_available():
        return
    env_frac = os.environ.get("CALOTYPE_VRAM_FRAC")
    if env_frac:
        try:
            frac = float(env_frac)
            if 0.05 <= frac <= 0.98:
                torch.cuda.set_per_process_memory_fraction(frac)
        except ValueError:
            pass


@dataclass(frozen=True)
class ModelSpec:
    key: str
    name: str
    category: str
    repo_id: str
    filename: str
    code_license: str
    weights_license: str
    description: str
    default_tile: int = 256
    arch: str = "nafnet"


COMMERCIAL_MODELS: dict[str, ModelSpec] = {
    "nafnet-reds": ModelSpec(
        key="nafnet-reds",
        name="NAFNet Motion + JPEG (REDS w64)",
        category="Motion Blur",
        repo_id="mlx-community/NAFNet-REDS-width64",
        filename="model.safetensors",
        code_license="MIT",
        weights_license="MIT / CC BY 4.0 (REDS)",
        description="Robuster Allrounder für echte Kameraverwacklung inkl. JPEG-Artefakten (null Schatten-Artefakte).",
        default_tile=256,
        arch="nafnet",
    ),
    "restormer-motion": ModelSpec(
        key="restormer-motion",
        name="Restormer Motion Deblur (Transformer)",
        category="Motion Blur",
        repo_id="mlx-community/Restormer-motion-deblurring-fp32",
        filename="model.safetensors",
        code_license="MIT",
        weights_license="MIT / CC BY 4.0 (GoPro)",
        description="Multi-Scale Transformer für komplexe, nicht-uniforme Kameraverwacklung & Bewegungsunschärfe.",
        default_tile=256,
        arch="restormer",
    ),
    "restormer-defocus": ModelSpec(
        key="restormer-defocus",
        name="Restormer Lens / Defocus Blur (Refocus)",
        category="Lens Blur",
        repo_id="mlx-community/Restormer-defocus-deblurring-fp32",
        filename="model.safetensors",
        code_license="MIT",
        weights_license="MIT",
        description="Spezialisiert auf Fehlfokus / Offenblend-Unschärfe.",
        default_tile=256,
        arch="restormer",
    ),
    "nafnet-gopro": ModelSpec(
        key="nafnet-gopro",
        name="NAFNet Shutter Shake (GoPro w64)",
        category="Motion Blur",
        repo_id="mlx-community/NAFNet-GoPro-width64",
        filename="model.safetensors",
        code_license="MIT",
        weights_license="MIT / CC BY 4.0 (GoPro)",
        description="Feine Detailrekonstruktion bei Verschluss-Verwacklung in gut beleuchteten Szenen.",
        default_tile=256,
        arch="nafnet",
    ),
    "nafnet-sidd": ModelSpec(
        key="nafnet-sidd",
        name="NAFNet Pre-Denoise (SIDD w64)",
        category="Denoise",
        repo_id="mlx-community/NAFNet-SIDD-width64",
        filename="model.safetensors",
        code_license="MIT",
        weights_license="MIT",
        description="Entfernt reales Sensor-/ISO-Korn vor der Schärfung (Adaptive Sharpen Modus).",
        default_tile=256,
        arch="nafnet",
    ),
}

MASK_MODELS: dict[str, dict[str, Any]] = {
    "u2netp": {
        "name": "U²-Netp Salient Mask (Schnell)",
        "repo_id": "BritishWerewolf/U-2-Netp",
        "filename": "onnx/model.onnx",
        "license": "Apache-2.0",
        "input_size": 320,
    },
    "birefnet-lite": {
        "name": "BiRefNet-Lite HD Mask (Präzise)",
        "repo_id": "onnx-community/BiRefNet_lite-ONNX",
        "filename": "onnx/model.onnx",
        "license": "MIT",
        "input_size": 512,
    },
}


# ---------------------------------------------------------------------------
# 1. NAFNet / NAFNetLocal Architecture (MIT)
# ---------------------------------------------------------------------------


class LayerNorm2d(nn.Module):
    def __init__(self, channels: int, eps: float = 1e-6) -> None:
        super().__init__()
        self.weight = nn.Parameter(torch.ones(1, channels, 1, 1))
        self.bias = nn.Parameter(torch.zeros(1, channels, 1, 1))
        self.eps = eps

    def forward(self, x: torch.Tensor) -> torch.Tensor:
        mu = x.mean(dim=1, keepdim=True)
        var = (x - mu).pow(2).mean(dim=1, keepdim=True)
        y = (x - mu) / torch.sqrt(var + self.eps)
        return y * self.weight + self.bias


class SimpleGate(nn.Module):
    def forward(self, x: torch.Tensor) -> torch.Tensor:
        x1, x2 = x.chunk(2, dim=1)
        return x1 * x2


class LocalAvgPool2d(nn.Module):
    def __init__(self, base_size: int | None = 256) -> None:
        super().__init__()
        self.base_size = base_size

    def forward(self, x: torch.Tensor) -> torch.Tensor:
        if torch.jit.is_tracing() or torch.onnx.is_in_onnx_export():
            return x.mean(dim=(-2, -1), keepdim=True)
        _, _, h, w = x.shape
        if self.base_size is None or (h <= self.base_size and w <= self.base_size):
            return x.mean(dim=(-2, -1), keepdim=True)
        kh = min(h, self.base_size)
        kw = min(w, self.base_size)
        pad_x = F.pad(x, (1, 0, 1, 0), mode="constant", value=0.0)
        csum = pad_x.cumsum(dim=-2).cumsum(dim=-1)
        s = csum[:, :, kh:, kw:] - csum[:, :, :-kh, kw:] - csum[:, :, kh:, :-kw] + csum[:, :, :-kh, :-kw]
        pooled = s / float(kh * kw)
        pt = (h - pooled.shape[-2]) // 2
        pb = h - pooled.shape[-2] - pt
        pl = (w - pooled.shape[-1]) // 2
        pr = w - pooled.shape[-1] - pl
        return F.pad(pooled, (pl, pr, pt, pb), mode="replicate")


class NAFBlock(nn.Module):
    def __init__(
        self,
        c: int,
        dw_expand: int = 2,
        ffn_expand: int = 2,
        drop_out_rate: float = 0.0,
        tlc_base_size: int | None = 256,
    ) -> None:
        super().__init__()
        dw_channel = c * dw_expand
        self.conv1 = nn.Conv2d(c, dw_channel, 1, 1, 0, bias=True)
        self.conv2 = nn.Conv2d(dw_channel, dw_channel, 3, 1, 1, groups=dw_channel, bias=True)
        self.conv3 = nn.Conv2d(dw_channel // 2, c, 1, 1, 0, bias=True)
        self.pool = LocalAvgPool2d(tlc_base_size)
        self.sca = nn.Conv2d(dw_channel // 2, dw_channel // 2, 1, 1, 0, bias=True)
        self.sg = SimpleGate()

        ffn_channel = ffn_expand * c
        self.conv4 = nn.Conv2d(c, ffn_channel, 1, 1, 0, bias=True)
        self.conv5 = nn.Conv2d(ffn_channel // 2, c, 1, 1, 0, bias=True)

        self.norm1 = LayerNorm2d(c)
        self.norm2 = LayerNorm2d(c)
        self.dropout1 = nn.Dropout(drop_out_rate) if drop_out_rate > 0.0 else nn.Identity()
        self.dropout2 = nn.Dropout(drop_out_rate) if drop_out_rate > 0.0 else nn.Identity()

        self.beta = nn.Parameter(torch.zeros((1, c, 1, 1), dtype=torch.float32))
        self.gamma = nn.Parameter(torch.zeros((1, c, 1, 1), dtype=torch.float32))

    def forward(self, inp: torch.Tensor) -> torch.Tensor:
        x = self.norm1(inp)
        x = self.conv1(x)
        x = self.conv2(x)
        x = self.sg(x)
        x = x * self.sca(self.pool(x))
        x = self.conv3(x)
        x = self.dropout1(x)
        y = inp + x * self.beta

        x = self.conv4(self.norm2(y))
        x = self.sg(x)
        x = self.conv5(x)
        x = self.dropout2(x)
        return y + x * self.gamma


class PixelShuffleUp(nn.Module):
    def __init__(self, in_ch: int, out_ch: int) -> None:
        super().__init__()
        self.conv = nn.Conv2d(in_ch, out_ch, kernel_size=1, bias=False)
        self.ps = nn.PixelShuffle(2)

    def forward(self, x: torch.Tensor) -> torch.Tensor:
        return self.ps(self.conv(x))


class NAFNetLocal(nn.Module):
    def __init__(
        self,
        img_channel: int = 3,
        width: int = 64,
        middle_blk_num: int = 1,
        enc_blk_nums: list[int] | tuple[int, ...] = (1, 1, 1, 28),
        dec_blk_nums: list[int] | tuple[int, ...] = (1, 1, 1, 1),
        tlc_base_size: int | None = 256,
    ) -> None:
        super().__init__()
        self.img_channel = img_channel
        self.width = width
        self.middle_blk_num = middle_blk_num
        self.enc_blk_nums = list(enc_blk_nums)
        self.dec_blk_nums = list(dec_blk_nums)
        self.padder_size = 2 ** len(self.enc_blk_nums)

        self.intro = nn.Conv2d(img_channel, width, 3, 1, 1, bias=True)
        self.ending = nn.Conv2d(width, img_channel, 3, 1, 1, bias=True)

        self.encoders = nn.ModuleList()
        self.decoders = nn.ModuleList()
        self.ups = nn.ModuleList()
        self.downs = nn.ModuleList()

        chan = width
        for num in self.enc_blk_nums:
            self.encoders.append(nn.Sequential(*[NAFBlock(chan, tlc_base_size=tlc_base_size) for _ in range(num)]))
            self.downs.append(nn.Conv2d(chan, 2 * chan, 2, 2, bias=True))
            chan *= 2

        self.middle_blks = nn.Sequential(
            *[NAFBlock(chan, tlc_base_size=tlc_base_size) for _ in range(middle_blk_num)]
        )

        for num in self.dec_blk_nums:
            self.ups.append(PixelShuffleUp(chan, chan * 2))
            chan //= 2
            self.decoders.append(nn.Sequential(*[NAFBlock(chan, tlc_base_size=tlc_base_size) for _ in range(num)]))

    def forward(self, inp: torch.Tensor) -> torch.Tensor:
        _, _, h, w = inp.shape
        mod_pad_h = (self.padder_size - h % self.padder_size) % self.padder_size
        mod_pad_w = (self.padder_size - w % self.padder_size) % self.padder_size
        x = F.pad(inp, (0, mod_pad_w, 0, mod_pad_h), mode="reflect") if (mod_pad_h or mod_pad_w) else inp
        base = x

        x = self.intro(x)
        encs: list[torch.Tensor] = []
        for encoder, down in zip(self.encoders, self.downs):
            x = encoder(x)
            encs.append(x)
            x = down(x)

        x = self.middle_blks(x)

        for decoder, up, enc_skip in zip(self.decoders, self.ups, encs[::-1]):
            x = up(x)
            x = x + enc_skip
            x = decoder(x)

        out = self.ending(x) + base
        return out[:, :, :h, :w]


# ---------------------------------------------------------------------------
# 2. Restormer Architecture (Zamir et al., CVPR 2022 — Plain MIT License)
# ---------------------------------------------------------------------------


class RestormerNorm(nn.Module):
    def __init__(self, dim: int, eps: float = 1e-5) -> None:
        super().__init__()
        self.body_weight = nn.Parameter(torch.ones(1, dim, 1, 1))
        self.body_bias = nn.Parameter(torch.zeros(1, dim, 1, 1))
        self.eps = eps

    def forward(self, x: torch.Tensor) -> torch.Tensor:
        mu = x.mean(dim=1, keepdim=True)
        var = (x - mu).pow(2).mean(dim=1, keepdim=True)
        return (x - mu) / torch.sqrt(var + self.eps) * self.body_weight + self.body_bias


class RestormerMDTA(nn.Module):
    """Multi-Dconv Head Transposed Attention (O(C^2) linear spatial complexity, ONNX-clean)."""

    def __init__(self, dim: int, num_heads: int) -> None:
        super().__init__()
        self.num_heads = num_heads
        self.temperature = nn.Parameter(torch.ones(num_heads, 1, 1))
        self.qkv = nn.Conv2d(dim, dim * 3, kernel_size=1, bias=False)
        self.qkv_dwconv = nn.Conv2d(dim * 3, dim * 3, kernel_size=3, stride=1, padding=1, groups=dim * 3, bias=False)
        self.project_out = nn.Conv2d(dim, dim, kernel_size=1, bias=False)

    def forward(self, x: torch.Tensor) -> torch.Tensor:
        b, c, h, w = x.shape
        qkv = self.qkv_dwconv(self.qkv(x))
        q, k, v = qkv.chunk(3, dim=1)

        head_dim = c // self.num_heads
        q = q.reshape(b, self.num_heads, head_dim, h * w)
        k = k.reshape(b, self.num_heads, head_dim, h * w)
        v = v.reshape(b, self.num_heads, head_dim, h * w)

        q = F.normalize(q, dim=-1)
        k = F.normalize(k, dim=-1)

        attn = torch.matmul(q, k.transpose(-2, -1)) * self.temperature
        attn = attn.softmax(dim=-1)
        out = torch.matmul(attn, v)
        out = out.reshape(b, c, h, w)
        return self.project_out(out)


class RestormerGDFN(nn.Module):
    """Gated-Dconv Feed-Forward Network."""

    def __init__(self, dim: int, ffn_expansion_factor: float = 2.66) -> None:
        super().__init__()
        hidden = int(dim * ffn_expansion_factor)
        self.project_in = nn.Conv2d(dim, hidden * 2, kernel_size=1, bias=False)
        self.dwconv = nn.Conv2d(
            hidden * 2, hidden * 2, kernel_size=3, stride=1, padding=1, groups=hidden * 2, bias=False
        )
        self.project_out = nn.Conv2d(hidden, dim, kernel_size=1, bias=False)

    def forward(self, x: torch.Tensor) -> torch.Tensor:
        x = self.project_in(x)
        x1, x2 = self.dwconv(x).chunk(2, dim=1)
        x = F.gelu(x1) * x2
        return self.project_out(x)


class RestormerBlock(nn.Module):
    def __init__(self, dim: int, num_heads: int, ffn_expansion_factor: float = 2.66) -> None:
        super().__init__()
        self.norm1 = RestormerNorm(dim)
        self.attn = RestormerMDTA(dim, num_heads)
        self.norm2 = RestormerNorm(dim)
        self.ffn = RestormerGDFN(dim, ffn_expansion_factor)

    def forward(self, x: torch.Tensor) -> torch.Tensor:
        x = x + self.attn(self.norm1(x))
        x = x + self.ffn(self.norm2(x))
        return x


class RestormerDownsample(nn.Module):
    def __init__(self, n_feat: int) -> None:
        super().__init__()
        self.conv = nn.Conv2d(n_feat, n_feat // 2, kernel_size=3, stride=1, padding=1, bias=False)
        self.pu = nn.PixelUnshuffle(2)

    def forward(self, x: torch.Tensor) -> torch.Tensor:
        return self.pu(self.conv(x))


class RestormerUpsample(nn.Module):
    def __init__(self, n_feat: int) -> None:
        super().__init__()
        self.conv = nn.Conv2d(n_feat, n_feat * 2, kernel_size=3, stride=1, padding=1, bias=False)
        self.ps = nn.PixelShuffle(2)

    def forward(self, x: torch.Tensor) -> torch.Tensor:
        return self.ps(self.conv(x))


class RestormerNet(nn.Module):
    """Official Restormer topology (26.1M params, MIT License)."""

    def __init__(
        self,
        inp_channels: int = 3,
        out_channels: int = 3,
        dim: int = 48,
        num_blocks: tuple[int, int, int, int] = (4, 6, 6, 8),
        num_refinement_blocks: int = 4,
        heads: tuple[int, int, int, int] = (1, 2, 4, 8),
        ffn_expansion_factor: float = 2.66,
    ) -> None:
        super().__init__()
        self.patch_embed_proj = nn.Conv2d(inp_channels, dim, kernel_size=3, stride=1, padding=1, bias=False)

        self.encoder_level1 = nn.Sequential(*[RestormerBlock(dim, heads[0], ffn_expansion_factor) for _ in range(num_blocks[0])])
        self.down1_2 = RestormerDownsample(dim)

        self.encoder_level2 = nn.Sequential(*[RestormerBlock(dim * 2, heads[1], ffn_expansion_factor) for _ in range(num_blocks[1])])
        self.down2_3 = RestormerDownsample(dim * 2)

        self.encoder_level3 = nn.Sequential(*[RestormerBlock(dim * 4, heads[2], ffn_expansion_factor) for _ in range(num_blocks[2])])
        self.down3_4 = RestormerDownsample(dim * 4)

        self.latent = nn.Sequential(*[RestormerBlock(dim * 8, heads[3], ffn_expansion_factor) for _ in range(num_blocks[3])])

        self.up4_3 = RestormerUpsample(dim * 8)
        self.reduce_chan_level3 = nn.Conv2d(dim * 8, dim * 4, kernel_size=1, bias=False)
        self.decoder_level3 = nn.Sequential(*[RestormerBlock(dim * 4, heads[2], ffn_expansion_factor) for _ in range(num_blocks[2])])

        self.up3_2 = RestormerUpsample(dim * 4)
        self.reduce_chan_level2 = nn.Conv2d(dim * 4, dim * 2, kernel_size=1, bias=False)
        self.decoder_level2 = nn.Sequential(*[RestormerBlock(dim * 2, heads[1], ffn_expansion_factor) for _ in range(num_blocks[1])])

        self.up2_1 = RestormerUpsample(dim * 2)
        self.decoder_level1 = nn.Sequential(*[RestormerBlock(dim * 2, heads[0], ffn_expansion_factor) for _ in range(num_blocks[0])])

        self.refinement = nn.Sequential(*[RestormerBlock(dim * 2, heads[0], ffn_expansion_factor) for _ in range(num_refinement_blocks)])
        self.output = nn.Conv2d(dim * 2, out_channels, kernel_size=3, stride=1, padding=1, bias=False)

    def forward(self, inp_img: torch.Tensor) -> torch.Tensor:
        _, _, h, w = inp_img.shape
        pad_h = (8 - h % 8) % 8
        pad_w = (8 - w % 8) % 8
        x_in = F.pad(inp_img, (0, pad_w, 0, pad_h), mode="reflect") if (pad_h or pad_w) else inp_img

        inp_enc1 = self.patch_embed_proj(x_in)
        out_enc1 = self.encoder_level1(inp_enc1)

        inp_enc2 = self.down1_2(out_enc1)
        out_enc2 = self.encoder_level2(inp_enc2)

        inp_enc3 = self.down2_3(out_enc2)
        out_enc3 = self.encoder_level3(inp_enc3)

        inp_enc4 = self.down3_4(out_enc3)
        latent = self.latent(inp_enc4)

        inp_dec3 = self.up4_3(latent)
        inp_dec3 = self.reduce_chan_level3(torch.cat([inp_dec3, out_enc3], dim=1))
        out_dec3 = self.decoder_level3(inp_dec3)

        inp_dec2 = self.up3_2(out_dec3)
        inp_dec2 = self.reduce_chan_level2(torch.cat([inp_dec2, out_enc2], dim=1))
        out_dec2 = self.decoder_level2(inp_dec2)

        inp_dec1 = self.up2_1(out_dec2)
        inp_dec1 = torch.cat([inp_dec1, out_enc1], dim=1)
        out_dec1 = self.decoder_level1(inp_dec1)

        out_ref = self.refinement(out_dec1)
        out = self.output(out_ref) + x_in
        return out[:, :, :h, :w]


# ---------------------------------------------------------------------------
# Weight Converters (Safetensors -> NCHW PyTorch without pickle)
# ---------------------------------------------------------------------------


def convert_safetensors_to_nafnet_state_dict(raw_sd: dict[str, torch.Tensor]) -> dict[str, torch.Tensor]:
    sample_conv2 = raw_sd.get("encoders.0.0.conv2.weight")
    is_mlx_nhwc = sample_conv2 is not None and sample_conv2.ndim == 4 and sample_conv2.shape[-1] == 1

    out: dict[str, torch.Tensor] = {}
    for k, v in raw_sd.items():
        new_k = k
        t = v
        if ".sca.1." in new_k:
            new_k = new_k.replace(".sca.1.", ".sca.")
        if new_k.startswith("ups.") and new_k.endswith(".0.weight"):
            parts = new_k.split(".")
            new_k = f"ups.{parts[1]}.conv.weight"
        elif new_k.startswith("ups.") and new_k.count(".") == 2 and new_k.endswith(".weight"):
            parts = new_k.split(".")
            new_k = f"ups.{parts[1]}.conv.weight"

        if is_mlx_nhwc:
            if t.ndim == 4:
                t = t.permute(0, 3, 1, 2).contiguous()
            elif t.ndim == 1 and (".norm1." in new_k or ".norm2." in new_k):
                t = t.view(1, -1, 1, 1).contiguous()
        else:
            if t.ndim == 1 and (".norm1." in new_k or ".norm2." in new_k):
                t = t.view(1, -1, 1, 1).contiguous()

        out[new_k] = t
    return out


def convert_safetensors_to_restormer_state_dict(raw_sd: dict[str, torch.Tensor]) -> dict[str, torch.Tensor]:
    sample_dw = raw_sd.get("encoder_level1.0.attn.qkv_dwconv.weight")
    is_mlx_nhwc = sample_dw is not None and sample_dw.ndim == 4 and sample_dw.shape[-1] == 1

    out: dict[str, torch.Tensor] = {}
    for k, v in raw_sd.items():
        new_k = k
        t = v
        if new_k == "patch_embed.proj.weight":
            new_k = "patch_embed_proj.weight"
        elif ".norm1.body." in new_k:
            new_k = new_k.replace(".norm1.body.", ".norm1.body_")
        elif ".norm2.body." in new_k:
            new_k = new_k.replace(".norm2.body.", ".norm2.body_")
        elif new_k.endswith(".body.0.weight") and new_k.startswith(("down", "up")):
            new_k = new_k.replace(".body.0.weight", ".conv.weight")

        if is_mlx_nhwc and t.ndim == 4:
            t = t.permute(0, 3, 1, 2).contiguous()
        if new_k.endswith((".body_weight", ".body_bias")) and t.ndim == 1:
            t = t.view(1, -1, 1, 1).contiguous()

        out[new_k] = t
    return out


# ---------------------------------------------------------------------------
# Unified Hardware Backend + Tile Sanity Guard
# ---------------------------------------------------------------------------


def get_best_ort_providers() -> list[str]:
    avail = ort.get_available_providers()
    ordered: list[str] = []
    for p in ("TensorrtExecutionProvider", "CUDAExecutionProvider", "DmlExecutionProvider", "CPUExecutionProvider"):
        if p in avail:
            ordered.append(p)
    return ordered or ["CPUExecutionProvider"]


class LoadedRestorationModel:
    def __init__(
        self,
        key: str,
        pt_model: nn.Module,
        tile_size: int = 256,
        prefer_ort_gpu: bool = True,
    ) -> None:
        self.key = key
        self.pt_model = pt_model.eval()
        self.tile_size = tile_size
        self.ort_session: ort.InferenceSession | None = None
        self.backend_name = "pytorch-cpu"

        if torch.cuda.is_available():
            configure_safe_cuda_memory()
            self.device = torch.device("cuda")
            self.dtype = torch.bfloat16 if torch.cuda.is_bf16_supported() else torch.float16
            self.pt_model.to(device=self.device)
            self.max_batch_size = 8 if isinstance(pt_model, RestormerNet) else 16
            self.backend_name = f"pytorch-cuda ({torch.cuda.get_device_name(0)}, {self.dtype})"
        else:
            self.device = torch.device("cpu")
            self.dtype = torch.float32
            self.max_batch_size = 1
            providers = get_best_ort_providers()
            has_ort_gpu = any(p in providers for p in ("CUDAExecutionProvider", "DmlExecutionProvider"))
            if prefer_ort_gpu and has_ort_gpu:
                try:
                    onnx_path = self._ensure_onnx_cached(tile_size)
                    sess_opts = ort.SessionOptions()
                    sess_opts.graph_optimization_level = ort.GraphOptimizationLevel.ORT_ENABLE_ALL
                    self.ort_session = ort.InferenceSession(str(onnx_path), sess_options=sess_opts, providers=providers)
                    active_prov = self.ort_session.get_providers()[0]
                    self.backend_name = f"onnxruntime-gpu ({active_prov})"
                except Exception as exc:
                    print(f"[ModelZoo] ONNX GPU fallback to PyTorch CPU for {key}: {exc}")

    def _ensure_onnx_cached(self, tile_size: int) -> Path:
        ONNX_CACHE_DIR.mkdir(parents=True, exist_ok=True)
        safe_key = "".join(ch if ch.isalnum() or ch in "-_" else "_" for ch in self.key)
        onnx_path = ONNX_CACHE_DIR / f"{safe_key}_{tile_size}x{tile_size}.onnx"
        if not onnx_path.exists():
            dummy = torch.zeros(1, 3, tile_size, tile_size, dtype=torch.float32)
            with torch.no_grad():
                torch.onnx.export(
                    self.pt_model,
                    dummy,
                    str(onnx_path),
                    input_names=["input"],
                    output_names=["output"],
                    opset_version=17,
                    do_constant_folding=True,
                    dynamo=False,
                )
        return onnx_path

    def _raw_infer(self, tile_nchw: np.ndarray) -> np.ndarray:
        _, _, h, w = tile_nchw.shape
        if self.ort_session is not None and h == self.tile_size and w == self.tile_size:
            return self.ort_session.run(["output"], {"input": tile_nchw})[0]
        with torch.inference_mode():
            t = torch.from_numpy(tile_nchw).to(self.device)
            if self.device.type == "cuda":
                with torch.autocast(device_type="cuda", dtype=self.dtype):
                    pred = self.pt_model(t)
            else:
                pred = self.pt_model(t)
            return pred.float().cpu().numpy()

    def infer_tile(self, tile_nchw: np.ndarray) -> np.ndarray:
        """
        Infer a [1, 3, H, W] float32 RGB [0, 1] tile with OOD Shadow Protection & Tile Sanity Guard:
        Prevents NAFNet-GoPro's known low-luminance SimpleGate runaway (`x1 * x2` on dark patches)
        by temporarily lifting very dark patches into the daylight linear operating zone and subtracting
        the pedestal afterward, plus rejecting any divergent residual!
        """
        mean_lum = float(tile_nchw.mean())
        lift = 0.0
        # NAFNet-GoPro was trained exclusively on daylight frames; lifting dark patches by +0.18 prevents OOD blowup!
        if self.key == "nafnet-gopro" and mean_lum < 0.14:
            lift = 0.18 - mean_lum
            work_tile = np.clip(tile_nchw + lift, 0.0, 1.0).astype(np.float32)
        else:
            work_tile = tile_nchw

        raw_out = self._raw_infer(work_tile)
        if lift > 0.0:
            raw_out = raw_out - lift

        # Tile Sanity Guard: if an OOD patch ever diverges (NaN, Inf, or unphysical residual explosion), protect input!
        if not np.isfinite(raw_out).all():
            return tile_nchw.copy()
        diff = raw_out - tile_nchw
        if float(np.std(diff)) > 0.22 or float(np.max(np.abs(diff))) > 0.85:
            # Retry with daylight pedestal if not yet lifted; otherwise return safe input tile
            if lift == 0.0:
                ped = 0.20
                retry = self._raw_infer(np.clip(tile_nchw + ped, 0.0, 1.0).astype(np.float32)) - ped
                if np.isfinite(retry).all() and float(np.std(retry - tile_nchw)) <= 0.18:
                    return np.clip(retry, 0.0, 1.0)
            return tile_nchw.copy()

        return np.clip(raw_out, 0.0, 1.0)

    def infer_tiles_batch(self, tiles_nchw: np.ndarray) -> np.ndarray:
        """
        Infer a batch `[N, 3, H, W]` of float32 RGB `[0, 1]` tiles with batched CUDA execution,
        per-tile OOD Shadow Pedestal protection, and per-tile TileSanityGuard!
        """
        n = tiles_nchw.shape[0]
        if n == 1 or self.max_batch_size <= 1 or self.ort_session is not None:
            return np.concatenate([self.infer_tile(tiles_nchw[i : i + 1]) for i in range(n)], axis=0)

        out_chunks: list[np.ndarray] = []
        bs = self.max_batch_size
        for s in range(0, n, bs):
            sub = tiles_nchw[s : s + bs]
            means = sub.mean(axis=(1, 2, 3), keepdims=True)
            if self.key == "nafnet-gopro":
                lifts = np.where(means < 0.14, 0.18 - means, 0.0).astype(np.float32)
                work = np.clip(sub + lifts, 0.0, 1.0).astype(np.float32)
            else:
                lifts = np.zeros_like(means, dtype=np.float32)
                work = sub

            raw = self._raw_infer(work) - lifts
            cleaned = np.empty_like(sub)
            for j in range(sub.shape[0]):
                rj = raw[j : j + 1]
                sj = sub[j : j + 1]
                if not np.isfinite(rj).all():
                    cleaned[j : j + 1] = sj
                    continue
                diff = rj - sj
                if float(np.std(diff)) > 0.22 or float(np.max(np.abs(diff))) > 0.85:
                    cleaned[j : j + 1] = self.infer_tile(sj)
                else:
                    cleaned[j : j + 1] = np.clip(rj, 0.0, 1.0)
            out_chunks.append(cleaned)

        return np.concatenate(out_chunks, axis=0)


def discover_local_models() -> dict[str, ModelSpec]:
    """Discover custom `.safetensors` + `.json` models trained in `weights/`."""
    found: dict[str, ModelSpec] = {}
    if not WEIGHTS_DIR.exists():
        return found
    for st_path in sorted(WEIGHTS_DIR.glob("*.safetensors")):
        meta_p = st_path.with_suffix(".json")
        if not meta_p.exists():
            continue
        try:
            meta = json.loads(meta_p.read_text(encoding="utf-8"))
        except Exception:
            continue
        if meta.get("arch", "nafnet") == "RRDBNet":  # denoise / upscale checkpoints belong to enhance.py
            continue
        key = st_path.stem
        found[key] = ModelSpec(
            key=key,
            name=meta.get("display_name", f"Calotype Custom ({key})"),
            category=meta.get("category", "Custom Portrait & Motion"),
            repo_id="local",
            filename=str(st_path),
            code_license="Apache-2.0 / MIT",
            weights_license=meta.get("license", "Apache-2.0"),
            description=meta.get("description", "Auf eigenen Referenzfotos feinabgestimmtes Calotype-Modell."),
            default_tile=256,
            arch="nafnet",
        )
    return found


PREFERRED_MODEL_FILE = WEIGHTS_DIR / "preferred_model.json"


def preferred_local_model() -> str | None:
    """Key of the locally trained model the owner prefers, when set and still present in `weights/`."""
    if not PREFERRED_MODEL_FILE.exists():
        return None
    try:
        key = json.loads(PREFERRED_MODEL_FILE.read_text(encoding="utf-8")).get("model")
    except (OSError, ValueError, AttributeError) as exc:
        print(f"[Models] {PREFERRED_MODEL_FILE.name} ist nicht lesbar ({exc}) - volles Turnier.")
        return None
    if key not in discover_local_models():
        print(f"[Models] Bevorzugtes Modell '{key}' fehlt in weights/ - volles Turnier.")
        return None
    return key


class ModelRegistry:
    def __init__(self, hf_token: str | None = None) -> None:
        self.hf_token = hf_token or os.environ.get("HF_TOKEN") or os.environ.get("HUGGING_FACE_HUB_TOKEN")
        self._loaded_models: dict[tuple[str, int], LoadedRestorationModel] = {}
        self._loaded_maskers: dict[str, tuple[ort.InferenceSession, int, str]] = {}

    def available_models(self) -> dict[str, ModelSpec]:
        merged = dict(COMMERCIAL_MODELS)
        merged.update(discover_local_models())
        return merged

    def set_hf_token(self, token: str | None) -> None:
        if token and token.strip():
            self.hf_token = token.strip()

    def load_restoration_model(
        self,
        model_key_or_path: str = "nafnet-reds",
        tile_size: int = 256,
    ) -> LoadedRestorationModel:
        cache_id = (model_key_or_path, tile_size)
        if cache_id in self._loaded_models:
            return self._loaded_models[cache_id]

        custom_path = Path(model_key_or_path)
        if not custom_path.exists():
            candidate_in_weights = WEIGHTS_DIR / f"{model_key_or_path}.safetensors"
            if candidate_in_weights.exists():
                custom_path = candidate_in_weights

        if custom_path.exists() and custom_path.is_file():
            loaded = self._load_custom_checkpoint(custom_path, tile_size)
            self._loaded_models[cache_id] = loaded
            return loaded

        if model_key_or_path not in COMMERCIAL_MODELS:
            raise ValueError(f"Unbekanntes Modell '{model_key_or_path}'. Verfügbar: {list(COMMERCIAL_MODELS.keys())}")

        spec = COMMERCIAL_MODELS[model_key_or_path]
        st_file = hf_hub_download(spec.repo_id, spec.filename, token=self.hf_token)
        raw_sd = load_safetensors(st_file, device="cpu")

        if spec.arch == "restormer":
            net: nn.Module = RestormerNet()
            sd = convert_safetensors_to_restormer_state_dict(raw_sd)
            net.load_state_dict(sd, strict=True)
        else:
            cfg_file = hf_hub_download(spec.repo_id, "config.json", token=self.hf_token)
            cfg = json.loads(Path(cfg_file).read_text(encoding="utf-8"))
            net = NAFNetLocal(
                img_channel=cfg.get("img_channel", 3),
                width=cfg.get("width", 64),
                middle_blk_num=cfg.get("middle_blk_num", 1),
                enc_blk_nums=cfg.get("enc_blk_nums", [1, 1, 1, 28]),
                dec_blk_nums=cfg.get("dec_blk_nums", [1, 1, 1, 1]),
                tlc_base_size=256 if cfg.get("local", True) else None,
            )
            sd = convert_safetensors_to_nafnet_state_dict(raw_sd)
            net.load_state_dict(sd, strict=True)

        loaded = LoadedRestorationModel(key=spec.key, pt_model=net, tile_size=tile_size)
        self._loaded_models[cache_id] = loaded
        return loaded

    def _load_custom_checkpoint(self, path: Path, tile_size: int) -> LoadedRestorationModel:
        meta_json = path.with_suffix(".json")
        if path.suffix == ".safetensors" and meta_json.exists():
            cfg = json.loads(meta_json.read_text(encoding="utf-8"))
            net = NAFNetLocal(
                img_channel=cfg.get("img_channel", 3),
                width=cfg.get("width", 64),
                middle_blk_num=cfg.get("middle_blk_num", 1),
                enc_blk_nums=cfg.get("enc_blk_nums", [1, 1, 1, 28]),
                dec_blk_nums=cfg.get("dec_blk_nums", [1, 1, 1, 1]),
                tlc_base_size=cfg.get("tlc_base_size", 256),
            )
            sd = convert_safetensors_to_nafnet_state_dict(load_safetensors(str(path), device="cpu"))
            net.load_state_dict(sd, strict=True)
            return LoadedRestorationModel(key=path.stem, pt_model=net, tile_size=tile_size)

        from spandrel import ImageModelDescriptor, ModelLoader

        desc = ModelLoader(device="cpu").load_from_file(str(path))
        if not isinstance(desc, ImageModelDescriptor):
            raise TypeError(f"Spandrel-Modell '{path}' ist kein Image-to-Image Restaurierungsmodell.")
        return LoadedRestorationModel(key=path.stem, pt_model=desc.model, tile_size=tile_size)

    def predict_salient_mask(self, rgb_f32: np.ndarray, mask_model: str = "u2netp") -> np.ndarray:
        if mask_model not in MASK_MODELS:
            mask_model = "u2netp"
        if mask_model not in self._loaded_maskers:
            mspec = MASK_MODELS[mask_model]
            onnx_file = hf_hub_download(mspec["repo_id"], mspec["filename"], token=self.hf_token)
            sess_opts = ort.SessionOptions()
            sess_opts.graph_optimization_level = ort.GraphOptimizationLevel.ORT_ENABLE_ALL
            sess = ort.InferenceSession(onnx_file, sess_options=sess_opts, providers=get_best_ort_providers())
            inp_name = sess.get_inputs()[0].name
            self._loaded_maskers[mask_model] = (sess, mspec["input_size"], inp_name)

        sess, sz, inp_name = self._loaded_maskers[mask_model]
        h, w, _ = rgb_f32.shape
        resized = cv2.resize(rgb_f32, (sz, sz), interpolation=cv2.INTER_AREA)
        mean = np.array([0.485, 0.456, 0.406], dtype=np.float32)
        std = np.array([0.229, 0.224, 0.225], dtype=np.float32)
        norm = ((resized - mean) / std).transpose(2, 0, 1)[None, ...].astype(np.float32)

        raw_out = sess.run(None, {inp_name: norm})[0]
        mask_small = np.squeeze(raw_out).astype(np.float32)
        if mask_small.min() < -0.05 or mask_small.max() > 1.05:
            mask_small = 1.0 / (1.0 + np.exp(-np.clip(mask_small, -30.0, 30.0)))

        m_min, m_max = float(mask_small.min()), float(mask_small.max())
        if m_max - m_min > 1e-5:
            mask_small = (mask_small - m_min) / (m_max - m_min)

        mask_full = cv2.resize(mask_small, (w, h), interpolation=cv2.INTER_CUBIC)
        feather_r = max(5, int(round(min(h, w) * 0.008)) | 1)
        mask_full = cv2.GaussianBlur(mask_full, (feather_r, feather_r), 0)
        return np.clip(mask_full, 0.0, 1.0)


def save_nafnet_checkpoint(
    model: NAFNetLocal,
    out_safetensors: Path,
    extra_meta: dict[str, Any] | None = None,
) -> None:
    out_safetensors.parent.mkdir(parents=True, exist_ok=True)
    sd = {k: v.detach().cpu().contiguous() for k, v in model.state_dict().items()}
    save_safetensors(sd, str(out_safetensors))
    cfg = {
        "arch": "NAFNetLocal",
        "license": "Apache-2.0",
        "img_channel": model.img_channel,
        "width": model.width,
        "middle_blk_num": model.middle_blk_num,
        "enc_blk_nums": model.enc_blk_nums,
        "dec_blk_nums": model.dec_blk_nums,
        "local": True,
        "tlc_base_size": 256,
    }
    if extra_meta:
        cfg.update(extra_meta)
    out_safetensors.with_suffix(".json").write_text(json.dumps(cfg, indent=2), encoding="utf-8")
