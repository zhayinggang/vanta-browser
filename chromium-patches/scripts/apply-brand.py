#!/usr/bin/env python3
"""Apply Vexel Browser branding overlay onto a Chromium src checkout.

Run after chromium-patches/scripts/apply.py and before gn gen / autoninja
so the compiled macOS, Windows, and Android binaries ship with Vexel Browser
product names and icons instead of default Chromium branding.
"""

from __future__ import annotations

import argparse
import shutil
import sys
from pathlib import Path

BRAND_DIR = Path(__file__).resolve().parent.parent / "brand"

FILE_MAP = [
    ("BRANDING", "chrome/app/theme/chromium/BRANDING"),
    ("app.icns", "chrome/app/theme/chromium/mac/app.icns"),
    ("chromium.ico", "chrome/app/theme/chromium/win/chromium.ico"),
    ("product_logo_16.png", "chrome/app/theme/chromium/product_logo_16.png"),
    ("product_logo_24.png", "chrome/app/theme/chromium/product_logo_24.png"),
    ("product_logo_32.png", "chrome/app/theme/chromium/product_logo_32.png"),
    ("product_logo_48.png", "chrome/app/theme/chromium/product_logo_48.png"),
    ("product_logo_64.png", "chrome/app/theme/chromium/product_logo_64.png"),
    ("product_logo_128.png", "chrome/app/theme/chromium/product_logo_128.png"),
    ("product_logo_256.png", "chrome/app/theme/chromium/product_logo_256.png"),
]


def main() -> int:
    parser = argparse.ArgumentParser(description="Apply Vexel Browser brand assets to Chromium src")
    parser.add_argument("src", type=Path, help="Path to Chromium src checkout")
    parser.add_argument("--check", action="store_true", help="Verify brand assets exist without copying")
    args = parser.parse_args()

    src = args.src.resolve()
    if not (src / "chrome/app/theme/chromium").is_dir():
        sys.stderr.write(f"error: {src} does not look like a Chromium src tree\n")
        return 1

    copied = 0
    for src_name, rel_dst in FILE_MAP:
        asset = BRAND_DIR / src_name
        if not asset.is_file():
            sys.stderr.write(f"error: missing brand asset {asset}\n")
            return 1
        dst = src / rel_dst
        if not args.check and dst.parent.is_dir():
            shutil.copy2(asset, dst)
            copied += 1

    mode = "checked" if args.check else f"applied ({copied} files)"
    print(f"Vexel Browser branding {mode} -> {src}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
