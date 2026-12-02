#!/usr/bin/env python3
"""Synchronize a dedicated gclient checkout to an explicit Chromium commit."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import os
from pathlib import Path
import shutil
import subprocess

from apply import apply, git, pinned_revision, require_clean_root, require_pin


def fetch_shallow_pin(repo, revision):
    # An existing gclient checkout would otherwise fetch all origin branches
    # without a depth limit before looking up this commit.
    try:
        git(repo, "cat-file", "-e", revision + "^{commit}")
    except subprocess.CalledProcessError:
        subprocess.run(["git", "fetch", "--depth=1", "--no-tags", "--no-recurse-submodules",
                        "origin", revision], cwd=repo, check=True)


def prepare_sync(src, revision):
    options = ["sync", "--revision", "src@" + revision]
    if git(src, "rev-parse", "--is-shallow-repository").strip() != b"true":
        return options
    options.append("--no-history")
    fetch_shallow_pin(src, revision)
    # Bootstrap may already have shallow dependencies from a different release.
    # Leave worktrees, new dependencies and the choice of platform hooks to gclient.
    entries = git(src, "ls-tree", "-rz", revision).split(b"\0")
    with ThreadPoolExecutor(max_workers=4) as pool:
        pending = []
        for entry in entries:
            if not entry.startswith(b"160000 commit "):
                continue
            metadata, path = entry.split(b"\t", 1)
            dep = src / os.fsdecode(path)
            if (dep / ".git").exists() and git(dep, "rev-parse", "--is-shallow-repository").strip() == b"true":
                pending.append(pool.submit(fetch_shallow_pin, dep, metadata.split()[-1].decode("ascii")))
        for fetch in pending:
            fetch.result()
    return options


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("src", type=Path)
    parser.add_argument("revision", nargs="?", default=pinned_revision(), help="must match upstream-revision")
    args = parser.parse_args()
    src = args.src.resolve()
    if args.revision != pinned_revision():
        parser.error("Requested commit differs from upstream-revision")
    if src.name != "src" or not (src.parent / ".gclient").is_file():
        parser.error("Expected the src directory of a dedicated gclient checkout")
    try:
        require_clean_root(src)
        gclient = shutil.which("gclient")
        if not gclient:
            raise ValueError("Add depot_tools (gclient) to PATH")
        subprocess.run([gclient, *prepare_sync(src, args.revision)],
                       cwd=src.parent, check=True)
        require_pin(src)
        apply(src, check_only=True)
    except (ValueError, OSError, subprocess.CalledProcessError) as exc:
        parser.exit(1, f"{exc}\n")


if __name__ == "__main__":
    main()
