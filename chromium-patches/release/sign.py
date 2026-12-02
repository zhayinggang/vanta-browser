#!/usr/bin/env python3
"""Sign a staging copy of a desktop release using credentials in the platform key store."""

import argparse
from datetime import datetime
import json
import os
from pathlib import Path
import plistlib
import re
import shutil
import struct
import sys
import tempfile
from urllib.parse import urlsplit

sys.dont_write_bytecode = True

from verify import (ReleaseError, add_target_options, inspect, is_link, native, powershell,
                    require, run, target, team_id, verify_mac, verify_windows,
                    windows_thumbprint, windows_tools)


# Match the upstream Chromium app/renderer/GPU signing roles. Other helpers
# need Hardened Runtime but do not inherit JIT or device capabilities.
BROWSER_ENTITLEMENTS = {
    f"com.apple.security.{name}": True for name in (
        "device.audio-input", "device.bluetooth", "device.camera", "device.print", "device.usb",
        "personal-information.location", "personal-information.photos-library",
    )
}
JIT_ENTITLEMENTS = {"com.apple.security.cs.allow-jit": True}


def mac_credentials():
    require(native("macos"), "Developer ID signing requires a macOS release host.")
    keychain = os.environ.get("VANTA_MAC_KEYCHAIN")
    if keychain:
        keychain = str(Path(keychain).expanduser().resolve(strict=True))
    result = run(["/usr/bin/security", "find-identity", "-v", "-p", "codesigning",
                  *([keychain] if keychain else [])], "Unable to read the macOS release keychain.")
    identities = dict(re.findall(rb'(?m)^\s*\d+\)\s+([A-F0-9]{40})\s+"Developer ID Application: .*? \(([A-Z0-9]{10})\)"',
                                 result.stdout))
    require(identities, "No valid Developer ID Application signing identity. Provision its certificate and private key in the release keychain.")
    identity = os.environ.get("VANTA_MAC_IDENTITY", "").upper()
    require(re.fullmatch(r"[0-9A-F]{40}", identity),
            "Set VANTA_MAC_IDENTITY to the Developer ID Application certificate fingerprint.")
    require(identities.get(identity.encode()) == team_id().encode(),
            "The selected Developer ID Application identity is absent or belongs to a different team.")
    profile = os.environ.get("VANTA_NOTARY_PROFILE", "").strip()
    require(profile, "Set VANTA_NOTARY_PROFILE to an authenticated notarytool keychain profile for the release team.")
    return identity, keychain, profile


def windows_credentials():
    signtool, shell = windows_tools()
    thumbprint = windows_thumbprint()
    scope = os.environ.get("VANTA_WINDOWS_CERT_STORE", "CurrentUser")
    require(scope in ("CurrentUser", "LocalMachine"),
            "VANTA_WINDOWS_CERT_STORE must be CurrentUser or LocalMachine (My store).")
    timestamp = os.environ.get("VANTA_WINDOWS_TIMESTAMP_URL", "")
    uri = urlsplit(timestamp)
    require(uri.scheme == "https" and uri.hostname and not uri.username and not uri.password
            and not uri.query and not uri.fragment and not any(character.isspace() for character in timestamp),
            "Set VANTA_WINDOWS_TIMESTAMP_URL to an HTTPS RFC 3161 timestamp service without credentials.")
    powershell(shell, r"""
        $ErrorActionPreference = 'Stop'
        $path = 'Cert:\' + $env:VANTA_WINDOWS_CERT_STORE + '\My\' + $env:VANTA_WINDOWS_CERT_SHA1
        $certificate = Get-Item -LiteralPath $path
        $now = Get-Date
        if (!$certificate.HasPrivateKey -or $certificate.NotBefore -gt $now -or
            $certificate.NotAfter -lt $now) { exit 1 }
    """, "No valid signing certificate with its private key in the selected Windows My store.",
               VANTA_WINDOWS_CERT_STORE=scope, VANTA_WINDOWS_CERT_SHA1=thumbprint)
    return signtool, thumbprint, timestamp, scope


def mac_zip(app, zip_path):
    run(["/usr/bin/ditto", "-c", "-k", "--sequesterRsrc", "--keepParent", app, zip_path],
        "Could not archive the macOS app bundle.", timeout=900)


def sign_mac(app, code, credentials, work, output_zip):
    identity, keychain, profile = credentials
    keychain_args = ["--keychain", keychain] if keychain else []
    notarytool = ["/usr/bin/xcrun", "notarytool"]
    notary_auth = ["--keychain-profile", profile, *keychain_args]
    run([*notarytool, "history", *notary_auth, "--output-format", "json"],
        "The notarytool keychain profile could not authenticate. Check the release credentials and Apple service connectivity.")

    app_entitlements = work / "browser.plist"
    jit_entitlements = work / "jit.plist"
    app_entitlements.write_bytes(plistlib.dumps(BROWSER_ENTITLEMENTS))
    jit_entitlements.write_bytes(plistlib.dumps(JIT_ENTITLEMENTS))
    for item in code:
        command = ["/usr/bin/codesign", "--force", "--sign", identity, "--timestamp", *keychain_args]
        if item.kind == "EXECUTE":
            jit_helper = bool(re.search(r"\((?:Aperitif )?(?:GPU|Renderer)\)\.app$", item.path.name))
            options = "runtime,restrict,kill" if jit_helper else "runtime,restrict,kill,library"
            command.extend(("--options", options))
            if item.path == app:
                command.extend(("--entitlements", app_entitlements))
            elif jit_helper:
                command.extend(("--entitlements", jit_entitlements))
        if item.path == item.binary:
            command.extend(("--identifier", item.identifier))
        run([*command, item.path], f"Developer ID signing failed for {item.path.name}.", timeout=600)

    run(["/usr/bin/codesign", "--verify", "--deep", "--strict", "--all-architectures", app],
        "The staging app failed signature verification before notarization.")
    submission = work / "submission.zip"
    mac_zip(app, submission)
    result = run([*notarytool, "submit", submission, *notary_auth, "--output-format", "json",
                  "--wait", "--timeout", "30m"],
                 "Apple notarization did not complete. Inspect notarytool history with the release keychain profile.",
                 timeout=2100)
    response = json.loads(result.stdout)
    require(isinstance(response, dict) and response.get("status") == "Accepted",
            "Apple did not accept the notarization submission. Inspect its notarytool log.")
    run(["/usr/bin/xcrun", "stapler", "staple", app], "Could not staple the Apple notarization ticket.")
    verify_mac(app, code)
    mac_zip(app, output_zip)


def sign_windows(files, credentials):
    signtool, thumbprint, timestamp, scope = credentials
    store = ["/s", "My", "/sm"] if scope == "LocalMachine" else ["/s", "My"]
    for binary in files:
        run([signtool, "sign", *store, "/sha1", thumbprint, "/fd", "SHA256",
             "/tr", timestamp, "/td", "SHA256", binary], f"Authenticode signing failed for {binary.name}.")
    verify_windows(files)


def stage(platform, source, output, architectures, credentials):
    require(output is not None, "Provide a new --output directory for the verified release copy.")
    output = output.expanduser().absolute()
    require(not output.exists() and not is_link(output), "The --output directory must not already exist.")
    output = output.parent.resolve(strict=True) / output.name
    require(not output.is_relative_to(source), "Choose an output directory outside the source release artifact.")
    with tempfile.TemporaryDirectory(prefix=".vanta-sign-", dir=output.parent) as temp:
        work = Path(temp)
        finished = work / "verified"
        finished.mkdir()
        artifact = finished / source.name
        if platform == "macos":
            run(["/usr/bin/ditto", source, artifact], "Could not copy the macOS app to private staging.", timeout=900)
        elif source.is_dir():
            shutil.copytree(source, artifact)
        else:
            shutil.copy2(source, artifact)
        members = inspect(platform, artifact, architectures)
        if platform == "macos":
            sign_mac(artifact, members, credentials, work, finished / (source.stem + ".zip"))
        else:
            sign_windows(members, credentials)
        require(not output.exists() and not is_link(output), "The output path was created during signing.")
        finished.rename(output)
    print("Verified release copy written to the requested output directory.")


def main():
    parser = argparse.ArgumentParser(
        description=__doc__,
        epilog=("macOS uses VANTA_MAC_IDENTITY, VANTA_MAC_TEAM_ID, VANTA_NOTARY_PROFILE, and optional "
                "VANTA_MAC_KEYCHAIN. Windows uses VANTA_WINDOWS_CERT_SHA1, VANTA_WINDOWS_TIMESTAMP_URL, "
                "and optional VANTA_WINDOWS_CERT_STORE. Keep private keys in the release key store."),
    )
    add_target_options(parser)
    parser.add_argument("--output", type=Path, help="new directory for the verified copy and distribution artifacts")
    parser.add_argument("--check-credentials", action="store_true",
                        help="check local release identity and settings without copying, signing or submitting")
    args = parser.parse_args()
    try:
        platform, artifact = target(args)
        inspect(platform, artifact, args.arch)
        credentials = mac_credentials() if platform == "macos" else windows_credentials()
        if args.check_credentials:
            print("Local signing identity and settings verified.")
        else:
            stage(platform, artifact, args.output, args.arch, credentials)
    except (ReleaseError, OSError, RuntimeError, ValueError, struct.error) as error:
        parser.exit(1, f"Release signing failed: {error}\n")


if __name__ == "__main__":
    main()
