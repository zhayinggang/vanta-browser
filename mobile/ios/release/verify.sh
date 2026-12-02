#!/bin/sh
# Uses the Python bundled with Xcode's command-line tools to read typed plists.
exec /usr/bin/python3 - "$0" "$@" <<'PY'
import argparse
import datetime
import hashlib
import os
from pathlib import Path
import plistlib
import re
import subprocess
import sys
import tempfile
from typing import NamedTuple
import zipfile


UUID_PATTERN = r"[0-9A-Fa-f]{8}(?:-[0-9A-Fa-f]{4}){3}-[0-9A-Fa-f]{12}"


class VerificationError(Exception):
    pass


class SigningSettings(NamedTuple):
    team: str
    bundle_id: str
    profile_uuid: str
    identity: str


def require(condition, message):
    if not condition:
        raise VerificationError(message)


def run(command, message, log=None):
    if log is None:
        result = subprocess.run(command, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
    else:
        with log.open("wb") as output:
            result = subprocess.run(command, stdout=output, stderr=subprocess.STDOUT)
    require(result.returncode == 0, message)
    return result.stdout


def read_plist(path):
    try:
        with path.open("rb") as source:
            return plistlib.load(source)
    except (OSError, ValueError, plistlib.InvalidFileException):
        raise VerificationError(f"Missing or invalid property list: {path.name}")


def env(name):
    value = os.environ.get(name, "").strip()
    require(value, f"Set {name} for this mode.")
    return value


def signed_settings(expected_bundle_id):
    team = env("VANTA_DEVELOPMENT_TEAM")
    profile_path = Path(env("VANTA_PROVISIONING_PROFILE")).expanduser().resolve()
    require(re.fullmatch(r"[A-Z0-9]{10}", team), "Use a valid Apple Developer team ID.")
    profile = decode_profile(profile_path)

    expiration = profile.get("ExpirationDate")
    require(
        isinstance(expiration, datetime.datetime) and expiration > datetime.datetime.utcnow(),
        "The supplied provisioning profile has expired.",
    )
    entitlements = profile.get("Entitlements", {})
    require(
        team in profile.get("TeamIdentifier", [])
        and team == entitlements.get("com.apple.developer.team-identifier")
        and "iOS" in profile.get("Platform", [])
        and not profile.get("ProvisionedDevices")
        and not profile.get("ProvisionsAllDevices")
        and entitlements.get("get-task-allow") is False,
        "Use an App Store distribution provisioning profile for the selected iOS team.",
    )
    identifier = entitlements.get("application-identifier", "")
    prefix, _, bundle_id = identifier.partition(".")
    require(
        prefix in profile.get("ApplicationIdentifierPrefix", [])
        and re.fullmatch(r"[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)+", bundle_id)
        and (expected_bundle_id is None or expected_bundle_id == bundle_id),
        "Use an explicit distribution profile matching the release bundle ID.",
    )
    uuid = profile.get("UUID", "")
    require(re.fullmatch(UUID_PATTERN, uuid), "The provisioning profile UUID is invalid.")

    certificates = {hashlib.sha1(cert).hexdigest().upper() for cert in profile["DeveloperCertificates"]}
    identities = run(
        ["/usr/bin/security", "find-identity", "-v", "-p", "codesigning"],
        "Could not enumerate valid signing identities.",
    ).decode()
    matches = re.findall(r'\b([A-F0-9]{40})\s+"Apple Distribution:', identities)
    identity = next((match for match in matches if match in certificates), None)
    require(identity, "Install an Apple Distribution identity with its private key that matches the profile.")
    return SigningSettings(team, bundle_id, uuid, identity)


def decode_profile(path):
    try:
        return plistlib.loads(run(
            ["/usr/bin/security", "cms", "-D", "-i", str(path)],
            "Could not decode the App Store provisioning profile.",
        ))
    except (ValueError, plistlib.InvalidFileException):
        raise VerificationError("The App Store provisioning profile is invalid.")


def asc_options():
    key_id = env("VANTA_ASC_KEY_ID")
    issuer = env("VANTA_ASC_ISSUER_ID")
    key_path = Path(env("VANTA_ASC_KEY_PATH")).expanduser().resolve()
    require(
        re.fullmatch(r"[A-Z0-9]{10}", key_id)
        and re.fullmatch(UUID_PATTERN, issuer)
        and key_path.is_file() and os.access(key_path, os.R_OK),
        "Provide a valid App Store Connect team API key ID, issuer ID and readable .p8 key.",
    )
    return ["--api-key", key_id, "--api-issuer", issuer, "--p8-file-path", str(key_path)]


def verify_binary(binary, minimum_version):
    architectures = run(
        ["xcrun", "lipo", "-archs", str(binary)],
        "Could not inspect the archived executable architecture.",
    ).decode().split()
    require(architectures == ["arm64"], "Expected the iOS arm64 device architecture.")
    build_version = run(
        ["xcrun", "vtool", "-show-build", str(binary)],
        "Could not inspect the archived Mach-O platform.",
    ).decode()
    require(
        re.search(r"^\s*platform IOS\s*$", build_version, re.MULTILINE)
        and re.search(r"^\s*minos " + re.escape(minimum_version) + r"\s*$", build_version, re.MULTILINE),
        "Expected the device iOS Mach-O platform and deployment target.",
    )


def verify_privacy(app, binary):
    privacy = read_plist(app / "PrivacyInfo.xcprivacy")
    require(isinstance(privacy.get("NSPrivacyTracking"), bool), "The privacy manifest needs a tracking declaration.")
    reasons = {entry["NSPrivacyAccessedAPIType"]: entry["NSPrivacyAccessedAPITypeReasons"]
               for entry in privacy.get("NSPrivacyAccessedAPITypes", [])}
    require(
        "CA92.1" in reasons.get("NSPrivacyAccessedAPICategoryUserDefaults", [])
        and "C617.1" in reasons.get("NSPrivacyAccessedAPICategoryFileTimestamp", []),
        "The privacy manifest is missing the app's required-reason API disclosures.",
    )
    imports = run(["xcrun", "nm", "-um", str(binary)], "Could not inspect required-reason API imports.").decode()
    if re.search(r"\b_(f)?stat(v)?fs\b", imports) and not reasons.get("NSPrivacyAccessedAPICategoryDiskSpace"):
        # SQLite VFS uses these APIs for filesystem and locking detection. That use is distinct from a free-space check.
        print("Privacy review: linked SQLite uses statfs/fstatfs for filesystem locking. "
              "Confirm its required-reason API treatment during App Store Connect validation.")


def verify_app(app, archive_info, expected_bundle_id, signed):
    info = read_plist(app / "Info.plist")
    bundle_id = info.get("CFBundleIdentifier")
    require(
        info.get("CFBundlePackageType") == "APPL"
        and isinstance(bundle_id, str)
        and re.fullmatch(r"[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)+", bundle_id)
        and (expected_bundle_id is None or bundle_id == expected_bundle_id),
        "Invalid archive application bundle identity.",
    )
    for key in ("CFBundleIdentifier", "CFBundleShortVersionString", "CFBundleVersion"):
        require(info.get(key) == archive_info.get(key), f"Archive metadata disagrees with app {key}.")
    version = info.get("CFBundleShortVersionString", "")
    build = info.get("CFBundleVersion", "")
    require(re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", version), "Invalid release version number.")
    require(re.fullmatch(r"[0-9]+(?:\.[0-9]+){0,2}", build), "Invalid App Store build number.")
    require(
        info.get("CFBundleSupportedPlatforms") == ["iPhoneOS"] and info.get("DTPlatformName") == "iphoneos",
        "Expected an iPhoneOS archive.",
    )
    minimum = info.get("MinimumOSVersion", "")
    require(minimum == "16.0", "The archived application must retain the iOS 16.0 deployment target.")
    sdk = re.fullmatch(r"iphoneos([0-9]+)(?:\.[0-9]+)*", info.get("DTSDKName", ""))
    require(sdk and int(sdk[1]) >= 26, "App Store Connect requires the iOS 26 SDK or newer.")
    require(
        any(key in info for key in ("UILaunchScreen", "UILaunchStoryboardName", "UILaunchStoryboards", "UILaunchScreens")),
        "The archived app needs a launch screen configuration.",
    )
    require(
        info.get("CFBundleIcons", {}).get("CFBundlePrimaryIcon", {}).get("CFBundleIconName") == "AppIcon"
        and (app / "Assets.car").is_file(),
        "The archived app is missing its compiled AppIcon.",
    )
    ats = info.get("NSAppTransportSecurity", {})
    require(
        not any(ats.get(key) for key in (
            "NSAllowsArbitraryLoads", "NSAllowsArbitraryLoadsInWebContent", "NSAllowsArbitraryLoadsForMedia",
        ))
        and not any(domain.get("NSExceptionAllowsInsecureHTTPLoads") for domain in
                    ats.get("NSExceptionDomains", {}).values()),
        "The release app contains a broad or insecure App Transport Security exception.",
    )
    if "ITSAppUsesNonExemptEncryption" in info:
        require(isinstance(info["ITSAppUsesNonExemptEncryption"], bool), "The encryption declaration must be a boolean.")
    else:
        print("Export compliance: complete the applicable encryption questionnaire in App Store Connect.")

    executable = info.get("CFBundleExecutable", "")
    require(Path(executable).name == executable and (app / executable).is_file(), "Missing application executable.")
    binary = app / executable
    verify_binary(binary, minimum)
    verify_privacy(app, binary)
    require(not list(app.rglob("*.xctest")), "The release archive contains a test bundle.")
    require(not list(app.rglob("*.xcframework")), "The app contains an unprocessed XCFramework.")
    if not signed:
        require(
            not (app / "embedded.mobileprovision").exists() and not (app / "_CodeSignature").exists(),
            "Expected a local unsigned archive.",
        )
    return version, build


def verify_signature(app, signing, work):
    team, bundle_id, profile_uuid, identity = signing
    profile = decode_profile(app / "embedded.mobileprovision")
    require(profile.get("UUID") == profile_uuid, "The signed app embeds an unexpected provisioning profile.")
    run(
        ["/usr/bin/codesign", "--verify", "--deep", "--strict", str(app)],
        "Code-signature verification failed.",
    )
    with tempfile.TemporaryDirectory(dir=work) as temporary:
        prefix = Path(temporary) / "signing-cert"
        run(
            ["/usr/bin/codesign", "-d", "--extract-certificates", str(prefix), str(app)],
            "Could not extract the app distribution signing certificate.",
        )
        try:
            digest = hashlib.sha1(Path(f"{prefix}0").read_bytes()).hexdigest().upper()
        except OSError:
            raise VerificationError("Could not read the app distribution signing certificate.")
        require(digest == identity, "The app was signed with an unexpected distribution identity.")

    try:
        entitlements = plistlib.loads(run(
            ["/usr/bin/codesign", "-d", "--entitlements", "-", "--xml", str(app)],
            "Could not read the app signature entitlements.",
        ))
    except (ValueError, plistlib.InvalidFileException):
        raise VerificationError("The signed app's entitlements are invalid.")
    permitted = profile.get("Entitlements", {})
    require(
        entitlements.get("get-task-allow", False) is False
        and entitlements.get("com.apple.developer.team-identifier") == team
        and entitlements.get("application-identifier") == permitted.get("application-identifier")
        and entitlements["application-identifier"].endswith("." + bundle_id),
        "The release signature has a debug or mismatched team/app entitlement.",
    )
    require(
        not any(key.startswith("com.apple.developer.web-browser-engine.") for key in entitlements),
        "The local WebKit app must omit alternative browser engine entitlements.",
    )


def export_ipa(archive, signing, work):
    team, bundle_id, uuid, identity = signing
    options_path = work / "ExportOptions.plist"
    with options_path.open("wb") as output:
        plistlib.dump({
            "method": "app-store-connect",
            "destination": "export",
            "teamID": team,
            "signingStyle": "manual",
            "signingCertificate": identity,
            "provisioningProfiles": {bundle_id: uuid},
            "manageAppVersionAndBuildNumber": False,
        }, output)
    export = work / "export"
    run(
        ["xcodebuild", "-exportArchive", "-archivePath", str(archive), "-exportPath", str(export),
         "-exportOptionsPlist", str(options_path)],
        "Local App Store export failed. Check the installed signing profile and private export log.",
        work / "export.log",
    )
    ipas = list(export.glob("*.ipa"))
    require(len(ipas) == 1, "Expected one locally exported IPA.")
    return ipas[0]


def main():
    parser = argparse.ArgumentParser(
        prog="verify.sh",
        description="Verify an unsigned arm64 archive, or explicitly verify a signed App Store build.",
        epilog=(
            "--signed requires VANTA_DEVELOPMENT_TEAM and VANTA_PROVISIONING_PROFILE "
            "(path to a copy of the installed App Store profile). --testflight also requires "
            "VANTA_ASC_KEY_ID, VANTA_ASC_ISSUER_ID and VANTA_ASC_KEY_PATH. "
            "VANTA_BUNDLE_ID can assert the expected bundle ID in any mode. "
            "The App Store Connect mode validates the IPA without uploading a build."
        ),
    )
    modes = parser.add_mutually_exclusive_group()
    modes.add_argument("--signed", action="store_true", help="verify a signed archive and export an IPA locally")
    modes.add_argument("--testflight", action="store_true", help="also validate the IPA with App Store Connect")
    options = parser.parse_args(sys.argv[2:])

    expected_bundle_id = os.environ.get("VANTA_BUNDLE_ID") or None
    signing = signed_settings(expected_bundle_id) if options.signed or options.testflight else None
    authentication = asc_options() if options.testflight else None

    os.umask(0o077)
    work = Path(tempfile.mkdtemp(prefix="vanta-ios-release."))
    print(f"Verification artifacts (private): {work}", flush=True)
    ios = Path(sys.argv[1]).resolve().parents[1]
    archive = work / "Vanta.xcarchive"
    arguments = [
        "xcodebuild", "-project", str(ios / "Vanta.xcodeproj"), "-scheme", "Vanta",
        "-configuration", "Release", "-destination", "generic/platform=iOS", "-archivePath",
        str(archive), "-derivedDataPath", str(work / "DerivedData"),
    ]
    if signing:
        team, bundle_id, uuid, identity = signing
        arguments += [
            "CODE_SIGN_STYLE=Manual", f"DEVELOPMENT_TEAM={team}", f"CODE_SIGN_IDENTITY={identity}",
            f"PRODUCT_BUNDLE_IDENTIFIER={bundle_id}", f"PROVISIONING_PROFILE_SPECIFIER={uuid}",
        ]
    else:
        arguments += ["CODE_SIGNING_ALLOWED=NO", "CODE_SIGNING_REQUIRED=NO"]
    run(arguments + ["archive"], "Xcode archive failed. See archive.log in the private artifact directory.",
        work / "archive.log")

    archive_info = read_plist(archive / "Info.plist").get("ApplicationProperties", {})
    require(archive_info.get("ApplicationPath") == "Applications/Vanta.app", "Unexpected archive product path.")
    app = archive / "Products/Applications/Vanta.app"
    version, build = verify_app(app, archive_info, expected_bundle_id, signing is not None)
    print(f"Archive verified (iOS arm64, version {version}, build {build}).", flush=True)
    if signing:
        verify_signature(app, signing, work)
        ipa = export_ipa(archive, signing, work)
        with zipfile.ZipFile(ipa) as payload:
            exported = plistlib.loads(payload.read("Payload/Vanta.app/Info.plist"))
        require(
            exported.get("CFBundleIdentifier") == signing.bundle_id
            and exported.get("CFBundleShortVersionString") == version
            and exported.get("CFBundleVersion") == build,
            "The exported IPA does not contain the requested app version and build.",
        )
        print("Apple Distribution signature, entitlements and local App Store IPA verified.", flush=True)
        if authentication:
            run(
                ["xcrun", "altool", "--validate-app", str(ipa)] + authentication,
                "App Store Connect rejected validation. Check the app record, build number, API access and private validation log.",
                work / "testflight-validation.log",
            )
            print("App Store Connect validated the build for distribution.")


try:
    main()
except VerificationError as error:
    print(f"Release verification failed. {error}", file=sys.stderr)
    sys.exit(1)
except (KeyError, OSError, TypeError, ValueError, zipfile.BadZipFile):
    print("Release verification failed. Check the archived metadata or local Xcode tools.", file=sys.stderr)
    sys.exit(1)
PY
