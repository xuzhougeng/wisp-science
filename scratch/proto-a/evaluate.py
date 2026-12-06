"""Compute slices for each target under each method, the leave-one-out
necessity set, and replay every slice in a fresh interpreter.
Usage: python3 evaluate.py [session_module]   (default: session_py)"""
import concurrent.futures as cf
import json
import os
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import harness  # noqa: E402
import slicer  # noqa: E402
import static_py  # noqa: E402


def replay(cells, indices, target, bound):
    args = json.dumps({"cells": cells, "indices": list(indices), "target": target, "bound": bound})
    out = subprocess.run([sys.executable, os.path.join(HERE, "harness.py"), "replay", args],
                         capture_output=True, text=True, cwd=HERE)
    if out.returncode != 0:
        return {"signature": {"error": "replay crashed: " + out.stderr[-300:]}, "errored_cells": []}
    return json.loads(out.stdout)


def evaluate(cells, targets, pool):
    n = len(cells)
    observed, _, wd = harness.run(cells, range(1, n + 1), mode="full")
    obs_l1, _, wd2 = harness.run(cells, range(1, n + 1), mode="l1")
    obs_lite, _, wd3 = harness.run(cells, range(1, n + 1), mode="lite")
    err_lines = {r["cell"] - 1: r["error_lineno"] for r in observed if r["error"]}
    static = static_py.analyze_session(cells, err_lines)
    static_noline = static_py.analyze_session(cells, None)
    for i, r in enumerate(observed):
        static[i]["error"] = static_noline[i]["error"] = r["error"]
    obs_recs = [dict(r["observed"], error=r["error"]) for r in observed]
    obs_l1_recs = [dict(r["observed"], error=r["error"]) for r in obs_l1]
    obs_lite_recs = [dict(r["observed"], error=r["error"]) for r in obs_lite]

    methods = {
        "M1_session": lambda t: (list(range(1, t)), []),
        "M2a_static_precise": lambda t: slicer.backward_slice(static, t),
        "M2b_static_conservative": lambda t: slicer.backward_slice(
            static, t, mutates_key="mutates_conservative", dynamic_is_write=True),
        "M2c_static_skip_failed": lambda t: slicer.backward_slice(static_noline, t, skip_failed=True),
        "M3a_observed_L1": lambda t: slicer.backward_slice(obs_l1_recs, t),
        "M3b_observed_L1L2": lambda t: slicer.backward_slice(obs_recs, t),
        "M3c_observed_lite": lambda t: slicer.backward_slice(obs_lite_recs, t),
    }
    report = {"n_cells": n, "targets": {}}
    if True:
        for tname, t in targets.items():
            o = observed[t - 1]["observed"]
            bound = sorted(n_ for n_ in set(o["binds"]) | set(o["mutates"]) if not n_.startswith("<"))
            full_f = pool.submit(replay, cells, list(range(1, t + 1)), t, bound)
            loo_f = {j: pool.submit(replay, cells, [i for i in range(1, t + 1) if i != j], t, bound)
                     for j in range(1, t)}
            slices = {m: f(t) for m, f in methods.items()}
            sl_f = {m: pool.submit(replay, cells, cs + [t], t, bound) for m, (cs, _) in slices.items()}
            full = full_f.result()["signature"]
            necessary = sorted(j for j, f in loo_f.items() if f.result()["signature"] != full)
            entry = {"target_cell": t, "cells_before_target": t - 1,
                     "full_replay_signature": full, "loo_necessary": necessary, "methods": {}}
            for m, (cs, unresolved) in slices.items():
                rr = sl_f[m].result()
                sig = rr["signature"]
                if sig == full:
                    verdict = "same"
                elif sig.get("error"):
                    verdict = "target error: " + sig["error"][:80]
                else:
                    verdict = "silently different"
                entry["methods"][m] = {
                    "slice": cs, "size": len(cs), "unresolved": unresolved,
                    "missing_vs_loo": sorted(set(necessary) - set(cs)),
                    "extra_vs_loo": sorted(set(cs) - set(necessary)),
                    "replay": verdict, "replay_errored_cells": rr["errored_cells"],
                }
            report["targets"][tname] = entry
    report["static_records"] = static
    report["observed_records"] = obs_recs
    report["observed_lite_records"] = obs_lite_recs
    return report


def main(module="session_py"):
    mod = __import__(module)
    with cf.ThreadPoolExecutor(max_workers=os.cpu_count() or 4) as pool:
        report = evaluate(mod.CELLS, mod.TARGETS, pool)
    report["module"] = module
    out = os.path.join(HERE, "results", f"{module}_slices.json")
    with open(out, "w") as fh:
        json.dump(report, fh, indent=1, default=str)
    for tname, e in report["targets"].items():
        print(f"\n{tname}: target cell {e['target_cell']}, {e['cells_before_target']} cells before, "
              f"LOO-necessary {len(e['loo_necessary'])}: {e['loo_necessary']}")
        for m, r in e["methods"].items():
            print(f"  {m:26s} size {r['size']:2d}  replay={r['replay']:<22s} "
                  f"missing={r['missing_vs_loo']} extra={r['extra_vs_loo']} unresolved={r['unresolved']}")
    print("\nwrote", out)


if __name__ == "__main__":
    main(*sys.argv[1:])
