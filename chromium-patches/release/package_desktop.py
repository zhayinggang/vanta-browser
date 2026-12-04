#!/usr/bin/env python3
"""Package the desktop app, its daemon and Chromium as a ZIP and an installer."""

import argparse
import json
import os
from pathlib import Path
import plistlib
import shutil
import subprocess
import tempfile

from build import OUT
from verify import ReleaseError, inspect_mac, inspect_windows, native


ROOT = Path(__file__).resolve().parents[2]
DESKTOP = ROOT / "desktop"
ELECTRON = DESKTOP / "node_modules/electron/dist"
DAEMON = DESKTOP / "daemon/target/release"
ARCH = {"windows": "x64", "macos": "arm64"}

WINDOWS_LAUNCHER = r"""@echo off
icacls "%~dp0resources\kernel" /grant "*S-1-15-2-1:(OI)(CI)(RX)" "*S-1-15-2-2:(OI)(CI)(RX)" /T /Q
if errorlevel 1 (
    echo Could not grant Chromium's sandbox access to the bundled runtime.
    pause
    exit /b 1
)
start "" "%~dp0Vexel.exe"
"""


def run(*args):
    subprocess.run(args, check=True)


def copy_app(resources, daemon_name):
    (resources / "default_app.asar").unlink(missing_ok=True)
    app = resources / "app"
    app.mkdir()
    for directory in ("dist", "dist-electron"):
        shutil.copytree(DESKTOP / directory, app / directory)
    if (DESKTOP / "assets").is_dir():
        shutil.copytree(DESKTOP / "assets", app / "assets")
    for entry in ("dist/index.html", "dist-electron/main.js", "dist-electron/preload.js"):
        if not (app / entry).is_file():
            raise ValueError(f"Missing Electron entry point: {entry}")
    shutil.copy2(DESKTOP / "package.json", app / "package.json")
    shutil.copy2(DAEMON / daemon_name, resources / daemon_name)


def package_windows(stage, chromium, archive):
    compiler = shutil.which("ISCC.exe")
    if not compiler:
        raise ValueError("Install Inno Setup 6.3 or later and add ISCC.exe to PATH")

    app = stage / "Vexel"
    shutil.copytree(ELECTRON, app)
    (app / "electron.exe").rename(app / "Vexel.exe")
    resources = app / "resources"
    copy_app(resources, "vanta-daemon.exe")

    # Chromium's own installer target archives its complete, versioned runtime.
    tar = Path(os.environ["SystemRoot"]) / "System32/tar.exe"
    run(tar, "-xf", chromium / "chrome.7z", "-C", stage)
    kernel = resources / "kernel"
    (stage / "Chrome-bin").rename(kernel)
    inspect_windows(kernel, [ARCH["windows"]])
    for entry in ("chrome.dll", "icudtl.dat", "Locales/en-US.pak"):
        if not any(kernel.glob(f"*/{entry}")):
            raise ValueError(f"Chromium archive is missing {entry}")

    (app / "Start Vexel.cmd").write_bytes(WINDOWS_LAUNCHER.replace("\n", "\r\n").encode("ascii"))
    shutil.make_archive(str(archive.with_suffix("")), "zip", stage, app.name)
    installer = archive.with_name(f"{archive.stem}-setup.exe")
    version = json.loads((DESKTOP / "package.json").read_text(encoding="utf-8"))["version"]
    setup_icon = DESKTOP / "assets/vexel-console.ico"
    run(compiler, "/Qp", f"/O{stage}", f"/F{installer.stem}", f"/DVantaAppDir={app}",
        f"/DVantaVersion={version}", f"/DVexelIcon={setup_icon}",
        Path(__file__).with_name("windows-setup.iss"))
    return archive, installer


def package_macos(stage, chromium, archive):
    image_contents = stage / "image"
    image_contents.mkdir()
    app = image_contents / "Vexel.app"
    run("ditto", ELECTRON / "Electron.app", app)
    contents = app / "Contents"
    resources = contents / "Resources"
    copy_app(resources, "vanta-daemon")
    for notice in ("LICENSE", "LICENSES.chromium.html"):
        shutil.copy2(ELECTRON / notice, resources / notice)
    console_icns = DESKTOP / "assets/vexel-console.icns"
    if console_icns.is_file():
        shutil.copy2(console_icns, resources / "vexel-console.icns")

    plist = contents / "Info.plist"
    info = plistlib.loads(plist.read_bytes())
    (contents / "MacOS" / info["CFBundleExecutable"]).rename(contents / "MacOS/Vexel")
    version = json.loads((DESKTOP / "package.json").read_text(encoding="utf-8"))["version"]
    info.update(CFBundleExecutable="Vexel", CFBundleName="Vexel", CFBundleDisplayName="Vexel",
                CFBundleIdentifier="com.vanta.desktop", CFBundleShortVersionString=version,
                CFBundleVersion=version)
    if console_icns.is_file():
        info["CFBundleIconFile"] = "vexel-console.icns"
    plist.write_bytes(plistlib.dumps(info))

    kernel = resources / "kernel/Chromium.app"
    kernel.parent.mkdir()
    run("ditto", chromium / "Chromium.app", kernel)
    browser_icns = ROOT / "chromium-patches/brand/app.icns"
    if browser_icns.is_file() and (kernel / "Contents/Resources").is_dir():
        shutil.copy2(browser_icns, kernel / "Contents/Resources/app.icns")
    kernel_plist = kernel / "Contents/Info.plist"
    if kernel_plist.is_file():
        kinfo = plistlib.loads(kernel_plist.read_bytes())
        kinfo["CFBundleDisplayName"] = "Vexel Browser"
        kinfo["CFBundleName"] = "Vexel Browser"
        kernel_plist.write_bytes(plistlib.dumps(kinfo))
    inspect_mac(kernel, [ARCH["macos"]])
    for binary in (contents / "MacOS/Vexel", resources / "vanta-daemon"):
        run("xcrun", "lipo", binary, "-verify_arch", ARCH["macos"])
    for bundle in (kernel, app):
        run("codesign", "--force", "--deep", "--sign", "-", "--preserve-metadata=entitlements", bundle)
        run("codesign", "--verify", "--deep", "--strict", bundle)
    run("ditto", "-c", "-k", "--sequesterRsrc", "--keepParent", app, archive)

    (image_contents / "Applications").symlink_to("/Applications")
    disk_image = archive.with_suffix(".dmg")
    run("hdiutil", "create", "-volname", "Vexel", "-srcfolder", image_contents,
        "-fs", "HFS+", "-format", "UDZO", disk_image)
    run("hdiutil", "verify", "-quiet", disk_image)
    return archive, disk_image


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("platform", choices=ARCH)
    parser.add_argument("--chromium-out", type=Path, help="defaults to CHROMIUM_SRC/out/vanta-release")
    parser.add_argument("--output", type=Path, help="directory for the ZIP and installer")
    args = parser.parse_args()
    if not native(args.platform):
        parser.error(f"Package on a native {args.platform} runner")
    chromium = args.chromium_out
    if chromium is None:
        src = os.environ.get("CHROMIUM_SRC")
        if not src:
            parser.error("Set CHROMIUM_SRC or pass --chromium-out")
        chromium = Path(src) / OUT

    name = f"vanta-{args.platform}-{ARCH[args.platform]}"
    output = (args.output or ROOT / "dist-package" / name).resolve()
    try:
        output.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(prefix="vanta-package-", dir=output) as tmp:
            stage = Path(tmp)
            archive = stage / f"{name}.zip"
            package = package_windows if args.platform == "windows" else package_macos
            artifacts = package(stage, chromium.resolve(), archive)
            for artifact in artifacts:
                if not artifact.is_file() or not artifact.stat().st_size:
                    raise ValueError(f"Missing package: {artifact.name}")
            for artifact in artifacts:
                artifact.replace(output / artifact.name)
                print(f"Packaged {output / artifact.name}", flush=True)
    except (OSError, ValueError, ReleaseError, subprocess.CalledProcessError) as exc:
        parser.exit(1, f"{exc}\n")


if __name__ == "__main__":
    main()
