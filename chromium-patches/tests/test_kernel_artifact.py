import io
import json
import os
from pathlib import Path
import sys
import tarfile
import tempfile
import unittest


sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "release"))
import kernel_artifact


class KernelArtifactTest(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.source = self.root / "build"
        self.bundle = self.root / "transfer"
        self.output = self.root / "received"

    def fixture(self, platform):
        entry = self.source / kernel_artifact.TARGETS[platform][2]
        entry.parent.mkdir(parents=True)
        entry.write_bytes(b"Chromium runtime")
        return entry

    def test_archives_only_the_platform_runtime(self):
        for platform in ("windows", "android", "macos"):
            with self.subTest(platform=platform):
                entry = self.fixture(platform)
                unrelated = self.source / "unrelated-build-file"
                unrelated.touch()
                bundle = self.bundle / platform
                kernel_artifact.pack(platform, self.source, bundle, "release")
                with tarfile.open(bundle / kernel_artifact.ARCHIVE) as archive:
                    runtime = archive.getmember(entry.relative_to(self.source).as_posix())
                    self.assertEqual((runtime.uid, runtime.gid, runtime.uname, runtime.gname), (0, 0, "", ""))
                    self.assertNotIn(unrelated.name, archive.getnames())

    @unittest.skipUnless(hasattr(tarfile, "data_filter"), "artifact extraction requires Python 3.12")
    def test_restores_windows_archive_and_android_apk_at_expected_paths(self):
        for platform in ("windows", "android"):
            with self.subTest(platform=platform):
                entry = self.fixture(platform)
                bundle = self.bundle / platform
                output = self.output / platform
                kernel_artifact.pack(platform, self.source, bundle, "release")
                kernel_artifact.unpack(platform, output, bundle, "release")
                self.assertEqual((output / entry.relative_to(self.source)).read_bytes(), entry.read_bytes())

    @unittest.skipUnless(hasattr(tarfile, "data_filter"), "artifact extraction requires Python 3.12")
    def test_macos_bundle_preserves_permissions_and_links(self):
        if os.name == "nt":
            self.skipTest("macOS bundle permissions are checked on a Unix filesystem")
        entry = self.fixture("macos")
        entry.chmod(0o755)
        link = entry.parent / "Chromium-link"
        link.symlink_to(entry.name)
        kernel_artifact.pack("macos", self.source, self.bundle, "release")
        kernel_artifact.unpack("macos", self.output, self.bundle, "release")
        received = self.output / entry.relative_to(self.source)
        self.assertTrue(received.stat().st_mode & 0o100)
        self.assertEqual((received.parent / link.name).readlink(), Path(entry.name))
        self.assertEqual(received.read_bytes(), b"Chromium runtime")

    def test_rejects_another_platform_commit_or_modified_bytes(self):
        self.fixture("android")
        kernel_artifact.pack("android", self.source, self.bundle, "release")
        for platform, revision in [("windows", "release"), ("android", "another-release")]:
            with self.subTest(platform=platform, revision=revision):
                with self.assertRaisesRegex(ValueError, "does not match"):
                    kernel_artifact.unpack(platform, self.output, self.bundle, revision)
        (self.bundle / kernel_artifact.ARCHIVE).write_bytes(b"modified")
        with self.assertRaisesRegex(ValueError, "SHA-256 mismatch"):
            kernel_artifact.unpack("android", self.output, self.bundle, "release")
        self.assertFalse(self.output.exists())

    @unittest.skipUnless(hasattr(tarfile, "data_filter"), "artifact extraction requires Python 3.12")
    def test_cross_release_reuse_requires_the_pinned_archive_digest(self):
        self.fixture("android")
        kernel_artifact.pack("android", self.source, self.bundle, "kernel-packaging-commit")
        archive = self.bundle / kernel_artifact.ARCHIVE
        with self.assertRaisesRegex(ValueError, "SHA-256 mismatch"):
            kernel_artifact.unpack("android", self.output, self.bundle, None, expected_sha256="0" * 64)
        kernel_artifact.unpack("android", self.output, self.bundle, None, expected_sha256=kernel_artifact.sha256(archive))
        self.assertTrue((self.output / kernel_artifact.PAYLOAD["android"]).is_file())

    @unittest.skipUnless(hasattr(tarfile, "data_filter"), "artifact extraction requires Python 3.12")
    def test_rejects_unexpected_files_even_with_a_matching_digest(self):
        self.fixture("windows")
        kernel_artifact.pack("windows", self.source, self.bundle, "release")
        archive = self.bundle / kernel_artifact.ARCHIVE
        with tarfile.open(archive, "w:gz") as tar:
            tar.add(self.source / kernel_artifact.PAYLOAD["windows"], arcname=kernel_artifact.PAYLOAD["windows"])
            entry = tarfile.TarInfo("../escaped")
            entry.size = 1
            tar.addfile(entry, io.BytesIO(b"x"))
        manifest = self.bundle / kernel_artifact.MANIFEST
        data = json.loads(manifest.read_text())
        data["sha256"] = kernel_artifact.sha256(archive)
        manifest.write_text(json.dumps(data))
        with self.assertRaisesRegex(ValueError, "Unexpected Chromium archive entry"):
            kernel_artifact.unpack("windows", self.output, self.bundle, "release")
        self.assertFalse(self.output.exists())
