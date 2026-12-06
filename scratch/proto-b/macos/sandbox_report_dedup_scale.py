"""Prototype B (throwaway): two follow-ups to sandbox_report_probe.py.

dedup  One long-lived process (a stand-in for the persistent REPL kernel) reads
       the same file at t=0, t=+2 s, t=+12 s and t=+70 s, as successive "cells" would.
       Which re-reads get a new report decides whether per-cell attribution can rely on
       the report stream alone.
scale  One process reads N distinct files as fast as it can; how many reports
       survive the unified-log pipeline.

Usage: python3 sandbox_report_dedup_scale.py --work DIR [--scale 20000,50000] [--out f.json]
"""
import argparse, json, os, subprocess, sys, time
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from sandbox_report_probe import PY, profile, start_stream, stop_stream

ap = argparse.ArgumentParser()
ap.add_argument("--work", required=True)
ap.add_argument("--scale", default="20000,50000")
ap.add_argument("--out")
a = ap.parse_args()
root = os.path.realpath(a.work)
os.makedirs(root, exist_ok=True)
sb = os.path.join(root, "report.sb")
open(sb, "w").write(profile(root))
out = {}

# dedup across "cells"
f0 = os.path.join(root, "same.txt"); open(f0, "w").write("z")
f1 = os.path.join(root, "other.txt"); open(f1, "w").write("z")
code = (f"import time\nT0=time.time()\n"
        f"def cell(tag):\n print(tag, round(time.time()-T0,1), flush=True); open({f0!r}).read()\n"
        "cell('c1'); time.sleep(2); cell('c2'); time.sleep(10); cell('c3')\n"
        f"open({f1!r}).read(); time.sleep(58); cell('c4')\n")
log = os.path.join(root, "dedup_stream.txt")
p, fh = start_stream(root, log)
r = subprocess.run(["sandbox-exec", "-f", sb, PY, "-c", code], capture_output=True, text=True)
recs = stop_stream(p, fh, log, 4.0)
out["dedup"] = {"cells": r.stdout.split("\n"),
                "reports_same_file": [x["t"] for x in recs if x["path"].endswith("same.txt") and x["op"] == "file-read-data"]}
print(json.dumps(out["dedup"]))

# scale
for n in [int(x) for x in a.scale.split(",")]:
    d = os.path.join(root, f"scale{n}"); os.makedirs(d, exist_ok=True)
    for i in range(n):
        open(os.path.join(d, f"s{i}"), "w").write("q")
    log = os.path.join(root, f"scale_stream_{n}.txt")
    p, fh = start_stream(root, log)
    t0 = time.perf_counter()
    subprocess.run(["sandbox-exec", "-f", sb, PY, "-c",
                    f"import os\nd={d!r}\nfor i in range({n}): open(os.path.join(d, f's{{i}}')).read()"], check=True)
    dt = time.perf_counter() - t0
    recs = stop_stream(p, fh, log, 8.0)
    got = len({x["path"] for x in recs if x["op"] == "file-read-data" and f"/scale{n}/" in x["path"]})
    row = {"n": n, "reported_distinct": got, "recall": got / n, "step_s": round(dt, 3)}
    out.setdefault("scale", []).append(row)
    print(json.dumps(row))
if a.out:
    json.dump(out, open(a.out, "w"), indent=1)
