#!/usr/bin/env python3
"""Check a series in a scratch index; materialize the aggregate diff atomically."""
import argparse
import os
import re
from pathlib import Path
import subprocess
import tempfile

LAYERS = ("auth_strip", "fingerprint_engine", "bookmark_sync")
QUEUE = Path(__file__).resolve().parents[1] / "patches"


def pinned_revision():
    revision = (QUEUE.parent / "upstream-revision").read_text().strip()
    if not re.fullmatch(r"[a-f0-9]{40}", revision):
        raise ValueError("Invalid upstream-revision")
    return revision


def require_pin(src):
    if git(src, "rev-parse", "HEAD").decode().strip() != pinned_revision():
        raise ValueError("Checkout HEAD differs from upstream-revision")


def git(src, *args, env=None, data=None):
    return subprocess.run(
        ["git", "-C", str(src), *args], input=data, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
        check=True, env=env,
    ).stdout


def require_clean_root(src):
    if Path(os.fsdecode(git(src, "rev-parse", "--show-toplevel")).strip()).resolve() != src.resolve():
        raise ValueError("Expected the checkout root")
    if git(src, "status", "--porcelain", "--untracked-files=normal"):
        raise ValueError("Checkout contains local changes; use a clean checkout")


def patches(queue, platform=None):
    layers = LAYERS
    if platform in (None, "android") and (queue / "android").is_dir():
        layers += ("android",)
    for layer in layers:
        directory = queue / layer
        for name in (directory / "series").read_text().splitlines():
            name = name.strip()
            if not name or name.startswith("#"):
                continue
            path = directory / name
            if path.name != name or path.suffix != ".patch" or not path.is_file():
                raise ValueError(f"Invalid series entry in {layer}: {name}")
            yield path


def queue_diff(src, base, series):
    with tempfile.TemporaryDirectory(prefix="vanta-index-") as temp:
        env = dict(os.environ, GIT_INDEX_FILE=str(Path(temp) / "index"))
        git(src, "read-tree", base, env=env)
        for patch in series:
            git(src, "apply", "--cached", "--whitespace=error", str(patch), env=env)
        return git(src, "diff", "--cached", "--no-ext-diff", "--binary", base, env=env)


def apply(src, check_only, queue=QUEUE, platform=None):
    require_clean_root(src)
    series = list(patches(queue, platform))
    if not series:
        raise ValueError("Empty patch queue")
    base = git(src, "rev-parse", "HEAD").decode().strip()
    diff = queue_diff(src, base, series)
    if git(src, "rev-parse", "HEAD").decode().strip() != base:
        raise ValueError("Checkout HEAD changed during preflight")
    if diff:
        git(src, "apply", "--index", "--check", "-", data=diff)
        if not check_only:
            git(src, "apply", "--index", "-", data=diff)
    print(f"{'Checked' if check_only else 'Applied'} {len(series)} patches against {base}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("src", type=Path)
    parser.add_argument("--check", action="store_true")
    parser.add_argument("--platform", choices=("android", "macos", "windows"))
    args = parser.parse_args()
    try:
        require_pin(args.src)
        apply(args.src.resolve(), args.check, platform=args.platform)
    except (ValueError, OSError, subprocess.CalledProcessError) as exc:
        detail = getattr(exc, "stderr", None)
        parser.exit(1, os.fsdecode(detail) if detail else f"{exc}\n")


if __name__ == "__main__":
    main()
