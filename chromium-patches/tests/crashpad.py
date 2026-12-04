#!/usr/bin/env python3
"""Verify the Daemon's redacted Crashpad exporter against a real Chromium renderer crash."""

import argparse
from contextlib import ExitStack
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import re
import secrets
import shlex
import stat
import struct
import subprocess
import sys
import tempfile
import threading
from uuid import uuid4
import zipfile

sys.dont_write_bytecode = True
from extensions_desktop import BINARY, DAEMON, Browser, stop_daemon, wait_for
from profile_matrix import daemon_rpc, wait_daemon


class DiagnosticError(Exception):
    pass


def require(condition, message):
    if not condition:
        raise DiagnosticError(message)


class LocalSite(BaseHTTPRequestHandler):
    def do_GET(self):
        body = self.server.page if self.path == self.server.route else b""
        self.send_response(200 if body else 404)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_):
        pass


def launch(stack, browser, daemon, directory):
    launcher = directory / "browser"
    command = [str(browser), "--remote-debugging-port=0", "--remote-debugging-address=127.0.0.1",
               "--disable-background-networking", "--disable-metrics", "--disable-component-update",
               "--disable-sync", "--use-mock-keychain", "--proxy-server=http://127.0.0.1:9",
               "--proxy-bypass-list=127.0.0.1;localhost",
               "--host-resolver-rules=EXCLUDE 127.0.0.1, EXCLUDE localhost, MAP * ~NOTFOUND"]
    launcher.write_text("#!/bin/sh\nexec " + shlex.join(command) + ' "$@"\n')
    launcher.chmod(0o700)
    root = directory / "ipc"
    environment = {key: value for key, value in os.environ.items() if not key.startswith("VANTA_")}
    environment.update(VANTA_IPC_DIR=str(root), VANTA_BROWSER_MODE="custom", VANTA_BROWSER_BIN=str(launcher))
    daemon_process = subprocess.Popen([daemon, "--parent-stdio"], env=environment, stdin=subprocess.PIPE,
                                      stdout=subprocess.DEVNULL)
    stack.callback(stop_daemon, daemon_process)
    wait_daemon(root, daemon_process)
    return root


def collect_report(chrome, database, route, canaries):
    with ExitStack() as stack:
        site = stack.enter_context(ThreadingHTTPServer(("127.0.0.1", 0), LocalSite))
        site.route = route
        site.page = ("<!doctype html><title>Crashpad fixture</title>"
                     + "<script>window.fixtureData=" + json.dumps(canaries) + "</script>").encode()
        thread = threading.Thread(target=site.serve_forever, daemon=True)
        thread.start()
        stack.callback(thread.join, 3)
        stack.callback(site.shutdown)
        url = f"http://127.0.0.1:{site.server_port}{route}"
        tab = chrome.open(url, stack)
        require(wait_for(lambda: tab.read("window.fixtureData?.length"), "loopback page did not load") == len(canaries),
                "loopback page did not retain all test values")
        try:
            tab.call("Page.crash")
        except RuntimeError as error:
            if not str(error).startswith("Page.crash:"):
                raise
        dump = wait_for(lambda: next((item for name in ("pending", "completed", "reports")
                                      for item in (database / name).glob("*.dmp")), None),
                        "the runtime did not write a minidump in the Daemon's private Crashpad location", timeout=20)
        try:
            tab.call("Page.crash")
        except RuntimeError as error:
            require("The target has already crashed" in str(error), "DevTools did not confirm the renderer crash")
        else:
            raise DiagnosticError("the targeted renderer remained responsive after the crash report")
        settings = (database / "settings.dat").read_bytes()
        magic, version, flags = struct.unpack_from("<4sII", settings)
        require(magic == b"sdPC" and version == 1 and not flags & 1,
                "Crashpad fixture has unexpected upload settings")
        return dump, url


def verify_archive(output, sensitive):
    with zipfile.ZipFile(output) as archive:
        require(archive.namelist() == ["summary.json"], "raw crash, annotations or logs escaped the export")
        require(not archive.comment and not archive.infolist()[0].comment
                and not archive.infolist()[0].extra, "unexpected diagnostic ZIP metadata")
        record = archive.read("summary.json")
    require(all(value.encode() not in record and value.encode("utf-16le") not in record
                for value in sensitive), "a URL or credential escaped the diagnostic filter")
    return json.loads(record)


def regression(browser, daemon):
    require(sys.platform == "darwin", "the live diagnostic fixture requires the local macOS browser")
    require(browser.is_file() and os.access(browser, os.X_OK), "prebuilt custom Chromium is missing")
    with ExitStack() as stack:
        directory = Path(stack.enter_context(tempfile.TemporaryDirectory(prefix="vt405-crash-", dir="/tmp"))).resolve()
        root = launch(stack, browser, daemon, directory)
        profile_id = str(uuid4())
        process = daemon_rpc(root, "startProfile", profileId=profile_id)
        require(process["ok"] and process["process"]["status"] == "running", "custom browser did not start")
        profile = root / "local-profiles" / profile_id
        database = profile / "Crashpad"
        canaries = ["fixture-" + kind + "-" + secrets.token_hex(16)
                    for kind in ("proxy-password", "access-token", "refresh-token", "auth-token")]
        route = "/private-" + secrets.token_hex(12) + "/visited?account=fixture"
        dump, url = collect_report(Browser(profile, process["process"]), database, route, canaries)
        require(daemon_rpc(root, "profileStatus", profileId=profile_id)["process"] == process["process"],
                "the renderer crash changed the browser process")
        original_dump = dump.read_bytes()

        # Replay the real dump with explicit canaries in opaque bytes and
        # sidecars, so the filter is tested even when memory capture omits them.
        sensitive = [url, route, *canaries]
        payload = "\n".join(sensitive).encode()
        sibling = dump.parent / (canaries[0] + ".dmp")
        sibling.write_bytes(original_dump + payload + payload.decode().encode("utf-16le"))
        (dump.parent / (canaries[1] + ".json")).write_bytes(payload)
        (dump.parent / "unreadable.dmp").write_bytes(b"MDMP" + payload)
        (dump.parent / "linked.dmp").symlink_to(dump)
        require(daemon_rpc(root, "exportDiagnostics", output=str(directory / "escape.zip")) ==
                {"ok": False, "error": "invalid_argument"}, "diagnostics accepted a caller-selected output")
        require(not (root / "diagnostics").exists(), "rejected request published a diagnostic package")
        reply = daemon_rpc(root, "exportDiagnostics")
        require(set(reply) == {"ok", "diagnostics"} and reply["ok"], "unexpected diagnostics reply")
        export = reply["diagnostics"]
        path = export["pathSummary"]
        require(re.fullmatch(r"diagnostics/vanta-diagnostics-[0-9a-f]{32}\.zip", path) and
                export == {"pathSummary": path, "includedReports": 2, "filteredReports": 2},
                "diagnostics IPC leaked fields or returned incorrect filtering counts")
        output = root / path
        require(stat.S_IMODE(output.stat().st_mode) == 0o600, "the diagnostics ZIP is not private")
        summary = verify_archive(output, sensitive)
        (crash,) = summary["crashes"]
        require(summary == {"schema_version": 1, "crashes": [crash], "unreadable_reports": 2}
                and set(crash) == {"platform", "architecture", "exception", "count"}
                and crash["platform"] == "macos" and crash["architecture"] in ("arm64", "x86_64")
                and crash["exception"] in ("bad_access", "bad_instruction", "arithmetic", "software",
                                          "breakpoint", "crash", "resource", "guard", "other") and crash["count"] == 2,
                "real renderer minidump did not produce the allowlisted summary")
        require(dump.read_bytes() == original_dump, "diagnostic export modified the real raw crash")
        print(f"Crashpad renderer report: {crash['platform']}/{crash['architecture']}, "
              f"{crash['exception']}; uploads disabled.")
        print("Diagnostics IPC and ZIP: one summary, two included reports, two filtered inputs; "
              "URL, proxy password and three token canaries absent.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--browser", type=Path, default=os.environ.get("VANTA_BROWSER_BIN") or BINARY)
    parser.add_argument("--daemon", type=Path, default=os.environ.get("VANTA_DAEMON_BIN") or DAEMON)
    parser.add_argument("--database", type=Path, help="export a summary from an existing Crashpad database")
    parser.add_argument("--output", type=Path, help="new destination ZIP for the summary")
    args = parser.parse_args()
    if (args.database is None) != (args.output is None):
        parser.error("--database and --output must be used together")
    try:
        daemon = args.daemon.expanduser().resolve()
        require(daemon.is_file() and os.access(daemon, os.X_OK), "a current built Daemon is required")
        if args.database is not None:
            subprocess.run([daemon, "export-crashpad", args.database.expanduser(), args.output.expanduser()],
                           check=True, timeout=30, capture_output=True)
            print("Redacted Crashpad summary exported.")
        else:
            regression(args.browser.expanduser().resolve(), daemon)
    except DiagnosticError as error:
        print(f"FAIL: {error}", file=sys.stderr)
        return 1
    except (OSError, RuntimeError, KeyError, ValueError, struct.error, zipfile.BadZipFile, subprocess.SubprocessError):
        print("FAIL: could not validate the local crash database or redacted diagnostic package.", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
