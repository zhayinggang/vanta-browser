#!/usr/bin/env python3
"""Synchronize a dedicated gclient checkout to an explicit Chromium commit."""
import argparse
from pathlib import Path
import re
import subprocess

from apply import apply, git, require_clean_root


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("src", type=Path)
    parser.add_argument("revision", help="40-character Stable commit SHA")
    args = parser.parse_args()
    src = args.src.resolve()
    if not re.fullmatch(r"[a-f0-9]{40}", args.revision):
        parser.error("Expected an immutable 40-character commit SHA")
    if src.name != "src" or not (src.parent / ".gclient").is_file():
        parser.error("Expected the src directory of a dedicated gclient checkout")
    try:
        require_clean_root(src)
        subprocess.run(["gclient", "sync", "--revision", "src@" + args.revision],
                       cwd=src.parent, check=True)
        if git(src, "rev-parse", "HEAD").decode().strip() != args.revision:
            raise ValueError("gclient checkout does not match requested revision")
        apply(src, check_only=True)
    except (ValueError, OSError, subprocess.CalledProcessError) as exc:
        parser.exit(1, f"{exc}\n")


if __name__ == "__main__":
    main()
