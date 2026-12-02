#!/usr/bin/env python3
"""Verify the redacted Crashpad exporter against a real Chromium renderer crash."""

import argparse
from collections import Counter
from contextlib import ExitStack, suppress
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import secrets
import signal
import stat
import struct
import subprocess
import sys
import tempfile
import threading
import zipfile

# The regression reuses the desktop bridge's loopback-only DevTools transport.
sys.dont_write_bytecode = True
from extensions_desktop import BINARY, Browser, wait_for


HEADER = struct.Struct("<4sIII16x")
DIRECTORY_ENTRY = struct.Struct("<III")
EXCEPTION_STREAM = 6
SYSTEM_INFO_STREAM = 7
MAX_REPORTS = 1_000
ARCHITECTURES = {0: "x86", 5: "arm", 9: "x86_64", 12: "arm64", 0x8003: "arm64"}
PLATFORMS = {2: "windows", 0x8101: "macos", 0x8201: "linux"}
EXCEPTIONS = {
    "macos": {1: "bad_access", 2: "bad_instruction", 3: "arithmetic", 5: "software",
              6: "breakpoint", 10: "crash", 11: "resource", 12: "guard"},
    "windows": {0x80000003: "breakpoint", 0xC0000005: "access_violation",
                0xC000001D: "bad_instruction", 0xC00000FD: "stack_overflow"},
    "linux": {4: "bad_instruction", 5: "breakpoint", 6: "abort", 11: "bad_access"},
}


class DiagnosticError(Exception):
    pass


def require(condition, message):
    if not condition:
        raise DiagnosticError(message)


def read_fields(dump, layout, offset):
    dump.seek(offset)
    return layout.unpack(dump.read(layout.size))


def signature(path):
    """Read only allowlisted categories from the minidump.

    Crash keys, stacks, memory, paths and process/client IDs never enter the
    export. Unknown exception codes are collapsed to a constant.
    """
    flags = (os.O_RDONLY | getattr(os, "O_BINARY", 0)
             | getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_NONBLOCK", 0))
    with os.fdopen(os.open(path, flags), "rb") as dump:
        info = os.fstat(dump.fileno())
        if not stat.S_ISREG(info.st_mode):
            return None
        magic, version, count, directory = read_fields(dump, HEADER, 0)
        end = directory + count * DIRECTORY_ENTRY.size
        if (magic != b"MDMP" or version & 0xFFFF != 0xA793 or not 1 <= count <= 128
                or directory < HEADER.size or end > info.st_size):
            return None

        streams = {}
        for index in range(count):
            kind, size, offset = read_fields(dump, DIRECTORY_ENTRY, directory + index * DIRECTORY_ENTRY.size)
            minimum = {EXCEPTION_STREAM: 168, SYSTEM_INFO_STREAM: 56}.get(kind)
            if minimum is not None:
                if kind in streams or size < minimum or offset < end or offset + size > info.st_size:
                    return None
                streams[kind] = offset
        if EXCEPTION_STREAM not in streams or SYSTEM_INFO_STREAM not in streams:
            return None
        cpu, os_id = read_fields(dump, struct.Struct("<H18xI"), streams[SYSTEM_INFO_STREAM])
        (code,) = read_fields(dump, struct.Struct("<I"), streams[EXCEPTION_STREAM] + 8)
        platform = PLATFORMS.get(os_id, "other")
        return platform, ARCHITECTURES.get(cpu, "other"), EXCEPTIONS.get(platform, {}).get(code, "other")


def reports(database):
    # Crashpad writes to a separate new directory before moving a complete
    # minidump to pending or completed. Reports is Windows' equivalent.
    for name in ("pending", "completed", "reports"):
        directory = database / name
        if directory.is_symlink() or not directory.is_dir():
            continue
        yield from directory.glob("*.dmp")


def export_diagnostics(database, output):
    require(database.is_dir(), "Crashpad database directory is missing")
    counts = Counter()
    ignored = 0
    for index, path in enumerate(reports(database), 1):
        require(index <= MAX_REPORTS, "Crashpad database exceeds the export report limit")
        try:
            fields = None if path.is_symlink() else signature(path)
        except (OSError, struct.error):
            fields = None
        if fields is None:
            ignored += 1
        else:
            counts[fields] += 1
    summary = {
        "schema_version": 1,
        "crashes": [
            {"platform": platform, "architecture": arch, "exception": exception, "count": count}
            for (platform, arch, exception), count in sorted(counts.items())
        ],
        "unreadable_reports": ignored,
    }
    # Publish exclusively and atomically. Existing files are never replaced,
    # and the temporary archive is private until the writer is closed.
    descriptor, temporary = tempfile.mkstemp(prefix=".vanta-crash-", dir=output.parent)
    try:
        with os.fdopen(descriptor, "wb") as stream, zipfile.ZipFile(stream, "w", zipfile.ZIP_DEFLATED) as archive:
            archive.writestr("summary.json", json.dumps(summary, separators=(",", ":")))
        os.link(temporary, output)
    finally:
        os.unlink(temporary)
    return summary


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


def stop_browser(process):
    for sig, timeout in ((signal.SIGTERM, 5), (signal.SIGKILL, 3)):
        with suppress(ProcessLookupError):
            os.killpg(process.pid, sig)
        try:
            process.wait(timeout=timeout)
            return
        except subprocess.TimeoutExpired:
            continue
    raise RuntimeError("fixture Chromium process did not exit")


def launch(browser, directory, database):
    profile = directory / "profile"
    environment = {key: os.environ[key] for key in ("PATH", "TMPDIR", "LANG") if key in os.environ}
    environment.update(HOME=str(directory), CFFIXED_USER_HOME=str(directory), CHROME_HEADLESS="1",
                       BREAKPAD_DUMP_LOCATION=str(database))
    return subprocess.Popen(
        [browser, f"--user-data-dir={profile}", "--headless=new", "--no-first-run",
         "--no-default-browser-check", "--remote-debugging-port=0", "--remote-debugging-address=127.0.0.1",
         "--disable-background-networking", "--disable-metrics", "--disable-component-update",
         "--disable-sync", "--use-mock-keychain", "--proxy-server=http://127.0.0.1:9",
         "--proxy-bypass-list=127.0.0.1;localhost",
         "--host-resolver-rules=EXCLUDE 127.0.0.1, EXCLUDE localhost, MAP * ~NOTFOUND", "about:blank"],
        env=environment, start_new_session=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
    )


def collect_report(browser, directory, database, route, canaries):
    with ExitStack() as stack:
        site = stack.enter_context(ThreadingHTTPServer(("127.0.0.1", 0), LocalSite))
        site.route = route
        site.page = ("<!doctype html><title>Crashpad fixture</title>"
                     + "<script>window.fixtureData=" + json.dumps(canaries) + "</script>").encode()
        thread = threading.Thread(target=site.serve_forever, daemon=True)
        thread.start()
        stack.callback(thread.join, 3)
        stack.callback(site.shutdown)
        process = launch(browser, directory, database)
        stack.callback(stop_browser, process)
        chrome = Browser(directory / "profile", {"pid": process.pid})
        origin = f"http://127.0.0.1:{site.server_port}"
        tab = chrome.open(origin + route, stack)
        # Wait for the actual private URL and in-page credentials to reach the
        # renderer. A flag or an explicit test error alone cannot pass.
        require(wait_for(lambda: tab.read("window.fixtureData?.length"), "loopback page did not load") == len(canaries),
                "loopback page did not retain all test values")
        try:
            tab.call("Page.crash")
        except RuntimeError as error:
            # The renderer can shut down before acknowledging this CDP command.
            if not str(error).startswith("Page.crash:"):
                raise
        dump = wait_for(lambda: next(iter(reports(database)), None),
                        "the runtime did not write a local Crashpad minidump", timeout=20)
        require(process.poll() is None, "the renderer crash took down the browser")
        settings = (database / "settings.dat").read_bytes()
        magic, version, flags = struct.unpack_from("<4sII", settings)
        require(magic == b"sdPC" and version == 1 and not flags & 1,
                "Crashpad fixture has unexpected upload settings")
        return dump, origin + route


def regression(browser):
    require(sys.platform == "darwin", "the live diagnostic fixture requires the local macOS browser")
    require(browser.is_file() and os.access(browser, os.X_OK), "prebuilt custom Chromium is missing")
    with tempfile.TemporaryDirectory(prefix="vanta-crashpad-") as scratch:
        directory = Path(scratch)
        database = directory / "Crashpad"
        database.mkdir(mode=0o700)
        canaries = ["fixture-" + kind + "-" + secrets.token_hex(16)
                    for kind in ("proxy-password", "access-token", "refresh-token", "auth-token")]
        route = "/private-" + secrets.token_hex(12) + "/visited?account=fixture"
        dump, url = collect_report(browser, directory, database, route, canaries)
        actual = signature(dump)
        require(actual is not None and actual[0] == "macos" and actual[1] in ("arm64", "x86_64")
                and actual[2] != "other", "real renderer minidump did not provide a recognized signature")
        original_dump = dump.read_bytes()

        # Replay the real dump with explicit canaries in opaque bytes and
        # sidecars, so the redaction test covers the values even when they
        # are absent from a particular platform's captured memory.
        sensitive = [url, route, *canaries]
        payload = "\n".join(sensitive).encode()
        sibling = dump.parent / (canaries[0] + ".dmp")
        sibling.write_bytes(original_dump + payload + payload.decode().encode("utf-16le"))
        (dump.parent / (canaries[1] + ".json")).write_bytes(payload)
        (dump.parent / "unreadable.dmp").write_bytes(b"MDMP" + payload)
        (dump.parent / "linked.dmp").symlink_to(dump)
        output = directory / "diagnostics.zip"
        summary = export_diagnostics(database, output)
        with zipfile.ZipFile(output) as archive:
            require(archive.namelist() == ["summary.json"], "raw crash, annotations or logs escaped the export")
            require(not archive.comment and not archive.infolist()[0].comment
                    and not archive.infolist()[0].extra, "unexpected diagnostic ZIP metadata")
            record = archive.read("summary.json")
            require(json.loads(record) == summary, "diagnostic summary did not round-trip")
            require(all(value.encode() not in record and value.encode("utf-16le") not in record
                        for value in sensitive), "a URL or credential escaped the diagnostic filter")
        require(summary["crashes"] == [{"platform": actual[0], "architecture": actual[1], "exception": actual[2],
                                        "count": 2}] and summary["unreadable_reports"] == 2,
                "diagnostic export lost valid crash information or accepted malformed inputs")
        require(dump.read_bytes() == original_dump, "diagnostic export modified the real raw crash")
        print(f"Crashpad renderer report: {actual[0]}/{actual[1]}, {actual[2]}; uploads disabled.")
        print("Diagnostics ZIP: one summary, two accepted reports, two rejected inputs; "
              "URL, proxy password and three token canaries absent.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--browser", type=Path, default=Path(os.environ.get("VANTA_BROWSER_BIN", BINARY)))
    parser.add_argument("--database", type=Path, help="export a summary from an existing Crashpad database")
    parser.add_argument("--output", type=Path, help="new destination ZIP for the summary")
    args = parser.parse_args()
    if (args.database is None) != (args.output is None):
        parser.error("--database and --output must be used together")
    try:
        if args.database is not None:
            export_diagnostics(args.database, args.output)
            print("Redacted Crashpad summary exported.")
        else:
            regression(args.browser.expanduser().resolve())
    except DiagnosticError as error:
        print("FAIL: " + str(error), file=sys.stderr)
        return 1
    except (OSError, RuntimeError, ValueError, struct.error, subprocess.SubprocessError):
        # Paths, raw DevTools responses and process output are sensitive.
        print("FAIL: could not read the local crash database or write the diagnostic package.", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
