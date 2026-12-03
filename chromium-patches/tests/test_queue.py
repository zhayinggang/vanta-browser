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
from sync import prepare_sync


class PatchTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.temp = Path(temp.name)
        self.src = self.temp / "src"
        self.src.mkdir()
        git(self.src, "init", "-q")
        shutil.copytree(ROOT / "tests/fixtures/stable", self.src, dirs_exist_ok=True)
        git(self.src, "add", ".")
        git(self.src, "-c", "user.name=Fixture", "-c", "user.email=test@example.invalid",
            "-c", "commit.gpgsign=false", "commit", "-q", "--allow-empty", "-m", "base")

    def test_apply_and_compile(self):
        apply(self.src, check_only=True)
        self.assertFalse((self.src / "vanta").exists())
        apply(self.src, check_only=False)
        binary = self.temp / "contracts"
        compiler = os.environ.get("CXX", "c++")
        if Path(compiler).stem == "cl":
            argv = [compiler, "/nologo", "/std:c++17", "/W4", "/WX", "/I", str(self.src),
                    str(ROOT / "tests/contracts.cc"), "/Fe:" + str(binary) + ".exe"]
        else:
            argv = [compiler, "-std=c++17", "-Wall", "-Werror",
                    "-I", str(self.src), str(ROOT / "tests/contracts.cc"), "-o", str(binary)]
        subprocess.run(argv, check=True)
        subprocess.run([str(binary) + (".exe" if Path(compiler).stem == "cl" else "")], check=True)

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

    def test_sync_preserves_checkout_history_policy(self):
        revision = git(self.src, "rev-parse", "HEAD").decode().strip()
        args = ["sync", "--revision", "src@" + revision]
        self.assertEqual(prepare_sync(self.src, revision), args)
        git(self.src, "-c", "user.name=Fixture", "-c", "user.email=test@example.invalid",
            "-c", "commit.gpgsign=false", "commit", "-q", "--allow-empty", "-m", "next")
        tip = git(self.src, "rev-parse", "HEAD")
        shallow = self.temp / "shallow"
        subprocess.run(["git", "clone", "-q", "--depth=1", self.src.as_uri(), str(shallow)], check=True)
        with self.assertRaises(subprocess.CalledProcessError):
            git(shallow, "cat-file", "-e", revision)
        self.assertEqual(prepare_sync(shallow, revision), [*args, "--no-history"])
        self.assertEqual(git(shallow, "cat-file", "-t", revision), b"commit\n")
        self.assertEqual(git(shallow, "rev-parse", "HEAD"), tip)
        self.assertEqual(git(shallow, "rev-list", "--count", "HEAD"), b"1\n")

    def test_sync_fetches_only_the_existing_shallow_dependency(self):
        dep_remote = self.temp / "dep-remote"
        subprocess.run(["git", "clone", "-q", self.src.as_uri(), str(dep_remote)], check=True)
        older = git(dep_remote, "rev-parse", "HEAD").decode().strip()
        author = ["-c", "user.name=Fixture", "-c", "user.email=test@example.invalid",
                  "-c", "commit.gpgsign=false"]
        git(dep_remote, *author, "commit", "-q", "--allow-empty", "-m", "new upstream")
        for name in ("existing", "not-on-this-platform"):
            git(self.src, "update-index", "--add", "--cacheinfo", f"160000,{older},{name}")
        git(self.src, *author, "commit", "-qm", "pin dependencies")
        shallow = self.temp / "checkout"
        dep = shallow / "existing"
        for origin, destination in ((self.src, shallow), (dep_remote, dep)):
            subprocess.run(["git", "clone", "-q", "--depth=1", origin.as_uri(), str(destination)], check=True)
        tip = git(dep, "rev-parse", "HEAD")
        prepare_sync(shallow, git(shallow, "rev-parse", "HEAD").decode().strip())
        self.assertEqual(git(dep, "cat-file", "-t", older), b"commit\n")
        self.assertEqual(git(dep, "rev-parse", "HEAD"), tip)
        self.assertEqual(git(dep, "rev-list", "--count", "HEAD"), b"1\n")
        self.assertFalse((shallow / "not-on-this-platform/.git").exists())

    def test_platform_args(self):
        for platform, target in (("windows", "win"), ("macos", "mac"), ("android", "android")):
            args = (ROOT / "gn" / platform / "args.gn").read_text()
            self.assertIn(f'target_os = "{target}"', args)
            if target == "android":
                self.assertIn("is_desktop_android = true", args.splitlines())
                self.assertIn("enable_desktop_android_extensions = true", args.splitlines())
                self.assertIn("ENABLE_EXTENSIONS_CORE", args)


if __name__ == "__main__":
    unittest.main()
