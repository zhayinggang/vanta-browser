#!/usr/bin/env python3
"""Verify real Go, iOS Simulator and native Chromium bookmark convergence."""

import argparse
from contextlib import ExitStack, closing
import hashlib
import json
import os
from pathlib import Path
import shlex
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import time
from uuid import UUID

# Reuse the desktop bridge's disposable Go and browser fixtures without
# creating bytecode or changing any source outside mobile/ios.
sys.dont_write_bytecode = True
REPO = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(REPO / "chromium-patches/tests"))
from bookmark_bridge import (  # noqa: E402
    Backend, DAEMON, PREBUILT, SHARED, fixture_key, launch_profile,
    new_device, require, root_nodes, search, stop_process, wait_for,
)

IOS = REPO / "mobile/ios"
DESKTOP_TITLE = "Desktop online"
IOS_TITLE = "iOS online"
OFFLINE_TITLE = "iOS offline title"
PROJECTION_FIELDS = (
    "node_uuid", "parent_uuid", "root_kind", "rank_key", "node_type",
    "title", "url", "is_deleted", "version",
)


def atomic_json(directory, filename, payload):
    with tempfile.NamedTemporaryFile(mode="w", dir=directory, delete=False) as writer:
        json.dump(payload, writer, ensure_ascii=False)
    os.replace(writer.name, directory / filename)


def marker(directory, filename, process, timeout=45):
    def receive():
        try:
            with (directory / filename).open() as stream:
                return json.load(stream)
        except FileNotFoundError:
            require(process.poll() is None, "XCTest exited before " + filename)
            return None

    return wait_for(receive, "simulator did not publish " + filename, timeout=timeout, interval=0.025)


def desktop_environment(directory, browser):
    _, key, extension_id = fixture_key(directory, "bookmarks-driver")
    extension = directory / "driver"
    extension.mkdir()
    (extension / "manifest.json").write_text(json.dumps({
        "manifest_version": 3, "name": "Vanta cross-device bookmark fixture",
        "version": "1.0.0", "key": key, "permissions": ["bookmarks"],
    }))
    (extension / "probe.html").write_text("<!doctype html><title>Cross-device bookmark fixture</title>")
    launcher = directory / "browser"
    command = (str(browser), f"--load-extension={extension}", "--remote-debugging-port=0", "--lang=en-US")
    launcher.write_text("#!/bin/sh\nexec " + shlex.join(command) + ' "$@"\n')
    launcher.chmod(0o700)
    return launcher, f"chrome-extension://{extension_id}/probe.html"


def xcode_test(args, directory, config, log):
    environment = dict(os.environ, TEST_RUNNER_VANTA_BOOKMARK_DESKTOP_CONFIG=str(config))
    command = [
        "xcodebuild", "test", "-scheme", "Vanta", "-destination", args.destination,
        "-parallel-testing-enabled", "NO", "-derivedDataPath",
        str(args.derived_data or directory / "DerivedData"),
        "-resultBundlePath", str(directory / "Vanta.xcresult"),
    ]
    if args.only_live:
        command.append("-only-testing:VantaTests/BookmarkTests/testLiveDesktopChromiumConvergence")
    return subprocess.Popen(command, cwd=IOS, env=environment, stdout=log, stderr=subprocess.STDOUT)


def permanent_roots(snapshot):
    roots = {node["root_kind"]: node["node_uuid"] for node in snapshot["nodes"] if node["root_kind"]}
    require(set(roots) == {"bookmark_bar", "other"}, "Go returned incorrect permanent roots")
    return roots


def authoritative_node(backend, title, parent):
    snapshot = backend.snapshot()
    matches = [
        node for node in snapshot["nodes"]
        if node["title"] == title and node["parent_uuid"] == parent
    ]
    require(len(matches) <= 1, "a logical edit was duplicated")
    return (matches[0], int(snapshot["sync_version"])) if matches else None


def native_node(tab, title, parent):
    matches = [node for node in search(tab, title) if node.get("parentId") == parent]
    require(len(matches) <= 1, "the native model contains duplicate logical edits")
    return matches[0] if matches else None


def desktop_projection(device, user_id):
    database = (device / "sync.sqlite3").as_uri() + "?mode=ro"
    with closing(sqlite3.connect(database, uri=True, timeout=2)) as connection:
        identity = (str(UUID(user_id)), SHARED)
        cursor = connection.execute(
            "SELECT applied_version FROM sync_state WHERE account=? AND scope=?", identity,
        ).fetchone()
        pending, = connection.execute(
            "SELECT count(*) FROM outbox WHERE account=? AND scope=?", identity,
        ).fetchone()
        return (cursor[0] if cursor else 0), pending


def cloud_digest(snapshot):
    # The desktop fixture hashes the ordered native tree with the same row
    # representation. Permanent roots are compared independently by kind.
    roots = permanent_roots(snapshot)
    children = {}
    for node in snapshot["nodes"]:
        children.setdefault(node["parent_uuid"], []).append(node)
    for siblings in children.values():
        siblings.sort(key=lambda node: (node["rank_key"], node["node_uuid"]))
    rows = []
    for root_index, kind in enumerate(("bookmark_bar", "other")):
        pending = [(root_index, node) for node in reversed(children.get(roots[kind], []))]
        while pending:
            parent, node = pending.pop()
            index = len(rows) + 2
            rows.append([parent, node["title"], node["url"]])
            pending.extend((index, child) for child in reversed(children.get(node["node_uuid"], [])))
    data = json.dumps(rows, ensure_ascii=False, separators=(",", ":")).encode()
    return list(hashlib.sha256(data).digest())


def equivalent_nodes(first, second):
    def canonical(nodes):
        return sorted(tuple(node.get(field) for field in PROJECTION_FIELDS) for node in nodes)

    return canonical(first) == canonical(second)


def exchange(args, directory, backend, device, tab, process, native, initial):
    roots = permanent_roots(initial)
    initial_version = initial["sync_version"]
    bar, other = native["bar"]["id"], native["other"]["id"]
    ready = marker(directory, "ios_ready.json", process, timeout=240)
    require((ready["version"], ready["bar"], ready["other"]) ==
            (initial_version, roots["bookmark_bar"], roots["other"]),
            "iOS received a different initial version or permanent roots")
    require(desktop_projection(device, ready["userID"]) == (initial_version, 0),
            "the desktop SQLite watermark does not match the initial Go snapshot")
    print(f"Initial two-root projection verified at version {initial_version} ({args.nodes:,} ordinary nodes).", flush=True)

    begin = time.time()
    native_edit = tab.read("chrome.bookmarks.create(" + json.dumps({
        "parentId": bar, "title": DESKTOP_TITLE,
        "url": "https://bookmark-fixture.example.invalid/desktop",
    }) + ")")
    desktop_node, version = wait_for(
        lambda: authoritative_node(backend, DESKTOP_TITLE, roots["bookmark_bar"]),
        "online desktop write did not reach Go",
    )
    require(version == initial_version + 1, "online desktop edit advanced an unexpected version")
    atomic_json(directory, "desktop_online.json", {"nodeID": desktop_node["node_uuid"], "version": version})
    seen = marker(directory, "ios_seen_desktop.json", process)
    require(seen["nodeID"] == desktop_node["node_uuid"] and seen["version"] == version,
            "iOS did not apply the actual online desktop edit")
    desktop_to_ios = seen["seenAt"] - begin

    wait_for(lambda: native_node(tab, IOS_TITLE, other),
             "online iOS write did not reach the other native root", timeout=35, interval=0.025)
    seen_at = time.time()
    online = marker(directory, "ios_online.json", process)
    ios_node, version = wait_for(
        lambda: authoritative_node(backend, IOS_TITLE, roots["other"]),
        "online iOS write did not reach Go",
    )
    require((online["nodeID"], online["version"], version) ==
            (ios_node["node_uuid"], initial_version + 2, initial_version + 2),
            "online iOS edit did not advance the same Go version")
    ios_to_desktop = seen_at - online["startedAt"]
    print(
        f"Online Desktop→iOS {desktop_to_ios:.3f}s and iOS→Desktop {ios_to_desktop:.3f}s "
        f"through Go and the two native roots (version {version}).", flush=True,
    )
    require(0 <= desktop_to_ios <= 2 and 0 <= ios_to_desktop <= 2,
            "online convergence fell outside the 2s measurement window")
    wait_for(lambda: desktop_projection(device, ready["userID"]) == (version, 0),
             "desktop did not persist the pre-offline watermark")

    backend.stop()
    node_id = desktop_node["node_uuid"]
    atomic_json(directory, "offline.json", {"nodeID": node_id, "version": version})
    tab.read("chrome.bookmarks.move(" + json.dumps(native_edit["id"]) +
             "," + json.dumps({"parentId": other, "index": 0}) + ")")
    wait_for(lambda: desktop_projection(device, ready["userID"]) == (version, 1),
             "desktop offline move did not persist in its outbox")
    offline = marker(directory, "ios_offline.json", process)
    require((offline["nodeID"], offline["version"], offline["pending"]) == (node_id, version, 1),
            "iOS offline edit was not retained against the same base")
    print(f"Both devices retained one offline operation on the same node at version {version}.", flush=True)

    backend.start()
    moved, desktop_version = wait_for(
        lambda: authoritative_node(backend, DESKTOP_TITLE, roots["other"]),
        "desktop did not upload the offline move", timeout=35,
    )
    require(moved["node_uuid"] == node_id and desktop_version == version + 1,
            "desktop offline move committed an unexpected node or version")
    atomic_json(directory, "reconnected.json", {"nodeID": node_id, "version": desktop_version})
    final = marker(directory, "ios_final.json", process)
    merged, merged_version = wait_for(
        lambda: authoritative_node(backend, OFFLINE_TITLE, roots["other"]),
        "offline title and move did not merge in Go",
    )
    require(merged["node_uuid"] == node_id and merged_version == version + 2,
            "the concurrent iOS edit did not replay as the last version")
    wait_for(lambda: native_node(tab, OFFLINE_TITLE, other),
             "the merged offline edit did not reach the native desktop tree", timeout=25)
    wait_for(lambda: desktop_projection(device, ready["userID"]) == (merged_version, 0),
             "the desktop durable watermark did not converge")

    stable = backend.snapshot()
    require(final["version"] == stable["sync_version"] == merged_version
            and equivalent_nodes(final["nodes"], stable["nodes"]),
            "the iOS persisted tree differs from the Go snapshot")
    require(root_nodes(tab, args.nodes + 2)["digest"] == cloud_digest(stable),
            "the ordered native Chromium tree differs from Go")
    time.sleep(1.25)  # The Chromium observer debounce window has elapsed.
    require(backend.snapshot()["sync_version"] == merged_version,
            "remote apply echoed an extra mutation")
    api_log = (backend.directory / "api.log").read_text()
    conflicts = api_log.count('api_request route="/api/v1/bookmarks/sync" method=POST status=409 ')
    print(
        f"Final Go, iOS and native Chromium trees agree on {args.nodes + 2:,} ordinary nodes, "
        f"two roots and durable version {merged_version}; {conflicts} POST 409 responses during replay.",
        flush=True,
    )
    atomic_json(directory, "complete.json", {"version": merged_version})


def print_xcode_report(path, backend):
    lines = path.read_text().splitlines()
    useful = [line for line in lines if any(
        text in line for text in ("Test Case", "Executed ", "** TEST", "error:", " error ")
    )]
    # All credentials belong to the disposable fixture. Never emit them in
    # diagnostics, even if Xcode includes a failing assertion's input.
    for line in (useful or lines[-25:])[-50:]:
        print(line.replace(backend.password, "<fixture-secret>").replace(backend.token, "<fixture-token>"),
              flush=True)


def run(args):
    with ExitStack() as stack:
        directory = Path(stack.enter_context(tempfile.TemporaryDirectory(prefix="vt603-", dir="/tmp"))).resolve()
        # Avoid inherited daemon endpoints or IPC overrides from a separate task.
        for name in list(os.environ):
            if name.startswith("VANTA_"):
                del os.environ[name]
        os.environ["GOFLAGS"] = "-mod=readonly"
        os.environ["GOCACHE"] = str(args.go_cache or directory / "go-cache")
        daemon = directory / "vanta-daemon"
        shutil.copy2(args.daemon, daemon)
        backend = Backend(directory, stack)
        backend.seed(args.nodes)
        initial = backend.snapshot()
        launcher, driver_url = desktop_environment(directory, args.browser)
        device = new_device(stack, directory, daemon, launcher, backend)
        _, tab = launch_profile(device, stack, driver_url)
        native = root_nodes(tab, args.nodes)
        require(native["bar"]["folders"][0]["title"] == "Fixture group 0000"
                and native["other"]["folders"][0]["title"] == "Fixture group 0001",
                "seeded folders were mapped to the wrong native permanent roots")
        require(native["digest"] == cloud_digest(initial), "initial native tree differs from Go")

        phase_directory = directory / "phase"
        phase_directory.mkdir(mode=0o700)
        config = directory / "config.json"
        atomic_json(directory, config.name, {
            "origin": backend.origin, "ca": backend.ca.read_text(), "account": backend.account,
            "password": backend.password, "directory": str(phase_directory),
        })
        logfile = directory / "xcode.log"
        with logfile.open("w") as log:
            process = xcode_test(args, directory, config, log)
        stack.callback(stop_process, process)
        try:
            exchange(args, phase_directory, backend, device, tab, process, native, initial)
            require(process.wait(timeout=120) == 0, "hosted Xcode test suite failed")
        finally:
            print_xcode_report(logfile, backend)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--nodes", type=int, default=5000)
    parser.add_argument("--destination", default="platform=iOS Simulator,name=iPhone 17")
    parser.add_argument("--browser", type=Path, default=os.environ.get("VANTA_BROWSER_BIN") or PREBUILT)
    parser.add_argument("--daemon", type=Path, default=os.environ.get("VANTA_DAEMON_BIN") or DAEMON)
    parser.add_argument("--derived-data", type=Path, help="reuse a temporary Xcode build directory")
    parser.add_argument("--go-cache", type=Path, help="reuse a temporary Go build cache")
    parser.add_argument("--only-live", action="store_true", help="run only the live XCTest for diagnosis")
    args = parser.parse_args()
    try:
        require(sys.platform == "darwin", "the native fixture requires macOS")
        require(6 <= args.nodes <= 20000, "nodes must be between 6 and 20,000")
        for command in ("docker", "go", "node", "openssl", "xcodebuild"):
            require(shutil.which(command), f"{command} is required")
        for field in ("browser", "daemon"):
            binary = getattr(args, field).expanduser().resolve()
            require(binary.is_file() and os.access(binary, os.X_OK), f"missing executable {field}")
            setattr(args, field, binary)
        for field in ("derived_data", "go_cache"):
            cache = getattr(args, field)
            if cache is not None:
                cache = cache.expanduser().resolve()
                require(cache.is_relative_to(Path(tempfile.gettempdir()).resolve()) or
                        cache.is_relative_to(Path("/tmp").resolve()),
                        "build caches must be in a temporary directory")
                setattr(args, field, cache)
        run(args)
    except (RuntimeError, OSError, KeyError, ValueError, sqlite3.Error, subprocess.SubprocessError) as error:
        print(f"FAIL: {error}", file=sys.stderr, flush=True)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
