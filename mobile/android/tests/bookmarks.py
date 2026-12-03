#!/usr/bin/env python3
"""Measure bookmark convergence through local Go, native macOS Chromium and a USB Android phone."""

import argparse
from contextlib import ExitStack
import hashlib
import json
import os
from pathlib import Path
import re
import secrets
import shutil
import subprocess
import sys
import tempfile
import time

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[3]
sys.path[:0] = [str(ROOT / "chromium-patches/tests"), str(ROOT / "mobile/ios/tests")]
from bookmark_bridge import Backend, DAEMON, launch_profile, new_device, require, root_nodes, stop_process, wait_for
from bookmark_desktop import authoritative_node, cloud_digest, desktop_environment, desktop_projection, native_node, permanent_roots

APP = "io.vanta.browser"
ANDROID = ROOT / "mobile/android/app"
RUNNER = f"{APP}.test/androidx.test.runner.AndroidJUnitRunner"
BROWSER = Path.home() / "vanta-chromium-build/chromium/src/out/vanta-macos-arm64" / \
    "Chromium.app/Contents/MacOS/Chromium"
SHARED_SUITE = f"{APP}.BookmarkDesktopAcceptance#crossDeviceBookmarks"
DESKTOP = "Vanta desktop online"
ANDROID_TITLE = "Vanta Android online"
BACKGROUND = "Vanta desktop while Android was backgrounded"
OFFLINE = "Vanta Android offline"


class Phone:
    def __init__(self, serial):
        self.target = ["adb", "-s", serial] if serial else ["adb", "-d"]
        self.folder = "files/bookmark-acceptance/" + secrets.token_hex(12)

    def adb(self, *args, data=None, check=True, timeout=20):
        result = subprocess.run(self.target + list(args), input=data, capture_output=True, timeout=timeout)
        if check:
            require(result.returncode == 0, f"adb {args[0]} failed in the bookmark fixture")
        return result

    def prepare(self, stack, port):
        require(self.adb("get-state").stdout.strip() == b"device", "an authorized USB phone is required")
        require(int(self.adb("shell", "getprop", "ro.build.version.sdk").stdout) >= 29
                and self.adb("shell", "getprop", "ro.kernel.qemu").stdout.strip() != b"1"
                and "arm64-v8a" in self.adb("shell", "getprop", "ro.product.cpu.abilist").stdout.decode(),
                "bookmark acceptance requires a physical Android 10+ ARM64 phone")
        self.adb("shell", "run-as", APP, "mkdir", "-p", self.folder)
        stack.callback(self.adb, "shell", "run-as", APP, "rm", "-rf", self.folder)
        self.adb("reverse", "--no-rebind", f"tcp:{port}", f"tcp:{port}")
        stack.callback(self.adb, "reverse", "--remove", f"tcp:{port}")

    def launch(self):
        self.adb("shell", "am", "start", "-W", "-n", f"{APP}/.MainActivity")

    def write(self, name, value=None):
        target = f"{self.folder}/{name}.json"
        command = f"cat > {target}.tmp && mv {target}.tmp {target}"
        self.adb("shell", "-T", f"run-as {APP} sh -c '{command}'", data=json.dumps(value or {}).encode())

    def marker(self, name, process, timeout=30):
        def read():
            require(process.poll() is None, f"Android instrumentation exited before {name}")
            result = self.adb("shell", "run-as", APP, "cat", f"{self.folder}/{name}.json", check=False)
            if result.returncode == 0 and result.stdout:
                return json.loads(result.stdout) or True
            return None

        return wait_for(read, f"Android did not publish {name}", timeout=timeout, interval=0.025)

    def start(self, stack, log):
        with log.open("wb") as output:
            process = subprocess.Popen(self.target + ["shell", "am", "instrument", "-w", "-r",
                "-e", "class", SHARED_SUITE, "-e", "vantaBookmarkRun", self.folder.rsplit("/", 1)[1], RUNNER],
                stdout=output, stderr=subprocess.STDOUT)
        stack.callback(stop_process, process)
        return process

    def ensure_installed(self):
        artifacts = (
            (APP, ANDROID / "build/outputs/apk/debug/app-debug.apk"),
            (f"{APP}.test", ANDROID / "build/outputs/apk/androidTest/debug/app-debug-androidTest.apk"),
        )
        for package, apk in artifacts:
            require(apk.is_file(), "assembleDebug and assembleDebugAndroidTest must produce the host and test APKs")
            record = self.adb("shell", "pm", "path", package, check=False).stdout.decode().strip()
            exists = re.fullmatch(r"package:(/data/app/[a-zA-Z0-9_=./~-]+/base.apk)", record)
            if exists:
                seen = self.adb("shell", "sha256sum", exists.group(1)).stdout.decode().split()[0]
                if hashlib.sha256(apk.read_bytes()).hexdigest() == seen:
                    continue
            self.adb("install", "--no-incremental", "-r", "-t", str(apk), timeout=90)


def create(tab, root, title):
    slug = title.replace(" ", "-")
    payload = json.dumps({"parentId": root, "title": title,
                          "url": f"https://bookmark-fixture.example.invalid/{slug}"})
    return tab.read(f"chrome.bookmarks.create({payload})")


def websocket_closures(backend):
    return (backend.directory / "api.log").read_text().count('api_request route="/api/v1/ws" method=GET')


def exchange(phone, process, backend, desktop, tab, initial, native):
    roots = permanent_roots(initial)
    bar, other = native["bar"]["id"], native["other"]["id"]
    phone.marker("launch", process)
    phone.launch()
    ready = phone.marker("ready", process, timeout=70)
    require((ready["bar"], ready["other"]) == (roots["bookmark_bar"], roots["other"]),
            "Android and Go disagree about the permanent roots")
    require(desktop_projection(desktop, ready["user"]) == (initial["sync_version"], 0),
            "the initial desktop SQLite cursor does not match Go")
    print("PASS the Android quick bar and manager map the same two permanent roots as Go and Chromium", flush=True)

    start = time.monotonic()
    create(tab, bar, DESKTOP)
    phone.marker("desktop_received", process, timeout=8)
    to_android = time.monotonic() - start
    phone.marker("android_armed", process)
    start = time.monotonic()
    phone.write("write_android")
    wait_for(lambda: native_node(tab, ANDROID_TITLE, other),
             "the Android edit did not converge in the native desktop tree", timeout=8, interval=0.025)
    to_desktop = time.monotonic() - start
    print(f"Online propagation measured Desktop→Android {to_android:.3f}s, Android→Desktop {to_desktop:.3f}s", flush=True)
    require(to_android <= 2 and to_desktop <= 2, "the live 2-second synchronization budget was exceeded")
    require(authoritative_node(backend, DESKTOP, roots["bookmark_bar"])
            and authoritative_node(backend, ANDROID_TITLE, roots["other"]), "Go did not preserve the two edit destinations")
    print("PASS bidirectional online edits within 2 seconds", flush=True)

    phone.marker("android_saved", process)
    before = websocket_closures(backend)
    phone.write("go_background")
    phone.adb("shell", "input", "keyevent", "KEYCODE_HOME")
    phone.marker("background", process)
    wait_for(lambda: websocket_closures(backend) > before,
             "Go did not observe the Android WSS connection close", timeout=12)
    create(tab, bar, BACKGROUND)
    wait_for(lambda: authoritative_node(backend, BACKGROUND, roots["bookmark_bar"]),
             "the desktop background edit did not reach Go")
    phone.write("background_change_committed")
    phone.marker("background_verified", process)
    phone.launch()
    phone.marker("caught_up", process)
    print("PASS Android background closed WSS and foreground automatically pulled the missed edit", flush=True)

    previous = backend.snapshot()["sync_version"]
    backend.stop()
    phone.write("offline")
    require(phone.marker("offline_saved", process)["pending"] == 1, "Android did not queue the offline edit")
    backend.start()
    phone.write("network_restored")
    replayed = phone.marker("replayed", process)
    row, version = wait_for(lambda: authoritative_node(backend, OFFLINE, roots["bookmark_bar"]),
                            "Go did not receive the offline Android edit")
    require(row["title"] == OFFLINE and version == previous + 1, "the offline edit was not applied once")
    wait_for(lambda: native_node(tab, OFFLINE, bar), "the offline edit did not reach native Chromium")
    snapshot = backend.snapshot()
    count = len(snapshot["nodes"]) - 2
    cloud = cloud_digest(snapshot)
    android = list(hashlib.sha256(json.dumps(replayed["rows"], ensure_ascii=False,
                                            separators=(",", ":")).encode()).digest())
    require(root_nodes(tab, count)["digest"] == cloud == android,
            "final Android, native Chromium and Go trees differ")
    print(f"PASS the offline edit replayed once and all three ordered trees agree on {count:,} ordinary nodes", flush=True)
    phone.write("finish")


def run(args):
    with ExitStack() as stack:
        folder = Path(stack.enter_context(tempfile.TemporaryDirectory(prefix="vanta-android-bookmarks-", dir="/tmp")))
        os.environ["GOFLAGS"] = "-mod=readonly"
        os.environ["GOCACHE"] = str(args.go_cache or folder / "go-cache")
        backend = Backend(folder, stack)
        backend.seed(args.nodes)
        initial = backend.snapshot()
        launcher, url = desktop_environment(folder, args.browser)
        daemon = folder / "vanta-daemon"
        shutil.copy2(args.daemon, daemon)
        desktop = new_device(stack, folder, daemon, launcher, backend)
        _, tab = launch_profile(desktop, stack, url)
        native = root_nodes(tab, args.nodes)
        require(native["digest"] == cloud_digest(initial), "the initial desktop Chromium tree differs from Go")
        phone = Phone(args.serial)
        phone.ensure_installed()
        phone.prepare(stack, backend.port_number)
        phone.write("config", {"origin": backend.origin, "ca": backend.ca.read_text(),
                               "account": backend.account, "password": backend.password,
                               "seeded_folders": True, "desktop_title": DESKTOP, "android_title": ANDROID_TITLE,
                               "background_title": BACKGROUND, "offline_title": OFFLINE})
        log = folder / "instrumentation.log"
        process = phone.start(stack, log)
        try:
            exchange(phone, process, backend, desktop, tab, initial, native)
            require(process.wait(timeout=45) == 0 and "OK (1 test)" in log.read_text(),
                    "Android rejected the completed acceptance scenario")
        finally:
            for line in log.read_text().splitlines():
                if "OK (" in line or "FAILURE" in line or line.startswith(("java.", "kotlinx.", "\tat io.vanta.")):
                    print(line.replace(backend.password, "<fixture-secret>").replace(backend.token, "<fixture-token>"), flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--serial", default=os.environ.get("ANDROID_SERIAL"))
    parser.add_argument("--browser", type=Path, default=os.environ.get("VANTA_BROWSER_BIN") or BROWSER)
    parser.add_argument("--daemon", type=Path, default=os.environ.get("VANTA_DAEMON_BIN") or DAEMON)
    parser.add_argument("--go-cache", type=Path, help="reuse a local Go compiler cache")
    parser.add_argument("--nodes", type=int, default=5000)
    args = parser.parse_args()
    try:
        require(sys.platform == "darwin", "native desktop bookmark acceptance requires macOS")
        require(6 <= args.nodes <= 20_000, "test fixture must have 6 to 20,000 nodes")
        for name in ("browser", "daemon"):
            path = getattr(args, name).expanduser().resolve()
            require(path.is_file() and os.access(path, os.X_OK), f"missing executable {name}")
            setattr(args, name, path)
        run(args)
    except (RuntimeError, OSError, ValueError, subprocess.TimeoutExpired) as error:
        parser.exit(1, f"Android bookmark acceptance failed: {error}\n")


if __name__ == "__main__":
    main()
