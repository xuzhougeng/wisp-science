import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path


def _c_level_writer_available():
    for name in ("numpy", "matplotlib"):
        try:
            __import__(name)
            return True
        except Exception:
            continue
    return False


class KernelWorkerTests(unittest.TestCase):
    def _spawn(self, cwd=None):
        worker = subprocess.Popen(
            [sys.executable, str(Path(__file__).with_name("kernel_worker.py"))],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            text=True,
            cwd=cwd,
        )
        ready = json.loads(worker.stdout.readline())
        self.assertEqual(ready.get("type"), "ready")
        return worker

    def _exec(self, worker, code, rid="cell", **request_fields):
        request = {"type": "execute", "id": rid, "code": code, **request_fields}
        worker.stdin.write(json.dumps(request) + "\n")
        worker.stdin.flush()
        while True:
            line = worker.stdout.readline()
            if not line:
                self.fail("kernel worker closed protocol stdout")
            response = json.loads(line)
            if response.get("type") == "result" and response.get("id") == rid:
                return response

    def _configure_write_scope(self, worker, root, skip_dirs=None, read_skip_dirs=None):
        request = {
            "type": "configure",
            "id": "configure-write-scope",
            "write_scope": {
                "root": str(root),
                "skip_dirs": skip_dirs
                or [".git", ".venv", "node_modules", ".wisp", "uploads", "__pycache__"],
            },
        }
        if read_skip_dirs is not None:
            request["write_scope"]["read_skip_dirs"] = read_skip_dirs
        worker.stdin.write(json.dumps(request) + "\n")
        worker.stdin.flush()
        response = json.loads(worker.stdout.readline())
        self.assertEqual(response, {"type": "configured", "id": request["id"]})

    def _close(self, worker):
        if worker.poll() is None:
            try:
                worker.stdin.close()
            except Exception:
                pass
            try:
                self.assertEqual(worker.wait(timeout=5), 0)
            except subprocess.TimeoutExpired:
                worker.kill()
                worker.wait()
        if worker.stdin and not worker.stdin.closed:
            worker.stdin.close()
        if worker.stdout:
            worker.stdout.close()

    def _worker_abspath(self, worker, relative):
        response = self._exec(
            worker,
            f"import os; print(os.path.abspath({relative!r}))",
            rid=f"abs-{relative}",
        )
        self.assertIsNone(response.get("error"))
        return response["stdout"].strip()

    def test_linecache_keeps_only_recent_cells(self):
        worker = subprocess.Popen(
            [sys.executable, str(Path(__file__).with_name("kernel_worker.py"))],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            text=True,
        )
        try:
            self.assertEqual(json.loads(worker.stdout.readline())["type"], "ready")

            for index in range(70):
                request = {
                    "type": "execute",
                    "id": str(index),
                    "code": (
                        "print(len([key for key in __import__('linecache').cache "
                        "if str(key).startswith('<wisp-kernel:')]))"
                        + "\n#"
                        + ("x" * (256 * 1024))
                    ),
                }
                worker.stdin.write(json.dumps(request) + "\n")
                worker.stdin.flush()
                while True:
                    response = json.loads(worker.stdout.readline())
                    if response.get("type") == "result" and response.get("id") == str(index):
                        break

            self.assertLessEqual(int(response["stdout"].strip()), 32)

            oversized = {
                "type": "execute",
                "id": "oversized",
                "code": "x" * (1024 * 1024 + 1),
            }
            worker.stdin.write(json.dumps(oversized) + "\n")
            worker.stdin.flush()
            response = json.loads(worker.stdout.readline())
            self.assertEqual(response["id"], "oversized")
            self.assertIn("Code exceeds", response["error"])

            too_many_lines = {
                "type": "execute",
                "id": "too-many-lines",
                "code": "pass\r" * 20_001,
            }
            worker.stdin.write(json.dumps(too_many_lines) + "\n")
            worker.stdin.flush()
            response = json.loads(worker.stdout.readline())
            self.assertEqual(response["id"], "too-many-lines")
            self.assertIn("Code exceeds", response["error"])
            worker.stdin.close()
            self.assertEqual(worker.wait(timeout=5), 0)
        finally:
            if worker.poll() is None:
                worker.kill()
                worker.wait()
            if not worker.stdin.closed:
                worker.stdin.close()
            worker.stdout.close()

    def test_required_objects_guard_execution_and_source_name_labels_tracebacks(self):
        worker = self._spawn()
        try:
            loaded = self._exec(worker, "sce = object(); counter = 0", rid="load")
            self.assertIsNone(loaded.get("error"), loaded.get("error"))

            guarded = self._exec(
                worker,
                "counter += 1",
                rid="guarded",
                required_objects=["sce"],
                source_name="analysis/scripts/de.py",
            )
            self.assertIsNone(guarded.get("error"), guarded.get("error"))

            missing = self._exec(
                worker,
                "counter = 99",
                rid="missing",
                required_objects=["not_loaded"],
                source_name="analysis/scripts/de.py",
            )
            self.assertIn("required runtime objects are missing: not_loaded", missing["error"])
            counter = self._exec(worker, "counter", rid="counter")
            self.assertEqual(counter["stdout"].strip(), "1")

            traced = self._exec(
                worker,
                "raise RuntimeError('boom')",
                rid="trace",
                source_name="analysis/scripts/de.py",
            )
            self.assertIn("analysis/scripts/de.py", traced["error"])
        finally:
            self._close(worker)

    def test_saved_script_uses_file_relative_inputs_and_successful_exit(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "scripts").mkdir()
            (root / "data.csv").write_text("title\nfirst\nsecond\n", encoding="utf-8")
            source = (
                "import csv, sys\n"
                "from pathlib import Path\n"
                "root = Path(__file__).resolve().parent.parent\n"
                "with (root / 'data.csv').open(encoding='utf-8') as f:\n"
                "    rows = list(csv.DictReader(f))\n"
                "(root / 'browse.html').write_text(str(len(rows)), encoding='utf-8')\n"
                "sys.exit(0)\n"
                "raise AssertionError('unreachable')\n"
            )
            (root / "scripts" / "build.py").write_text(source, encoding="utf-8")
            worker = self._spawn(cwd=tmp)
            try:
                result = self._exec(worker, source, source_name="scripts/build.py")
                self.assertIsNone(result.get("error"), result.get("error"))
                self.assertEqual((root / "browse.html").read_text(encoding="utf-8"), "2")
                following = self._exec(worker, "print(len(rows), '__file__' in globals())")
                self.assertEqual(following["stdout"].strip(), "2 False")
            finally:
                self._close(worker)

    def test_saved_script_restores_file_identity_after_exit_or_error(self):
        worker = self._spawn()
        try:
            self._exec(worker, "__file__ = 'previous.py'; counter = 0")
            for exit_code, succeeds in [(None, True), (0, True), (2, False), ("failed", False), (0.0, False)]:
                with self.subTest(exit_code=exit_code):
                    result = self._exec(
                        worker,
                        f"import sys\ncounter += 1\nsys.exit({exit_code!r})\ncounter = -1",
                        source_name="scripts/step.py",
                    )
                    if succeeds:
                        self.assertIsNone(result.get("error"), result.get("error"))
                    else:
                        self.assertIn("SystemExit", result["error"])
                        self.assertIn("scripts/step.py", result["error"])
                    restored = self._exec(worker, "print(__file__)")
                    self.assertEqual(restored["stdout"].strip(), "previous.py")
            failed = self._exec(worker, "raise ValueError('boom')", source_name="other.py")
            self.assertIn("ValueError: boom", failed["error"])
            restored = self._exec(worker, "print(counter, __file__)")
            self.assertEqual(restored["stdout"].strip(), "5 previous.py")
            # Inline cells keep their original behavior; only named scripts
            # interpret SystemExit(0) as successful script completion.
            inline = self._exec(worker, "raise SystemExit(0)")
            self.assertIn("SystemExit", inline["error"])
        finally:
            self._close(worker)

    def test_computed_name_write_is_reported(self):
        with tempfile.TemporaryDirectory() as tmp:
            worker = self._spawn(cwd=tmp)
            try:
                expected = self._worker_abspath(worker, "fig_1.png")
                response = self._exec(
                    worker,
                    "name = f'fig_{1}.png'\nopen(name, 'w').write('x')",
                    rid="computed",
                )
                self.assertIsNone(response.get("error"), response.get("error"))
                self.assertIn(expected, response.get("files_written") or [])
            finally:
                self._close(worker)

    @unittest.skipUnless(
        _c_level_writer_available(),
        "numpy and matplotlib are both unavailable",
    )
    def test_c_level_library_write_is_reported(self):
        with tempfile.TemporaryDirectory() as tmp:
            worker = self._spawn(cwd=tmp)
            try:
                response = self._exec(
                    worker,
                    "\n".join(
                        [
                            "try:",
                            "    import numpy as np",
                            "    np.save('arr.npy', np.arange(3))",
                            "except Exception:",
                            "    import matplotlib",
                            "    matplotlib.use('Agg')",
                            "    import matplotlib.pyplot as plt",
                            "    plt.plot([1, 2, 3])",
                            "    plt.savefig('plot.png')",
                        ]
                    ),
                    rid="c-level",
                )
                self.assertIsNone(response.get("error"), response.get("error"))
                written = response.get("files_written") or []
                expected_npy = self._worker_abspath(worker, "arr.npy")
                expected_png = self._worker_abspath(worker, "plot.png")
                self.assertTrue(
                    expected_npy in written or expected_png in written,
                    written,
                )
            finally:
                self._close(worker)

    def test_append_mode_is_reported(self):
        with tempfile.TemporaryDirectory() as tmp:
            worker = self._spawn(cwd=tmp)
            try:
                expected = self._worker_abspath(worker, "a.txt")
                response = self._exec(worker, "open('a.txt', 'a').write('x')", rid="append")
                self.assertIsNone(response.get("error"), response.get("error"))
                self.assertIn(expected, response.get("files_written") or [])
            finally:
                self._close(worker)

    def test_a_result_describes_the_interpreter_and_what_is_installed(self):
        with tempfile.TemporaryDirectory() as tmp:
            worker = self._spawn(cwd=tmp)
            try:
                first = self._exec(worker, "x = 1", rid="first")["environment"]
                self.assertEqual(first["language"], "python")
                self.assertEqual(first["version"], sys.version.split()[0])
                self.assertTrue(first["platform"])
                names = [package["name"].lower() for package in first["packages"]]
                self.assertEqual(names, sorted(set(names)))

                # Installed while the worker runs, beside one with an unusable name.
                for folder, name in [("demo-2.1", "wisp-demo"), ("bad-1", "bad\udcff")]:
                    info = Path(tmp, "site-packages", f"{folder}.dist-info")
                    info.mkdir(parents=True)
                    info.joinpath("METADATA").write_bytes(
                        f"Metadata-Version: 2.1\nName: {name}\nVersion: 2.1\n".encode(
                            "utf-8", "surrogateescape"
                        )
                    )
                second = self._exec(
                    worker,
                    "import sys; sys.path.append('site-packages')",
                    rid="second",
                )["environment"]
                self.assertIn({"name": "wisp-demo", "version": "2.1"}, second["packages"])
                for package in second["packages"]:
                    package["name"].encode("utf-8", "strict")
            finally:
                self._close(worker)

    def test_a_cell_names_what_it_takes_from_the_session_and_who_made_it(self):
        with tempfile.TemporaryDirectory() as tmp:
            worker = self._spawn(cwd=tmp)
            try:
                def run(code):
                    response = self._exec(worker, code, rid="cell")
                    self.assertIsNone(response.get("error"), response.get("error"))
                    return response["session"]

                def uses(session):
                    return {use["name"]: use["calls"] for use in session["uses"]}

                loaded = run("import json\ndata = {'a': 1}\nlimit = 3")
                self.assertEqual(loaded["uses"], [])
                # `json` was there before; importing it again binds nothing new.
                self.assertEqual(loaded["sets"], ["data", "limit"])
                self.assertTrue(loaded["complete"])

                # Binds nothing and changes the object in place.
                changed = run("data['b'] = 2")
                self.assertEqual(uses(changed), {"data": [loaded["call"]]})
                self.assertEqual(changed["sets"], [])
                self.assertTrue(changed["uses"][0]["complete"])

                # The module is left out; a number is named with the call that
                # bound it, an object with every call that had it in hand.
                summed = run("total = sum(data.values()) + limit\nprint(json.dumps(total))")
                self.assertEqual(
                    uses(summed),
                    {"data": [loaded["call"], changed["call"]], "limit": [loaded["call"]]},
                )
                self.assertEqual(summed["sets"], ["total"])

                # Bound again from itself: it reads the old object, and what
                # comes after starts from this call.
                copied = run("data = dict(data)")
                self.assertEqual(
                    uses(copied),
                    {"data": [loaded["call"], changed["call"], summed["call"]]},
                )
                self.assertEqual(copied["sets"], ["data"])
                self.assertEqual(uses(run("len(data)")), {"data": [copied["call"]]})

                calls = [loaded["call"], changed["call"], summed["call"], copied["call"]]
                self.assertEqual(len(set(calls)), 4)
                self.assertEqual(len({call.split(":")[0] for call in calls}), 1)
            finally:
                self._close(worker)

    def test_a_function_of_the_session_reads_its_names_when_it_is_called(self):
        with tempfile.TemporaryDirectory() as tmp:
            worker = self._spawn(cwd=tmp)
            try:
                def run(code):
                    response = self._exec(worker, code, rid="cell")
                    self.assertIsNone(response.get("error"), response.get("error"))
                    return response["session"]

                def uses(session):
                    return {use["name"]: use["calls"] for use in session["uses"]}

                first = run("table = [1, 2, 3]")
                defined = run("def total():\n    return sum(table)")
                self.assertEqual(uses(defined), {"table": [first["call"]]})
                second = run("table = [10, 20]")
                # What it adds up is the table of the call before, and not the
                # one that was there when the function was written.
                called = run("print(total())")
                self.assertEqual(
                    uses(called), {"total": [defined["call"]], "table": [second["call"]]}
                )
                self.assertTrue(called["complete"])

                # Through a method of an object, a function written inside
                # another, and a function with some of its arguments filled in.
                made = run(
                    "import functools\n"
                    "class Report:\n"
                    "    def rows(self):\n"
                    "        def inner():\n"
                    "            return [row for row in table]\n"
                    "        return inner()\n"
                    "report = Report()\n"
                    "half = functools.partial(total)"
                )
                third = run("table = [5]")
                for code, name in (("report.rows()", "report"), ("half()", "half")):
                    taken = uses(run(code))
                    self.assertEqual(taken[name], [made["call"]], code)
                    self.assertEqual(taken["table"][0], third["call"], code)

                # A cell that binds the name first hands the function its own.
                own = run("table = [8]\ntotal()")
                self.assertEqual(uses(own), {"total": [defined["call"]]})
                # A library's function reads no name of the session.
                self.assertEqual(uses(run("functools.reduce(max, [1])")), {})
            finally:
                self._close(worker)

    def test_a_cell_takes_from_the_session_only_what_it_does_not_bind_first(self):
        with tempfile.TemporaryDirectory() as tmp:
            worker = self._spawn(cwd=tmp)
            try:
                def names(code):
                    response = self._exec(worker, code, rid="cell")
                    return sorted(use["name"] for use in response["session"]["uses"])

                first = self._exec(
                    worker,
                    "from math import sqrt\nx = 1\nfactor = 2\nrows = [1, 2]\nv = 0",
                    rid="first",
                )["session"]
                self.assertEqual(names("x = 5\nprint(x)"), [])
                self.assertEqual(names("x = x + 1"), ["x"])
                self.assertEqual(names("x += 1"), ["x"])
                # Imported from a library: the interpreter's report names it.
                self.assertEqual(names("sqrt(x)"), ["x"])
                # A loop variable of its own, and one of a comprehension.
                self.assertEqual(names("for v in rows:\n    print(v)"), ["rows"])
                self.assertEqual(names("[v * factor for v in rows]"), ["factor", "rows"])

                # A function takes what it does not bind itself, where it is
                # written. Calling it later takes the function, and what its
                # code reads then; a default was taken when it was written.
                defined = self._exec(
                    worker,
                    "def scale(value, by=factor):\n"
                    "    local = value * by\n"
                    "    return local * x + len(rows)\n",
                    rid="defined",
                )["session"]
                self.assertEqual(
                    sorted(use["name"] for use in defined["uses"]), ["factor", "rows", "x"]
                )
                self.assertEqual(defined["sets"], ["scale"])
                called = self._exec(worker, "scale(3)", rid="called")["session"]
                self.assertEqual(
                    [use["name"] for use in called["uses"]], ["scale", "x", "rows"]
                )
                self.assertEqual(called["uses"][0]["calls"], [defined["call"]])
                self.assertTrue(first["call"])

                # A failing cell is named for what it had in hand all the same.
                failed = self._exec(worker, "rows.missing()", rid="failed")
                self.assertIn("AttributeError", failed["error"])
                self.assertEqual([use["name"] for use in failed["session"]["uses"]], ["rows"])
                later = self._exec(worker, "len(rows)", rid="later")["session"]
                self.assertIn(failed["session"]["call"], later["uses"][0]["calls"])

                # A cell that cannot be read says nothing.
                broken = self._exec(worker, "x = (", rid="broken")
                self.assertIn("SyntaxError", broken["error"])
                self.assertNotIn("session", broken)
            finally:
                self._close(worker)

    def test_a_file_read_under_a_name_the_code_does_not_spell_out_is_reported(self):
        with tempfile.TemporaryDirectory() as tmp:
            Path(tmp, "data").mkdir()
            for name in ("a.csv", "b.csv", "unread.csv"):
                Path(tmp, "data", name).write_text("x\n1\n", encoding="utf-8")
            worker = self._spawn(cwd=tmp)
            try:
                self._configure_write_scope(worker, tmp)
                # The path is set in one cell and used in the next.
                first = self._exec(worker, "import os\nfolder = 'da' + 'ta'", rid="set")
                self.assertEqual(first.get("files_read"), [])
                response = self._exec(
                    worker,
                    "\n".join(
                        [
                            "rows = []",
                            "for name in sorted(os.listdir(folder)):",
                            "    if name != 'unread.csv':",
                            "        with open(os.path.join(folder, name)) as handle:",
                            "            rows.append(handle.read())",
                            # Twice, by another spelling, and through a descriptor.
                            "open('./data/a.csv', 'rb').close()",
                            "os.close(os.open('data/b.csv', os.O_RDONLY))",
                        ]
                    ),
                    rid="read",
                )
                self.assertIsNone(response.get("error"), response.get("error"))
                self.assertEqual(response.get("files_read"), ["data/a.csv", "data/b.csv"])
                self.assertEqual(response.get("files_written"), [])
                # Each cell says what it read itself.
                again = self._exec(worker, "len(rows)", rid="again")
                self.assertEqual(again.get("files_read"), [])
            finally:
                self._close(worker)

    def test_what_a_cell_wrote_or_could_not_open_is_not_what_it_read(self):
        with tempfile.TemporaryDirectory() as tmp, tempfile.TemporaryDirectory() as outside:
            Path(tmp, "kept.csv").write_text("kept", encoding="utf-8")
            Path(tmp, "rewritten.csv").write_text("before", encoding="utf-8")
            Path(tmp, "folder").mkdir()
            Path(outside, "elsewhere.csv").write_text("x", encoding="utf-8")
            worker = self._spawn(cwd=tmp)
            try:
                self._configure_write_scope(worker, tmp)
                response = self._exec(
                    worker,
                    "\n".join(
                        [
                            "import os",
                            "open('kept.csv').read()",
                            # Written first: the cell's own file.
                            "open('made.csv', 'w').write('x')",
                            "open('made.csv').read()",
                            # Read and then written again: the host goes by the code.
                            "text = open('rewritten.csv').read()",
                            "open('rewritten.csv', 'w').write(text + ' after')",
                            f"open({str(Path(outside, 'elsewhere.csv'))!r}).read()",
                            "for missing in ('nowhere.csv', 'folder'):",
                            "    try:",
                            "        open(missing).read()",
                            "    except OSError:",
                            "        pass",
                        ]
                    ),
                    rid="mixed",
                )
                self.assertIsNone(response.get("error"), response.get("error"))
                self.assertEqual(response.get("files_read"), ["kept.csv"])
                self.assertEqual(
                    sorted(response.get("files_written")), ["made.csv", "rewritten.csv"]
                )
            finally:
                self._close(worker)

    def test_attachments_count_as_read_where_the_host_says_so(self):
        for read_skip_dirs, expected in (
            # Left out, what is not reported as written is not reported as read.
            (None, ["counts.csv"]),
            ([".git", "__pycache__"], ["counts.csv", "uploads/sheet.csv"]),
        ):
            with tempfile.TemporaryDirectory() as tmp:
                Path(tmp, "counts.csv").write_text("x", encoding="utf-8")
                for folder in ("uploads", ".git", "__pycache__"):
                    Path(tmp, folder).mkdir()
                    Path(tmp, folder, "sheet.csv").write_text("x", encoding="utf-8")
                worker = self._spawn(cwd=tmp)
                try:
                    self._configure_write_scope(worker, tmp, read_skip_dirs=read_skip_dirs)
                    response = self._exec(
                        worker,
                        "for path in ('counts.csv', 'uploads/sheet.csv', '.git/sheet.csv',"
                        " '__pycache__/sheet.csv'):\n    open(path).read()",
                        rid="attachments",
                    )
                    self.assertIsNone(response.get("error"), response.get("error"))
                    self.assertEqual(response.get("files_read"), expected)
                finally:
                    self._close(worker)

    def test_the_interpreter_s_own_files_are_not_what_a_cell_read(self):
        with tempfile.TemporaryDirectory() as tmp:
            Path(tmp, "helper.py").write_text("VALUE = 3\n", encoding="utf-8")
            worker = self._spawn(cwd=tmp)
            try:
                self._configure_write_scope(worker, tmp)
                response = self._exec(
                    worker,
                    "\n".join(
                        [
                            "import sys, sysconfig",
                            "sys.path.insert(0, '.')",
                            # The standard library, read by its path as well.
                            "import wave, colorsys",
                            "open(sysconfig.get_paths()['stdlib'] + '/wave.py').read()",
                            # A module of the project is an input.
                            "import helper",
                        ]
                    ),
                    rid="imports",
                )
                self.assertIsNone(response.get("error"), response.get("error"))
                self.assertEqual(response.get("files_read"), ["helper.py"])
            finally:
                self._close(worker)
            # The next session imports it from its bytecode, and by a name the
            # code does not spell out.
            # Written here, because the environment may keep Python from it.
            import py_compile

            # Wherever this interpreter keeps its cache: the worker is the same.
            cached = py_compile.compile(str(Path(tmp, "helper.py")), doraise=True)
            self.assertTrue(os.path.isfile(cached), cached)
            worker = self._spawn(cwd=tmp)
            try:
                self._configure_write_scope(worker, tmp)
                response = self._exec(
                    worker,
                    "import sys, importlib\nsys.path.insert(0, '.')\n"
                    "importlib.import_module('hel' + 'per').VALUE",
                    rid="cached",
                )
                self.assertIsNone(response.get("error"), response.get("error"))
                self.assertEqual(response.get("files_read"), ["helper.py"])
            finally:
                self._close(worker)

    def test_an_environment_inside_the_project_is_still_the_environment(self):
        sys.path.insert(0, str(Path(__file__).parent))
        try:
            import kernel_worker
        finally:
            sys.path.pop(0)
        with tempfile.TemporaryDirectory() as tmp:
            project = os.path.realpath(tmp)
            roots = kernel_worker._interpreter_roots(project)
            self.assertTrue(roots)
            self.assertTrue(all(root.endswith(os.sep) for root in roots))
            self.assertTrue(
                any((sys.prefix.rstrip(os.sep) + os.sep).startswith(root) for root in roots)
            )
            # A folder that holds the project is no root, or nothing would count.
            inside = os.path.join(sys.prefix, "share", "project")
            self.assertFalse(
                any(
                    (inside + os.sep).startswith(root)
                    for root in kernel_worker._interpreter_roots(inside)
                )
            )
            observer = kernel_worker._WriteObserver()
            observer.configure(project, [".git"])
            environment = os.path.join(project, ".pixi", "envs", "default")
            os.makedirs(os.path.join(environment, "lib"))
            for name in ("data.csv", os.path.join(".pixi", "envs", "default", "lib", "module.py")):
                Path(project, name).write_text("x", encoding="utf-8")
            observer._own_roots = (environment + os.sep,)
            observer.begin()
            observer.hook("open", (os.path.join(environment, "lib", "module.py"), "r", 0))
            observer.hook("open", (os.path.join(project, "data.csv"), "r", 0))
            self.assertEqual(observer.finish(), [])
            self.assertEqual(observer.reads(), ["data.csv"])

    def test_too_many_reads_are_not_reported_at_all(self):
        with tempfile.TemporaryDirectory() as tmp:
            Path(tmp, "tiles").mkdir()
            for index in range(600):
                Path(tmp, "tiles", f"{index}.txt").write_text("x", encoding="utf-8")
            worker = self._spawn(cwd=tmp)
            try:
                self._configure_write_scope(worker, tmp)
                response = self._exec(
                    worker,
                    "import os\nfor name in os.listdir('tiles'):\n"
                    "    open(os.path.join('tiles', name)).read()\n"
                    "open('out.csv', 'w').write('x')",
                    rid="many",
                )
                self.assertIsNone(response.get("error"), response.get("error"))
                self.assertNotIn("files_read", response)
                self.assertEqual(response.get("files_written"), ["out.csv"])
                # The next cell is observed again.
                after = self._exec(worker, "open('tiles/1.txt').read()", rid="after")
                self.assertEqual(after.get("files_read"), ["tiles/1.txt"])
            finally:
                self._close(worker)

    def test_reads_are_only_reported_for_a_project_the_host_named(self):
        with tempfile.TemporaryDirectory() as tmp:
            Path(tmp, "counts.csv").write_text("x", encoding="utf-8")
            worker = self._spawn(cwd=tmp)
            try:
                response = self._exec(worker, "open('counts.csv').read()", rid="bare")
                self.assertIsNone(response.get("error"), response.get("error"))
                self.assertNotIn("files_read", response)
            finally:
                self._close(worker)

    def test_a_file_h5py_opens_is_reported_by_its_mode(self):
        fake = "\n".join(
            [
                "class File:",
                "    def __init__(self, name, mode='r', driver=None, **kwds):",
                "        self.filename, self.mode = name, mode",
            ]
        )
        with tempfile.TemporaryDirectory() as tmp, tempfile.TemporaryDirectory() as packages:
            Path(packages, "h5py.py").write_text(fake + "\n", encoding="utf-8")
            for name in ("cells.h5ad", "raw.h5", "store.h5", "late.loom"):
                Path(tmp, name).write_bytes(b"hdf")
            worker = self._spawn(cwd=tmp)
            try:
                self._configure_write_scope(worker, tmp)
                response = self._exec(
                    worker,
                    "\n".join(
                        [
                            "import sys, pathlib",
                            f"sys.path.insert(0, {packages!r})",
                            "import h5py",
                            "name = 'cells' + '.h5ad'",
                            "handle = h5py.File(name)",
                            "h5py.File(name=pathlib.Path('raw.h5'), mode='r')",
                            # Opened to be changed, and left as it was.
                            "h5py.File('store.h5', 'r+')",
                            "h5py.File('nowhere.h5', 'r')",
                            "print(handle.filename, handle.mode)",
                        ]
                    ),
                    rid="h5py",
                )
                self.assertIsNone(response.get("error"), response.get("error"))
                self.assertEqual(response["stdout"].strip(), "cells.h5ad r")
                self.assertEqual(response.get("files_read"), ["cells.h5ad", "raw.h5"])
                self.assertEqual(response.get("files_written"), [])
                # Imported without an import statement, in a later cell.
                later = self._exec(
                    worker,
                    "import importlib\ndel sys.modules['h5py']\n"
                    "h5 = importlib.import_module('h5py')\n"
                    "print(h5 is not h5py)",
                    rid="reimport",
                )
                self.assertIsNone(later.get("error"), later.get("error"))
                self.assertEqual(later["stdout"].strip(), "True")
                response = self._exec(worker, "h5.File('late.loom').mode", rid="late")
                self.assertIsNone(response.get("error"), response.get("error"))
                self.assertEqual(response.get("files_read"), ["late.loom"])
            finally:
                self._close(worker)

    def test_readonly_open_is_not_reported(self):
        with tempfile.TemporaryDirectory() as tmp:
            Path(tmp, "a.txt").write_text("hi", encoding="utf-8")
            worker = self._spawn(cwd=tmp)
            try:
                expected = self._worker_abspath(worker, "a.txt")
                response = self._exec(worker, "open('a.txt').read()", rid="read")
                self.assertIsNone(response.get("error"), response.get("error"))
                self.assertNotIn(expected, response.get("files_written") or [])
            finally:
                self._close(worker)

    def test_failed_open_is_not_reported(self):
        with tempfile.TemporaryDirectory() as tmp:
            worker = self._spawn(cwd=tmp)
            try:
                expected = self._worker_abspath(worker, os.path.join("missing_dir", "nope.txt"))
                response = self._exec(
                    worker,
                    "open('missing_dir/nope.txt', 'w')",
                    rid="failed",
                )
                self.assertIsNotNone(response.get("error"))
                self.assertNotIn(expected, response.get("files_written") or [])
            finally:
                self._close(worker)

    def test_write_then_raise_still_reports_the_path(self):
        with tempfile.TemporaryDirectory() as tmp:
            worker = self._spawn(cwd=tmp)
            try:
                expected = self._worker_abspath(worker, "boom.txt")
                response = self._exec(
                    worker,
                    "open('boom.txt', 'w').write('x')\nraise RuntimeError('nope')",
                    rid="raise",
                )
                self.assertIsNotNone(response.get("error"))
                self.assertIn(expected, response.get("files_written") or [])
            finally:
                self._close(worker)

    def test_bytes_path_write_is_reported_and_does_not_kill_the_worker(self):
        # Regression: a bytes path used to crash json.dumps (bytes are not
        # serializable), killing the worker and the whole session's state.
        with tempfile.TemporaryDirectory() as tmp:
            worker = self._spawn(cwd=tmp)
            try:
                expected = self._worker_abspath(worker, "bytes_path.txt")
                response = self._exec(
                    worker,
                    "open(b'bytes_path.txt', 'wb').write(b'x')",
                    rid="bytes",
                )
                self.assertIsNone(response.get("error"), response.get("error"))
                self.assertIn(expected, response.get("files_written") or [])
                # The worker must survive to run another cell.
                follow_up = self._exec(worker, "print('alive')", rid="bytes-2")
                self.assertIsNone(follow_up.get("error"))
            finally:
                self._close(worker)

    def test_undecodable_filename_is_skipped_not_reported(self):
        # A surrogate-escaped name (non-UTF-8 filename) must never reach the
        # protocol: the host's strict JSON parser rejects lone surrogates,
        # which would lose the whole result frame. The path is skipped and
        # falls back to host-side inference. The open itself may fail on
        # filesystems that require valid UTF-8 names (macOS); either way the
        # response must parse and must not carry the path.
        with tempfile.TemporaryDirectory() as tmp:
            worker = self._spawn(cwd=tmp)
            try:
                response = self._exec(
                    worker,
                    "open('f_\\udcff.txt', 'w').write('x')",
                    rid="surrogate",
                )
                for path in response.get("files_written") or []:
                    path.encode("utf-8", "strict")
                    self.assertNotIn("f_", os.path.basename(path))
                follow_up = self._exec(worker, "print('alive')", rid="surrogate-2")
                self.assertIsNone(follow_up.get("error"))
            finally:
                self._close(worker)

    def test_sqlite3_database_write_is_not_reported(self):
        with tempfile.TemporaryDirectory() as tmp:
            worker = self._spawn(cwd=tmp)
            try:
                expected = self._worker_abspath(worker, "db.sqlite")
                response = self._exec(
                    worker,
                    "\n".join(
                        [
                            "import sqlite3",
                            "conn = sqlite3.connect('db.sqlite')",
                            "conn.execute('create table t(x)')",
                            "conn.execute('insert into t values (1)')",
                            "conn.commit()",
                            "conn.close()",
                        ]
                    ),
                    rid="sqlite",
                )
                self.assertIsNone(response.get("error"), response.get("error"))
                written = response.get("files_written")
                self.assertIsNotNone(written)
                self.assertFalse(
                    any(
                        path == expected
                        or path.startswith(expected + "-")
                        for path in written
                    ),
                    written,
                )
            finally:
                self._close(worker)

    def test_cap_omits_files_written_when_exceeded(self):
        with tempfile.TemporaryDirectory() as tmp:
            worker = self._spawn(cwd=tmp)
            try:
                self._configure_write_scope(worker, tmp)
                response = self._exec(
                    worker,
                    "for i in range(513):\n    open(f'f{i}.txt', 'w').write('x')",
                    rid="cap",
                )
                self.assertIsNone(response.get("error"), response.get("error"))
                self.assertNotIn("files_written", response)
                self.assertNotIn("files_written_base", response)
            finally:
                self._close(worker)

    def test_bytecode_cache_is_not_reported(self):
        with tempfile.TemporaryDirectory() as tmp:
            Path(tmp, "helper_mod.py").write_text("V = 1\n", encoding="utf-8")
            worker = self._spawn(cwd=tmp)
            try:
                response = self._exec(
                    worker,
                    "import sys\nsys.path.insert(0, '.')\nimport helper_mod",
                    rid="pycache",
                )
                self.assertIsNone(response.get("error"), response.get("error"))
                written = response.get("files_written")
                self.assertIsNotNone(written)
                self.assertFalse(
                    [path for path in written if "__pycache__" in path],
                    written,
                )
            finally:
                self._close(worker)

    def test_bytecode_cache_does_not_consume_the_cap(self):
        # The host discards `__pycache__` paths, so they must not evict the
        # real outputs of the same cell from the report.
        with tempfile.TemporaryDirectory() as tmp:
            for index in range(300):
                Path(tmp, f"mod_{index}.py").write_text(f"V = {index}\n", encoding="utf-8")
            worker = self._spawn(cwd=tmp)
            try:
                self._configure_write_scope(worker, tmp)
                response = self._exec(
                    worker,
                    "\n".join(
                        [
                            "import os, sys",
                            "sys.path.insert(0, '.')",
                            "for i in range(300):",
                            "    __import__(f'mod_{i}')",
                            "os.makedirs('results', exist_ok=True)",
                            "for i in range(250):",
                            "    open(f'results/out_{i}.csv', 'w').write('x')",
                        ]
                    ),
                    rid="pycache-cap",
                )
                self.assertIsNone(response.get("error"), response.get("error"))
                written = response.get("files_written")
                self.assertIsNotNone(written, "300 discarded .pyc paths exhausted the cap")
                self.assertEqual(len(written), 250, written)
                self.assertEqual(response.get("files_written_base"), "project")
                self.assertTrue(all(path.startswith("results/") for path in written), written)
            finally:
                self._close(worker)

    def test_all_host_skipped_directories_are_filtered_before_the_cap(self):
        with tempfile.TemporaryDirectory() as tmp:
            worker = self._spawn(cwd=tmp)
            try:
                self._configure_write_scope(worker, tmp)
                response = self._exec(
                    worker,
                    "\n".join(
                        [
                            "import os",
                            "for directory in ['.git', '.venv', 'node_modules', '.wisp', 'uploads']:",
                            "    os.makedirs(directory, exist_ok=True)",
                            "    for i in range(120):",
                            "        open(os.path.join(directory, f'noise_{i}.txt'), 'w').write('x')",
                            "os.makedirs('results', exist_ok=True)",
                            "for i in range(250):",
                            "    open(f'results/out_{i}.csv', 'w').write('x')",
                        ]
                    ),
                    rid="all-skipped-cap",
                )
                self.assertIsNone(response.get("error"), response.get("error"))
                written = response.get("files_written")
                self.assertEqual(len(written or []), 250, written)
                self.assertTrue(all(path.startswith("results/") for path in written), written)
            finally:
                self._close(worker)

    def test_outside_project_writes_do_not_consume_the_cap(self):
        with tempfile.TemporaryDirectory() as tmp, tempfile.TemporaryDirectory() as outside:
            worker = self._spawn(cwd=tmp)
            try:
                self._configure_write_scope(worker, tmp)
                response = self._exec(
                    worker,
                    "\n".join(
                        [
                            "import os",
                            f"outside = {outside!r}",
                            "for i in range(600):",
                            "    open(os.path.join(outside, f'noise_{i}.txt'), 'w').write('x')",
                            "os.makedirs('results', exist_ok=True)",
                            "for i in range(250):",
                            "    open(f'results/out_{i}.csv', 'w').write('x')",
                        ]
                    ),
                    rid="outside-cap",
                )
                self.assertIsNone(response.get("error"), response.get("error"))
                written = response.get("files_written")
                self.assertEqual(len(written or []), 250, written)
                self.assertTrue(all(path.startswith("results/") for path in written), written)
            finally:
                self._close(worker)

    def test_unchanged_intent_candidates_do_not_consume_the_report_cap(self):
        with tempfile.TemporaryDirectory() as tmp:
            for index in range(600):
                Path(tmp, f"existing_{index}.txt").write_text("x", encoding="utf-8")
            worker = self._spawn(cwd=tmp)
            try:
                self._configure_write_scope(worker, tmp)
                response = self._exec(
                    worker,
                    "\n".join(
                        [
                            "import os",
                            "for i in range(600):",
                            "    open(f'existing_{i}.txt', 'a').close()",
                            "os.makedirs('results', exist_ok=True)",
                            "for i in range(250):",
                            "    open(f'results/out_{i}.csv', 'w').write('x')",
                        ]
                    ),
                    rid="unchanged-candidates",
                )
                self.assertIsNone(response.get("error"), response.get("error"))
                written = response.get("files_written")
                self.assertEqual(len(written or []), 250, written)
                self.assertTrue(all(path.startswith("results/") for path in written), written)
            finally:
                self._close(worker)

    def test_leaf_named_like_a_skipped_directory_is_reported(self):
        with tempfile.TemporaryDirectory() as tmp:
            worker = self._spawn(cwd=tmp)
            try:
                self._configure_write_scope(worker, tmp)
                response = self._exec(worker, "open('uploads', 'w').write('x')", rid="skip-leaf")
                self.assertIsNone(response.get("error"), response.get("error"))
                self.assertEqual(response.get("files_written"), ["uploads"])
                self.assertEqual(response.get("files_written_base"), "project")
            finally:
                self._close(worker)

    def test_write_intent_without_a_write_is_not_reported(self):
        # `r+` and a bare `a` carry write intent but change nothing. Opening a
        # store read-only through such a mode is idiomatic (`h5py.File(p, "a")`).
        with tempfile.TemporaryDirectory() as tmp:
            Path(tmp, "data.h5").write_text("existing", encoding="utf-8")
            Path(tmp, "run.log").write_text("log\n", encoding="utf-8")
            worker = self._spawn(cwd=tmp)
            try:
                response = self._exec(
                    worker,
                    "open('data.h5', 'r+').read()\nopen('run.log', 'a').close()",
                    rid="intent-only",
                )
                self.assertIsNone(response.get("error"), response.get("error"))
                self.assertEqual(response.get("files_written"), [])
            finally:
                self._close(worker)

    def test_write_through_an_intent_mode_is_still_reported(self):
        with tempfile.TemporaryDirectory() as tmp:
            Path(tmp, "data.h5").write_text("existing", encoding="utf-8")
            Path(tmp, "run.log").write_text("log\n", encoding="utf-8")
            worker = self._spawn(cwd=tmp)
            try:
                expected = {
                    self._worker_abspath(worker, "data.h5"),
                    self._worker_abspath(worker, "run.log"),
                }
                response = self._exec(
                    worker,
                    "open('data.h5', 'r+').write('mutated')\n"
                    "open('run.log', 'a').write('more\\n')",
                    rid="intent-write",
                )
                self.assertIsNone(response.get("error"), response.get("error"))
                self.assertEqual(set(response.get("files_written") or []), expected)
            finally:
                self._close(worker)

    def test_same_length_rewrite_is_reported(self):
        # Size alone cannot see this write; the mtime half of the pre/post
        # comparison is what keeps the credit.
        with tempfile.TemporaryDirectory() as tmp:
            Path(tmp, "same.csv").write_text("AAAAAAAAAAA", encoding="utf-8")
            worker = self._spawn(cwd=tmp)
            try:
                expected = self._worker_abspath(worker, "same.csv")
                response = self._exec(
                    worker,
                    "open('same.csv', 'w').write('BBBBBBBBBBB')",
                    rid="same-length",
                )
                self.assertIsNone(response.get("error"), response.get("error"))
                self.assertIn(expected, response.get("files_written") or [])
                self.assertEqual(Path(tmp, "same.csv").stat().st_size, 11)
            finally:
                self._close(worker)


if __name__ == "__main__":
    unittest.main()
