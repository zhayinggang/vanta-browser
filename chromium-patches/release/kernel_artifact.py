#!/usr/bin/env python3
"""Transfer only the pinned Chromium runtime between release jobs."""

import argparse
import hashlib
import json
from pathlib import Path, PurePosixPath
import subprocess
import tarfile
import tempfile

from build import PATCH_ROOT, TARGETS


PAYLOAD = {"windows": "chrome.7z", "macos": "Chromium.app", "android": "apks/ChromePublic.apk"}
ARCHIVE = "chromium.tar.gz"
MANIFEST = "manifest.json"


def sha256(path):
    digest = hashlib.sha256()
    with path.open("rb") as data:
        for chunk in iter(lambda: data.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def identity(platform, revision=None):
    identity_fields = {
        "platform": platform,
        "chromium_commit": (PATCH_ROOT / "upstream-revision").read_text(encoding="utf-8").strip(),
    }
    if revision is not None:
        identity_fields["release_commit"] = revision
    return identity_fields


def check_output(platform, directory):
    output = directory / TARGETS[platform][2]
    if not output.is_file() or not output.stat().st_size:
        raise ValueError(f"Missing Chromium build output: {output}")


def release_member(member):
    member.uid = member.gid = 0
    member.uname = member.gname = ""
    return member


def pack(platform, chromium_out, bundle, revision):
    check_output(platform, chromium_out)
    payload = PAYLOAD[platform]
    bundle.mkdir(parents=True)
    archive = bundle / ARCHIVE
    with tarfile.open(archive, "w:gz", compresslevel=1) as tar:
        tar.add(chromium_out / payload, arcname=payload, filter=release_member)
    (bundle / MANIFEST).write_text(
        json.dumps({**identity(platform, revision), "sha256": sha256(archive)}) + "\n", encoding="utf-8",
    )


def unpack(platform, chromium_out, bundle, revision, *, expected_sha256=None):
    archive = bundle / ARCHIVE
    manifest = json.loads((bundle / MANIFEST).read_text(encoding="utf-8"))
    if not isinstance(manifest, dict) or any(
        manifest.get(key) != value for key, value in identity(platform, revision).items()
    ):
        raise ValueError("Chromium artifact does not match this platform and release checkout")
    actual_sha256 = sha256(archive)
    if manifest.get("sha256") != actual_sha256 or (expected_sha256 is not None and expected_sha256 != actual_sha256):
        raise ValueError("Chromium artifact SHA-256 mismatch")

    payload = PurePosixPath(PAYLOAD[platform])

    def filter_member(member, destination):
        path = PurePosixPath(member.name)
        in_bundle = platform == "macos" and payload in path.parents
        if path.is_absolute() or ".." in path.parts or "\\" in member.name or (path != payload and not in_bundle):
            raise ValueError(f"Unexpected Chromium archive entry: {member.name}")
        if platform != "macos" and not member.isfile():
            raise ValueError(f"Expected a regular file: {member.name}")
        return tarfile.data_filter(member, destination)

    chromium_out.parent.mkdir(parents=True, exist_ok=True)
    if chromium_out.exists():
        raise FileExistsError(f"Chromium output already exists: {chromium_out}")
    with tempfile.TemporaryDirectory(dir=chromium_out.parent) as temporary:
        extracted = Path(temporary) / "chromium"
        extracted.mkdir()
        with tarfile.open(archive, "r:gz") as tar:
            tar.extractall(extracted, filter=filter_member)
        check_output(platform, extracted)
        extracted.rename(chromium_out)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("operation", choices=("pack", "unpack"))
    parser.add_argument("platform", choices=PAYLOAD)
    parser.add_argument("--chromium-out", type=Path, required=True)
    parser.add_argument("--bundle", type=Path, required=True)
    parser.add_argument("--expected-sha256", help="verify a published archive pinned by the packaging repository")
    args = parser.parse_args()
    operation = pack if args.operation == "pack" else unpack
    try:
        if args.expected_sha256 is not None:
            if args.operation != "unpack":
                parser.error("--expected-sha256 is only valid when unpacking")
            unpack(args.platform, args.chromium_out, args.bundle, None, expected_sha256=args.expected_sha256)
        else:
            revision = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=PATCH_ROOT, text=True).strip()
            operation(args.platform, args.chromium_out, args.bundle, revision)
    except (OSError, ValueError, tarfile.TarError, subprocess.CalledProcessError) as exc:
        parser.exit(1, f"{exc}\n")


if __name__ == "__main__":
    main()
