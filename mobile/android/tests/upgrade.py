#!/usr/bin/env python3
"""Verify signed ARM64 releases and upgrade a dedicated package on a USB phone."""

import argparse
import base64
from contextlib import ExitStack
from dataclasses import dataclass
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import xml.etree.ElementTree as ET
import zipfile

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / "chromium-patches/tests"))
from bookmark_bridge import Backend, SHARED, SYNC, require

APP = "io.vanta.browser"
PACKAGE = f"{APP}.upgrade"
TEST_PACKAGE = f"{PACKAGE}.test"
RUNNER = f"{TEST_PACKAGE}/androidx.test.runner.AndroidJUnitRunner"
TEST = f"{APP}.ReleaseUpgradeAcceptance#upgradePhase"
ANDROID_XML = "{http://schemas.android.com/apk/res/android}"
RETAINED_FIELDS = ("uid", "first_install", "origin", "session", "profiles", "profile_count",
                   "isolated_scope", "profile_dirs", "credential_count", "credential_ciphertexts",
                   "decrypted_credentials", "outbox", "edits", "queued")


def command(*argv, timeout=30):
    return subprocess.run(argv, capture_output=True, text=True, timeout=timeout,
                          env=dict(os.environ, LC_ALL="C", LANG="C"))


def output(*argv, message, timeout=30):
    result = command(*argv, timeout=timeout)
    require(result.returncode == 0, message)
    return result.stdout.strip()


def digest(path):
    sha256 = hashlib.sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            sha256.update(chunk)
    return sha256.hexdigest()


def check_native(path, prefix):
    with zipfile.ZipFile(path) as archive:
        libraries = [name for name in archive.namelist() if name.startswith(prefix) and name.endswith(".so")]
        require({name[len(prefix):].split("/")[0] for name in libraries} == {"arm64-v8a"},
                "The release must contain only ARM64 native libraries")
        for name in ("libvanta_core.so", "libjnidispatch.so"):
            with archive.open(f"{prefix}arm64-v8a/{name}") as stream:
                header = stream.read(20)
            require(header[:6] == b"\x7fELF\x02\x01" and header[18:20] == b"\xb7\x00",
                    f"{name} is not an AArch64 ELF binary")


@dataclass(frozen=True)
class Apk:
    path: Path
    package: str
    version: int
    signer: str
    sha256: str


def verify_apk(path, tools, *, application=True):
    signed = output(tools / "apksigner", "verify", "--verbose", "--print-certs", path,
                    message="apksigner rejected the APK")
    signers = re.findall(r"(?m)^Signer #\d+ certificate SHA-256 digest: ([\da-fA-F]{64})$", signed)
    require(len(signers) == 1 and "cn=android debug" not in signed.lower(),
            "Expected one Android release signer")
    manifest = output(tools / "aapt2", "dump", "badging", path, message="aapt2 could not read APK metadata")
    identity = re.search(r"(?m)^package: name='([^']+)' versionCode='([0-9]*)'", manifest)
    require(identity is not None, "APK metadata has no package")
    if application:
        require(identity[2] and int(identity[2]) > 0, "The release APK has no valid versionCode")
        require("application-debuggable" not in manifest, "The target APK is debuggable")
        check_native(path, "lib/")
    else:
        manifest = output(tools / "aapt2", "dump", "xmltree", "--file", "AndroidManifest.xml", path,
                          message="aapt2 could not read the instrumentation manifest")
        targets = re.findall(r'android:targetPackage\([^)]*\)="([^"]+)"', manifest)
        require(targets == [PACKAGE], "The instrumentation APK targets a different application")
    return Apk(path, identity[1], int(identity[2] or 0), signers[0].lower(), digest(path))


def verify_aab(path, apk, bundletool):
    signed = output("jarsigner", "-J-Duser.language=en", "-verify", path,
                    message="jarsigner rejected the AAB")
    require("jar verified." in signed and "unsigned entries" not in signed.lower(),
            "The AAB has unsigned contents")
    certificates = output("keytool", "-J-Duser.language=en", "-printcert", "-jarfile", path,
                          message="keytool could not read the AAB signer")
    signers = re.findall(r"(?m)^\s*SHA-?256:\s*((?:[\dA-Fa-f]{2}:){31}[\dA-Fa-f]{2})\s*$", certificates)
    require(len(signers) == 1 and signers[0].replace(":", "").lower() == apk.signer,
            "The AAB signer differs from the APK signer")
    check_native(path, "base/lib/")
    output("java", "-jar", bundletool, "validate", f"--bundle={path}",
           message="bundletool rejected the AAB structure")
    manifest = ET.fromstring(output("java", "-jar", bundletool, "dump", "manifest", f"--bundle={path}",
                                    message="bundletool could not read the AAB manifest"))
    require(manifest.attrib["package"] == apk.package
            and int(manifest.attrib[ANDROID_XML + "versionCode"]) == apk.version,
            "The AAB package or versionCode differs from the APK")
    require(manifest.find("application").get(ANDROID_XML + "debuggable", "false") == "false",
            "The AAB application is debuggable")
    return digest(path)


def require_upgrade_pair(old, new):
    require(old.package == new.package, "The release APK package changed")
    require(old.signer == new.signer, "The release APK signer changed")
    require(new.version > old.version, "The new release must have a greater versionCode")


def require_retention(before, after, new_version):
    require(after["version"] == new_version and after["last_update"] > before["last_update"],
            "The phone did not report a package replacement with the new version")
    for field in RETAINED_FIELDS:
        require(before[field] == after[field], f"The release upgrade changed {field}")


class Phone:
    def __init__(self, serial):
        self.target = ["adb", "-s", serial] if serial else ["adb", "-d"]

    def adb(self, *args, timeout=30):
        return output(*self.target, *args, message=f"ADB {args[0]} failed during release acceptance", timeout=timeout)

    def package_path(self, package):
        installed = self.adb("shell", "pm", "list", "packages", "--user", "current", package)
        if f"package:{package}" not in installed.splitlines():
            return None
        location = self.adb("shell", "pm", "path", "--user", "current", package)
        match = re.fullmatch(r"package:(/data/app/[\w./~=-]+/base\.apk)", location)
        require(match is not None, "Expected a single installed acceptance APK")
        return match[1]

    def installed_digest(self, package):
        path = self.package_path(package)
        return self.adb("shell", "sha256sum", path).split()[0] if path else None

    def install(self, apk, *, replace=False, test=False):
        flags = [flag for choice, flag in ((replace, "-r"), (test, "-t")) if choice]
        action = "Replacing" if replace else "Installing"
        version = "" if test else f" versionCode {apk.version}"
        print(f"{action} verified {apk.package}{version}", flush=True)
        try:
            result = self.adb("install", "--no-incremental", "--user", "current", *flags, str(apk.path), timeout=150)
        except subprocess.TimeoutExpired:
            raise RuntimeError(f"The phone did not finish installing {apk.package}; check its system installer") from None
        require(result.splitlines()[-1:] == ["Success"] and self.installed_digest(apk.package) == apk.sha256,
                "The package manager did not install the exact verified APK")

    def uninstall(self, package, known_digests):
        installed = self.installed_digest(package)
        if installed is not None:
            require(installed in known_digests, "Cleanup found an unrelated APK at the acceptance package name")
            require(self.adb("shell", "pm", "uninstall", "--user", "current", package) == "Success"
                    and self.package_path(package) is None, "Could not remove the acceptance package")

    def settings(self):
        return tuple(self.adb("shell", "settings", "get", "global", setting)
                     for setting in ("adb_enabled", "stay_on_while_plugged_in"))

    def phase(self, stage, version, backend):
        values = {"vantaPhase": stage, "vantaVersion": str(version), "vantaPort": str(backend.port_number),
                  "vantaCa": base64.b64encode(backend.ca.read_bytes()).decode()}
        if stage == "prepare":
            values.update(vantaAccount=backend.account, vantaPassword=backend.password)
        extras = [part for name, value in values.items() for part in ("-e", name, value)]
        try:
            result = command(*self.target, "shell", "am", "instrument", "--user", "current", "-w", "-r",
                             "-e", "class", TEST, *extras, RUNNER, timeout=120)
        except subprocess.TimeoutExpired as error:
            steps = re.findall(rb"(?m)^INSTRUMENTATION_STATUS: vantaUpgradeStep=([a-z_]+)$", error.stdout or b"")
            last_step = steps[-1].decode() if steps else "runner_start"
            raise RuntimeError(f"Release instrumentation timed out in {stage} at {last_step}") from None
        log = result.stdout
        rows = re.findall(r"(?m)^INSTRUMENTATION_STATUS: vantaUpgradeReceipt=(\{.*\})$", log)
        if result.returncode or "OK (1 test)" not in log or "INSTRUMENTATION_CODE: -1" not in log or len(rows) != 1:
            error = next((line for line in log.splitlines()
                          if re.search(r"Exception|AssertionError|shortMsg|Failure", line)), "No instrumentation receipt")
            raise RuntimeError(f"Release instrumentation failed in {stage}: "
                               + error.replace(backend.password, "<fixture-password>").replace(backend.token, "<fixture-token>"))
        record = json.loads(rows[0])
        require(record["version"] == version, "Instrumentation ran against a different application version")
        return record


def snapshots(backend, scopes):
    return {scope: backend.request(f"{SYNC}?scope_id={scope}") for scope in scopes}


def require_replay(before, after, edits):
    for scope, baseline in before.items():
        previous = {node["node_uuid"]: node for node in baseline["nodes"]}
        committed = {node["node_uuid"]: node for node in after[scope]["nodes"]}
        expected = {edit["node_uuid"]: edit for edit in edits if edit["scope_id"] == scope}
        require(expected and committed.keys() - previous.keys() == expected.keys()
                and all(committed.get(node_id) == node for node_id, node in previous.items())
                and after[scope]["sync_version"] > baseline["sync_version"],
                "The Go bookmark tree did not gain exactly the saved edits in their original scope")
        for node_id, edit in expected.items():
            node = committed[node_id]
            require(not node["is_deleted"] and all(node[key] == value for key, value in edit.items() if key != "scope_id"),
                    "The server committed a different bookmark payload")


def run_device(args, old, new, test):
    require(old.package == PACKAGE and test.package == TEST_PACKAGE and test.signer == new.signer,
            "The device suite requires the side-by-side release and its same-signed instrumentation APK")
    phone = Phone(args.serial)
    require(phone.adb("get-state") == "device" and int(phone.adb("shell", "getprop", "ro.build.version.sdk")) >= 29
            and phone.adb("shell", "getprop", "ro.kernel.qemu") != "1"
            and "arm64-v8a" in phone.adb("shell", "getprop", "ro.product.cpu.abilist").split(","),
            "A physical Android 10+ ARM64 device is required")
    require(all(phone.package_path(package) is None for package in (PACKAGE, TEST_PACKAGE)),
            "The acceptance package names are already in use")
    settings = phone.settings()
    reverse = phone.adb("reverse", "--list")
    with ExitStack() as stack:
        directory = Path(stack.enter_context(tempfile.TemporaryDirectory(prefix="vanta-android-upgrade-")))
        os.environ["GOFLAGS"] = "-mod=readonly"
        os.environ["GOCACHE"] = str(args.go_cache or directory / "go-cache")
        backend = Backend(directory, stack)
        port = f"tcp:{backend.port_number}"
        phone.adb("reverse", "--no-rebind", port, port)
        stack.callback(phone.adb, "reverse", "--remove", port)
        stack.callback(phone.uninstall, PACKAGE, {old.sha256, new.sha256})
        stack.callback(phone.uninstall, TEST_PACKAGE, {test.sha256})

        phone.install(old)
        phone.install(test, test=True)
        prepared = phone.phase("prepare", old.version, backend)
        print(f"PASS installed Release versionCode {old.version} and saved {prepared['profile_count']} environments", flush=True)
        scopes = (SHARED, prepared["isolated_scope"])
        initial = snapshots(backend, scopes)
        backend.stop()
        before = phone.phase("queue", old.version, backend)
        require(before["session"] == prepared["session"] and before["profiles"] == prepared["profiles"],
                "Old release did not reload its own saved session and profiles offline")
        print(f"PASS saved {before['credential_count']} Keystore records and {before['queued']} offline edits across both scopes",
              flush=True)

        phone.install(new, replace=True)
        after = phone.phase("retained", new.version, backend)
        require_retention(before, after, new.version)
        print(f"PASS same UID and original install time after versionCode {old.version} -> {new.version}; all offline data retained",
              flush=True)

        backend.start()
        require(snapshots(backend, scopes) == initial, "The server changed while the phone was offline")
        replay = phone.phase("reconnect", new.version, backend)
        for field in ("session", "profiles", "profile_dirs", "runtime_profiles"):
            require(replay[field] == prepared[field], f"The upgraded release changed {field} after reconnecting")
        require(replay["queued"] == 0 and replay["edits"] == before["edits"],
                "The upgraded projection did not retain all saved edits after replay")
        require_replay(initial, snapshots(backend, scopes), before["edits"])
        print(f"PASS reconnected without signing in, restored both runtime profiles and submitted all {before['queued']} edits",
              flush=True)
    require(phone.settings() == settings and phone.adb("reverse", "--list") == reverse,
            "The phone's debugging settings or pre-existing ADB routes changed")
    print("PASS removed the release test packages and ADB route; debug settings match the baseline", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for flag in ("old-apk", "new-apk", "test-apk", "old-aab", "new-aab", "bundletool", "go-cache"):
        parser.add_argument(f"--{flag}", type=Path, required=flag == "new-apk")
    parser.add_argument("--serial", default=os.environ.get("ANDROID_SERIAL"))
    parser.add_argument("--sdk-root", type=Path, default=os.environ.get("ANDROID_HOME") or os.environ.get("ANDROID_SDK_ROOT"))
    parser.add_argument("--verify-only", action="store_true", help="check artifacts without accessing a phone")
    args = parser.parse_args()
    try:
        require(args.sdk_root is not None, "Set ANDROID_HOME or pass --sdk-root")
        versions = [path for path in (args.sdk_root / "build-tools").iterdir()
                    if re.fullmatch(r"\d+\.\d+\.\d+", path.name) and (path / "apksigner").is_file()]
        require(versions, "No Android SDK build-tools installation was found")
        tools = max(versions, key=lambda path: tuple(map(int, path.name.split("."))))
        require(not (args.old_aab or args.new_aab) or args.bundletool is not None,
                "Use --bundletool with APK/AAB verification")
        require(args.old_aab is None or args.old_apk is not None, "Use --old-apk with --old-aab")
        old = verify_apk(args.old_apk, tools) if args.old_apk else None
        new = verify_apk(args.new_apk, tools)
        require(new.package in {APP, PACKAGE}, "Unexpected Android release package")
        if old is not None:
            require_upgrade_pair(old, new)
        for label, apk, aab in (("old", old, args.old_aab), ("new", new, args.new_aab)):
            if apk is not None:
                print(f"PASS {label} APK {apk.package} versionCode {apk.version} ARM64 SHA-256 {apk.sha256}", flush=True)
                if aab is not None:
                    print(f"PASS {label} AAB signature, manifest and ARM64 SHA-256 {verify_aab(aab, apk, args.bundletool)}",
                          flush=True)
        if not args.verify_only:
            require(old is not None and args.test_apk is not None, "Supply --old-apk and --test-apk for the device suite")
            run_device(args, old, new, verify_apk(args.test_apk, tools, application=False))
    except (RuntimeError, OSError, ValueError, KeyError, subprocess.TimeoutExpired, ET.ParseError, zipfile.BadZipFile) as error:
        parser.exit(1, f"Android upgrade verification failed: {error}\n")


if __name__ == "__main__":
    main()
