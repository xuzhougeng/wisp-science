"""Per-cell overhead of the kernel observer, plus worst-case microbenchmarks.
Usage: python3 overhead.py   (writes results/overhead_<python>.json)"""
import json
import os
import platform
import statistics
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import numpy as np  # noqa: E402

import harness  # noqa: E402
import session_py  # noqa: E402
import tracer_py  # noqa: E402

REPS = 7


def session_overhead():
    n = len(session_py.CELLS)
    modes = ("plain", "l1", "full", "lite")
    times = {m: [[] for _ in range(n)] for m in modes}
    obs_part = {m: [[] for _ in range(n)] for m in modes[1:]}
    for _ in range(REPS):
        for m in modes:
            recs, _, _ = harness.run(session_py.CELLS, range(1, n + 1), mode=m)
            for r in recs:
                times[m][r["cell"] - 1].append(r["t_total_s"])
                if m != "plain":
                    obs_part[m][r["cell"] - 1].append(r["t_total_s"] - r["t_exec_s"])
    med = {m: [statistics.median(c) for c in times[m]] for m in times}
    out = {}
    for m in modes[1:]:
        added = [(med[m][i] - med["plain"][i]) * 1000 for i in range(n)]
        fin = [statistics.median(c) * 1000 for c in obs_part[m]]
        out[m] = {
            "added_ms_median": round(statistics.median(added), 3),
            "added_ms_p90": round(sorted(added)[int(0.9 * n)], 3),
            "added_ms_max": round(max(added), 3),
            "added_ms_max_cell": added.index(max(added)) + 1,
            "finish_ms_median": round(statistics.median(fin), 3),
            "session_plain_s": round(sum(med["plain"]), 3),
            "session_mode_s": round(sum(med[m]), 3),
            "session_added_pct": round(100 * (sum(med[m]) / sum(med["plain"]) - 1), 1),
        }
    out["per_cell_ms"] = {m: [round(x * 1000, 3) for x in med[m]] for m in med}
    return out


def _time_exec(code, ns, active):
    if isinstance(ns, tracer_py.TracingNamespace):
        ns.active = active
        ns.reads, ns.stored, ns.misses, ns.before_l2 = set(), set(), set(), {}
    t = time.perf_counter()
    exec(compile(code, "<bench>", "exec"), ns)
    return time.perf_counter() - t


def micro():
    res = {}
    loops = {
        "toplevel_loop_1e6": "s = 0\nfor i in range(1_000_000):\n    s += i",
        "func_loop_global_1e6": "K = 3\ndef f():\n    t = 0\n    for i in range(1_000_000):\n        t += K\n    return t\nf()",
        "func_loop_builtin_1e6": "def g():\n    t = 0\n    xs = [1]\n    for i in range(1_000_000):\n        t += len(xs)\n    return t\ng()",
        "numpy_vector_op": "a = np.arange(5_000_000, dtype=float)\nb = (a * 2 + 1).sum()",
    }
    for name, code in loops.items():
        plain, traced = [], []
        for _ in range(5):
            ns = {"__builtins__": __builtins__, "np": np}
            plain.append(_time_exec(code, ns, False))
            tns = tracer_py.TracingNamespace({"__builtins__": __builtins__, "np": np})
            traced.append(_time_exec(code, tns, True))
        p, t = statistics.median(plain), statistics.median(traced)
        # lite: plain-dict execution with wrapped builtins + begin/finish
        lite = []
        for _ in range(5):
            ns = {"__name__": "__main__", "np": np}
            ob = tracer_py.LiteObserver(ns, deep=True)
            ob.dynamic_reads = set()
            ns["__builtins__"] = tracer_py.make_lite_builtins(ns, ob.dynamic_reads)
            t0 = time.perf_counter()
            co = compile(code, "<bench>", "exec")
            ob.begin(co)
            exec(co, ns)
            ob.finish()
            lite.append(time.perf_counter() - t0)
        lt = statistics.median(lite)
        res[name] = {"plain_ms": round(p * 1000, 1), "traced_ms": round(t * 1000, 1),
                     "slowdown_x": round(t / p, 2), "lite_ms": round(lt * 1000, 1),
                     "lite_slowdown_x": round(lt / p, 2)}
    # snapshot (L1 over all names) vs namespace size
    for size in (10, 100, 1000, 10000):
        ns = tracer_py.TracingNamespace({"__builtins__": __builtins__})
        for i in range(size):
            ns[f"v{i}"] = [i] * 10 if i % 3 else np.zeros(10)
        ob = tracer_py.Observer(ns, deep=False)
        ts = []
        for _ in range(7):
            t = time.perf_counter()
            ob.begin()
            ob.finish()
            ts.append(time.perf_counter() - t)
        res[f"begin_finish_{size}_names_ms"] = round(statistics.median(ts) * 1000, 3)
    # L2 content hash cost by object size (begin + finish = 2 hashes per read object)
    for mb in (1, 16, 64, 256):
        a = np.ones(mb * 1024 * 1024 // 8)
        ts = []
        for _ in range(3):
            t = time.perf_counter()
            d, complete = tracer_py.l2(a)
            ts.append(time.perf_counter() - t)
        res[f"l2_ndarray_{mb}MB_ms"] = {"ms": round(statistics.median(ts) * 1000, 2), "complete": complete}
        del a
    big = [{"gene": f"g{i}", "v": float(i)} for i in range(100_000)]
    t = time.perf_counter()
    _, complete = tracer_py.l2(big)
    res["l2_list_of_1e5_dicts_ms"] = {"ms": round((time.perf_counter() - t) * 1000, 2), "complete": complete}
    return res


if __name__ == "__main__":
    out = {"python": sys.version.split()[0], "machine": platform.machine(), "platform": sys.platform,
           "session": session_overhead(), "micro": micro()}
    path = os.path.join(HERE, "results", f"overhead_py{out['python']}.json")
    with open(path, "w") as fh:
        json.dump(out, fh, indent=1)
    s = out["session"]
    for m in ("l1", "full", "lite"):
        print(m, {k: v for k, v in s[m].items()})
    for k, v in out["micro"].items():
        print(k, v)
    print("wrote", path)
