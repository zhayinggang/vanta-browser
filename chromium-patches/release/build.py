#!/usr/bin/env python3
"""Build tagged Vanta Chromium in a dedicated native runner checkout."""

import argparse
from contextlib import contextmanager
import os
from pathlib import Path
import shutil
import subprocess
import sys


PATCH_ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(PATCH_ROOT / "scripts"))
from apply import QUEUE, git, patches, queue_diff, require_clean_root, require_pin


OUT = "out/vanta-release"
BRAND_DIR = PATCH_ROOT / "brand"
BRAND_ICONS = (
    ("app.icns", "chrome/app/theme/chromium/mac/app.icns"),
    ("chromium.ico", "chrome/app/theme/chromium/win/chromium.ico"),
    ("product_logo_16.png", "chrome/app/theme/chromium/product_logo_16.png"),
    ("product_logo_24.png", "chrome/app/theme/chromium/product_logo_24.png"),
    ("product_logo_32.png", "chrome/app/theme/chromium/product_logo_32.png"),
    ("product_logo_48.png", "chrome/app/theme/chromium/product_logo_48.png"),
    ("product_logo_64.png", "chrome/app/theme/chromium/product_logo_64.png"),
    ("product_logo_128.png", "chrome/app/theme/chromium/product_logo_128.png"),
    ("product_logo_256.png", "chrome/app/theme/chromium/product_logo_256.png"),
)
TARGETS = {
    "windows": ("win32", "mini_installer", "chrome.7z"),
    "macos": ("darwin", "chrome", "Chromium.app/Contents/MacOS/Chromium"),
    "android": ("linux", "chrome_public_apk", "apks/ChromePublic.apk"),
}
INDEX_DIFF = ("diff", "--cached", "--no-ext-diff", "--binary", "HEAD")


@contextmanager
def patched_checkout(src, platform=None):
    require_pin(src)
    diff = queue_diff(src, "HEAD", list(patches(QUEUE, platform)))
    if not diff:
        raise ValueError("The Vanta patch queue did not change Chromium")

    # A hard interruption can leave this exact patch set staged. Reuse it on retry.
    if git(src, *INDEX_DIFF) == diff:
        if git(src, "diff", "--name-only") or git(src, "ls-files", "--others", "--exclude-standard"):
            raise ValueError("Chromium checkout contains changes outside the staged Vanta patches")
    else:
        require_clean_root(src)
        git(src, "apply", "--index", "-", data=diff)

    try:
        yield
    finally:
        # Reverse just the applied queue. Git checks the index and working tree.
        git(src, "apply", "--reverse", "--index", "-", data=diff)


@contextmanager
def brand_overlay(src):
    touched = []
    try:
        for asset_name, rel_dst in BRAND_ICONS:
            asset = BRAND_DIR / asset_name
            dst = src / rel_dst
            if asset.is_file() and dst.is_file():
                touched.append(rel_dst)
                shutil.copy2(asset, dst)
        yield
    finally:
        if touched:
            git(src, "checkout", "--", *touched)


def build(src, platform):
    native_host, target, output = TARGETS[platform]
    if sys.platform != native_host:
        raise ValueError(f"Use a native {native_host} runner for {platform}")
    if src.name != "src" or not (src.parent / ".gclient").is_file():
        raise ValueError("CHROMIUM_SRC must point to the src directory of a dedicated gclient checkout")
    gn, autoninja = shutil.which("gn"), shutil.which("autoninja")
    if not gn or not autoninja:
        raise ValueError("Add depot_tools (gn and autoninja) to the runner PATH")

    with patched_checkout(src, platform), brand_overlay(src):
        out = src / OUT
        out.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(PATCH_ROOT / "gn" / platform / "args.gn", out / "args.gn")
        subprocess.run([gn, "gen", OUT, "--fail-on-unused-args"], cwd=src, check=True)
        subprocess.run([autoninja, "-C", OUT, target], cwd=src, check=True)
        artifact = out / output
        if not artifact.is_file() or not artifact.stat().st_size:
            raise ValueError(f"Missing Chromium build output: {artifact}")
        print(f"Built {artifact}", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("platform", choices=TARGETS)
    parser.add_argument("--src", type=Path, default=os.environ.get("CHROMIUM_SRC"))
    args = parser.parse_args()
    if args.src is None:
        parser.error("Set CHROMIUM_SRC or pass --src")
    try:
        build(args.src.resolve(), args.platform)
    except (OSError, ValueError, subprocess.CalledProcessError) as exc:
        detail = getattr(exc, "stderr", None)
        parser.exit(1, (os.fsdecode(detail) if detail else str(exc)) + "\n")


if __name__ == "__main__":
    main()
