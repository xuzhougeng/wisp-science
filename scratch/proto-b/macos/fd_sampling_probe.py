"""Prototype B (throwaway): recall of open-file sampling without privileges.

macOS analogue of Linux `/proc/<pid>/fd` sampling: poll libproc
(`proc_pidinfo(PROC_PIDLISTFDS)` + `proc_pidfdinfo(PROC_PIDFDVNODEPATHINFO)`)
for a same-user child and record every vnode path seen. A file read that opens
and closes between two samples is missed, so recall depends on how long each
file is held open relative to the sampling interval.

Usage: python3 fd_sampling_probe.py --work DIR [--out f.json]
"""
import argparse
import ctypes
import json
import os
import subprocess
import sys
import time

libc = ctypes.CDLL("/usr/lib/libproc.dylib")
PROC_PIDLISTFDS = 1
PROC_PIDFDVNODEPATHINFO = 2
PROX_FDTYPE_VNODE = 1
FDINFO_SIZE = 8
VNODE_PATH_SIZE = 1200   # sizeof(struct vnode_fdinfowithpath)
PATH_OFFSET = 176        # proc_fileinfo (24) + vnode_info (152)


def open_paths(pid):
    buf = ctypes.create_string_buffer(FDINFO_SIZE * 512)
    n = libc.proc_pidinfo(pid, PROC_PIDLISTFDS, 0, buf, len(buf))
    if n <= 0:
        return []
    out = []
    vbuf = ctypes.create_string_buffer(VNODE_PATH_SIZE)
    for i in range(n // FDINFO_SIZE):
        fd = int.from_bytes(buf.raw[i * 8:i * 8 + 4], "little", signed=True)
        typ = int.from_bytes(buf.raw[i * 8 + 4:i * 8 + 8], "little")
        if typ != PROX_FDTYPE_VNODE:
            continue
        r = libc.proc_pidfdinfo(pid, fd, PROC_PIDFDVNODEPATHINFO, vbuf, VNODE_PATH_SIZE)
        if r == VNODE_PATH_SIZE:
            out.append(vbuf.raw[PATH_OFFSET:PATH_OFFSET + 1024].split(b"\0", 1)[0].decode("utf-8", "replace"))
    return out


def trial(root, hold_ms, interval_ms, n_files=100):
    d = os.path.join(root, "fds")
    os.makedirs(d, exist_ok=True)
    for i in range(n_files):
        with open(os.path.join(d, f"h{i}.txt"), "w") as f:
            f.write("v" * 100)
    code = (f"import os, time\n"
            f"for i in range({n_files}):\n"
            f"  f = open(os.path.join({d!r}, f'h{{i}}.txt')); f.read(); time.sleep({hold_ms / 1000}); f.close()\n")
    child = subprocess.Popen([sys.executable, "-c", code])
    seen = set()
    samples = 0
    t0 = time.perf_counter()
    while child.poll() is None:
        for p in open_paths(child.pid):
            if "/fds/" in p:
                seen.add(p)
        samples += 1
        time.sleep(interval_ms / 1000)
    sample_cost = None
    # cost of one sample on a live process (ourselves)
    t1 = time.perf_counter()
    for _ in range(200):
        open_paths(os.getpid())
    sample_cost = (time.perf_counter() - t1) / 200 * 1e6
    return {"hold_ms": hold_ms, "interval_ms": interval_ms, "files": n_files,
            "seen": len(seen), "recall": len(seen) / n_files, "samples": samples,
            "sample_cost_us": round(sample_cost, 1), "wall_s": round(time.perf_counter() - t0, 2)}


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--work", required=True)
    ap.add_argument("--out")
    a = ap.parse_args()
    root = os.path.realpath(a.work)
    os.makedirs(root, exist_ok=True)
    rows = []
    for hold in (0, 1, 10, 100):
        for interval in (1, 10, 100):
            if hold == 100 and interval == 1:
                continue
            r = trial(root, hold, interval)
            rows.append(r)
            print(json.dumps(r))
    if a.out:
        with open(a.out, "w") as f:
            json.dump(rows, f, indent=1)


if __name__ == "__main__":
    main()
