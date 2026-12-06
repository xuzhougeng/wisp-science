"""Prototype B (throwaway): per-cell cost of observing reads with an audit hook.

Each variant runs in a fresh interpreter (audit hooks cannot be removed) and
times a "cell" that opens and reads N small files, best of R repeats.

Variants:
  none         no hook installed
  write_only   today's kernel_worker shape: inspect mode, return early for reads
  read_list    record (path, mode, flags, t_ns) for every open, no filesystem calls
  read_resolve read_list + abspath/realpath + project-root containment (what
               `_WriteObserver._note` does for writes), deduplicated per cell
  read_stat    read_resolve + os.stat at first sight (size, mtime_ns, ino) so the
               host can later decide whether to hash and detect in-cell changes
  read_fast    read_stat, but deduplicated on the raw path argument first

Usage: python hook_overhead.py --work DIR [--n 1000,10000,50000] [--repeat 5] [--out f.json]
Add --shim /abs/openlog.dylib to time the same cell under the interposer.
"""

import argparse
import json
import os
import subprocess
import sys
import textwrap

CHILD = textwrap.dedent(
    r"""
    import os, sys, time, json, stat
    variant, root, n, repeat = sys.argv[1], sys.argv[2], int(sys.argv[3]), int(sys.argv[4])
    uniq = int(sys.argv[5])
    files = [os.path.join(root, "small", f"f{i % uniq}.txt") for i in range(n)]
    project = os.path.realpath(root)
    state = {"active": False, "seen": {}, "list": []}
    WRITE = os.O_WRONLY | os.O_RDWR | os.O_APPEND | os.O_CREAT | os.O_TRUNC

    def write_only(event, args):
        if not state["active"] or event != "open":
            return
        mode = args[1] if len(args) > 1 else None
        flags = args[2] if len(args) > 2 else 0
        if isinstance(mode, str) and any(c in mode for c in "wax+"):
            state["list"].append(args[0])
        elif isinstance(flags, int) and flags & WRITE:
            state["list"].append(args[0])

    def read_list(event, args):
        if not state["active"] or event != "open":
            return
        state["list"].append((args[0], args[1] if len(args) > 1 else None,
                              args[2] if len(args) > 2 else None, time.time_ns()))

    def read_resolve(event, args, do_stat=False):
        if not state["active"] or event != "open":
            return
        try:
            p = args[0]
            if not isinstance(p, (str, bytes, os.PathLike)):
                return  # fd-based open
            r = os.path.realpath(os.path.abspath(os.fspath(p)))
            if r in state["seen"]:
                return
            inside = os.path.commonpath([project, r]) == project
            rec = {"mode": args[1] if len(args) > 1 else None, "t": time.time_ns(), "inside": inside}
            if do_stat:
                st = os.stat(r)
                rec["st"] = (st.st_size, st.st_mtime_ns, st.st_ino)
            state["seen"][r] = rec
        except Exception:
            pass

    raw_cache = {}
    def read_fast(event, args):
        # read_stat, but dedupe on the raw argument before any filesystem call.
        if not state["active"] or event != "open":
            return
        p = args[0]
        if isinstance(p, int):
            return
        if p in raw_cache:
            return
        raw_cache[p] = True
        read_resolve(event, args, True)

    hooks = {
        "none": None,
        "write_only": write_only,
        "read_list": read_list,
        "read_resolve": read_resolve,
        "read_stat": lambda e, a: read_resolve(e, a, True),
        "read_fast": read_fast,
    }
    if hooks[variant]:
        sys.addaudithook(hooks[variant])
    best = None
    for _ in range(repeat):
        state["seen"].clear(); state["list"].clear(); raw_cache.clear()
        state["active"] = True
        t0 = time.perf_counter()
        for p in files:
            with open(p) as f:
                f.read()
        dt = time.perf_counter() - t0
        state["active"] = False
        best = dt if best is None else min(best, dt)
    print(json.dumps({"variant": variant, "n": n, "best_s": best,
                      "recorded": len(state["seen"]) or len(state["list"])}))
    """
)

VARIANTS = ["none", "write_only", "read_list", "read_resolve", "read_stat", "read_fast"]


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--work", required=True)
    ap.add_argument("--n", default="1000,10000,50000")
    ap.add_argument("--repeat", type=int, default=5)
    ap.add_argument("--unique", type=int, default=2000, help="distinct files cycled through")
    ap.add_argument("--shim")
    ap.add_argument("--out")
    a = ap.parse_args()
    small = os.path.join(a.work, "small")
    os.makedirs(small, exist_ok=True)
    for i in range(max(a.unique, 2000)):
        with open(os.path.join(small, f"f{i}.txt"), "w") as f:
            f.write("x" * 100)
    child = os.path.join(a.work, "_bench_child.py")
    with open(child, "w") as f:
        f.write(CHILD)
    results = []
    configs = [("plain", None)]
    if a.shim:
        configs.append(("shim", a.shim))
    for label, shim in configs:
        env = dict(os.environ)
        if shim:
            env["OPENLOG_PATH"] = os.path.join(a.work, "bench_openlog.tsv")
            env["DYLD_INSERT_LIBRARIES" if sys.platform == "darwin" else "LD_PRELOAD"] = shim
        for n in [int(x) for x in a.n.split(",")]:
            base = None
            for v in VARIANTS if label == "plain" else ["none"]:
                out = subprocess.run([sys.executable, "-B", child, v, a.work, str(n), str(a.repeat), str(a.unique)],
                                     capture_output=True, text=True, env=env, check=True).stdout
                r = json.loads(out)
                r["config"] = label
                if v == "none":
                    base = r["best_s"]
                r["per_open_us"] = r["best_s"] / n * 1e6
                results.append(r)
            if shim and os.path.exists(env["OPENLOG_PATH"]):
                os.unlink(env["OPENLOG_PATH"])
    plain_none = {r["n"]: r["best_s"] for r in results if r["config"] == "plain" and r["variant"] == "none"}
    for r in results:
        r["overhead_per_open_us"] = (r["best_s"] - plain_none[r["n"]]) / r["n"] * 1e6
        print(f"{r['config']:<5} {r['variant']:<13} n={r['n']:<6} cell={r['best_s']*1000:8.1f} ms  "
              f"per-open={r['per_open_us']:6.2f} us  overhead/open={r['overhead_per_open_us']:6.2f} us")
    if a.out:
        with open(a.out, "w") as f:
            json.dump({"python": sys.version, "platform": sys.platform, "unique_files": a.unique, "results": results}, f, indent=1)


if __name__ == "__main__":
    main()
