"""
RRDBNet super-resolution network (ESRGAN / Real-ESRGAN layout) for Calotype's own upscaler weights.

The state-dict key names follow the public Real-ESRGAN convention (conv_first, body.N.rdbK.convM, conv_body,
conv_up1, conv_up2, conv_hr, conv_last), so the weights also load in generic loaders such as spandrel.
Scale 2 uses a pixel-unshuffled input (12 channels), scale 4 the plain image. Scale 1 (denoising) unshuffles by 4
(48 channels) and predicts a correction that is added to the input.
License: Apache-2.0
"""

from __future__ import annotations

import json
from pathlib import Path
from typing import Any

import torch
import torch.nn as nn
import torch.nn.functional as F
from safetensors.torch import load_file as load_safetensors
from safetensors.torch import save_file as save_safetensors


def _scaled_init(module: nn.Module, scale: float = 0.1) -> None:
    for m in module.modules():
        if isinstance(m, nn.Conv2d):
            nn.init.kaiming_normal_(m.weight)
            m.weight.data.mul_(scale)
            nn.init.zeros_(m.bias)


class ResidualDenseBlock(nn.Module):
    def __init__(self, num_feat: int, num_grow_ch: int) -> None:
        super().__init__()
        self.conv1 = nn.Conv2d(num_feat, num_grow_ch, 3, 1, 1)
        self.conv2 = nn.Conv2d(num_feat + num_grow_ch, num_grow_ch, 3, 1, 1)
        self.conv3 = nn.Conv2d(num_feat + 2 * num_grow_ch, num_grow_ch, 3, 1, 1)
        self.conv4 = nn.Conv2d(num_feat + 3 * num_grow_ch, num_grow_ch, 3, 1, 1)
        self.conv5 = nn.Conv2d(num_feat + 4 * num_grow_ch, num_feat, 3, 1, 1)
        self.lrelu = nn.LeakyReLU(negative_slope=0.2, inplace=True)
        _scaled_init(self)

    def forward(self, x: torch.Tensor) -> torch.Tensor:
        x1 = self.lrelu(self.conv1(x))
        x2 = self.lrelu(self.conv2(torch.cat((x, x1), 1)))
        x3 = self.lrelu(self.conv3(torch.cat((x, x1, x2), 1)))
        x4 = self.lrelu(self.conv4(torch.cat((x, x1, x2, x3), 1)))
        x5 = self.conv5(torch.cat((x, x1, x2, x3, x4), 1))
        return x5 * 0.2 + x


class RRDB(nn.Module):
    def __init__(self, num_feat: int, num_grow_ch: int) -> None:
        super().__init__()
        self.rdb1 = ResidualDenseBlock(num_feat, num_grow_ch)
        self.rdb2 = ResidualDenseBlock(num_feat, num_grow_ch)
        self.rdb3 = ResidualDenseBlock(num_feat, num_grow_ch)

    def forward(self, x: torch.Tensor) -> torch.Tensor:
        return self.rdb3(self.rdb2(self.rdb1(x))) * 0.2 + x


class RRDBNet(nn.Module):
    def __init__(self, scale: int = 2, num_feat: int = 64, num_block: int = 23, num_grow_ch: int = 32) -> None:
        super().__init__()
        if scale not in (1, 2, 4):
            raise ValueError(f"Nur Faktor 1, 2 oder 4 unterstützt, nicht {scale}.")
        self.scale = scale
        self.num_feat = num_feat
        self.num_block = num_block
        self.num_grow_ch = num_grow_ch
        self.unshuffle = 4 // scale
        self.conv_first = nn.Conv2d(3 * self.unshuffle**2, num_feat, 3, 1, 1)
        self.body = nn.Sequential(*[RRDB(num_feat, num_grow_ch) for _ in range(num_block)])
        self.conv_body = nn.Conv2d(num_feat, num_feat, 3, 1, 1)
        self.conv_up1 = nn.Conv2d(num_feat, num_feat, 3, 1, 1)
        self.conv_up2 = nn.Conv2d(num_feat, num_feat, 3, 1, 1)
        self.conv_hr = nn.Conv2d(num_feat, num_feat, 3, 1, 1)
        self.conv_last = nn.Conv2d(num_feat, 3, 3, 1, 1)
        self.lrelu = nn.LeakyReLU(negative_slope=0.2, inplace=True)

    def forward(self, x: torch.Tensor) -> torch.Tensor:
        h, w = x.shape[-2:]
        u = self.unshuffle
        padded = F.pad(x, (0, -w % u, 0, -h % u), mode="replicate") if u > 1 else x
        feat = self.conv_first(F.pixel_unshuffle(padded, u) if u > 1 else padded)
        feat = feat + self.conv_body(self.body(feat))
        feat = self.lrelu(self.conv_up1(F.interpolate(feat, scale_factor=2, mode="nearest")))
        feat = self.lrelu(self.conv_up2(F.interpolate(feat, scale_factor=2, mode="nearest")))
        out = self.conv_last(self.lrelu(self.conv_hr(feat)))
        if self.scale == 1:
            out = out + padded
        return out[..., : h * self.scale, : w * self.scale]


def save_sr_checkpoint(model: RRDBNet, out_safetensors: Path, extra_meta: dict[str, Any] | None = None) -> None:
    out_safetensors.parent.mkdir(parents=True, exist_ok=True)
    save_safetensors({k: v.detach().cpu().contiguous() for k, v in model.state_dict().items()}, str(out_safetensors))
    cfg: dict[str, Any] = {
        "arch": "RRDBNet",
        "scale": model.scale,
        "num_feat": model.num_feat,
        "num_block": model.num_block,
        "num_grow_ch": model.num_grow_ch,
    }
    if extra_meta:
        cfg.update(extra_meta)
    out_safetensors.with_suffix(".json").write_text(json.dumps(cfg, indent=2), encoding="utf-8")


def load_sr_checkpoint(path: Path) -> RRDBNet:
    cfg = json.loads(path.with_suffix(".json").read_text(encoding="utf-8"))
    model = RRDBNet(cfg["scale"], cfg["num_feat"], cfg["num_block"], cfg["num_grow_ch"])
    model.load_state_dict(load_safetensors(str(path), device="cpu"), strict=True)
    return model.eval()
