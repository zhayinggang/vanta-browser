import tempfile
import unittest
from pathlib import Path
from desktop_build import build, build_args, check_hooks, pinned_revision, preflight, verify_blobs

class AccountBuildTests(unittest.TestCase):
    def test_account_patch_applies_and_hooks_are_connected(self):
        preflight()

    def test_native_build_requires_upstream_source(self):
        with self.assertRaisesRegex(ValueError, "complete gclient"):
            build(None, ["arm64"])

    def test_pin_and_architectures(self):
        self.assertRegex(pinned_revision(), r"^[0-9a-f]{40}$")
        for os_name in ("macos", "windows"):
            for cpu in ("arm64", "x64"):
                self.assertIn(f'target_cpu = "{cpu}"', build_args(os_name, cpu))

    def test_missing_hooks_and_wrong_source_are_rejected(self):
        with tempfile.TemporaryDirectory() as tmp:
            src = Path(tmp)
            (src / "chrome/app").mkdir(parents=True)
            (src / "chrome/app/chrome_main_delegate.cc").write_text("// disconnected")
            with self.assertRaisesRegex(ValueError, "Missing desktop hook"):
                check_hooks(src)
            (src / "chrome/VERSION").write_text("MAJOR=1\nMINOR=0\nBUILD=0\nPATCH=0\n")
            with self.assertRaisesRegex(ValueError, "Stable version"):
                verify_blobs(src)
