"""Prototype B (throwaway): macOS Seatbelt "allow ... (with report)" as an
unprivileged, process-tree-wide read observer.

A Step runs under `sandbox-exec -f profile.sb`, where the profile allows
everything but asks the kernel to *report* file-read*/file-write* operations
under chosen roots. Reports reach the unified log (`sender == "Sandbox"`),
readable by the same user with `log stream` / `log show` — no sudo, no
entitlement. The kernel enforces it, so SIP binaries (/bin/cat), C/C++
libraries and grandchildren cannot escape it the way they escape DYLD shims.

This script measures, for several workloads:
  recall      distinct fixture files reported / distinct files actually read
  repeats     whether a second read of the same file is reported again
  overhead    wall time with vs. without the sandbox wrapper
  latency     how long after the process exits the last report shows up

Usage: python3 sandbox_report_probe.py --work DIR [--out results.json]
"""

import argparse
import json
import os
import re
import subprocess
import sys
import time

PY = "/opt/homebrew/bin/python3.12"


def profile(root, report_writes=True):
    lines = [
        "(version 1)",
        "(allow default)",
        f'(allow file-read* (subpath "{root}") (with report))',
    ]
    if report_writes:
        lines.append(f'(allow file-write* (subpath "{root}") (with report))')
    return "\n".join(lines) + "\n"


LINE = re.compile(r"Sandbox: (?P<proc>.+?)\((?P<pid>\d+)\) allow (?P<op>file-[a-z-]+) (?P<path>/.*)$")


def start_stream(root, out_path):
    pred = f'sender == "Sandbox" AND eventMessage CONTAINS "{root}"'
    f = open(out_path, "w")
    p = subprocess.Popen(["log", "stream", "--style", "compact", "--predicate", pred],
                         stdout=f, stderr=subprocess.STDOUT)
    # Wait for the "Filtering the log data" banner so we do not race the step.
    for _ in range(100):
        time.sleep(0.05)
        if os.path.getsize(out_path) > 0:
            break
    time.sleep(0.5)
    return p, f


def stop_stream(p, f, out_path, wait_s):
    time.sleep(wait_s)
    p.terminate()
    p.wait()
    f.close()
    recs = []
    with open(out_path) as fh:
        for line in fh:
            m = LINE.search(line.rstrip("\n"))
            if m:
                recs.append({"t": line[:23], **m.groupdict()})
    return recs


def run_step(cmd, sb, use_sandbox):
    argv = (["sandbox-exec", "-f", sb] if use_sandbox else []) + cmd
    t0 = time.perf_counter()
    subprocess.run(argv, check=True, stdout=subprocess.DEVNULL)
    return time.perf_counter() - t0


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--work", required=True)
    ap.add_argument("--out")
    a = ap.parse_args()
    root = os.path.realpath(a.work)
    fx = os.path.join(root, "fx")
    os.makedirs(fx, exist_ok=True)
    N = 2000
    for i in range(N):
        with open(os.path.join(fx, f"f{i}.txt"), "w") as f:
            f.write("y" * 200)
    sb = os.path.join(root, "report.sb")
    with open(sb, "w") as f:
        f.write(profile(root))
    lib = "/usr/lib/libSystem.B.dylib"
    workloads = {
        # name: (command, set of fixture names read)
        "python reads 2000 files": (
            [PY, "-c", f"import os\nfor i in range({N}): open(os.path.join({fx!r}, f'f{{i}}.txt')).read()"],
            N),
        "python reads 1 file x 500 times": (
            [PY, "-c", f"import os\nfor i in range(500): open(os.path.join({fx!r}, 'f0.txt')).read()"],
            1),
        "SIP /bin/cat via sh, 200 files": (
            ["/bin/sh", "-c", f"cd {fx} && /bin/cat " + " ".join(f"f{i}.txt" for i in range(200)) + " > /dev/null"],
            200),
        "sh -> xargs -> SIP wc, 2000 files": (
            ["/bin/sh", "-c", f"cd {fx} && ls | xargs /usr/bin/wc -c > /dev/null"],
            N),
        "ctypes libc open (C library stand-in), 100 files": (
            [PY, "-c", "import ctypes, os\nl=ctypes.CDLL(None)\n"
                       f"for i in range(100): fd=l.open(os.path.join({fx!r}, f'f{{i}}.txt').encode(), 0); l.close(fd)"],
            100),
        "mmap read-only, 50 files": (
            [PY, "-c", "import mmap, os\n"
                       f"for i in range(50):\n f=open(os.path.join({fx!r}, f'f{{i}}.txt'),'rb'); m=mmap.mmap(f.fileno(),0,access=mmap.ACCESS_READ); m[:1]; m.close(); f.close()"],
            50),
        "stat only (metadata, no read), 100 files": (
            [PY, "-c", f"import os\nfor i in range(100): os.stat(os.path.join({fx!r}, f'f{{i}}.txt'))"],
            0),
    }
    results = []
    for name, (cmd, expected) in workloads.items():
        plain = min(run_step(cmd, sb, False) for _ in range(3))
        log_path = os.path.join(root, "stream.txt")
        p, f = start_stream(root, log_path)
        t_sb = run_step(cmd, sb, True)
        t_exit = time.time()
        recs = stop_stream(p, f, log_path, wait_s=4.0)
        data = [r for r in recs if r["op"] == "file-read-data" and "/fx/" in r["path"]]
        meta = [r for r in recs if r["op"].startswith("file-read-metadata") and "/fx/" in r["path"]]
        distinct = len({r["path"] for r in data})
        row = {
            "workload": name,
            "expected_distinct_files_read": expected,
            "reported_read_data_lines": len(data),
            "reported_distinct_files": distinct,
            "recall": (distinct / expected) if expected else None,
            "reported_metadata_lines": len(meta),
            "processes": sorted({r["proc"] for r in data}),
            "plain_s": round(plain, 4),
            "sandbox_s": round(t_sb, 4),
        }
        results.append(row)
        print(json.dumps(row))
    if a.out:
        with open(a.out, "w") as fh:
            json.dump({"macos": subprocess.run(["sw_vers", "-productVersion"], capture_output=True, text=True).stdout.strip(),
                       "profile": profile(root), "results": results}, fh, indent=1)


if __name__ == "__main__":
    main()
