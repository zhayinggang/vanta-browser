#!/usr/bin/env python3
"""Exercise concurrent native Chromium windows and verify daemon group cleanup."""

import argparse
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack
from dataclasses import dataclass, replace
import json
import math
import os
from pathlib import Path
import shlex
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time
from uuid import uuid4

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "chromium-patches/tests"))
from bookmark_bridge import Backend, DAEMON, PREBUILT, wait_for
from extensions_desktop import Browser, Cdp, fixture, fixture_key, probe, site
from profile_matrix import PROFILES, daemon_rpc, require, runtime, wait_daemon


@dataclass(frozen=True)
class Process:
    pid: int
    parent: int
    group: int
    kib: int
    command: str


def process_table():
    output = subprocess.check_output(
        ["ps", "-axww", "-o", "pid=,ppid=,pgid=,rss=,command="], text=True, timeout=8,
    )
    table = {}
    for line in output.splitlines():
        pid, parent, group, kib, command = line.split(maxsplit=4)
        item = Process(int(pid), int(parent), int(group), int(kib), command)
        table[item.pid] = item
    return table


def owned_processes(table, groups, daemon_pid, directory):
    # Chromium's Crashpad helper can create its own group. Match its temporary
    # database/profile path as well as all descendants of the tracked groups.
    private_path = str(directory) + "/"
    owned = {pid for pid, item in table.items() if item.group in groups
             or pid == daemon_pid or private_path in item.command}
    while True:
        children = {pid for pid, item in table.items() if item.parent in owned}
        if children <= owned:
            return {pid: table[pid] for pid in owned}
        owned.update(children)


def descriptors(pids, required):
    result = subprocess.run(
        ["lsof", "-nP", "-a", "-p", ",".join(map(str, sorted(pids))), "-Fpf"],
        capture_output=True, text=True, timeout=12,
    )
    # lsof returns 1 when just one selected PID exits after the ps snapshot.
    # Accept that race only when every long-lived root was measured.
    counts = {}
    pid = None
    for line in result.stdout.splitlines():
        if line.startswith("p") and line[1:].isdigit():
            pid = int(line[1:])
            counts[pid] = 0
        elif pid is not None and line.startswith("f") and line[1:].isdigit():
            counts[pid] += 1
    missing = pids - counts.keys()
    live = process_table() if missing else {}
    require(result.returncode in (0, 1) and all(counts.get(pid, 0) > 0 for pid in required)
            and not any(pid in live and live[pid].kib > 0 for pid in missing),
            f"could not sample live file descriptors ({len(counts)}/{len(pids)} PIDs)")
    return sum(counts.values()), len(counts)


def group_snapshot(table, pids, daemon_pid):
    groups = set()
    for pid in pids:
        require(pid in table, "a native Chromium process exited prematurely")
        group = table[pid].group
        leader = table.get(group)
        require(group > 1 and leader is not None and leader.parent == daemon_pid
                and "--guard-browser-group" in leader.command,
                "a Chromium window lacks the real daemon group guard")
        groups.add(group)
    require(len(groups) == len(pids), "native windows shared a daemon process group")
    return groups


def launcher(directory, browser, extension):
    script = directory / "browser"
    command = [str(browser), "--remote-debugging-port=0", f"--load-extension={extension}",
               "--lang=en-US", "--disable-background-networking", "--disable-component-update"]
    script.write_text("#!/bin/sh\nexec " + shlex.join(command) + ' "$@"\n')
    script.chmod(0o700)
    return script


def profile_reply(root, method, profile_id):
    reply = daemon_rpc(root, method, profileId=profile_id)
    error = reply.get("error")
    require(reply["ok"], f"daemon {method} rejected a fixture profile ({error})")
    return reply["process"]


def start_profile(root, profile_id, index, attempts, interrupted):
    for attempt in range(1, attempts + 1):
        before = time.monotonic()
        reply = daemon_rpc(root, "startProfile", profileId=profile_id)
        if reply["ok"]:
            return reply["process"], attempt - 1
        error = reply.get("error")
        elapsed = time.monotonic() - before
        note = f"window {index + 1} start returned {error} after {elapsed:.3f}s (attempt {attempt})"
        if error != "unavailable" or attempt == attempts:
            raise RuntimeError(note)
        status = profile_reply(root, "profileStatus", profile_id)
        require(status["status"] == "stopped", "daemon retained a partial browser launch")
        (root / "local-profiles" / profile_id / "DevToolsActivePort").unlink(missing_ok=True)
        print(f"Retrying {note}.", flush=True)
        if interrupted.wait(attempt):
            raise RuntimeError("soak interrupted during startup")
    raise AssertionError("startup attempt limit was not positive")


class Window:
    def __init__(self, root, index, profile_id, process):
        self.root = root
        self.profile = root / "local-profiles" / profile_id
        self.marker = f"soak-window-{index + 1:02d}"
        self.profile_id = profile_id
        self.process = process
        self.config = replace(PROFILES[index % len(PROFILES)], webrtc_policy="default")
        self.resources = ExitStack()

    def attach(self, origin, extension_id):
        browser = Browser(self.profile, self.process)
        account = wait_for(lambda: next((item for item in browser.targets()
                                        if item["url"] == "chrome://account/"), None),
                           "the custom account page did not open", timeout=20)
        with Cdp(browser.json("/json/version")["webSocketDebuggerUrl"]) as control:
            window = control.call("Browser.getWindowForTarget", targetId=account["id"])
            require(isinstance(window.get("windowId"), int), "no native Chromium window was visible")
        self.page = self.resources.enter_context(Cdp(account["webSocketDebuggerUrl"]))
        self.page.call("Page.navigate", url=f"{origin}/allowed")
        self.extension = browser.open(f"chrome-extension://{extension_id}/probe.html", self.resources)
        wait_for(lambda: self.page.read("document.body?.innerText === 'MV3 loopback control'"),
                 "the browser did not load the loopback page")
        wait_for(lambda: self.extension.read(f"globalThis.chrome?.runtime?.id === '{extension_id}'"),
                 "MV3 failed to load in a temporary profile")
        blocked = self.page.call("Page.navigate", url=f"{origin}/blocked")
        require(blocked.get("errorText") == "net::ERR_BLOCKED_BY_CLIENT",
                "the real MV3 DNR rule did not prevent navigation")
        self.page.call("Page.navigate", url=f"{origin}/allowed")
        wait_for(lambda: self.page.read("document.body?.innerText === 'MV3 loopback control'"),
                 "loopback page did not recover after the blocked navigation")
        marker = json.dumps(self.marker)
        require(self.page.read(f"""(() => {{
          if (localStorage.getItem('vanta-soak') || document.cookie.includes('vanta-soak=')) return false;
          localStorage.setItem('vanta-soak', {marker});
          document.cookie = 'vanta-soak=' + {marker} + '; Path=/; Max-Age=90000; SameSite=Strict';
          return true;
        }})()"""), "browser cookie or local storage crossed a profile boundary")
        require(probe(self.extension, origin, None)["marker"] is None,
                "MV3 storage crossed a profile boundary")
        probe(self.extension, origin, self.marker)
        self.bookmark = self.extension.read(f"""(async () => {{
          const [root] = await chrome.bookmarks.getTree();
          const [bar, other] = root.children;
          if (!bar || !other || bar.id === other.id) return null;
          const item = await chrome.bookmarks.create({{
            parentId: bar.id, title: {marker}, url: {json.dumps(origin + '/allowed')},
          }});
          return [item.id, bar.id, other.id];
        }})()""")
        require(self.bookmark, "native permanent roots or bookmark creation failed")

    def patrol(self, origin, cycle):
        status = profile_reply(self.root, "profileStatus", self.profile_id)
        require(status == self.process, "native Chromium identity changed during the soak")
        require(not any((self.profile / "Crashpad").rglob("*.dmp")),
                "Chromium produced a crash dump during the soak")
        marker = json.dumps(self.marker)
        observed = self.page.read(f"""(async () => ({{
          ok: await (await fetch('/heartbeat', {{cache: 'no-store'}})).text() === 'MV3 loopback control',
          languages: navigator.languages,
          timezone: Intl.DateTimeFormat().resolvedOptions().timeZone,
          local: localStorage.getItem('vanta-soak') === {marker},
          cookie: document.cookie.split('; ').includes('vanta-soak=' + {marker}),
        }}))()""")
        require(observed == {"ok": True, "languages": list(self.config.languages),
                             "timezone": self.config.timezone, "local": True, "cookie": True},
                "loopback liveness, configured fingerprint or per-profile storage regressed")
        worker = probe(self.extension, origin, None)
        require(worker == {"worker": True, "parsed": "offscreen-ok", "version": "1.0.0",
                           "marker": self.marker, "cookie": self.marker, "originData": self.marker},
                "MV3 worker, offscreen document or per-profile storage regressed")
        title = f"{self.marker}-{cycle}"
        node, bar, other = self.bookmark
        parent = other if cycle % 2 else bar
        operation = json.dumps({"id": node, "parentId": parent, "title": title})
        require(self.extension.read(f"""(async () => {{
          const {{id, parentId, title}} = {operation};
          await chrome.bookmarks.update(id, {{title}});
          await chrome.bookmarks.move(id, {{parentId}});
          const [item] = await chrome.bookmarks.get(id);
          return item.title === title && item.parentId === parentId;
        }})()"""), "native bookmark edit or cross-root move failed")
        return title


def cloud_receipt(backend, titles, cycle):
    def received():
        nodes = backend.snapshot()["nodes"]
        kind = "other" if cycle % 2 else "bookmark_bar"
        parent = next(item["node_uuid"] for item in nodes if item["root_kind"] == kind)
        return {item["title"] for item in nodes if item["parent_uuid"] == parent} >= titles

    wait_for(received, "native bookmark mutations did not all reach the real Go API", timeout=30, interval=0.2)


def extend_fixture_tls(backend, duration):
    # The shared Go fixture normally issues a one-day leaf before Chromium
    # starts. Give a full 24-hour patrol room for setup and shutdown as well.
    if duration <= 23 * 3600:
        return
    root = backend.directory
    days = math.ceil(duration / 86400) + 1
    ca = root / "soak-ca.pem"
    leaf = root / "soak-leaf.pem"
    for arguments in (
        ["req", "-new", "-x509", "-key", root / "ca.key", "-subj", "/CN=Vanta loopback soak CA",
         "-days", str(days + 1), "-out", ca],
        ["x509", "-req", "-in", root / "server.csr", "-CA", ca, "-CAkey", root / "ca.key",
         "-CAcreateserial", "-days", str(days), "-extfile", root / "tls.ext", "-out", leaf],
    ):
        subprocess.run(["openssl", *arguments], check=True, timeout=20,
                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    backend.stop()
    ca.replace(backend.ca)
    leaf.replace(root / "leaf.pem")
    backend.start()
    print(f"Loopback TLS fixture renewed for {days} days.", flush=True)


def separately_rotating_reader(backend):
    # The diagnostic reader is separate from the SDK's session and may live
    # beyond one access-token lifetime in a 24-hour run.
    pair = backend.request("/api/v1/auth/login", {
        "method": "password", "account": backend.account, "password": backend.password,
        "device": {"device_id": str(uuid4()), "platform": "macos"},
    }, auth=False)
    backend.token = pair["access_token"]
    refresh_at = time.monotonic() + pair["expires_in"] - 60

    def refresh():
        nonlocal pair, refresh_at
        if time.monotonic() >= refresh_at:
            pair = backend.request("/api/v1/auth/refresh", {"refresh_token": pair["refresh_token"]}, auth=False)
            backend.token = pair["access_token"]
            refresh_at = time.monotonic() + pair["expires_in"] - 60

    return refresh


def clean_daemon(daemon, directory, root, profile_ids, groups):
    # Keep failure visible if normal daemon shutdown leaks a tracked process.
    # Cleanup of this test's private processes still runs on that failure.
    if daemon.stdin and not daemon.stdin.closed:
        daemon.stdin.close()
    try:
        code = daemon.wait(timeout=15)
        require(code == 0, "daemon exited unsuccessfully when its parent channel closed")

        def reclaimed():
            return not owned_processes(process_table(), groups, daemon.pid, directory)

        wait_for(reclaimed, "daemon shutdown left a browser group or a detached helper", timeout=9)
    finally:
        remaining = owned_processes(process_table(), groups, daemon.pid, directory)
        confirmed = process_table() if remaining else {}
        for pid, old in remaining.items():
            current = confirmed.get(pid)
            if current and current.command == old.command and current.group == old.group:
                try:
                    os.kill(pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
        daemon.wait(timeout=5)
        failed = False
        for profile_id in profile_ids:
            if not root.is_dir():
                break
            result = subprocess.run(
                [daemon.args[0], "clear-runtime", profile_id], timeout=7,
                env=dict(os.environ, VANTA_IPC_DIR=str(root)),
                stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
            )
            failed |= result.returncode != 0
        require(not failed, "could not remove a temporary Keychain runtime entry")


def soak(args, interrupted):
    with ExitStack() as stack:
        temporary = Path(stack.enter_context(tempfile.TemporaryDirectory(prefix="vt405-", dir="/tmp"))).resolve()
        directory = temporary / "desktop"
        directory.mkdir(mode=0o700)
        root = directory / "ipc"
        os.environ["GOFLAGS"] = "-mod=readonly"
        os.environ["GOCACHE"] = str(args.go_cache or temporary / "go-cache")
        backend = Backend(temporary, stack)
        extend_fixture_tls(backend, args.duration)
        refresh_reader = separately_rotating_reader(backend)
        server, origin = site(stack)
        _, public_key, extension_id = fixture_key(directory, "soak")
        extension = fixture(directory / "mv3", "Vanta soak fixture", "1.0.0", public_key, origin, ["bookmarks"])
        copied = directory / "vanta-daemon"
        shutil.copy2(args.daemon, copied)
        environment = {key: value for key, value in os.environ.items() if not key.startswith("VANTA_")}
        environment.update(VANTA_IPC_DIR=str(root), VANTA_BROWSER_MODE="custom",
                           VANTA_BROWSER_BIN=str(launcher(directory, args.browser, extension)),
                           VANTA_API_ORIGIN=backend.origin, VANTA_API_CA_CERT=str(backend.ca))
        daemon = subprocess.Popen([str(copied), "--parent-stdio"], env=environment, stdin=subprocess.PIPE,
                                  stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, start_new_session=True)
        ids = [str(uuid4()) for _ in range(args.windows)]
        groups = set()
        stack.callback(clean_daemon, daemon, directory, root, ids, groups)
        wait_daemon(root, daemon)
        account = daemon_rpc(root, "login", input={"method": "password", "account": backend.account,
                                                  "password": backend.password})
        require(account["ok"] and account["state"]["account"], "real Go authentication failed")

        def release_account():
            if daemon.poll() is None:
                require(daemon_rpc(root, "logout", clearLocalData=True)["ok"], "fixture session cleanup failed")

        stack.callback(release_account)

        with ThreadPoolExecutor(max_workers=args.windows) as pool:
            for index, profile_id in enumerate(ids):
                config = replace(PROFILES[index % len(PROFILES)], webrtc_policy="default")
                require(daemon_rpc(root, "setProfileRuntime", profileId=profile_id,
                                   input=runtime(config, None))["ok"], "daemon failed to save a profile runtime")
            start = time.monotonic()
            in_flight = min(args.launch_parallelism, args.windows)
            with ThreadPoolExecutor(max_workers=in_flight) as starters:
                started_windows = list(starters.map(
                    lambda index: start_profile(root, ids[index], index, args.launch_attempts, interrupted),
                    range(args.windows),
                ))
            launches = [process for process, _ in started_windows]
            retries = sum(retry for _, retry in started_windows)
            require(all(item["status"] == "running" and item["readyMs"] is not None for item in launches),
                    "a real custom Chromium window failed its boot handshake")
            launch_time = time.monotonic() - start
            pids = {item["pid"] for item in launches}
            require(len(pids) == args.windows, "multiple profiles reused the same browser process")
            groups.update(group_snapshot(process_table(), pids, daemon.pid))
            if interrupted.is_set():
                return
            windows = [Window(root, index, profile_id, process)
                       for index, (profile_id, process) in enumerate(zip(ids, launches))]
            for window in windows:
                stack.callback(window.resources.close)
            list(pool.map(lambda window: window.attach(origin, extension_id), windows))
            require("/blocked" not in server.requests, "blocked MV3 traffic reached loopback")
            duplicates = list(pool.map(lambda profile_id: profile_reply(root, "startProfile", profile_id), ids))
            require(duplicates == launches, "duplicate start created a second native process")
            print(f"Launched {args.windows} native windows and groups in {launch_time:.3f}s "
                  f"(up to {in_flight} simultaneous handshakes, {retries} retries); "
                  f"daemon ready {min(item['readyMs'] for item in launches)}–"
                  f"{max(item['readyMs'] for item in launches)}ms.", flush=True)

            started = time.monotonic()
            deadline = started + args.duration
            peak = [0, 0, 0]
            baseline = None
            for cycle in range(1, sys.maxsize):
                if interrupted.is_set():
                    break
                titles = set(pool.map(lambda window: window.patrol(origin, cycle), windows))
                refresh_reader()
                cloud_receipt(backend, titles, cycle)
                login = daemon_rpc(root, "state")
                require(login["ok"] and login["state"]["account"] == account["state"]["account"],
                        "daemon session changed during the soak")
                processes = owned_processes(process_table(), groups, daemon.pid, directory)
                require(pids <= processes.keys() and groups <= processes.keys(),
                        "soak lost a native browser or process group guard")
                fds, observed = descriptors(processes.keys(), pids | groups | {daemon.pid})
                sample = (len(processes), sum(item.kib for item in processes.values()), fds)
                if baseline is None:
                    baseline = sample
                peak = [max(previous, current) for previous, current in zip(peak, sample)]
                print(f"Patrol {cycle} passed in {args.windows}/{args.windows} windows; "
                      f"{time.monotonic() - started:.1f}s, {sample[0]} processes, "
                      f"aggregate RSS {sample[1] / 1024:.1f} MiB, FDs {sample[2]} "
                      f"across {observed}/{sample[0]} sampled PIDs.", flush=True)
                remaining = deadline - time.monotonic()
                if remaining <= 0 or interrupted.wait(min(remaining, args.interval)):
                    break

            if baseline:
                print(f"Peak {peak[0]} processes, aggregate RSS {peak[1] / 1024:.1f} MiB, FDs {peak[2]}; "
                      f"first→last RSS {(sample[1] - baseline[1]) / 1024:+.1f} MiB, "
                      f"FDs {sample[2] - baseline[2]:+d}.", flush=True)
        # Exercise the explicit stop entry point on one process group. Closing
        # the daemon parent channel then reclaims all other current groups.
        first = windows[0]
        pid = first.process["pid"]
        table = process_table()
        group = table[pid].group
        first.resources.close()
        require(profile_reply(root, "stopProfile", first.profile_id)["status"] == "stopped",
                "explicit daemon stop did not report stopped")
        wait_for(lambda: not any(item.group == group for item in process_table().values()),
                 "explicit daemon stop left a process group", timeout=8)
    print(f"Reclaimed all {args.windows} native Chromium process groups and detached helpers.", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--windows", type=int, default=10)
    duration = parser.add_mutually_exclusive_group(required=True)
    duration.add_argument("--hours", type=float)
    duration.add_argument("--minutes", type=float)
    parser.add_argument("--interval", type=float, default=15, help="seconds between patrols")
    parser.add_argument("--launch-parallelism", type=int, default=3,
                        help="simultaneous native startup handshakes (default: 3)")
    parser.add_argument("--launch-attempts", type=int, default=3,
                        help="attempts for unavailable native startups (default: 3)")
    parser.add_argument("--browser", type=Path, default=os.environ.get("VANTA_BROWSER_BIN") or PREBUILT)
    parser.add_argument("--daemon", type=Path, default=os.environ.get("VANTA_DAEMON_BIN") or DAEMON)
    parser.add_argument("--go-cache", type=Path, help="optional existing temporary Go cache")
    args = parser.parse_args()
    args.duration = args.hours * 3600 if args.hours is not None else args.minutes * 60
    if not (1 <= args.windows <= 24 and 1 <= args.launch_parallelism <= 24 and 1 <= args.launch_attempts <= 5
            and math.isfinite(args.duration) and args.duration > 0
            and math.isfinite(args.interval) and args.interval > 0):
        parser.error("use 1–24 windows and startup handshakes, 1–5 attempts, and positive finite duration and interval")
    if sys.platform != "darwin":
        parser.error("the native window and file-descriptor probes require macOS")
    for tool in ("docker", "go", "lsof", "node", "openssl", "ps"):
        if not shutil.which(tool):
            parser.error(f"{tool} is required")
    for field in ("browser", "daemon"):
        binary = getattr(args, field).expanduser().resolve()
        if not binary.is_file() or not os.access(binary, os.X_OK):
            parser.error(f"missing built {field} executable")
        setattr(args, field, binary)
    if args.go_cache:
        args.go_cache = args.go_cache.expanduser().resolve()
        if not args.go_cache.is_dir() or not args.go_cache.is_relative_to(Path("/tmp").resolve()):
            parser.error("Go cache must be an existing directory inside /tmp")
    interrupted = threading.Event()
    signal.signal(signal.SIGINT, lambda *_: interrupted.set())
    signal.signal(signal.SIGTERM, lambda *_: interrupted.set())
    print(f"Preparing {args.windows} native windows for {args.duration:g}s of patrol "
          f"at {args.interval:g}s intervals after startup.", flush=True)
    try:
        soak(args, interrupted)
    except (RuntimeError, OSError, ValueError, KeyError, subprocess.SubprocessError) as error:
        print(f"FAIL: {error}", file=sys.stderr, flush=True)
        return 130 if interrupted.is_set() else 1
    return 130 if interrupted.is_set() else 0


if __name__ == "__main__":
    raise SystemExit(main())
