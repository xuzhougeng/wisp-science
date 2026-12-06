"""Prototype B (throwaway): which Python readers does `sys.addaudithook` see?

For every reader case, a fresh child interpreter:
  1. registers an audit hook that records every event whose arguments mention
     the case's fixture path (open, os.open, sqlite3.connect, subprocess.Popen,
     shutil.copyfile, mmap.__new__, ...), plus a few path-free events
     (subprocess.Popen, os.system, os.posix_spawn) that matter for attribution;
  2. runs the reader on a fixture created beforehand in a scratch directory;
  3. prints the events as JSON.
The parent runs each case twice: plain, and with the DYLD/LD_PRELOAD open
interposer (`--shim`), whose log shows the C-level opens the hook misses.

Usage:
  python readers_coverage.py --work DIR [--shim /abs/openlog.dylib] [--entry-shims] [--sandbox] [--out results.json]

--entry-shims also installs the API-entry wrappers from entry_shims.py (h5py,
pysam, pyarrow, polars, netCDF4) after the case's imports.

Cases whose libraries are not importable are reported as "skipped".
"""

import argparse
import json
import os
import subprocess
import sys
import tempfile
import time
import textwrap

# --------------------------------------------------------------------------
# Fixture builders: run once in the parent with whatever libraries exist.
# --------------------------------------------------------------------------


def build_fixtures(work):
    fx = {}

    def p(name):
        return os.path.join(work, name)

    with open(p("table.csv"), "w") as f:
        f.write("a,b\n" + "".join(f"{i},{i*2}\n" for i in range(1000)))
    fx["csv"] = p("table.csv")
    with open(p("notes.txt"), "w") as f:
        f.write("hello\n")
    fx["txt"] = p("notes.txt")
    with open(p("cfg.json"), "w") as f:
        f.write('{"k": 1}')
    fx["json"] = p("cfg.json")
    import gzip

    with gzip.open(p("table.csv.gz"), "wt") as f:
        f.write("a,b\n1,2\n")
    fx["gz"] = p("table.csv.gz")
    import pickle

    with open(p("obj.pkl"), "wb") as f:
        pickle.dump({"x": 1}, f)
    fx["pkl"] = p("obj.pkl")
    import sqlite3

    con = sqlite3.connect(p("db.sqlite"))
    con.execute("create table t(x)")
    con.execute("insert into t values (1)")
    con.commit()
    con.close()
    fx["sqlite"] = p("db.sqlite")
    with open(p("helper_mod.py"), "w") as f:
        f.write("VALUE = 42\n")
    fx["pymod"] = p("helper_mod.py")
    try:
        import numpy as np

        np.save(p("arr.npy"), np.arange(1000))
        np.savez(p("arrs.npz"), a=np.arange(10))
        np.arange(1000, dtype="int64").tofile(p("raw.bin"))
        fx["npy"], fx["npz"], fx["raw"] = p("arr.npy"), p("arrs.npz"), p("raw.bin")
    except ImportError:
        pass
    try:
        from PIL import Image

        Image.new("RGB", (8, 8)).save(p("img.png"))
        fx["png"] = p("img.png")
    except ImportError:
        pass
    try:
        import pandas as pd

        df = pd.DataFrame({"a": range(1000), "b": range(1000)})
        try:
            df.to_parquet(p("table.parquet"))
            fx["parquet"] = p("table.parquet")
            df.to_feather(p("table.feather"))
            fx["feather"] = p("table.feather")
        except Exception:
            pass
    except ImportError:
        pass
    try:
        import h5py
        import numpy as np

        with h5py.File(p("store.h5"), "w") as f:
            f["x"] = np.arange(10)
        fx["h5"] = p("store.h5")
    except ImportError:
        pass
    try:
        import anndata as ad
        import numpy as np

        ad.AnnData(np.ones((5, 3), dtype="float32")).write_h5ad(p("cells.h5ad"))
        fx["h5ad"] = p("cells.h5ad")
    except ImportError:
        pass
    try:
        import pysam

        header = {"HD": {"VN": "1.0"}, "SQ": [{"LN": 1000, "SN": "chr1"}]}
        with pysam.AlignmentFile(p("reads.bam"), "wb", header=header) as out:
            a = pysam.AlignedSegment()
            a.query_name = "r1"
            a.query_sequence = "ACGT"
            a.flag = 0
            a.reference_id = 0
            a.reference_start = 10
            a.mapping_quality = 20
            a.cigarstring = "4M"
            a.query_qualities = pysam.qualitystring_to_array("IIII")
            out.write(a)
        fx["bam"] = p("reads.bam")
        with open(p("seqs.fa"), "w") as f:
            f.write(">s1\nACGT\n")
        fx["fasta"] = p("seqs.fa")
    except ImportError:
        pass
    return fx


# --------------------------------------------------------------------------
# Cases: (name, fixture key, required imports, code). `P` is the fixture path.
# --------------------------------------------------------------------------

CASES = [
    ("builtin open", "txt", [], "open(P).read()"),
    ("pathlib read_text", "txt", [], "import pathlib; pathlib.Path(P).read_text()"),
    ("os.open", "txt", [], "import os; fd=os.open(P, os.O_RDONLY); os.read(fd, 10); os.close(fd)"),
    ("io.FileIO", "txt", [], "import io; io.FileIO(P).read()"),
    ("csv module", "csv", [], "import csv; list(csv.reader(open(P)))"),
    ("json.load", "json", [], "import json; json.load(open(P))"),
    ("gzip.open", "gz", [], "import gzip; gzip.open(P).read()"),
    ("pickle.load", "pkl", [], "import pickle; pickle.load(open(P,'rb'))"),
    ("shutil.copyfile (read side)", "txt", [], "import shutil, os; shutil.copyfile(P, P + '.copy')"),
    ("mmap module", "txt", [], "import mmap; f=open(P,'rb'); m=mmap.mmap(f.fileno(), 0, access=mmap.ACCESS_READ); m[:3]"),
    ("sqlite3.connect", "sqlite", [], "import sqlite3; sqlite3.connect(P).execute('select * from t').fetchall()"),
    ("sqlite3 URI ro", "sqlite", [], "import sqlite3; sqlite3.connect('file:' + P + '?mode=ro', uri=True).execute('select * from t').fetchall()"),
    ("import project module", "pymod", [], "import sys, os; sys.path.insert(0, os.path.dirname(P)); import helper_mod"),
    ("runpy/exec source", "pymod", [], "import runpy; runpy.run_path(P)"),
    ("ctypes libc open (C-library stand-in)", "txt", [], "import ctypes; l=ctypes.CDLL(None); fd=l.open(P.encode(), 0); l.close(fd)"),
    ("ctypes libc fopen (C-library stand-in)", "txt", [], "import ctypes; l=ctypes.CDLL(None); l.fopen.restype=ctypes.c_void_p; l.fclose.argtypes=[ctypes.c_void_p]; l.fclose(l.fopen(P.encode(), b'r'))"),
    ("subprocess cat (list argv)", "txt", [], "import subprocess; subprocess.run(['cat', P], capture_output=True)"),
    ("subprocess shell=True", "txt", [], "import subprocess; subprocess.run('wc -l ' + P, shell=True, capture_output=True)"),
    ("os.system", "txt", [], "import os; os.system('cat ' + P + ' > /dev/null')"),
    ("subprocess non-SIP python child", "txt", [], "import subprocess, sys; subprocess.run([sys.executable, '-c', 'open(%r).read()' % P])"),
    ("numpy.load .npy", "npy", ["numpy"], "import numpy as np; np.load(P)"),
    ("numpy.load .npz", "npz", ["numpy"], "import numpy as np; np.load(P)['a']"),
    ("numpy.load mmap_mode", "npy", ["numpy"], "import numpy as np; np.load(P, mmap_mode='r')[:3]"),
    ("np.memmap", "raw", ["numpy"], "import numpy as np; np.memmap(P, dtype='int64', mode='r')[:3]"),
    ("np.fromfile", "raw", ["numpy"], "import numpy as np; np.fromfile(P, dtype='int64')"),
    ("np.loadtxt", "csv", ["numpy"], "import numpy as np; np.loadtxt(P, delimiter=',', skiprows=1)"),
    ("np.genfromtxt", "csv", ["numpy"], "import numpy as np; np.genfromtxt(P, delimiter=',', skip_header=1)"),
    ("PIL Image.open", "png", ["PIL"], "from PIL import Image; Image.open(P).load()"),
    ("pandas.read_csv (c engine)", "csv", ["pandas"], "import pandas as pd; pd.read_csv(P)"),
    ("pandas.read_csv (python engine)", "csv", ["pandas"], "import pandas as pd; pd.read_csv(P, engine='python')"),
    ("pandas.read_csv (pyarrow engine)", "csv", ["pandas", "pyarrow"], "import pandas as pd; pd.read_csv(P, engine='pyarrow')"),
    ("pandas.read_csv .gz", "gz", ["pandas"], "import pandas as pd; pd.read_csv(P)"),
    ("pandas.read_parquet (pyarrow)", "parquet", ["pandas", "pyarrow"], "import pandas as pd; pd.read_parquet(P, engine='pyarrow')"),
    ("pandas.read_feather", "feather", ["pandas", "pyarrow"], "import pandas as pd; pd.read_feather(P)"),
    ("pyarrow.parquet.read_table", "parquet", ["pyarrow"], "import pyarrow.parquet as pq; pq.read_table(P)"),
    ("pyarrow.csv.read_csv", "csv", ["pyarrow"], "import pyarrow.csv as pc; pc.read_csv(P)"),
    ("pyarrow.dataset", "parquet", ["pyarrow"], "import pyarrow.dataset as ds; ds.dataset(P).to_table()"),
    ("polars.read_csv", "csv", ["polars"], "import polars as pl; pl.read_csv(P)"),
    ("polars.scan_csv().collect()", "csv", ["polars"], "import polars as pl; pl.scan_csv(P).collect()"),
    ("polars.read_parquet", "parquet", ["polars"], "import polars as pl; pl.read_parquet(P)"),
    ("pandas.read_parquet via fsspec-free path obj", "parquet", ["pandas", "pyarrow"], "import pandas as pd, pathlib; pd.read_parquet(pathlib.Path(P))"),
    ("h5py.File", "h5", ["h5py"], "import h5py; f=h5py.File(P,'r'); f['x'][:]; f.close()"),
    ("anndata.read_h5ad", "h5ad", ["anndata"], "import anndata as ad; ad.read_h5ad(P)"),
    ("anndata.read_h5ad backed", "h5ad", ["anndata"], "import anndata as ad; ad.read_h5ad(P, backed='r')"),
    ("scanpy.read (h5ad)", "h5ad", ["scanpy"], "import scanpy as sc; sc.read(P)"),
    ("scanpy.read_csv", "csv", ["scanpy"], "import scanpy as sc; sc.read_csv(P)"),
    ("pysam.AlignmentFile", "bam", ["pysam"], "import pysam; list(pysam.AlignmentFile(P,'rb'))"),
    ("pysam.FastaFile (faidx)", "fasta", ["pysam"], "import pysam; pysam.FastaFile(P).fetch('s1')"),
]

CHILD = textwrap.dedent(
    r"""
    import json, os, sys, time
    P = sys.argv[1]
    CODE = sys.argv[2]
    NEEDLES = {P, os.path.realpath(P), os.path.basename(P)}
    PATH_FREE = {"subprocess.Popen", "os.system", "os.posix_spawn", "os.exec", "os.spawn"}
    events = []
    active = False
    def mentions(obj):
        try:
            if isinstance(obj, (bytes, bytearray)):
                obj = bytes(obj).decode("utf-8", "replace")
            if isinstance(obj, os.PathLike):
                obj = os.fspath(obj)
            if isinstance(obj, str):
                return any(n and n in obj for n in NEEDLES)
            if isinstance(obj, (list, tuple)):
                return any(mentions(o) for o in obj)
        except Exception:
            return False
        return False
    def hook(event, args):
        if not active:
            return
        try:
            if event in PATH_FREE or mentions(args):
                rec = [event]
                for a in args[:3]:
                    if isinstance(a, (str, int, float, type(None))):
                        rec.append(a)
                    elif isinstance(a, (bytes, os.PathLike)):
                        rec.append(os.fsdecode(a))
                    elif isinstance(a, (list, tuple)):
                        rec.append([os.fsdecode(x) if isinstance(x, (bytes, os.PathLike)) else str(x) for x in a][:6])
                    else:
                        rec.append(type(a).__name__)
                events.append(rec)
        except Exception:
            pass
    # Pre-import outside the observed window so library init is not counted.
    for mod in sys.argv[3].split(",") if sys.argv[3] else []:
        __import__(mod)
    if os.environ.get("PROTOB_ENTRY_SHIMS"):
        sys.path.insert(0, os.environ["PROTOB_ENTRY_SHIMS"])
        import entry_shims
        def record(kind, path, mode):
            if active and mentions(path):
                events.append(["entry." + kind, path, mode])
        entry_shims.install(record)
        # Like kernel_worker.py's import wrapper: patch modules imported later
        # (e.g. `import pyarrow.parquet` inside the cell).
        import builtins
        _orig_import = builtins.__import__
        def _import(name, *a, **k):
            mod = _orig_import(name, *a, **k)
            entry_shims.install(record)
            return mod
        builtins.__import__ = _import
    sys.addaudithook(hook)
    active = True
    err = None
    try:
        exec(CODE, {"P": P})
    except Exception as e:
        err = f"{type(e).__name__}: {e}"
    active = False
    print("@@RESULT@@" + json.dumps({"events": events, "error": err}))
    """
)


def importable(py, mods):
    if not mods:
        return True
    code = ";".join(f"import {m}" for m in mods)
    return subprocess.run([py, "-c", code], capture_output=True).returncode == 0


def run_case(py, child_path, path, code, mods, shim, work, entry_shims=False, sandbox=None):
    env = dict(os.environ)
    if entry_shims:
        env["PROTOB_ENTRY_SHIMS"] = os.path.dirname(os.path.abspath(__file__))
    log = None
    if shim:
        fd, log = tempfile.mkstemp(prefix="openlog-", suffix=".tsv", dir=work)
        os.close(fd)
        env["OPENLOG_PATH"] = log
        if sys.platform == "darwin":
            env["DYLD_INSERT_LIBRARIES"] = shim
        else:
            env["LD_PRELOAD"] = shim
    prefix = ["sandbox-exec", "-f", sandbox] if sandbox else []
    proc = subprocess.run(
        prefix + [py, "-B", child_path, path, code, ",".join(mods)],
        capture_output=True, text=True, env=env, cwd=work,
    )
    out = None
    for line in proc.stdout.splitlines():
        if line.startswith("@@RESULT@@"):
            out = json.loads(line[len("@@RESULT@@"):])
    if out is None:
        out = {"events": [], "error": "child failed: " + proc.stderr[-500:]}
    if log:
        shim_hits = []
        base = os.path.basename(path)
        with open(log) as f:
            for line in f:
                parts = line.rstrip("\n").split("\t")
                if len(parts) == 5 and base in parts[4] and not parts[4].endswith(".copy"):
                    pid, ppid, func, flags, p = parts
                    shim_hits.append({"pid": int(pid), "func": func, "flags": int(flags), "path": p})
        os.unlink(log)
        out["shim"] = shim_hits
    return out


def summarize(name, res, kernel_pid_hint=None):
    ev = res["events"]
    open_evs = [e for e in ev if e[0] == "open"]
    entry = sorted({e[0] for e in ev if e[0].startswith("entry.")})
    other = sorted({e[0] for e in ev if e[0] != "open" and not e[0].startswith("entry.")})
    row = {
        "case": name,
        "audit_open": bool(open_evs),
        "audit_other_events": other,
        "entry_shim": entry,
        "error": res.get("error"),
    }
    if "shim" in res:
        pids = sorted({h["pid"] for h in res["shim"]})
        row["shim_seen"] = bool(res["shim"])
        row["shim_pids"] = len(pids)
        row["shim_funcs"] = sorted({h["func"] for h in res["shim"]})
    return row


def sandbox_pass(a, child, fx):
    """Rerun every case under a Seatbelt profile that reports reads under --work.

    sandbox-exec is itself a SIP binary, so it strips DYLD_* variables: this pass
    runs without the shim. One `log stream` spans the pass; each case owns the
    reports whose timestamps fall inside its wall-clock window.
    """
    import datetime
    sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "macos"))
    from sandbox_report_probe import profile, start_stream, stop_stream
    root = os.path.realpath(a.work)
    sb = os.path.join(root, "_report.sb")
    with open(sb, "w") as f:
        f.write(profile(root, report_writes=False))
    log = os.path.join(root, "_sandbox_stream.txt")
    p, fh = start_stream(root, log)
    windows = []
    fmt = "%Y-%m-%d %H:%M:%S.%f"
    for name, key, mods, code in CASES:
        if key not in fx or not importable(a.python, mods):
            continue
        t0 = datetime.datetime.now().strftime(fmt)[:23]
        res = run_case(a.python, child, fx[key], code, mods, None, a.work, False, sandbox=sb)
        time.sleep(0.4)
        t1 = datetime.datetime.now().strftime(fmt)[:23]
        windows.append((name, fx[key], t0, t1, res.get("error")))
        time.sleep(0.4)
    recs = stop_stream(p, fh, log, 4.0)
    out = {}
    for name, path, t0, t1, err in windows:
        base = os.path.basename(path)
        hits = [r for r in recs if t0 <= r["t"] <= t1 and r["op"] == "file-read-data"
                and os.path.basename(r["path"]) == base]
        out[name] = {"seen": bool(hits), "procs": sorted({r["proc"] for r in hits}), "error": err}
    return out


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--work", required=True)
    ap.add_argument("--shim")
    ap.add_argument("--out")
    ap.add_argument("--python", default=sys.executable)
    ap.add_argument("--entry-shims", action="store_true", help="also install py/entry_shims.py wrappers")
    ap.add_argument("--sandbox", action="store_true", help="macOS: second pass under a Seatbelt report profile")
    a = ap.parse_args()
    os.makedirs(a.work, exist_ok=True)
    fx = build_fixtures(a.work)
    child = os.path.join(a.work, "_child.py")
    with open(child, "w") as f:
        f.write(CHILD)
    rows, raw = [], {}
    for name, key, mods, code in CASES:
        if key not in fx or not importable(a.python, mods):
            rows.append({"case": name, "skipped": "missing: " + ",".join(mods or [key])})
            continue
        res = run_case(a.python, child, fx[key], code, mods, a.shim, a.work, a.entry_shims)
        raw[name] = res
        rows.append(summarize(name, res))
    if a.sandbox:
        sbx = sandbox_pass(a, child, fx)
        for r in rows:
            if r["case"] in sbx:
                r["sandbox_seen"] = sbx[r["case"]]["seen"]
                r["sandbox_procs"] = sbx[r["case"]]["procs"]
    meta = {
        "python": a.python,
        "version": subprocess.run([a.python, "-c", "import sys;print(sys.version)"], capture_output=True, text=True).stdout.strip(),
        "platform": sys.platform,
        "shim": bool(a.shim),
        "entry_shims": a.entry_shims,
        "sandbox": a.sandbox,
    }
    doc = {"meta": meta, "rows": rows, "raw": raw}
    text = json.dumps(doc, indent=1)
    if a.out:
        with open(a.out, "w") as f:
            f.write(text)
    w = max(len(r["case"]) for r in rows)
    for r in rows:
        if "skipped" in r:
            print(f"{r['case']:<{w}}  SKIPPED ({r['skipped']})")
            continue
        s = f"{r['case']:<{w}}  audit_open={'Y' if r['audit_open'] else '-'}"
        if r.get("entry_shim"):
            s += f" entry={','.join(r['entry_shim'])}"
        if r["audit_other_events"]:
            s += f" other={','.join(r['audit_other_events'])}"
        if "shim_seen" in r:
            s += f"  shim={'Y' if r['shim_seen'] else '-'} pids={r['shim_pids']}"
        if "sandbox_seen" in r:
            s += f"  seatbelt={'Y' if r['sandbox_seen'] else '-'}({','.join(r['sandbox_procs'])})"
        if r["error"]:
            s += f"  ERROR={r['error'][:80]}"
        print(s)


if __name__ == "__main__":
    main()
