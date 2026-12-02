#!/usr/bin/env python3
"""Check the structure and, with --signed, the release trust of desktop builds."""

import argparse
from dataclasses import dataclass
import os
from pathlib import Path
import plistlib
import re
import stat
import struct
import subprocess
import sys


ARCHS = ("arm64", "x64")
MAC_ARCH = {"arm64": "arm64", "x64": "x86_64"}
MAC_CPU = {0x0100000C: "arm64", 0x01000007: "x86_64"}
PE_ARCH = {0xAA64: "arm64", 0x8664: "x64"}
REPO = Path(__file__).resolve().parents[2]
CHROMIUM_SOURCE = Path(os.environ.get("CHROMIUM_SRC") or REPO / "vanta-chromium-build/chromium/src").expanduser()
MAC_DEFAULT = CHROMIUM_SOURCE / "out/vanta-macos-arm64/Chromium.app"
MACH_THIN = {bytes.fromhex("cffaedfe"): "<", bytes.fromhex("feedfacf"): ">"}
MACH_FAT = {
    bytes.fromhex("cafebabe"): ">IIIII", bytes.fromhex("bebafeca"): "<IIIII",
    bytes.fromhex("cafebabf"): ">IIQQII", bytes.fromhex("bfbafeca"): "<IIQQII",
}
MAC_BUNDLES = {".app", ".framework", ".xpc", ".appex", ".bundle", ".plugin"}


class ReleaseError(Exception):
    pass


def require(condition, message):
    if not condition:
        raise ReleaseError(message)


def run(argv, message, *, timeout=120):
    # Tool failures can include local identity names and other keychain metadata.
    # Keep diagnostics actionable without emitting raw tool output or commands.
    try:
        result = subprocess.run(argv, capture_output=True, timeout=timeout, check=False)
    except (OSError, subprocess.TimeoutExpired):
        raise ReleaseError(message) from None
    require(result.returncode == 0, message)
    return result


def native(platform):
    return sys.platform == {"macos": "darwin", "windows": "win32"}[platform]


def add_target_options(parser):
    parser.add_argument("--artifact", type=Path, default=os.environ.get("VANTA_RELEASE_ARTIFACT"),
                        help="macOS .app, Windows .exe/.dll, or Windows directory containing chrome.exe")
    parser.add_argument("--platform", choices=("macos", "windows"))
    parser.add_argument("--arch", choices=ARCHS, action="append",
                        help="expected browser architecture, repeat for a universal macOS app")


def target(args):
    artifact = args.artifact
    platform = args.platform
    if platform is None:
        platform = ("macos" if artifact.suffix == ".app" else "windows") if artifact else (
            "macos" if sys.platform == "darwin" else "windows")
    if artifact is None and platform == "macos":
        artifact = MAC_DEFAULT
    require(artifact is not None, "Provide a Windows --artifact.")
    artifact = artifact.expanduser()
    require(not is_link(artifact), "Provide a real release artifact rather than a symlink or junction.")
    return platform, artifact.resolve(strict=True)


def is_link(path):
    # Windows directory junctions are reparse points even when is_symlink()
    # returns false. Do not traverse either when preparing a staging copy.
    try:
        metadata = path.lstat()
    except FileNotFoundError:
        return False
    return (stat.S_ISLNK(metadata.st_mode)
            or bool(getattr(metadata, "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT))


def walk(root, *, bundle_links=False):
    def unreadable(error):
        raise error

    for directory, dirs, files in os.walk(root, onerror=unreadable):
        base = Path(directory)
        for name in sorted(dirs + files):
            path = base / name
            if is_link(path):
                require(bundle_links and not Path(os.readlink(path)).is_absolute()
                        and path.resolve(strict=True).is_relative_to(root),
                        f"Invalid link in release artifact: {path.relative_to(root)}")
                if name in dirs:
                    dirs.remove(name)
            else:
                require(path.is_dir() or path.is_file(), f"Invalid release file: {path.relative_to(root)}")
                yield path


@dataclass(frozen=True)
class MacCode:
    path: Path
    binary: Path
    identifier: str
    kind: str
    arches: tuple


def load_mac_bundle(root, bundle):
    if bundle.suffix == ".framework":
        versions = bundle / "Versions"
        if versions.is_dir():
            current = (versions / "Current").resolve(strict=True)
            require(current.parent == versions and current.is_dir()
                    and [item for item in versions.iterdir() if not is_link(item)] == [current],
                    "Mac release frameworks must have one active version.")
        else:
            current = bundle
        plist, binary_dir = current / "Resources/Info.plist", current
    else:
        plist, binary_dir = bundle / "Contents/Info.plist", bundle / "Contents/MacOS"
    with plist.open("rb") as stream:
        info = plistlib.load(stream)
    require(isinstance(info, dict), f"Invalid Info.plist in {bundle.name}.")
    name, identifier = info.get("CFBundleExecutable"), info.get("CFBundleIdentifier")
    require(isinstance(name, str) and name and Path(name).name == name
            and isinstance(identifier, str) and re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9.-]+", identifier),
            f"Invalid executable or bundle identifier in {bundle.name}.")
    binary = (binary_dir / name).resolve(strict=True)
    require(binary.is_file() and binary.is_relative_to(bundle) and binary.is_relative_to(root),
            f"Invalid Mach-O path in {bundle.name}.")
    return info, binary, identifier


def mach_headers(binary):
    def valid(condition):
        require(condition, f"Invalid or unsupported Mach-O slices in {binary.name}.")

    file_size = binary.stat().st_size
    with binary.open("rb") as stream:
        magic = stream.read(4)
        if magic in MACH_THIN:
            slices = [(None, 0, file_size)]
        elif magic in MACH_FAT:
            fmt = MACH_FAT[magic]
            length = struct.calcsize(fmt)
            count, = struct.unpack(fmt[0] + "I", stream.read(4))
            valid(0 < count <= len(MAC_CPU) and file_size >= 8 + count * length)
            slices = []
            for _ in range(count):
                cpu, _, offset, size, *_ = struct.unpack(fmt, stream.read(length))
                valid(cpu in MAC_CPU and offset >= 8 + count * length and offset <= file_size - size)
                slices.append((cpu, offset, size))
        else:
            return None

        arches, types = set(), set()
        previous_end = 0
        for outer_cpu, offset, size in sorted(slices, key=lambda item: item[1]):
            valid(offset >= previous_end and size >= 32)
            previous_end = offset + size
            stream.seek(offset)
            header = stream.read(32)
            valid(header[:4] in MACH_THIN)
            cpu, _, kind, _, commands_size = struct.unpack_from(MACH_THIN[header[:4]] + "IIIII", header, 4)
            valid(cpu in MAC_CPU and outer_cpu in (None, cpu)
                  and MAC_CPU[cpu] not in arches and commands_size <= size - 32)
            arches.add(MAC_CPU[cpu])
            types.add(kind)
    kinds = {2: "EXECUTE", 6: "DYLIB", 8: "BUNDLE"}
    valid(len(types) == 1 and next(iter(types)) in kinds)
    return arches, kinds[types.pop()]


def inspect_mac(artifact, expected_archs):
    require(native("macos"), "Inspect this app on a macOS release host with Xcode command-line tools.")
    require(artifact.suffix == ".app" and artifact.is_dir(), "Provide a macOS .app bundle.")
    entries = list(walk(artifact, bundle_links=True))
    info, executable, identifier = load_mac_bundle(artifact, artifact)
    version = info.get("CFBundleShortVersionString")
    minimum = info.get("LSMinimumSystemVersion")
    require(info.get("CFBundlePackageType") == "APPL" and isinstance(version, str) and version
            and isinstance(minimum, str) and re.fullmatch(r"[0-9]+(?:\.[0-9]+){1,2}", minimum),
            "Missing or invalid macOS app version, deployment target, or package type.")
    main_header = mach_headers(executable)
    require(main_header and main_header[1] == "EXECUTE", "The main binary must be Mach-O executable code.")
    arches = main_header[0]
    require(not expected_archs or arches == {MAC_ARCH[item] for item in expected_archs},
            "App Mach-O slices do not match --arch.")
    for arch in sorted(arches):
        result = run(["/usr/bin/xcrun", "vtool", "-arch", arch, "-show-build", executable],
                     "Cannot read the macOS Mach-O deployment target.")
        output = result.stdout.decode()
        require(re.search(r"(?m)^\s*platform MACOS\s*$", output)
                and re.search(r"(?m)^\s*minos " + re.escape(minimum) + r"\s*$", output),
                "Info.plist and Mach-O must agree on the macOS deployment target.")
    packages = {executable: (artifact, identifier)}
    for entry in entries:
        if entry.is_dir() and entry.suffix in MAC_BUNDLES:
            _, binary, bundle_identifier = load_mac_bundle(artifact, entry)
            require(binary not in packages, "A nested bundle reuses another Mach-O executable.")
            packages[binary] = (entry, bundle_identifier)

    code = []
    for entry in entries:
        if not entry.is_file():
            continue
        parsed = main_header if entry == executable else mach_headers(entry)
        if parsed is None:
            require(entry not in packages, f"Missing Mach-O executable at {entry.name}.")
            continue
        entry_arches, kind = parsed
        require(arches <= entry_arches, f"Missing app architecture in {entry.name}.")
        member, member_identifier = packages.get(entry, (entry, entry.name))
        code.append(MacCode(member, entry, member_identifier, kind, tuple(sorted(entry_arches))))

    require({path for path, _ in packages.values()} <= {item.path for item in code},
            "A macOS code bundle has no supported Mach-O binary.")
    code.sort(key=lambda item: (-len(item.path.parts), str(item.path)))
    print(f"macOS structure OK: {identifier} {version}, {'/'.join(sorted(arches))}, "
          f"min macOS {minimum}, {len(code)} code items.", flush=True)
    return code


def inspect_pe(binary):
    def verify(condition):
        require(condition, f"Invalid Windows PE32+ executable or DLL: {binary.name}.")

    size = binary.stat().st_size
    with binary.open("rb") as stream:
        dos = stream.read(64)
        verify(len(dos) == 64 and dos[:2] == b"MZ")
        offset, = struct.unpack_from("<I", dos, 60)
        verify(64 <= offset <= size - 24)
        stream.seek(offset)
        header = stream.read(24)
        verify(header[:4] == b"PE\0\0")
        machine, section_count, _, _, _, optional_size, flags = struct.unpack_from("<HHIIIHH", header, 4)
        verify(machine in PE_ARCH and 0 < section_count <= 96 and optional_size >= 112
               and offset + 24 + optional_size + 40 * section_count <= size
               and bool(flags & 0x0002) and bool(flags & 0x2000) == (binary.suffix.lower() == ".dll"))
        optional = stream.read(optional_size)
        magic, = struct.unpack_from("<H", optional)
        header_size, = struct.unpack_from("<I", optional, 60)
        subsystem, = struct.unpack_from("<H", optional, 68)
        verify(magic == 0x020B and subsystem in (2, 3)
               and offset + 24 + optional_size + 40 * section_count <= header_size <= size)
        for _ in range(section_count):
            section = stream.read(40)
            raw_size, raw_offset = struct.unpack_from("<II", section, 16)
            verify(raw_size == 0 or header_size <= raw_offset <= size - raw_size)
    return PE_ARCH[machine]


def inspect_windows(artifact, expected_archs):
    def is_pe(path):
        return path.is_file() and path.suffix.lower() in (".exe", ".dll")

    if artifact.is_dir():
        files = [entry for entry in walk(artifact) if is_pe(entry)]
        browser = artifact / "chrome.exe"
        require(browser in files, "A Windows release directory must contain chrome.exe.")
    else:
        require(is_pe(artifact), "Provide a Windows .exe, .dll, or release directory.")
        files = [artifact]
        browser = artifact
    main_arch = inspect_pe(browser)
    require(not expected_archs or set(expected_archs) == {main_arch}, "Windows architecture does not match --arch.")
    for entry in files:
        if entry != browser:
            inspect_pe(entry)
    print(f"Windows structure OK: {main_arch}, {len(files)} PE32+ file(s).", flush=True)
    return sorted(files)


def team_id():
    team = os.environ.get("VANTA_MAC_TEAM_ID", "")
    require(re.fullmatch(r"[A-Z0-9]{10}", team), "Set VANTA_MAC_TEAM_ID to the expected Developer ID team.")
    return team


def verify_mac(artifact, code):
    description = run(["/usr/bin/codesign", "--display", "--verbose=4", artifact],
                      "The macOS artifact lacks a readable Developer ID Application signature.")
    require(re.search(rb"(?m)^Authority=Developer ID Application:", description.stderr),
            "The macOS artifact lacks a Developer ID Application signature (a linker ad hoc signature is insufficient).")
    team = team_id()
    requirement = (f'anchor apple generic and certificate leaf[subject.OU] = "{team}" '
                   'and certificate 1[field.1.2.840.113635.100.6.2.6] exists '
                   'and certificate leaf[field.1.2.840.113635.100.6.1.13] exists')
    run(["/usr/bin/codesign", "--verify", "--deep", "--strict", "--all-architectures", artifact],
        "The macOS app or nested code signature failed strict verification.")
    for item in code:
        run(["/usr/bin/codesign", "--verify", "--strict", "--all-architectures", "-R", requirement, item.path],
            f"Developer ID chain or publisher verification failed for {item.path.name}.")
        for arch in item.arches:
            result = run(["/usr/bin/codesign", "--display", "--verbose=4", "--arch", arch, item.path],
                         f"Could not inspect the signature for {item.path.name} ({arch}).")
            require(re.search(rb"(?m)^Timestamp=\S", result.stderr),
                    f"Secure signature timestamp missing from {item.path.name} ({arch}).")
            if item.kind == "EXECUTE":
                require(re.search(rb"flags=0x[0-9a-f]+\([^)]*\bruntime\b", result.stderr),
                        f"Hardened Runtime is absent from {item.path.name} ({arch}).")
                result = run(["/usr/bin/codesign", "--display", "--entitlements", "-", "--xml", "--arch", arch, item.path],
                             f"Could not inspect entitlements for {item.path.name} ({arch}).")
                if result.stdout.strip():
                    entitlements = plistlib.loads(result.stdout)
                    require(isinstance(entitlements, dict) and not entitlements.get("com.apple.security.get-task-allow"),
                            f"Debug entitlements are present in {item.path.name} ({arch}).")
    run(["/usr/bin/xcrun", "stapler", "validate", artifact], "The notarization ticket is missing or invalid.")
    policy = Path("/usr/bin/syspolicy_check")
    assess = [policy, "distribution"] if policy.is_file() else ["/usr/sbin/spctl", "--assess", "--type", "execute"]
    run([*assess, artifact], "The macOS app failed Gatekeeper distribution assessment.")
    print("macOS Developer ID, Hardened Runtime, secure timestamps and stapled notarization verified.")


def windows_thumbprint():
    thumbprint = os.environ.get("VANTA_WINDOWS_CERT_SHA1", "").upper()
    require(re.fullmatch(r"[0-9A-F]{40}", thumbprint),
            "Set VANTA_WINDOWS_CERT_SHA1 to the publisher certificate store thumbprint.")
    return thumbprint


def windows_tools():
    require(native("windows"), "Authenticode requires a native Windows release host and Windows SDK SignTool.")
    # On Windows shutil.which may prefer the working directory. Release tools
    # come from absolute SDK PATH entries or the Windows system directory.
    sdk_paths = (Path(entry.strip('"')) for entry in os.get_exec_path())
    signtool = next((path / "signtool.exe" for path in sdk_paths
                     if path.is_absolute() and (path / "signtool.exe").is_file()), None)
    powershell = Path(os.environ.get("SystemRoot", "")) / "System32/WindowsPowerShell/v1.0/powershell.exe"
    require(signtool and powershell.is_absolute() and powershell.is_file(),
            "Add Windows SDK signtool.exe to PATH and install Windows PowerShell.")
    return signtool, powershell


def powershell(executable, script, message, **values):
    # The script is static. Untrusted path strings remain environment values.
    try:
        result = subprocess.run([executable, "-NoLogo", "-NoProfile", "-NonInteractive", "-Command", script],
                                env={**os.environ, **values}, capture_output=True, timeout=60, check=False)
    except (OSError, subprocess.TimeoutExpired):
        raise ReleaseError(message) from None
    require(result.returncode == 0, message)


def verify_windows(files):
    signtool, shell = windows_tools()
    thumbprint = windows_thumbprint()
    for binary in files:
        run([signtool, "verify", "/pa", "/all", "/tw", binary],
            f"Authenticode trust or timestamp verification failed for {binary.name}.")
        powershell(shell, """
            $ErrorActionPreference = 'Stop'
            $signature = Get-AuthenticodeSignature -LiteralPath $env:VANTA_VERIFY_FILE
            if ($signature.Status -ne 'Valid' -or $signature.SignatureType -ne 'Authenticode' -or
                $signature.SignerCertificate.Thumbprint -ne $env:VANTA_WINDOWS_CERT_SHA1 -or
                !$signature.TimeStamperCertificate) { exit 1 }
        """, f"Publisher or embedded timestamp mismatch for {binary.name}.",
                   VANTA_VERIFY_FILE=str(binary), VANTA_WINDOWS_CERT_SHA1=thumbprint)
    print(f"Windows Authenticode, publisher and timestamp verified for {len(files)} file(s).")


def inspect(platform, artifact, expected_archs):
    return (inspect_mac(artifact, expected_archs) if platform == "macos"
            else inspect_windows(artifact, expected_archs))


def main():
    parser = argparse.ArgumentParser(
        description=__doc__,
        epilog="Use VANTA_MAC_TEAM_ID or VANTA_WINDOWS_CERT_SHA1 to pin the expected release publisher.",
    )
    add_target_options(parser)
    modes = parser.add_mutually_exclusive_group()
    modes.add_argument("--preflight", action="store_true", help="only check the artifact structure (default)")
    modes.add_argument("--signed", action="store_true", help="also require native trust and notarization/timestamp checks")
    args = parser.parse_args()
    try:
        platform, artifact = target(args)
        members = inspect(platform, artifact, args.arch)
        if args.signed:
            if platform == "macos":
                verify_mac(artifact, members)
            else:
                verify_windows(members)
    except (ReleaseError, OSError, RuntimeError, ValueError, struct.error) as error:
        parser.exit(1, f"Release verification failed: {error}\n")


if __name__ == "__main__":
    main()
