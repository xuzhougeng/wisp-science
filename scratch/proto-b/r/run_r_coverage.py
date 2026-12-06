"""Prototype B (throwaway): run r/trace_reads.R in up to three passes and merge the results.

Pass 1: plain Rscript -> in-process columns (connection trace, entry trace).
Pass 2 (macOS): the same script under a Seatbelt report profile; reports are
split per case by the sentinel files the script reads under .marks/.
Pass 3 (--shim): bin/exec/R launched directly under the DYLD open interposer
(Rscript goes through a /bin/sh launcher that strips DYLD_*).

Usage: python3 run_r_coverage.py --work DIR [--rscript PATH] [--rlib DIR] [--shim /abs/openlog.dylib] [--out f.json]
"""
import argparse
import json
import os
import re
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(HERE, "..", "macos"))
from sandbox_report_probe import LINE, profile, start_stream, stop_stream  # noqa: E402

FIXTURE = re.compile(r"/t\.(csv|csv\.gz|rds|RData|mtx|parquet|feather|h5)$|/helper\.R$")


def parse_rows(text):
    rows, traced = [], ""
    for line in text.splitlines():
        if line.startswith("#traced\t"):
            traced = line.split("\t", 1)[1]
            continue
        parts = line.split("\t")
        if len(parts) >= 3:
            rows.append({"case": parts[0], "conn": parts[1], "entry": parts[2],
                         "error": parts[3] if len(parts) > 3 else ""})
    return rows, traced


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--work", required=True)
    ap.add_argument("--rscript", default="/opt/homebrew/bin/Rscript")
    ap.add_argument("--rlib")
    ap.add_argument("--shim")
    ap.add_argument("--out")
    a = ap.parse_args()
    os.makedirs(a.work, exist_ok=True)
    root = os.path.realpath(a.work)
    script = os.path.join(HERE, "trace_reads.R")
    env = dict(os.environ)
    if a.rlib:
        env["R_LIBS_USER"] = a.rlib
    plain = subprocess.run([a.rscript, script, root], capture_output=True, text=True, env=env)
    rows, traced = parse_rows(plain.stdout)
    by = {r["case"]: r for r in rows}

    # Seatbelt pass
    sb = os.path.join(root, "_r.sb")
    with open(sb, "w") as f:
        f.write(profile(root, report_writes=False))
    log = os.path.join(root, "_r_stream.txt")
    p, fh = start_stream(root, log)
    subprocess.run(["sandbox-exec", "-f", sb, a.rscript, script, root], capture_output=True, text=True, env=env)
    recs = stop_stream(p, fh, log, 4.0)
    names = [r["case"] for r in rows]
    current = None
    seen = {}
    for r in recs:
        if r["op"] != "file-read-data":
            continue
        m = re.search(r"/\.marks/(\d+)-(begin|end)$", r["path"])
        if m:
            current = int(m.group(1)) if m.group(2) == "begin" else None
            continue
        if current is not None and FIXTURE.search(r["path"]):
            seen.setdefault(current, set()).add(r["proc"])
    # sentinel numbers are 1-based positions in the R case list, including skipped
    # cases; recover the mapping from the .marks files the script wrote.
    for fn in os.listdir(os.path.join(root, ".marks")):
        m = re.match(r"(\d+)-begin$", fn)
        if m:
            case = open(os.path.join(root, ".marks", fn)).read().strip()
            if case in by:
                procs = seen.get(int(m.group(1)), set())
                by[case]["seatbelt"] = "Y" if procs else "-"
                by[case]["seatbelt_procs"] = sorted(procs)

    # DYLD shim pass (in-process C opens; children via sh are lost)
    if a.shim:
        logp = os.path.join(root, "_r_openlog.tsv")
        if os.path.exists(logp):
            os.unlink(logp)
        # Rscript execs bin/R, a #!/bin/sh script; SIP's /bin/sh strips DYLD_*,
        # so the shim never reaches R. Launch the real binary bin/exec/R instead,
        # as a Wisp R kernel launcher could.
        r_home = subprocess.run([a.rscript, "-e", "cat(R.home())"], capture_output=True, text=True).stdout.strip()
        e2 = dict(env, OPENLOG_PATH=logp, DYLD_INSERT_LIBRARIES=a.shim, R_HOME=r_home)
        shim_run = subprocess.run([os.path.join(r_home, "bin", "exec", "R"), "--no-echo", "--no-restore",
                                   f"--file={script}", "--args", root],
                                  capture_output=True, text=True, env=e2)
        # attribute by sentinel order in the log
        current = None
        shim_seen = {}
        if os.path.exists(logp):
            for line in open(logp):
                parts = line.rstrip("\n").split("\t")
                if len(parts) != 5:
                    continue
                path = parts[4]
                m = re.search(r"/\.marks/(\d+)-(begin|end)$", path)
                if m:
                    current = int(m.group(1)) if m.group(2) == "begin" else None
                    continue
                if current is not None and FIXTURE.search(path):
                    shim_seen[current] = True
        for fn in os.listdir(os.path.join(root, ".marks")):
            m = re.match(r"(\d+)-begin$", fn)
            if m:
                case = open(os.path.join(root, ".marks", fn)).read().strip()
                if case in by:
                    by[case]["shim"] = "Y" if shim_seen.get(int(m.group(1))) else "-"
        if shim_run.returncode != 0:
            print("shim pass stderr:", shim_run.stderr[-400:])

    ver = subprocess.run([a.rscript, "-e", "cat(R.version.string)"], capture_output=True, text=True).stdout
    pk = subprocess.run([a.rscript, "-e", "for (p in c('data.table','readr','vroom','arrow','hdf5r','Matrix')) "
                         "cat(p, if (requireNamespace(p, quietly=TRUE)) as.character(packageVersion(p)) else 'missing', '\\n')"],
                        capture_output=True, text=True, env=env).stdout
    doc = {"r": ver, "packages": pk.strip().splitlines(), "traced_entries": traced, "rows": rows,
           "stderr_tail": plain.stderr[-1500:]}
    w = max(len(r["case"]) for r in rows) if rows else 10
    print(ver)
    print("\n".join(doc["packages"]))
    print("traced:", traced)
    for r in rows:
        print(f"{r['case']:<{w}}  conn={r['conn']:<7} entry={r['entry']:<2} shim={r.get('shim','?')} "
              f"seatbelt={r.get('seatbelt','?')}({','.join(r.get('seatbelt_procs', []))})  {r['error']}")
    if not rows:
        print(plain.stderr[-2000:])
    if a.out:
        with open(a.out, "w") as f:
            json.dump(doc, f, indent=1)


if __name__ == "__main__":
    main()
