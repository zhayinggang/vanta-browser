#!/usr/bin/env python3
"""Run a signed package uploaded to the loopback Go API in two native Vanta profiles."""

import argparse
from contextlib import ExitStack
import hashlib
import os
from pathlib import Path
import shutil
import stat
import subprocess
import sys
import tempfile
from zipfile import BadZipFile, ZipFile

from cloud_integration import CloudBackend, FINGERPRINT, start_device
from bookmark_bridge import DAEMON, PREBUILT
from extensions_desktop import (Browser, EXTENSIONS, ITEMS, check_isolation, fixture, fixture_key,
                                launcher, pack, site, wait_for)
from profile_matrix import daemon_rpc, require


FIXTURE_FILES = {"manifest.json", "rules.json", "worker.js", "offscreen.js", "offscreen.html", "probe.html"}


def mount_staged_fixture(profile, digest):
    package = profile / "vanta-extension-sources" / f"{digest}.crx"
    require(package.is_file() and stat.S_IMODE(package.stat().st_mode) == 0o600
            and hashlib.sha256(package.read_bytes()).hexdigest() == digest,
            "the staged profile CRX is missing, shared or changed")
    # Use only the staged payload after the local upload source has been removed.
    # This fixture uses developer loading; native CRX consent is tested separately.
    unpacked = profile / "mv3-test-cloud"
    unpacked.mkdir(mode=0o700)
    with ZipFile(package) as archive:
        require(set(archive.namelist()) == FIXTURE_FILES, "staged CRX ZIP has unexpected fixture files")
        for member in FIXTURE_FILES:
            (unpacked / member).write_bytes(archive.read(member))
    (profile / "mv3-test-unpacked").write_text(str(unpacked) + "\n", encoding="utf-8")
    return package


def run(browser, daemon):
    with ExitStack() as stack:
        scratch = Path(stack.enter_context(tempfile.TemporaryDirectory(prefix="vt404-cloud-", dir="/tmp"))).resolve()
        backend = CloudBackend(scratch, stack)
        local_site, origin = site(stack)
        key, public_key, extension_id = fixture_key(scratch, "cloud-fixture")
        source = fixture(scratch / "source", "Vanta private MV3 fixture", "1.0.0", public_key, origin)
        package = pack(browser, scratch, source, key)
        digest = hashlib.sha256(package.read_bytes()).hexdigest()
        root = scratch / "ipc"
        start_device(stack, daemon, backend, root, launcher(scratch, browser), scratch / "daemon.log")

        def ipc(method, error=None, **fields):
            reply = daemon_rpc(root, method, **fields)
            if error is None:
                require(reply["ok"], f"{method} failed in the loopback fixture ({reply.get('error')})")
            else:
                require(reply == {"ok": False, "error": error}, f"{method} did not enforce {error}")
            return reply

        def login():
            return ipc("login", input={"method": "password", "account": backend.account,
                                       "password": backend.password})["state"]["account"]

        def release_account():
            if ipc("state")["state"]["account"]:
                ipc("logout", clearLocalData=True)

        stack.callback(release_account)
        account = login()
        package_data = {"crxId": extension_id, "version": "1.0.0", "sha256": digest}
        require(ipc("uploadExtension", path=str(package), expectedAccount=account)["data"] == package_data,
                "uploaded package identity differs from the Chromium-signed fixture")
        package.unlink()
        shutil.rmtree(source)
        require(package_data in ipc("listExtensionPackages")["data"], "Go did not persist the uploaded package")

        ids = [ipc("saveProfile", input={"name": name, "bookmarkMode": "profile_isolated",
                                        "fingerprint": FINGERPRINT, "proxy": None})["data"]["id"]
               for name in ("CRX fixture A", "CRX fixture B")]
        paths = [root / "local-profiles" / profile_id for profile_id in ids]

        def assign(profile_id):
            return ipc("saveExtensionAssignment", input={"crxId": extension_id, "version": "1.0.0",
                       "scope": "profile", "targetProfileId": profile_id,
                       "enabled": True, "autoUpdate": False})["data"]["id"]

        def stage(profile_id, assignment_id):
            row = ipc("stageProfileExtension", profileId=profile_id, assignmentId=assignment_id)["data"]
            require(row == {"kind": "crx", "version": "1.0.0", "extensionId": extension_id, "sha256": digest},
                    "cloud stage response exposed a path or changed package identity")

        def start(index):
            process = ipc("startProfile", profileId=ids[index])["process"]
            require(process["status"] == "running", "custom Chromium did not acknowledge startup")
            return Browser(paths[index], process)

        first = assign(ids[0])
        ipc("stageProfileExtension", profileId=ids[1], assignmentId=first, error="invalid_argument")
        require(not (paths[1] / "vanta-extension-sources").exists(), "rejected assignment staged bytes in profile B")
        stage(ids[0], first)
        private_a = mount_staged_fixture(paths[0], digest)
        browser_a = start(0)
        with ExitStack() as tabs:
            unassigned = start(1)
            for instance, expected in [(browser_a, True), (unassigned, False)]:
                page = instance.open(EXTENSIONS, tabs)
                wait_for(lambda: page.read("Boolean(globalThis.chrome?.developerPrivate?.getExtensionsInfo)"),
                         "native extension registry was unavailable")
                require(any(row["id"] == extension_id and row["state"] == "ENABLED" for row in page.read(ITEMS))
                        == expected, "CRX availability did not follow the staged assignment")
        ipc("stopProfile", profileId=ids[1])
        (paths[1] / "DevToolsActivePort").unlink(missing_ok=True)
        stage(ids[1], assign(ids[1]))
        private_b = mount_staged_fixture(paths[1], digest)
        require(not private_a.samefile(private_b), "cloud stage reused the same file across environments")
        browser_b = start(1)
        require(browser_a.pid != browser_b.pid, "custom profiles shared a native browser process")
        with ExitStack() as tabs:
            check_isolation([browser_a, browser_b], extension_id, origin, local_site, tabs)
        release_account()
        ipc("stageProfileExtension", profileId=ids[0], assignmentId=first, error="unauthorized")
        backend.account = "other-crx-fixture@example.invalid"
        backend.create_account()
        require(login() != account, "the second fixture did not activate a distinct account")
        ipc("stageProfileExtension", profileId=ids[0], assignmentId=first, error="invalid_argument")
        print("PASS: real Go upload, scoped assignment, SDK download, verified per-profile staging, "
              "native MV3 execution and account isolation", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--browser", type=Path, default=os.environ.get("VANTA_BROWSER_BIN") or PREBUILT)
    parser.add_argument("--daemon", type=Path, default=os.environ.get("VANTA_DAEMON_BIN") or DAEMON)
    args = parser.parse_args()
    if sys.platform != "darwin":
        parser.error("requires the macOS Chromium build and a GUI session")
    for tool in ("docker", "go", "node", "openssl"):
        if not shutil.which(tool):
            parser.error(f"{tool} is required")
    browser, daemon = (value.expanduser().resolve() for value in (args.browser, args.daemon))
    try:
        require(all(path.is_file() and os.access(path, os.X_OK) for path in (browser, daemon)),
                "built custom Chromium and Daemon are required")
        run(browser, daemon)
    except (RuntimeError, OSError, KeyError, BadZipFile, subprocess.SubprocessError) as error:
        print(f"FAIL: {error}", file=sys.stderr, flush=True)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
