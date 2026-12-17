import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

HOOK = Path(__file__).with_name("run_report")


class RunReportTests(unittest.TestCase):
    """What the Python of a Run leaves behind about itself."""

    def setUp(self):
        self._folder = tempfile.TemporaryDirectory()
        self.addCleanup(self._folder.cleanup)
        self.reports = Path(self._folder.name) / "reports"
        self.reports.mkdir()

    def _python(self, code, search=(), reports=None, flags=()):
        environment = dict(os.environ)
        environment["PYTHONPATH"] = os.pathsep.join([str(HOOK), *map(str, search)])
        environment["WISP_RUN_REPORT_DIR"] = str(reports or self.reports)
        environment["WISP_TEST_SECRET"] = "not-for-the-report"
        return subprocess.run(
            [sys.executable, *flags, "-c", code],
            env=environment,
            capture_output=True,
            text=True,
            timeout=60,
        )

    def _reported(self):
        return sorted(self.reports.glob("*.report"))

    def test_an_interpreter_says_what_it_is_once(self):
        ran = self._python("print('ran')")
        self.assertEqual(ran.stdout, "ran\n")
        self.assertEqual(ran.stderr, "")
        (report,) = self._reported()
        self.assertTrue(report.name.startswith("python-"))
        lines = report.read_text(encoding="utf-8").splitlines()
        self.assertEqual(lines[0], "wisp-interpreter-report\t1")
        fields = dict(line.split("\t", 1) for line in lines[1:5])
        self.assertEqual(fields["language"], "python")
        self.assertEqual(fields["version"], sys.version.split()[0])
        # A Homebrew Python may name itself by its Cellar path rather than
        # the opt link it was started through: both are the same file.
        self.assertEqual(
            os.path.realpath(fields["executable"]), os.path.realpath(sys.executable)
        )
        self.assertTrue(fields["platform"])
        packages = [line.split("\t") for line in lines[5:]]
        self.assertTrue(all(len(row) == 3 and row[0] == "package" for row in packages))
        names = [row[1].lower() for row in packages]
        self.assertEqual(names, sorted(names))
        # Nothing of the job's variables is written down.
        self.assertNotIn("not-for-the-report", report.read_text(encoding="utf-8"))
        self.assertEqual(list(self.reports.glob("*.tmp")), [])

        # The same interpreter with the same search path is not listed again.
        written = report.stat().st_mtime_ns
        self._python("pass")
        self.assertEqual(self._reported(), [report])
        self.assertEqual(report.stat().st_mtime_ns, written)

    def test_another_search_path_is_another_report(self):
        self._python("pass")
        with tempfile.TemporaryDirectory() as other:
            self._python("pass", search=[other])
        self.assertEqual(len(self._reported()), 2)

    def test_the_customization_it_stands_in_front_of_still_runs(self):
        with tempfile.TemporaryDirectory() as site:
            Path(site, "sitecustomize.py").write_text(
                "import builtins\nbuiltins.WISP_TEST_CUSTOMIZED = __name__\n",
                encoding="utf-8",
            )
            ran = self._python(
                "import builtins, sitecustomize\n"
                "print(builtins.WISP_TEST_CUSTOMIZED, sitecustomize.__file__)",
                search=[site],
            )
        self.assertEqual(ran.stderr, "")
        name, file = ran.stdout.split()
        self.assertEqual(name, "sitecustomize")
        self.assertEqual(Path(file).parent.resolve(), Path(site).resolve())
        self.assertEqual(len(self._reported()), 1)

    def test_a_job_is_never_broken_by_its_report(self):
        # No folder to write to, and one that cannot be written to.
        missing = Path(self._folder.name) / "missing"
        ran = self._python("print('ran')", reports=missing)
        self.assertEqual((ran.returncode, ran.stdout, ran.stderr), (0, "ran\n", ""))
        self.assertFalse(missing.exists())
        if os.name == "posix" and os.geteuid() != 0:
            self.reports.chmod(0o500)
            self.addCleanup(self.reports.chmod, 0o700)
            ran = self._python("print('ran')")
            self.assertEqual((ran.returncode, ran.stdout, ran.stderr), (0, "ran\n", ""))

    def test_more_interpreters_than_are_kept_leave_a_note(self):
        for index in range(16):
            (self.reports / f"python-{index:016x}.report").write_text("", encoding="utf-8")
        ran = self._python("print('ran')")
        self.assertEqual((ran.returncode, ran.stdout), (0, "ran\n"))
        self.assertEqual(len(self._reported()), 16)
        self.assertTrue((self.reports / "overflow").exists())

    def test_an_isolated_interpreter_is_left_unreported(self):
        # `-I` ignores PYTHONPATH: nothing is said, so nothing wrong is said.
        ran = self._python("print('ran')", flags=["-I"])
        self.assertEqual(ran.stdout, "ran\n")
        self.assertEqual(self._reported(), [])


if __name__ == "__main__":
    unittest.main()
