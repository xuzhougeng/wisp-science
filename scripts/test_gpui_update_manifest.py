"""Offline contract checks; no downloads, credentials, signing or installers."""
import hashlib
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import gpui_update_manifest as feed


class GpuiUpdateManifestTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)

    def assets(self, version="9.8.7"):
        for target, suffix in feed.TARGETS.items():
            (self.root / f"wisp-science-gpui_{version}_{suffix}").write_bytes(target.encode())

    def test_both_native_architectures_are_bound_to_final_package_bytes(self):
        self.assets()
        found = feed.build("v9.8.7", self.root, "Release notes")
        fixture = Path(__file__).resolve().parents[1] / "contracts/gpui-updates/manifest.json"
        self.assertEqual(found, json.loads(fixture.read_text(encoding="utf-8")))
        for target, package in found["platforms"].items():
            self.assertEqual(package["sha256"], hashlib.sha256(target.encode()).hexdigest())
            self.assertEqual(package["size"], len(target))

    def test_webview_archives_missing_targets_and_empty_files_are_refused(self):
        (self.root / "wisp-science_9.8.7_aarch64.app.tar.gz").write_bytes(b"legacy")
        with self.assertRaisesRegex(ValueError, "Missing GPUI"):
            feed.build("v9.8.7", self.root)
        self.assets()
        arm = self.root / "wisp-science-gpui_9.8.7_aarch64.app.zip"
        arm.write_bytes(b"")
        with self.assertRaisesRegex(ValueError, "Invalid GPUI package size"):
            feed.build("v9.8.7", self.root)
        arm.write_bytes(b"1234")
        with patch.object(feed, "MAX_PACKAGE_BYTES", 3), self.assertRaises(ValueError):
            feed.build("v9.8.7", self.root)

    def test_version_and_notes_are_bounded_before_being_signed(self):
        for tag in ["1.2.3", "v1.2", "v01.2.3", "v1.2.3/../bad", "v1.2.3\n", "v1.2.3-01"]:
            with self.subTest(tag=tag), self.assertRaises(ValueError):
                feed.build(tag, self.root)
        self.assets("9.8.7-rc.1")
        found = feed.build("v9.8.7-rc.1", self.root, "中" * 9000)
        self.assertEqual(found["version"], "9.8.7-rc.1")
        self.assertEqual(len(found["notes"]), 8000)

    def test_cli_requires_matching_release_metadata_and_preserves_utf8(self):
        self.assets()
        release = self.root / "release.json"
        out = self.root / "gpui-latest.json"
        command = [sys.executable, str(Path(feed.__file__)), "--tag", "v9.8.7", "--assets", str(self.root), "--release", str(release), "--out", str(out)]
        release.write_text(json.dumps({"tagName":"v9.8.6", "body":"wrong"}), encoding="utf-8")
        failed = subprocess.run(command, capture_output=True, text=True)
        self.assertNotEqual(failed.returncode, 0)
        self.assertFalse(out.exists())
        release.write_text(json.dumps({"tagName":"v9.8.7", "body":"原生更新"}), encoding="utf-8")
        subprocess.run(command, check=True, capture_output=True)
        self.assertEqual(json.loads(out.read_text(encoding="utf-8"))["notes"], "原生更新")


if __name__ == "__main__":
    unittest.main()
