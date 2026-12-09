from pathlib import Path
import sys
import unittest
from unittest.mock import patch


sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "release"))
import kernel_release


class KernelReleaseTest(unittest.TestCase):
    def setUp(self):
        self.catalog = {
            "repository": "example/vanta-kernels",
            "kernels": {
                "macos": {
                    "tag": "kernel-159.0.8154.34-r1",
                    "sha256": "a" * 64,
                    "inputs_sha256": kernel_release.kernel_inputs("macos"),
                },
            },
        }

    def test_branding_line_endings_do_not_change_inputs(self):
        branding = kernel_release.PATCH_ROOT / "brand" / "BRANDING"
        read_bytes = Path.read_bytes
        lf = b"PRODUCT_FULLNAME=Test Chromium\nPRODUCT_SHORTNAME=Test Chromium\n"

        def fingerprints(contents):
            def read_with_branding(path):
                return contents if path == branding else read_bytes(path)

            with patch.object(Path, "read_bytes", read_with_branding):
                return {
                    platform: kernel_release.kernel_inputs(platform)
                    for platform in kernel_release.PLATFORMS
                }

        self.assertEqual(fingerprints(lf), fingerprints(lf.replace(b"\n", b"\r\n")))

    def test_android_startup_patch_changes_only_android_inputs(self):
        startup = kernel_release.QUEUE / "android/0001-stopped-package-bootstrap.patch"
        read_bytes = Path.read_bytes
        original = {platform: kernel_release.kernel_inputs(platform) for platform in kernel_release.PLATFORMS}

        def read_updated_patch(path):
            content = read_bytes(path)
            return content + b"\n" if path == startup else content

        with patch.object(Path, "read_bytes", read_updated_patch):
            self.assertNotEqual(original["android"], kernel_release.kernel_inputs("android"))
            self.assertEqual(original["windows"], kernel_release.kernel_inputs("windows"))
            self.assertEqual(original["macos"], kernel_release.kernel_inputs("macos"))

    def test_all_packages_only_registered_platforms(self):
        selection = kernel_release.matrix(self.catalog, "all")["include"]
        self.assertEqual(len(selection), 1)
        self.assertEqual(selection[0]["runner"], "macos-15")
        self.assertEqual(selection[0]["kernel"], "chromium-macos-arm64")
        self.assertTrue(selection[0]["release_url"].endswith("/kernel-159.0.8154.34-r1"))
        self.assertEqual(selection[0]["sha256"], "a" * 64)
        with self.assertRaisesRegex(ValueError, "No published Chromium kernel for windows"):
            kernel_release.matrix(self.catalog, "windows")

    def test_refuses_stale_inputs_or_unpinned_assets(self):
        entry = self.catalog["kernels"]["macos"]
        entry["inputs_sha256"] = "b" * 64
        with self.assertRaisesRegex(ValueError, "Kernel inputs changed"):
            kernel_release.matrix(self.catalog, "macos")
        entry["sha256"] = ""
        with self.assertRaisesRegex(ValueError, "Invalid kernel archive SHA-256"):
            kernel_release.matrix(self.catalog, "macos")
