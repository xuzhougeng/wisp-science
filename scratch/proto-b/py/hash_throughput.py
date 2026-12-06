"""Prototype B (throwaway): sha256 throughput for input checksums on this machine.
Usage: python3 hash_throughput.py --work DIR [--mib 32,256,1024] [--out f.json]
Each file is written once, then hashed twice (the second pass is page-cache warm)."""
import argparse, hashlib, json, os, time
ap = argparse.ArgumentParser(); ap.add_argument("--work", required=True); ap.add_argument("--mib", default="32,256,1024"); ap.add_argument("--out")
a = ap.parse_args(); os.makedirs(a.work, exist_ok=True); rows = []
for mib in [int(x) for x in a.mib.split(",")]:
    p = os.path.join(a.work, f"blob{mib}"); chunk = os.urandom(1 << 20)
    with open(p, "wb") as f:
        for _ in range(mib): f.write(chunk)
    for pass_ in ("first", "warm"):
        t = time.perf_counter(); h = hashlib.sha256()
        with open(p, "rb") as f:
            while b := f.read(1 << 20): h.update(b)
        dt = time.perf_counter() - t
        rows.append({"mib": mib, "pass": pass_, "s": round(dt, 3), "mib_per_s": round(mib / dt)}); print(rows[-1])
    os.unlink(p)
if a.out: json.dump(rows, open(a.out, "w"), indent=1)
