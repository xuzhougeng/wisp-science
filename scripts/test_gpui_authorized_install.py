"""Exercise the shipped transaction with fake native commands, never elevation.

Every filesystem command is replaced by this test's confined Python runner.
Only a POSIX shell and awk execute normally; on Windows use Git Bash, not WSL.
"""
import hashlib
import json
import os
from pathlib import Path
import plistlib
import re
import shlex
import shutil
import subprocess
import sys
import tempfile
import unittest
import zipfile

REPO = Path(__file__).resolve().parent.parent
SCRIPT = REPO / "crates/wisp-app/src/gpui_updates/install/authorize_install.sh"
BUNDLE = "wisp-science-gpui.app"
EXECUTABLE = "Contents/MacOS/wisp-gpui"
IDENTIFIER = "science.wisp-science.gpui"
TEAM = "WISP123456"


def shell_path(path):
    value = Path(path).absolute().as_posix()
    if os.name == "nt":
        return "/" + value[0].lower() + value[2:]
    return value


def native_path(value):
    if os.name == "nt" and re.match(r"^/[a-zA-Z]/", value):
        value = value[1].upper() + ":" + value[2:]
    return Path(value)


def test_shell():
    if os.name != "nt":
        return "/bin/sh"
    # Resolve a Scoop Git shim explicitly. Never start a WSL bash launcher.
    bash = shutil.which("bash")
    if bash:
        shim = Path(bash).with_suffix(".shim")
        if shim.is_file():
            match = re.search(r'^path = "(.*)"', shim.read_text(), re.M)
            if match:
                bash = match[1]
        if Path(bash).is_file() and "git" in str(bash).lower():
            return bash
    for base in (os.environ.get("ProgramFiles"), os.environ.get("ProgramFiles(x86)")):
        if base and (Path(base) / "Git/bin/bash.exe").is_file():
            return str(Path(base) / "Git/bin/bash.exe")
    return None


def command(fixture, name, args):
    """No mutation may resolve outside the explicitly created fixture root."""
    root = Path(fixture).resolve()
    config = json.loads((root / "test.json").read_text())
    fault = config.get("fault", "")

    def confined(raw):
        path = native_path(raw).resolve()
        if root not in path.parents:
            raise RuntimeError(f"refused test filesystem access outside fixture: {path}")
        return path

    def stop():
        raise RuntimeError(f"injected {name} failure: {fault}")

    with (root / "commands.jsonl").open("a", encoding="utf-8") as log:
        log.write(json.dumps([name, args]) + "\n")

    if name == "id":
        print("0")
    elif name == "stat":
        key = args[1]
        if key == "%z":
            print(confined(args[-1]).stat().st_size)
        elif key == "%u":
            print("501" if fault == "unsafe_parent" else "0")
        elif key == "%g":
            print("20" if fault == "unsafe_group" else "0")
        elif key == "%Lp":
            if native_path(args[-1]).resolve() == root / "system-tmp":
                print("777" if fault == "unsafe_temp" else "1777")
            else:
                print("777" if fault == "world_writable" else "775" if fault == "unsafe_group" else "755")
        elif key == "%d":
            print("2" if fault == "cross_volume" and native_path(args[-1]).name.startswith(".wisp-gpui-update-") else "1")
        else:
            raise AssertionError(key)
    elif name == "mkdir":
        confined(args[-1]).mkdir()
    elif name == "rmdir":
        confined(args[-1]).rmdir()
    elif name == "rm":
        if fault == "cleanup":
            stop()
        shutil.rmtree(confined(args[-1]))
    elif name == "cp":
        if fault == "copy":
            stop()
        shutil.copyfile(confined(args[-2]), confined(args[-1]))
    elif name == "perl":
        assert args[:3] == ["-e", 'rename($ARGV[0], $ARGV[1]) or die "Could not rename app: $!\\n"', "--"]
        source, destination = confined(args[-2]), confined(args[-1])
        old = source == Path(config["current"])
        new = source.name == BUNDLE and source.parent.name == "expanded"
        rollback = source.name == "previous.app"
        if (old and fault == "rename_old") or (new and fault in ("rename_new", "rollback")) or (rollback and fault == "rollback"):
            stop()
        # The production script must never rely on mv nesting into an existing dir.
        if destination.exists():
            raise AssertionError(f"rename destination already exists: {destination}")
        source.rename(destination)
        if old and fault == "interrupted_after_backup":
            stop()
        if new and fault == "interrupted_after_install":
            stop()
    elif name == "shasum":
        print(hashlib.sha256(sys.stdin.buffer.read()).hexdigest() + "  -")
    elif name == "ditto":
        if fault == "extract":
            stop()
        destination = confined(args[-1])
        with zipfile.ZipFile(confined(args[-2])) as archive:
            for entry in archive.infolist():
                target = confined(str(destination / entry.filename))
                target.parent.mkdir(parents=True, exist_ok=True)
                target.write_bytes(archive.read(entry))
    elif name == "codesign":
        app = confined(args[-1])
        requirement = args[args.index("--test-requirement") + 1]
        assert requirement == f'=identifier "{IDENTIFIER}" and anchor apple generic and certificate leaf[subject.OU] = "{TEAM}"'
        assert {"--verify", "--deep", "--strict"}.issubset(args)
        if (fault == "signature" and app.name == BUNDLE) or (fault == "old_signature" and app.name != BUNDLE):
            stop()
        if (app / "Contents/signature").read_text() != TEAM:
            stop()
    elif name == "plutil":
        values = json.loads(confined(args[-1]).read_text())
        print(values[args[1]])
    elif name == "sw_vers":
        print("15.2.1")
    elif name == "chown":
        assert args[:-1] == ["-Rh", "root:wheel"]
        confined(args[-1])
    elif name == "chmod":
        assert args[:-1] == ["-R", "u+rwX,go+rX,go-w"]
        confined(args[-1])
    else:
        raise AssertionError(name)


@unittest.skipUnless(test_shell(), "A POSIX shell (Git Bash on Windows) is needed")
class AuthorizedInstallTests(unittest.TestCase):
    def setUp(self):
        (REPO / "target").mkdir(exist_ok=True)
        self.temp = tempfile.TemporaryDirectory(prefix="gpui-authorized-test-", dir=REPO / "target")
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name).resolve()
        self.parent = self.root / "Applications's $dollar; 中文"
        self.parent.mkdir()
        self.current = self.parent / "Wisp's $(echo no).app"
        self.staging_parent = self.root / "system-tmp"
        self.staging_parent.mkdir()
        self.work = self.staging_parent / ".wisp-gpui-update-0123456789abcdef"
        self.lock = self.parent / ".wisp-gpui-update-lock-0123456789abcdef"
        self.current.joinpath("Contents/MacOS").mkdir(parents=True)
        self.current.joinpath(EXECUTABLE).write_bytes(b"old executable")
        self.current.joinpath("Contents/Info.plist").write_text(json.dumps(self.plist("1.0.0")))
        self.current.joinpath("Contents/signature").write_text(TEAM)
        self.root.joinpath("research.txt").write_text("project data")
        self.fault = ""
        self.archive = self.root / "download's.zip"

    def plist(self, version="2.0.0"):
        return {"CFBundleIdentifier": IDENTIFIER, "CFBundleExecutable": "wisp-gpui",
                "CFBundleVersion": version, "CFBundleShortVersionString": version,
                "LSMinimumSystemVersion": "11.0"}

    def package(self, overrides=None, team=TEAM):
        values = self.plist()
        values.update(overrides or {})
        with zipfile.ZipFile(self.archive, "w") as archive:
            archive.writestr(f"{BUNDLE}/{EXECUTABLE}", b"new executable")
            archive.writestr(f"{BUNDLE}/Contents/Info.plist", json.dumps(values))
            archive.writestr(f"{BUNDLE}/Contents/signature", team)

    def run_install(self, digest=None, size=None, binary_digest=None, old_version="1.0.0"):
        if not self.archive.exists():
            self.package()
        self.root.joinpath("test.json").write_text(json.dumps({"fault": self.fault, "current": str(self.current)}))
        source = SCRIPT.read_text(encoding="utf-8")
        # Supply a confined stand-in for the protected system temp directory.
        source = source.replace("staging_parent=/private/var/tmp", "staging_parent=" + shlex.quote(shell_path(self.staging_parent)))
        # Only replace command paths, not the transaction's branches or checks.
        names = re.findall(r"/(?:usr/(?:bin|sbin)|bin)/([a-z_]+)", source)
        for name in set(names) - {"awk"}:
            runner = " ".join(shlex.quote(arg) for arg in
                              [shell_path(sys.executable), Path(__file__).resolve().as_posix(), "--command", str(self.root), name])
            source = re.sub(r"/(?:usr/(?:bin|sbin)|bin)/" + re.escape(name) + r"\b", lambda _: runner, source)
        data = self.archive.read_bytes()
        args = [shell_path(self.current), shell_path(self.archive), shell_path(self.work), shell_path(self.lock),
                digest or hashlib.sha256(data).hexdigest(), str(len(data) if size is None else size),
                binary_digest or hashlib.sha256(b"new executable").hexdigest(), TEAM, "2.0.0", old_version]
        env = {**os.environ, "MSYS2_ARG_CONV_EXCL": "*", "PYTHONUTF8": "1"}
        # Feed the script and POSIX-quoted data through stdin. MSYS bash and
        # Python use different Windows command-line quoting for apostrophes.
        invocation = "set -- " + " ".join(shlex.quote(arg) for arg in args) + "\n" + source
        result = subprocess.run([test_shell(), "-s"], input=invocation,
                                env=env, capture_output=True, text=True, encoding="utf-8", timeout=60)
        self.assertNotEqual(result.returncode, 64, result.stderr)
        self.assertTrue(self.root.joinpath("commands.jsonl").exists(), result.stderr)
        self.assertEqual(self.root.joinpath("research.txt").read_text(), "project data")
        return result

    def assert_old(self, result, reason=None):
        self.assertNotEqual(result.returncode, 0, result.stdout)
        if reason:
            self.assertIn(reason, result.stderr)
        self.assertEqual(self.current.joinpath(EXECUTABLE).read_bytes(), b"old executable")
        self.assertFalse(self.work.exists(), result.stderr)
        self.assertFalse(self.lock.exists(), result.stderr)

    def test_success_replaces_only_the_app_and_cleans_staging(self):
        result = self.run_install()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, "WISP_GPUI_INSTALLED")
        self.assertEqual(self.current.joinpath(EXECUTABLE).read_bytes(), b"new executable")
        self.assertFalse(self.work.exists())
        self.assertFalse(self.lock.exists())

    def test_wrong_size_digest_or_binary_never_moves_the_old_app(self):
        for args, reason in [({"size": 1}, "wrong package size"), ({"digest": "0" * 64}, "wrong package digest"), ({"binary_digest": "0" * 64}, "executable changed")]:
            with self.subTest(args=args):
                self.assert_old(self.run_install(**args), reason)

    def test_identity_version_os_and_current_version_are_rechecked(self):
        for field, value in [("CFBundleIdentifier", "wrong"), ("CFBundleExecutable", "wrong"),
                             ("CFBundleVersion", "1.0.0"), ("CFBundleShortVersionString", "1.0.0"),
                             ("LSMinimumSystemVersion", "99.0"), ("LSMinimumSystemVersion", "invalid")]:
            with self.subTest(field=field):
                self.package({field: value})
                self.assert_old(self.run_install())
        self.package(team="OTHER12345")
        self.assert_old(self.run_install())
        self.package()
        self.assert_old(self.run_install(old_version="0.9.0"))

    def test_command_failure_before_replacement_preserves_the_old_app(self):
        for fault in ["copy", "extract", "signature", "old_signature", "rename_old"]:
            with self.subTest(fault=fault):
                self.fault = fault
                self.assert_old(self.run_install(), f"failure: {fault}")

    def test_untrusted_ancestors_are_refused_before_any_mutation(self):
        for fault in ["unsafe_parent", "unsafe_group", "world_writable", "unsafe_temp", "cross_volume"]:
            with self.subTest(fault=fault):
                self.fault = fault
                reason = {"unsafe_parent": "Move Wisp to Applications", "unsafe_group": "untrusted writable group", "world_writable": "writable by other users", "unsafe_temp": "sticky bit", "cross_volume": "across filesystems"}[fault]
                self.assert_old(self.run_install(), reason)

    def test_failed_replacement_and_interruption_after_backup_restore_the_app(self):
        for fault in ["rename_new", "interrupted_after_backup"]:
            with self.subTest(fault=fault):
                self.fault = fault
                self.assert_old(self.run_install(), "The previous app was restored")

    def test_failed_rollback_keeps_the_backup_and_reports_its_path(self):
        self.fault = "rollback"
        result = self.run_install()
        self.assertNotEqual(result.returncode, 0)
        backup = self.work / "previous.app"
        self.assertEqual(backup.joinpath(EXECUTABLE).read_bytes(), b"old executable")
        self.assertIn(shell_path(backup), result.stderr)
        self.assertFalse(self.current.exists())
        self.assertFalse(self.lock.exists())

    def test_interruption_after_install_keeps_both_copies_for_recovery(self):
        self.fault = "interrupted_after_install"
        result = self.run_install()
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(self.current.joinpath(EXECUTABLE).read_bytes(), b"new executable")
        self.assertEqual(self.work.joinpath("previous.app", EXECUTABLE).read_bytes(), b"old executable")

    def test_cleanup_failure_reports_the_retained_backup_as_success(self):
        self.fault = "cleanup"
        result = self.run_install()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, "WISP_GPUI_INSTALLED_BACKUP_RETAINED")
        self.assertEqual(self.current.joinpath(EXECUTABLE).read_bytes(), b"new executable")
        self.assertTrue(self.work.joinpath("previous.app").exists())
        self.assertFalse(self.lock.exists())

    def test_existing_lock_and_staging_are_never_removed(self):
        self.lock.mkdir()
        sentinel = self.lock / "owner"
        sentinel.write_text("another updater")
        result = self.run_install()
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(sentinel.read_text(), "another updater")
        sentinel.unlink()
        self.lock.rmdir()
        self.work.mkdir()
        sentinel = self.work / "owner"
        sentinel.write_text("unrelated staging")
        result = self.run_install()
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(sentinel.read_text(), "unrelated staging")
        self.assertEqual(self.current.joinpath(EXECUTABLE).read_bytes(), b"old executable")
        self.assertFalse(self.lock.exists())

    @unittest.skipUnless(os.name == "posix" and Path("/usr/bin/perl").is_file(), "Native POSIX rename semantics")
    def test_native_rename_does_not_follow_a_destination_symlink_or_nest_in_a_directory(self):
        destination = self.root / "unexpected-destination"
        victim = self.root / "unrelated-folder"
        victim.mkdir()
        sentinel = victim / "keep"
        sentinel.write_text("unrelated data")
        destination.symlink_to(victim, target_is_directory=True)
        code = 'rename($ARGV[0], $ARGV[1]) or die "Could not rename app: $!\\n"'
        env = {"PATH": "/usr/bin:/bin:/usr/sbin:/sbin"}
        result = subprocess.run(["/usr/bin/perl", "-e", code, "--", str(self.current), str(destination)],
                                env=env, capture_output=True, timeout=10)
        self.assertNotEqual(result.returncode, 0)
        self.assertTrue(destination.is_symlink())
        self.assertEqual(sentinel.read_text(), "unrelated data")
        self.assertTrue(self.current.exists())
        self.assertFalse(victim.joinpath(self.current.name).exists())
        destination.unlink()
        destination.mkdir()
        destination.joinpath("keep").write_text("occupied")
        result = subprocess.run(["/usr/bin/perl", "-e", code, "--", str(self.current), str(destination)],
                                env=env, capture_output=True, timeout=10)
        self.assertNotEqual(result.returncode, 0)
        self.assertFalse(destination.joinpath(self.current.name).exists())
        self.assertTrue(self.current.exists())

    @unittest.skipUnless(sys.platform == "darwin", "Native macOS command syntax; no authorization is executed")
    def test_native_macos_authorization_script_compiles_and_system_command_formats_match(self):
        source = SCRIPT.with_name("authorization.rs").read_text(encoding="utf-8")
        apple = re.search(r'const AUTHORIZE: &str = r#"(.*?)"#;', source, re.S).group(1)
        script = self.root / "authorize.applescript"
        script.write_text(apple, encoding="utf-8")
        subprocess.run(["/usr/bin/osacompile", "-o", str(self.root / "authorize.scpt"), str(script)],
                       check=True, capture_output=True, timeout=15)
        subprocess.run(["/bin/sh", "-n", str(SCRIPT)], check=True, capture_output=True, timeout=10)
        for field in ("%u", "%g", "%Lp", "%d", "%z"):
            value = subprocess.check_output(["/usr/bin/stat", "-f", field, str(script)], text=True).strip()
            self.assertTrue(value.isdecimal(), (field, value))
        plist = self.root / "native.plist"
        plist.write_bytes(plistlib.dumps(self.plist()))
        version = subprocess.check_output(["/usr/bin/plutil", "-extract", "CFBundleVersion", "raw", "-o", "-", str(plist)], text=True)
        self.assertEqual(version.strip(), "2.0.0")
        digest = subprocess.check_output(["/usr/bin/shasum", "-a", "256"], input=b"native fixture")
        self.assertEqual(digest.split()[0].decode(), hashlib.sha256(b"native fixture").hexdigest())


if __name__ == "__main__":
    if sys.argv[1:2] == ["--command"]:
        command(sys.argv[2], sys.argv[3], sys.argv[4:])
    else:
        unittest.main()
