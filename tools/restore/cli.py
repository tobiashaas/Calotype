"""
Command-line interface for Sharpen Studio (single photo or batch folder processing).
License: Apache-2.0
"""

from __future__ import annotations

import argparse
from pathlib import Path


from engine import SharpenEngine, SharpenSettings
from image_io import ALL_IMAGE_EXTS, load_image_rgb, save_image_rgb
from models_zoo import COMMERCIAL_MODELS


def main() -> None:
    parser = argparse.ArgumentParser(description="Sharpen Studio CLI – Fix motion-blurred & shaky photos")
    parser.add_argument("input", type=Path, help="Eingabedatei oder Ordner mit verwackelten Fotos")
    parser.add_argument("-o", "--output", type=Path, required=True, help="Ausgabedatei oder Ausgabeordner")
    parser.add_argument(
        "-m",
        "--model",
        default="nafnet-reds",
        help=f"Modell ({', '.join(COMMERCIAL_MODELS.keys())}) oder Pfad zu .safetensors/.pth",
    )
    parser.add_argument("--autopilot", action="store_true", help="Automatische Unschärfe-/Rausch-Analyse & Parameterwahl")
    parser.add_argument("--strength", type=float, default=1.0, help="Schärfungsstärke (0.0 .. 1.4, Standard: 1.0)")
    parser.add_argument("--denoise", type=float, default=0.0, help="Vor-Entrauschen für High-ISO-Fotos (0.0 .. 1.0)")
    parser.add_argument("--subject-only", action="store_true", help="Nur Hauptmotiv schärfen, Hintergrund-Bokeh schützen")
    parser.add_argument("--mask-model", choices=["u2netp", "birefnet-lite"], default="u2netp")
    parser.add_argument("--no-color-lock", action="store_true", help="CIE-Lab Farbkorrektur deaktivieren")
    parser.add_argument("--tile-size", type=int, default=256, help="Kachelgröße (256 oder 512)")
    parser.add_argument("--hf-token", type=str, default=None, help="Optionaler HuggingFace API Token")
    args = parser.parse_args()

    engine = SharpenEngine(hf_token=args.hf_token)
    settings = SharpenSettings(
        model_key=args.model,
        strength=args.strength,
        pre_denoise=args.denoise,
        subject_only=args.subject_only,
        mask_model=args.mask_model,
        color_correction=not args.no_color_lock,
        tile_size=args.tile_size,
    )

    if args.input.is_dir():
        files = sorted(p for p in args.input.iterdir() if p.suffix.lower() in ALL_IMAGE_EXTS)
        args.output.mkdir(parents=True, exist_ok=True)
    else:
        files = [args.input]
        args.output.parent.mkdir(parents=True, exist_ok=True)

    for fp in files:
        is_16bit_out = (not args.input.is_dir()) and args.output.suffix.lower() in {".tif", ".tiff"}
        img_in, meta = load_image_rgb(fp, as_float32=is_16bit_out)
        print(f"[SharpenStudio] Verarbeite {fp.name} ({img_in.shape[1]}x{img_in.shape[0]}, RAW={meta['is_raw']}) ...")

        res = engine.process(img_in, settings=settings, run_autopilot=args.autopilot)
        if args.input.is_dir():
            out_ext = ".tif" if meta["is_raw"] else fp.suffix
            out_path = args.output / f"{fp.stem}{out_ext}"
            is_16bit_out = meta["is_raw"]
        else:
            out_path = args.output

        out_arr = res.restored_rgb_f32 if (is_16bit_out and res.restored_rgb_f32 is not None) else res.restored_rgb_u8
        save_image_rgb(out_arr, out_path, exif_bytes=meta.get("exif_bytes"), sixteen_bit_tiff=is_16bit_out)

        ap_info = ""
        if res.autopilot:
            ap_info = (
                f" | Autopilot: fg_blur={res.autopilot.foreground_blur:.2f}, "
                f"noise={res.autopilot.estimated_noise:.2f}, model={res.autopilot.recommended_model}"
            )
        print(
            f"  -> Gespeichert: {out_path} ({res.elapsed_ms:.0f} ms, {res.tiles_processed} Kacheln, Backend: {res.backend}){ap_info}"
        )


if __name__ == "__main__":
    main()
