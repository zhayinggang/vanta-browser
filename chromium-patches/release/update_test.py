#!/usr/bin/env python3
"""Rehearse a file delta and canary rollback with real Chromium and SDK state."""

import argparse
from contextlib import ExitStack, closing, contextmanager
import hashlib
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import sqlite3
import stat
import subprocess
import sys
import tempfile
import zipfile
from uuid import uuid4

sys.dont_write_bytecode = True
PATCH_ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(PATCH_ROOT / "scripts"))
sys.path.insert(0, str(PATCH_ROOT / "tests"))

from apply import git, patches, pinned_revision, queue_diff
from bookmark_bridge import (
    Backend, DAEMON, PREBUILT, SHARED, create, new_device, require, root_nodes, search, wait_for,
)
from extensions_desktop import Browser, fixture_key
from profile_matrix import daemon_rpc

SOURCE = PREBUILT.parents[5]
APP = "Chromium.app"
EXECUTABLE = Path("Contents/MacOS/Chromium")
PREF = "bookmark_bar.show_on_all_tabs"
TITLE = "Pending release rehearsal edit"


def check_queue(source, revision, directory):
    require(re.fullmatch(r"[a-f0-9]{40}", revision), "expected an exact 40-character Chromium commit")
    objects = Path(os.fsdecode(git(source, "rev-parse", "--path-format=absolute", "--git-path", "objects")).strip())
    require(objects.is_dir(), "Chromium Git object directory does not exist")
    # Applying a cached patch can create Git objects. Both the object writes
    # and the scratch index belong to this rehearsal.
    replay = directory / "replay.git"
    subprocess.run(["git", "init", "--quiet", "--bare", "--template=", str(replay)], check=True)
    (replay / "objects/info/alternates").write_text(str(objects) + "\n")
    require(git(replay, "cat-file", "-t", revision) == b"commit\n", "expected a Chromium commit")
    series = list(patches(PATCH_ROOT / "patches"))
    require(series and queue_diff(replay, revision, series), "patch queue produced no changes")
    print(f"Replayed {len(series)} patches against exact Chromium commit {revision}.", flush=True)


def file_hash(path):
    digest = hashlib.sha256()
    with path.open("rb") as file:
        for block in iter(lambda: file.read(1024 * 1024), b""):
            digest.update(block)
    return digest.hexdigest()


def inventory(root):
    entries = {}
    for path in root.rglob("*"):
        name = path.relative_to(root).as_posix()
        info = path.lstat()
        mode = stat.S_IMODE(info.st_mode)
        if stat.S_ISLNK(info.st_mode):
            target = path.readlink()
            require(not target.is_absolute() and path.resolve(strict=True).is_relative_to(root),
                    "bundle contains an external or dangling link")
            entries[name] = ("link", 0, str(target))
        elif stat.S_ISDIR(info.st_mode):
            entries[name] = ("directory", mode, None)
        elif stat.S_ISREG(info.st_mode):
            entries[name] = ("file", mode, file_hash(path))
        else:
            raise RuntimeError("bundle contains a special filesystem entry")
    require(str(EXECUTABLE) in entries and "Contents/Info.plist" in entries, "expected a Chromium app bundle")
    return entries


def canonical(value):
    return json.dumps(value, ensure_ascii=True, sort_keys=True, separators=(",", ":")).encode()


def manifest(base, candidate):
    changes = {name: candidate.get(name) for name in base.keys() | candidate.keys()
               if base.get(name) != candidate.get(name)}
    require(changes, "the candidate is identical to the base")
    return {
        "base": hashlib.sha256(canonical(base)).hexdigest(),
        "target": hashlib.sha256(canonical(candidate)).hexdigest(),
        "changes": changes,
    }


def payload_members(delta):
    return {f"files/{name}": name for name, entry in delta["changes"].items()
            if entry and entry[0] == "file"}


def build_delta(archive, candidate, delta):
    with zipfile.ZipFile(archive, "w", compression=zipfile.ZIP_DEFLATED, compresslevel=1) as bundle:
        bundle.writestr("manifest.json", canonical(delta))
        for member, path in sorted(payload_members(delta).items()):
            bundle.write(candidate / path, member)


def stage_delta(archive, base, candidate_entries, delta, stage):
    base_entries = inventory(base)
    require(manifest(base_entries, candidate_entries) == delta, "delta base or target changed")
    with zipfile.ZipFile(archive) as bundle:
        members = payload_members(delta)
        require(sorted(bundle.namelist()) == sorted(["manifest.json", *members]), "invalid delta members")
        require(bundle.read("manifest.json") == canonical(delta), "invalid delta manifest")
        shutil.copytree(base, stage, symlinks=True)
        changes = delta["changes"]
        for name, entry in sorted(changes.items(), key=lambda item: item[0].count("/"), reverse=True):
            previous = base_entries.get(name)
            if previous is None:
                continue
            path = stage / name
            if previous[0] == "directory":
                if not entry or entry[0] != "directory":
                    path.rmdir()
            else:
                path.unlink()

        for name, entry in sorted(changes.items(), key=lambda item: item[0].count("/")):
            if entry is None:
                continue
            path = stage / name
            kind, mode, content = entry
            if kind == "directory":
                path.mkdir(exist_ok=True)
                path.chmod(mode)
            elif kind == "link":
                path.symlink_to(content)
            else:
                with bundle.open(f"files/{name}") as source, path.open("xb") as output:
                    shutil.copyfileobj(source, output)
                path.chmod(mode)
                require(file_hash(path) == content, "delta file checksum mismatch")
    require(inventory(stage) == candidate_entries, "staged app differs from the candidate")


def fixture_candidate(base, candidate):
    resources = Path("Contents/Resources")
    obsolete = resources / "vanta-rehearsal-obsolete.txt"
    definition = resources / "scripting.sdef"
    entries = inventory(base)
    for path in (resources, resources.parent):
        require(entries.get(path.as_posix(), (None,))[0] == "directory", "expected native bundle resources")
    require(entries.get(definition.as_posix(), (None,))[0] == "file", "expected native scripting definitions")
    with (base / obsolete).open("x") as output:
        output.write("base fixture\n")
    shutil.copytree(base, candidate, symlinks=True)
    (candidate / obsolete).unlink()
    # Keep the native executable and all framework slices unchanged. One real
    # bundle resource changes and another is added for the file-delta drill.
    with (candidate / definition).open("ab") as output:
        output.write(b"\n<!-- Vanta local release rehearsal -->\n")
    with (candidate / resources / "vanta-rehearsal-candidate.txt").open("x") as output:
        output.write("candidate fixture\n")


def select(slot, app):
    pending = slot.with_suffix(".pending")
    pending.symlink_to(app.parent)
    os.replace(pending, slot)


def driver(directory, canary_profile, paths):
    _, key, extension_id = fixture_key(directory, "release-rehearsal")
    extension = directory / "driver"
    extension.mkdir()
    (extension / "manifest.json").write_text(json.dumps({
        "name": "Vanta release rehearsal", "manifest_version": 3, "version": "1.0.0",
        "key": key, "permissions": ["bookmarks"],
    }))
    (extension / "probe.html").write_text("<!doctype html><title>Release rehearsal</title>")
    launcher = directory / "browser"
    launcher.write_text(
        "#!/bin/sh\nset -eu\n"
        f"slot={shlex.quote(str(paths / 'stable'))}\n"
        'for arg do\n'
        f'  case "$arg" in --user-data-dir=*/{canary_profile}) slot={shlex.quote(str(paths / "canary"))};; esac\n'
        'done\n'
        'release="$(readlink "$slot")"\n'
        'printf "%s\\n" "$release" > "$slot.launch"\n'
        f'exec "$release/{APP}/{EXECUTABLE}" --remote-debugging-port=0 '
        f'{shlex.quote("--load-extension=" + str(extension))} "$@" 2> "$slot.stderr"\n'
    )
    launcher.chmod(0o700)
    return launcher, f"chrome-extension://{extension_id}/probe.html"


@contextmanager
def window(device, profile_id, extension_url, phase):
    profile = device / "local-profiles" / profile_id
    (profile / "DevToolsActivePort").unlink(missing_ok=True)
    opened = daemon_rpc(device, "startProfile", profileId=profile_id)
    if not opened["ok"]:
        code = opened.get("error") or "unknown"
        raise RuntimeError(f"could not launch custom Chromium in {phase} ({code})")
    require(opened["process"]["status"] == "running", f"Chromium was not running in {phase}")
    try:
        with ExitStack() as stack:
            browser = Browser(profile, opened["process"])
            extension = browser.open(extension_url, stack)
            wait_for(lambda: extension.read("typeof chrome.bookmarks?.getTree === 'function'"),
                     "native bookmark fixture did not load")
            settings = browser.open("chrome://settings/appearance", stack)
            wait_for(lambda: settings.read("typeof chrome.settingsPrivate?.getPref === 'function'"),
                     "old profile preferences could not be opened")
            yield extension, settings
    finally:
        reply = daemon_rpc(device, "stopProfile", profileId=profile_id)
        require(reply["ok"] and reply["process"]["status"] == "stopped", "could not stop rehearsal Chromium")


def bookmark_bar(settings):
    return settings.read(f"chrome.settingsPrivate.getPref({json.dumps(PREF)}).then(pref => pref.value)")


def database_state(device):
    origin = (device / "sync.sqlite3").as_uri()
    with closing(sqlite3.connect(origin + "?mode=ro", uri=True, timeout=4)) as connection:
        connection.execute("BEGIN")
        require(connection.execute("PRAGMA quick_check").fetchall() == [("ok",)], "SQLite integrity check failed")
        rows = connection.execute(
            "SELECT seq, account, scope, payload, queued_at_ms, server_rejected, batch_id FROM outbox ORDER BY seq"
        ).fetchall()
        watermark = connection.execute(
            "SELECT account, scope, applied_version FROM sync_state ORDER BY account, scope"
        ).fetchall()
        batches = connection.execute(
            "SELECT account, scope, batch_id, base_version, kind, request, acknowledged_version "
            "FROM bookmark_batches ORDER BY account, scope"
        ).fetchall()
        return watermark, rows, batches


def ready(device, version):
    watermark, rows, batches = database_state(device)
    return any(scope == SHARED and applied == version for _, scope, applied in watermark) and not rows and not batches


def retained_state(device, previous):
    watermark, rows, batches = current = database_state(device)
    old_watermark, old_rows, old_batches = previous
    require(watermark == old_watermark, "launch changed the durable bookmark watermark")
    require([row[:-1] for row in rows] == [row[:-1] for row in old_rows],
            "launch changed the durable queued bookmark operation")
    if old_batches:
        require(rows == old_rows and batches == old_batches, "launch changed a frozen request")
    elif batches:
        # The SDK can finish its normal debounce and freeze the existing edit
        # while the Go API is down. Validate this transition once, then compare
        # the resulting request bytes exactly across the next restart.
        require(len(rows) == len(batches) == 1, "unexpected pending requests after the launch")
        account, scope, batch_id, base, kind, request, ack = batches[0]
        wire = json.loads(request)
        local_node = json.loads(rows[0][3])["node"]
        require(len(wire["ops"]) == 1 and wire["ops"][0]["op"] == "create",
                "frozen request did not contain one bookmark creation")
        wire_node = wire["ops"][0]["node"]
        require((account, scope, batch_id) == (rows[0][1], rows[0][2], rows[0][-1])
                and (account, scope, base) in watermark and kind == "push" and ack is None
                and (wire["scope_id"], wire["batch_id"], wire["base_version"]) == (scope, batch_id, base)
                and all(wire_node[key] == local_node[key]
                        for key in ("node_uuid", "parent_uuid", "node_type", "title", "url")),
                "frozen request does not preserve the original queued operation")
    return current


def verify_window(extension, settings):
    require(bookmark_bar(settings) is False, "previous native profile preference was reset")
    matches = search(extension, TITLE)
    require(len(matches) == 1, "locally queued bookmark missing from native tree")
    return matches[0]["url"]


def roundtrip(args, directory):
    revision = args.candidate_revision or pinned_revision()
    check_queue(args.source, revision, directory)
    slots = directory / "slots"
    base = slots / "base" / APP
    corroboration = directory / "candidate-fixture" / APP
    staged = slots / "staged" / APP
    base.parent.mkdir(parents=True)
    staged.parent.mkdir()
    shutil.copytree(args.base_app, base, symlinks=True)
    if args.candidate_app:
        candidate = args.candidate_app
    else:
        corroboration.parent.mkdir()
        fixture_candidate(base, corroboration)
        candidate = corroboration
    base_entries = inventory(base)
    candidate_entries = inventory(candidate)
    delta = manifest(base_entries, candidate_entries)
    package = directory / "candidate.zip"
    build_delta(package, candidate, delta)
    stage_delta(package, base, candidate_entries, delta, staged)
    print(f"File delta staged and verified: {len(delta['changes'])} changed entries, "
          f"{package.stat().st_size:,} packaged bytes.", flush=True)

    canary = str(uuid4())
    stable_profile = str(uuid4())
    launcher, extension_url = driver(directory, canary, slots)
    select(slots / "stable", base)
    select(slots / "canary", base)
    daemon = directory / "vanta-daemon"
    shutil.copy2(args.daemon, daemon)
    with ExitStack() as stack:
        backend = Backend(directory, stack)
        device = new_device(stack, directory, daemon, launcher, backend)
        initial = backend.snapshot()["sync_version"]
        with window(device, stable_profile, extension_url, "stable baseline") as (_, settings):
            require(bookmark_bar(settings) is True, "expected the stable profile's default preference")
        with window(device, canary, extension_url, "base") as (extension, settings):
            tree = root_nodes(extension, 0)
            wait_for(lambda: ready(device, initial), "base release did not apply the Go bookmark snapshot")
            require(bookmark_bar(settings) is True, "expected default bookmark bar in the fresh profile")
            changed = settings.read(
                f"new Promise(resolve => chrome.settingsPrivate.setPref({json.dumps(PREF)}, false, '', resolve))"
            )
            require(changed is True and bookmark_bar(settings) is False, "could not persist the old profile preference")
            backend.stop()
            create(extension, tree["bar"]["id"], TITLE)
            wait_for(lambda: len(database_state(device)[1]) == 1, "native edit was not durably queued while offline")
            bookmark_url = verify_window(extension, settings)
        retained = database_state(device)
        require(retained[1][0][2] == SHARED and TITLE in retained[1][0][3], "the database did not contain the fixture edit")
        print("Base native preference and offline SQLite operation recorded.", flush=True)

        select(slots / "canary", staged)
        try:
            with window(device, canary, extension_url, "canary") as (extension, settings):
                require((slots / "canary.launch").read_text().strip() == str(staged.parent),
                        "the canary did not launch the staged executable")
                require(verify_window(extension, settings) == bookmark_url, "canary changed the pending bookmark")
            retained = retained_state(device, retained)
            with window(device, stable_profile, extension_url, "stable cohort") as (_, settings):
                require((slots / "stable.launch").read_text().strip() == str(base.parent)
                        and bookmark_bar(settings) is True, "the stable cohort did not stay on the base release")
        finally:
            select(slots / "canary", base)

        with window(device, canary, extension_url, "rollback") as (extension, settings):
            require((slots / "canary.launch").read_text().strip() == str(base.parent),
                    "the canary did not roll back to the original executable")
            require(verify_window(extension, settings) == bookmark_url, "rollback changed the pending bookmark")
            retained_state(device, retained)
            require(inventory(base) == base_entries, "rollback base was modified")
            backend.start()
            wait_for(lambda: ready(device, initial + 1), "the original durable outbox did not replay after rollback",
                     timeout=30)
            snapshot = backend.snapshot()
            require(snapshot["sync_version"] == initial + 1
                    and sum(n["title"] == TITLE and n["url"] == bookmark_url for n in snapshot["nodes"]) == 1,
                    "the retained edit did not commit exactly once")
        print("Canary and rollback kept the native profile preference, SQLite outbox and watermark; "
              "the queued edit reached Go exactly once after reconnect.", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--roundtrip", action="store_true", required=True)
    parser.add_argument("--source", type=Path, default=SOURCE, help="existing Chromium Git checkout")
    parser.add_argument("--base-app", type=Path, default=PREBUILT.parents[2])
    parser.add_argument("--candidate-app", type=Path, help="existing candidate Chromium.app instead of the local fixture")
    parser.add_argument("--candidate-revision", help="exact candidate commit already in the source object database")
    parser.add_argument("--daemon", type=Path, default=DAEMON)
    args = parser.parse_args()
    try:
        require(sys.platform == "darwin", "the native rehearsal requires macOS")
        require(bool(args.candidate_app) == bool(args.candidate_revision),
                "provide the candidate app and its exact Chromium revision together")
        for argument in ("source", "base_app", "daemon", "candidate_app"):
            path = getattr(args, argument)
            if path is not None:
                setattr(args, argument, path.expanduser().resolve(strict=True))
        require((args.base_app / EXECUTABLE).is_file(), "base Chromium executable missing")
        if args.candidate_app:
            require((args.candidate_app / EXECUTABLE).is_file(), "candidate Chromium executable missing")
        for command in ("docker", "git", "go", "node", "openssl"):
            require(shutil.which(command), f"{command} is required")
        with tempfile.TemporaryDirectory(prefix="vt407-", dir="/tmp") as temporary:
            directory = Path(temporary).resolve()
            git_variables = subprocess.check_output(["git", "rev-parse", "--local-env-vars"], text=True).splitlines()
            for name in git_variables:
                os.environ.pop(name, None)
            for name in list(os.environ):
                if name.startswith("VANTA_"):
                    del os.environ[name]
            os.environ["GOFLAGS"] = "-mod=readonly"
            os.environ.setdefault("GOCACHE", str(directory / "go-cache"))
            roundtrip(args, directory)
    except subprocess.CalledProcessError as error:
        details = os.fsdecode(error.stderr or b"").strip()
        print(f"FAIL: patch replay or tool execution failed{': ' + details if details else ''}", file=sys.stderr)
        return 1
    except (KeyError, OSError, RuntimeError, sqlite3.Error, ValueError, zipfile.BadZipFile) as error:
        print(f"FAIL: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
