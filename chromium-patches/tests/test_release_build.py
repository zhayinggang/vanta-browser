import shutil
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch


PATCH_ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(PATCH_ROOT / "release"))
from build import git, patched_checkout
from apply import apply


class PatchedCheckoutTest(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.src = Path(temp.name) / "src"
        shutil.copytree(PATCH_ROOT / "tests/fixtures/stable", self.src)
        git(self.src, "init", "-q")
        git(self.src, "config", "core.autocrlf", "false")
        git(self.src, "add", ".")
        git(self.src, "-c", "user.name=Fixture", "-c", "user.email=test@example.invalid",
            "-c", "commit.gpgsign=false", "commit", "-qm", "Chromium fixture")
        revision = git(self.src, "rev-parse", "HEAD").decode().strip()
        pin = patch("apply.pinned_revision", return_value=revision)
        pin.start()
        self.addCleanup(pin.stop)
        self.added = self.src / "vanta/auth_strip/launch_channel.cc"

    def test_restores_clean_checkout_after_build_failure(self):
        with self.assertRaisesRegex(RuntimeError, "build failed"):
            with patched_checkout(self.src):
                self.assertTrue(self.added.is_file())
                raise RuntimeError("build failed")
        self.assertFalse(self.added.exists())
        self.assertEqual(git(self.src, "status", "--porcelain"), b"")

    def test_retries_with_exact_staged_patches(self):
        apply(self.src, check_only=False)
        with patched_checkout(self.src):
            self.assertTrue(self.added.is_file())
        self.assertEqual(git(self.src, "status", "--porcelain"), b"")

    def test_refuses_to_overwrite_unrelated_work(self):
        apply(self.src, check_only=False)
        original = self.added.read_bytes()
        changed = original + b"// local edit\n"
        self.added.write_bytes(changed)
        with self.assertRaisesRegex(ValueError, "outside the staged Vanta patches"):
            with patched_checkout(self.src):
                self.fail("A dirty checkout must be rejected before any build")
        self.assertEqual(self.added.read_bytes(), changed)
        self.assertEqual(git(self.src, "diff", "--name-only"), b"vanta/auth_strip/launch_channel.cc\n")
