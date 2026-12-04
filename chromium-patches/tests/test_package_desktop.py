from contextlib import redirect_stderr, redirect_stdout
from io import StringIO
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch


sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "release"))
import package_desktop


class DesktopPackagingTest(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)

    def test_publishes_both_outputs_for_each_platform(self):
        targets = {
            "macos": ("vanta-macos-arm64", ".dmg"),
            "windows": ("vanta-windows-x64", "-setup.exe"),
        }
        for platform, (name, installer_suffix) in targets.items():
            with self.subTest(platform=platform):
                def package(stage, chromium_out, archive):
                    installer = stage / f"{name}{installer_suffix}"
                    archive.write_bytes(b"test archive")
                    installer.write_bytes(b"test installer")
                    return archive, installer

                self.run_packager(platform, package)
                self.assertEqual((self.root / f"{name}.zip").read_bytes(), b"test archive")
                self.assertEqual((self.root / f"{name}{installer_suffix}").read_bytes(), b"test installer")

    def test_keeps_previous_archive_when_installer_build_is_incomplete(self):
        previous = self.root / "vanta-macos-arm64.zip"
        previous.write_bytes(b"previous archive")

        def package(stage, chromium_out, archive):
            archive.write_bytes(b"new archive")
            return archive, archive.with_suffix(".dmg")

        errors = StringIO()
        with redirect_stderr(errors), self.assertRaises(SystemExit) as raised:
            self.run_packager("macos", package)
        self.assertEqual(raised.exception.code, 1)
        self.assertIn("Missing package: vanta-macos-arm64.dmg", errors.getvalue())
        self.assertEqual(previous.read_bytes(), b"previous archive")

    def run_packager(self, platform, package):
        argv = ["package_desktop.py", platform, "--chromium-out", str(self.root), "--output", str(self.root)]
        with patch.object(sys, "argv", argv), patch.object(package_desktop, "native", return_value=True), \
                patch.object(package_desktop, f"package_{platform}", package), redirect_stdout(StringIO()):
            package_desktop.main()
