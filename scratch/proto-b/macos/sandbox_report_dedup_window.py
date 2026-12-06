"""Prototype B (throwaway): how close together can two reads of the same file
be before the sandbox report for the second one is suppressed?
One process reads `same_<gap>.txt` twice, `gap` seconds apart, for several gaps.
Usage: python3 sandbox_report_dedup_window.py --work DIR [--out f.json]
"""
import argparse, json, os, subprocess, sys
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from sandbox_report_probe import PY, profile, start_stream, stop_stream
ap = argparse.ArgumentParser(); ap.add_argument("--work", required=True); ap.add_argument("--out"); a = ap.parse_args()
root = os.path.realpath(a.work); os.makedirs(root, exist_ok=True)
sb = os.path.join(root, "report.sb"); open(sb, "w").write(profile(root))
gaps = [0.0, 0.05, 0.1, 0.25, 0.5, 0.75, 1.0, 1.5]
for g in gaps:
    open(os.path.join(root, f"same_{g}.txt"), "w").write("x")
code = "import time, os\n" + "".join(
    f"open(os.path.join({root!r}, 'same_{g}.txt')).read(); time.sleep({g}); open(os.path.join({root!r}, 'same_{g}.txt')).read(); time.sleep(2)\n"
    for g in gaps)
log = os.path.join(root, "win.txt")
p, fh = start_stream(root, log)
subprocess.run(["sandbox-exec", "-f", sb, PY, "-c", code], check=True)
recs = stop_stream(p, fh, log, 4.0)
rows = []
for g in gaps:
    n = sum(1 for r in recs if r["op"] == "file-read-data" and r["path"].endswith(f"same_{g}.txt"))
    rows.append({"gap_s": g, "reports_for_two_reads": n}); print(rows[-1])
if a.out: json.dump(rows, open(a.out, "w"), indent=1)
