"""Execute a session (or a subset of its cells) the way the Wisp kernel does,
optionally under the observer, and compute target signatures for replay
comparison. `python3 harness.py replay '<json>'` runs one replay in a fresh
interpreter and prints its signature as JSON."""
import contextlib
import hashlib
import io
import json
import os
import shutil
import sys
import tempfile
import time
import traceback

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)

import data_gen  # noqa: E402

_TEMPLATE = None


def template_dir():
    global _TEMPLATE
    if _TEMPLATE is None:
        _TEMPLATE = os.path.join(tempfile.gettempdir(), "wisp-proto-a-template")
        if not os.path.exists(os.path.join(_TEMPLATE, "data", "counts.csv")):
            data_gen.make(_TEMPLATE)
    return _TEMPLATE


def fresh_workdir():
    d = tempfile.mkdtemp(prefix="wisp-proto-a-")
    src = template_dir()
    shutil.copytree(os.path.join(src, "data"), os.path.join(d, "data"))
    shutil.copy(os.path.join(src, "mathutil.py"), d)
    return d


def _files(d):
    out = {}
    for root, _, names in os.walk(d):
        if "__pycache__" in root or os.sep + "data" in root:
            continue
        for n in names:
            p = os.path.join(root, n)
            with open(p, "rb") as fh:
                out[os.path.relpath(p, d)] = hashlib.sha1(fh.read()).hexdigest()[:16]
    return out


def _error_lineno(tb_exc, tag):
    ln = None
    for fr in traceback.extract_tb(tb_exc.__traceback__):
        if fr.filename == tag:
            ln = fr.lineno
    return ln


def exec_cell(code, tag, ns):
    try:
        compiled = compile(code, tag, "eval")
    except SyntaxError:
        exec(compile(code, tag, "exec"), ns)
        return
    result = eval(compiled, ns)
    if result is not None:
        print(repr(result))


def run(cells, indices, mode="plain", workdir=None):
    """mode: plain | l1 | full. indices are 1-based cell numbers."""
    import tracer_py

    workdir = workdir or fresh_workdir()
    old_cwd = os.getcwd()
    os.chdir(workdir)
    sys.path.insert(0, workdir)
    for m in ("minipd", "miniplot", "mathutil"):
        sys.modules.pop(m, None)
    if mode == "plain":
        ns = {"__name__": "__main__", "__builtins__": __builtins__}
        obs = None
    elif mode == "lite":
        ns = {"__name__": "__main__"}
        obs = tracer_py.LiteObserver(ns, deep=True)
        obs.dynamic_reads = set()
        ns["__builtins__"] = tracer_py.make_lite_builtins(ns, obs.dynamic_reads)
    else:
        ns = tracer_py.TracingNamespace({"__name__": "__main__", "__builtins__": __builtins__})
        obs = tracer_py.Observer(ns, deep=(mode == "full"))
    records = []
    try:
        for idx in indices:
            code = cells[idx - 1]
            tag = f"<cell:{idx}>"
            files0 = _files(workdir)
            buf = io.StringIO()
            err, lineno = None, None
            t0 = time.perf_counter()
            if mode == "lite":
                try:
                    co = compile(code, tag, "exec")
                except SyntaxError:
                    co = None
                obs.begin(co)
                obs.dynamic_reads.clear()
            elif obs:
                obs.begin()
            with contextlib.redirect_stdout(buf):
                try:
                    exec_cell(code, tag, ns)
                except BaseException as e:  # noqa: BLE001
                    err = f"{type(e).__name__}: {e}"
                    lineno = _error_lineno(e, tag)
            t_exec = time.perf_counter()
            o = obs.finish() if obs else None
            t1 = time.perf_counter()
            files1 = _files(workdir)
            written = sorted(k for k, v in files1.items() if files0.get(k) != v)
            records.append({
                "cell": idx, "error": err, "error_lineno": lineno,
                "stdout": buf.getvalue()[-2000:], "files_written": written,
                "file_hashes": {k: files1[k] for k in written},
                "observed": o, "t_exec_s": t_exec - t0, "t_total_s": t1 - t0,
            })
    finally:
        os.chdir(old_cwd)
        sys.path.remove(workdir)
    return records, ns, workdir


def signature(record, ns, bound_names):
    import tracer_py

    vals = {}
    for n in bound_names:
        if n in ns:
            d, _ = tracer_py.l2(dict.__getitem__(ns, n) if isinstance(ns, dict) else ns[n])
            vals[n] = d
        else:
            vals[n] = "<undefined>"
    return {"error": record["error"], "stdout": record["stdout"],
            "files": record["file_hashes"], "values": vals}


def replay(cells, indices, target, bound_names):
    records, ns, wd = run(cells, indices, mode="plain")
    rec = records[-1]
    assert rec["cell"] == target
    errors = [r["cell"] for r in records[:-1] if r["error"]]
    sig = signature(rec, ns, bound_names)
    shutil.rmtree(wd, ignore_errors=True)
    return {"signature": sig, "errored_cells": errors}


if __name__ == "__main__":
    if sys.argv[1] == "replay":
        args = json.loads(sys.argv[2])
        cells = args.get("cells") or __import__(args["module"]).CELLS
        print(json.dumps(replay(cells, args["indices"], args["target"], args["bound"])))
