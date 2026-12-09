#!/usr/bin/env python3
"""Select published Chromium runtimes for a Vexel packaging run."""

import argparse
import hashlib
import json
import re

from build import PATCH_ROOT, QUEUE, patches


CATALOG = PATCH_ROOT / "release/kernel-releases.json"
PLATFORMS = {
    "windows": ("windows-2025", "x64"),
    "macos": ("macos-15", "arm64"),
    "android": ("ubuntu-24.04", "arm64"),
}


def kernel_inputs(platform):
    digest = hashlib.sha256(b"vanta-kernel-inputs-v1\0")
    files = [PATCH_ROOT / "upstream-revision", PATCH_ROOT / f"gn/{platform}/args.gn", *patches(QUEUE, platform)]
    for path in files:
        digest.update(path.relative_to(PATCH_ROOT).as_posix().encode() + b"\0")
        digest.update(hashlib.sha256(path.read_bytes().replace(b"\r\n", b"\n")).digest())
    # Path comparison is case-folded on Windows but ordinal on Linux.
    for path in sorted((PATCH_ROOT / "brand").iterdir(), key=lambda path: path.name):
        if path.is_file() and (path.name == "BRANDING" or path.suffix in {".icns", ".ico", ".png"}):
            content = path.read_bytes()
            if path.name == "BRANDING":
                content = content.replace(b"\r\n", b"\n")
            digest.update(path.relative_to(PATCH_ROOT).as_posix().encode() + b"\0")
            digest.update(hashlib.sha256(content).digest())
    return digest.hexdigest()


def matrix(catalog, selection):
    repository = catalog["repository"]
    if (
        not isinstance(repository, str)
        or not re.fullmatch(r"[A-Za-z0-9-]+/[A-Za-z0-9_.-]+", repository)
        or repository.split("/")[1] in {".", ".."}
    ):
        raise ValueError("Invalid kernel Releases repository")
    registered = catalog["kernels"]
    if not isinstance(registered, dict) or registered.keys() - PLATFORMS.keys():
        raise ValueError("Unknown platform in kernel Releases catalog")
    selected = [platform for platform in PLATFORMS if platform in registered] if selection == "all" else [selection]
    if not selected:
        raise ValueError("No published Chromium kernels are registered")
    include = []
    for platform in selected:
        if platform not in registered:
            raise ValueError(f"No published Chromium kernel for {platform}")
        info = registered[platform]
        tag, checksum = info["tag"], info["sha256"]
        if not isinstance(tag, str) or not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9._-]*", tag):
            raise ValueError(f"Invalid kernel Release tag for {platform}")
        if not isinstance(checksum, str) or not re.fullmatch(r"[0-9a-f]{64}", checksum):
            raise ValueError(f"Invalid kernel archive SHA-256 for {platform}")
        if info["inputs_sha256"] != kernel_inputs(platform):
            raise ValueError(f"Kernel inputs changed for {platform}; publish and register an updated kernel")
        runner, arch = PLATFORMS[platform]
        include.append({
            "platform": platform,
            "runner": runner,
            "artifact": f"vanta-{platform}-{arch}",
            "kernel": f"chromium-{platform}-{arch}",
            "release_url": f"https://github.com/{repository}/releases/download/{tag}",
            "sha256": checksum,
        })
    return {"include": include}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    fingerprint = commands.add_parser("inputs", help="print the platform's kernel inputs fingerprint")
    fingerprint.add_argument("platform", choices=PLATFORMS)
    select = commands.add_parser("matrix", help="select package jobs from the public kernel Release catalog")
    select.add_argument("--platform", choices=("all", *PLATFORMS), default="all")
    args = parser.parse_args()
    try:
        if args.command == "inputs":
            print(kernel_inputs(args.platform))
        else:
            catalog = json.loads(CATALOG.read_text(encoding="utf-8"))
            print(json.dumps(matrix(catalog, args.platform), separators=(",", ":")))
    except (OSError, ValueError, TypeError, KeyError) as exc:
        parser.exit(1, f"{exc}\n")


if __name__ == "__main__":
    main()
