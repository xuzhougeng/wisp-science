"""Exercise the actual MSI engine with an isolated, disposable product family."""

import ctypes
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch
import uuid

import gpui_windows_msi as msi
from package_gpui import APP_ICONS, app_icon, stage
from test_package_gpui import checkout


def install(action, package, log):
    result = subprocess.run(["msiexec.exe", action, str(package), "/qn", "/norestart", "/lv", str(log)])
    return result.returncode


@unittest.skipUnless(sys.platform == "win32", "requires Windows Installer")
class WindowsInstallerTests(unittest.TestCase):
    def test_install_upgrade_refuse_downgrade_and_uninstall(self):
        family = uuid.uuid4()
        name = f"Wisp MSI fixture {family.hex[:12]}"
        app_id = f"science.wisp.fixture.{family.hex}"
        installed = Path(os.environ["LOCALAPPDATA"]) / name
        programs = ctypes.create_unicode_buffer(260)
        self.assertEqual(ctypes.windll.shell32.SHGetFolderPathW(None, 2, None, 0, programs), 0)
        shortcut = Path(programs.value) / f"{name}.lnk"
        self.assertFalse(installed.exists() or shortcut.exists())
        with tempfile.TemporaryDirectory(prefix="wisp-msi-regression-") as tmp, \
                patch.multiple(msi, APP_NAME=name, APP_ID=app_id, UPGRADE_CODE=family):
            root = Path(tmp)
            packages = []
            for build, version in (("first", "1.0.0"), ("second", "1.0.1"), ("rebuilt", "1.0.1")):
                repo, binary = checkout(root / build, version)
                shutil.copyfile(app_icon(Path.cwd(), "icon.ico"), repo / APP_ICONS / "icon.ico")
                binary.write_bytes(build.encode())
                if version == "1.0.0":
                    (repo / "skills/example/retired.md").write_text("old bundled file")
                out = repo / "dist"
                stage(repo, binary, "windows", out)
                packages.append(msi.build_msi(repo, out))
            first, second, rebuilt = packages
            exe = installed / "wisp-gpui.exe"
            retired = installed / "resources/skills/example/retired.md"
            private = installed / "user-file.txt"

            def apply(action, package, label, expected=0):
                log = root / f"{label}.log"
                code = install(action, package, log)
                if code != expected:
                    self.fail(f"{label}: msiexec returned {code}, expected {expected}\n"
                              + log.read_text(encoding="utf-16", errors="replace")[-4000:])

            try:
                apply("/i", first, "install")
                self.assertEqual(exe.read_bytes(), b"first")
                self.assertTrue(shortcut.is_file() and retired.is_file())
                private.write_text("mine")
                apply("/i", second, "upgrade")
                self.assertEqual(exe.read_bytes(), b"second")
                self.assertFalse(retired.exists())
                self.assertTrue((installed / "resources/skills/example/SKILL.md").is_file())
                apply("/i", rebuilt, "same-version")
                self.assertEqual(exe.read_bytes(), b"rebuilt")
                apply("/i", first, "downgrade", expected=1603)
                self.assertEqual(exe.read_bytes(), b"rebuilt")
                apply("/x", rebuilt, "uninstall")
                self.assertFalse(exe.exists() or shortcut.exists() or (installed / "resources").exists())
                self.assertEqual(private.read_text(), "mine")
            finally:
                # Never query or remove the real desktop, even on a failed install.
                if exe.exists() or shortcut.exists():
                    for package in reversed(packages):
                        install("/x", package, root / "cleanup.log")
                private.unlink(missing_ok=True)
                if installed.exists():
                    installed.rmdir()
