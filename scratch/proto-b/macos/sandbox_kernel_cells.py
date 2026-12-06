"""Prototype B (throwaway): per-cell attribution for a persistent kernel run
under a Seatbelt report profile.

A stand-in REPL (one long-lived Python under `sandbox-exec`) runs cells sent
over stdin. Before and after each cell it reads a unique sentinel file
(`.cellmarks/<cell>-begin`, `<cell>-end`) under the reported root. The host
splits the report stream at those sentinels, so attribution never depends on
clock alignment. Measured:
  correct      every cell's fixture reads land between its own sentinels
  latency      time from the kernel saying "cell done" until the end-sentinel
               report is visible in `log stream` (how long the host must wait)
  child reads  a cell that shells out to /bin/cat: report carries the child pid

Usage: python3 sandbox_kernel_cells.py --work DIR [--cells 20] [--out f.json]
"""
import argparse
import json
import os
import re
import subprocess
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from sandbox_report_probe import PY, profile, LINE  # noqa: E402

KERNEL = r'''
import os, sys, json
root = sys.argv[1]
marks = os.path.join(root, ".cellmarks")
for line in sys.stdin:
    req = json.loads(line)
    cid = req["id"]
    open(os.path.join(marks, cid + "-begin")).read()
    exec(req["code"], {"ROOT": root})
    open(os.path.join(marks, cid + "-end")).read()
    print(json.dumps({"id": cid, "pid": os.getpid()}), flush=True)
'''


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--work", required=True)
    ap.add_argument("--cells", type=int, default=20)
    ap.add_argument("--out")
    a = ap.parse_args()
    root = os.path.realpath(a.work)
    os.makedirs(os.path.join(root, ".cellmarks"), exist_ok=True)
    os.makedirs(os.path.join(root, "data"), exist_ok=True)
    expected = {}
    cells = []
    for i in range(a.cells):
        cid = f"c{i:03d}"
        for tag in ("begin", "end"):
            open(os.path.join(root, ".cellmarks", f"{cid}-{tag}"), "w").write("")
        files = [f"d{i}_{k}.txt" for k in range(3)]
        for f in files:
            open(os.path.join(root, "data", f), "w").write("x")
        # Every 5th cell also re-reads cell 0's first file (same file, new cell)
        # and every 7th reads through a /bin/cat child.
        code = "".join(f"open(ROOT + '/data/{f}').read()\n" for f in files)
        exp = set(files)
        if i % 5 == 0 and i:
            code += "open(ROOT + '/data/d0_0.txt').read()\n"
            exp.add("d0_0.txt")
        if i % 7 == 0:
            extra = f"cat{i}.txt"
            open(os.path.join(root, "data", extra), "w").write("x")
            code += f"import subprocess; subprocess.run(['/bin/cat', ROOT + '/data/{extra}'], capture_output=True)\n"
            exp.add(extra)
        expected[cid] = exp
        cells.append({"id": cid, "code": code})
    sb = os.path.join(root, "k.sb")
    open(sb, "w").write(profile(root, report_writes=False))
    log = os.path.join(root, "kstream.txt")
    pred = f'sender == "Sandbox" AND eventMessage CONTAINS "{root}"'
    lf = open(log, "w")
    stream = subprocess.Popen(["log", "stream", "--style", "compact", "--predicate", pred], stdout=lf, stderr=subprocess.STDOUT)
    time.sleep(1.5)
    kernel = subprocess.Popen(["sandbox-exec", "-f", sb, PY, "-c", KERNEL, root],
                              stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
    latencies = []
    kpid = None
    for c in cells:
        kernel.stdin.write(json.dumps(c) + "\n")
        kernel.stdin.flush()
        done = json.loads(kernel.stdout.readline())
        kpid = done["pid"]
        t_done = time.perf_counter()
        # Host waits until the end sentinel is visible, as a P1 host would.
        needle = f".cellmarks/{c['id']}-end"
        while True:
            lf.flush()
            with open(log) as fh:
                if needle in fh.read():
                    break
            if time.perf_counter() - t_done > 10:
                break
            time.sleep(0.005)
        latencies.append(time.perf_counter() - t_done)
    kernel.stdin.close()
    kernel.wait()
    time.sleep(1)
    stream.terminate()
    stream.wait()
    lf.close()
    current = None
    got = {}
    child_pids = {}
    for line in open(log):
        m = LINE.search(line.rstrip("\n"))
        if not m or m["op"] != "file-read-data":
            continue
        mk = re.search(r"\.cellmarks/(c\d+)-(begin|end)$", m["path"])
        if mk:
            current = mk.group(1) if mk.group(2) == "begin" else None
            continue
        if "/data/" in m["path"]:
            got.setdefault(current, set()).add(os.path.basename(m["path"]))
            if int(m["pid"]) != kpid:
                child_pids.setdefault(current, set()).add(m["proc"])
    correct = sum(1 for cid in expected if got.get(cid, set()) == expected[cid])
    misattributed = sorted(k for k in got if k not in expected)
    lat_ms = sorted(x * 1000 for x in latencies)
    res = {
        "cells": a.cells,
        "cells_exactly_correct": correct,
        "reads_outside_any_cell": sorted(got.get(None, set())),
        "unexpected_buckets": misattributed,
        "child_reads_by_cell": {k: sorted(v) for k, v in child_pids.items()},
        "end_sentinel_latency_ms": {"min": round(lat_ms[0], 1), "median": round(lat_ms[len(lat_ms) // 2], 1),
                                    "max": round(lat_ms[-1], 1)},
        "mismatches": {cid: {"expected": sorted(expected[cid]), "got": sorted(got.get(cid, set()))}
                       for cid in expected if got.get(cid, set()) != expected[cid]},
    }
    print(json.dumps(res, indent=1))
    if a.out:
        json.dump(res, open(a.out, "w"), indent=1)


if __name__ == "__main__":
    main()
