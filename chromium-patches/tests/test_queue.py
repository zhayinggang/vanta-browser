import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "scripts"))
from apply import apply, git


class PatchTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.temp = Path(temp.name)
        self.src = self.temp / "src"
        self.src.mkdir()
        git(self.src, "init", "-q")
        git(self.src, "-c", "user.name=Fixture", "-c", "user.email=test@example.invalid",
            "-c", "commit.gpgsign=false", "commit", "-q", "--allow-empty", "-m", "base")

    def test_apply_and_compile(self):
        apply(self.src, check_only=True)
        self.assertFalse((self.src / "vanta").exists())
        apply(self.src, check_only=False)
        binary = self.temp / "contracts"
        subprocess.run([os.environ.get("CXX", "c++"), "-std=c++17", "-Wall", "-Werror",
                        "-I", str(self.src), str(ROOT / "tests/contracts.cc"), "-o", str(binary)], check=True)
        subprocess.run([str(binary)], check=True)

    def test_broken_last_layer_is_atomic(self):
        queue = self.temp / "queue"
        shutil.copytree(ROOT / "patches", queue)
        next((queue / "bookmark_sync").glob("*.patch")).write_text("invalid patch\n")
        with self.assertRaises(subprocess.CalledProcessError):
            apply(self.src, check_only=False, queue=queue)
        self.assertEqual(git(self.src, "status", "--porcelain"), b"")

    def test_dirty_checkout_is_preserved(self):
        local = self.src / "local"
        local.write_text("user work")
        with self.assertRaises(ValueError):
            apply(self.src, check_only=False)
        self.assertEqual(local.read_text(), "user work")

    def test_platform_args(self):
        for platform, target in (("windows", "win"), ("macos", "mac"), ("android", "android")):
            args = (ROOT / "gn" / platform / "args.gn").read_text()
            self.assertIn(f'target_os = "{target}"', args)
            if target == "android":
                self.assertIn("enable_desktop_android_extensions = true", args)
                self.assertIn("ENABLE_EXTENSIONS_CORE", args)


if __name__ == "__main__":
    unittest.main()
