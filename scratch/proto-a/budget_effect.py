"""What happens to slices when large objects exceed the L2 hash budget and
their mutation status becomes 'unknown'. Forces a tiny budget (8 KiB, per array) so the
synthetic count matrix (~350 KB) is over it."""
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import evaluate  # noqa: E402
import harness  # noqa: E402
import session_py  # noqa: E402
import slicer  # noqa: E402
import tracer_py  # noqa: E402

tracer_py.L2_BUDGET_BYTES = 8 * 1024
tracer_py.SAMPLE_BYTES = 1024
cells = session_py.CELLS
recs, _, _ = harness.run(cells, range(1, len(cells) + 1), mode="full")
obs = [dict(r["observed"], error=r["error"]) for r in recs]
n_unknown = sum(1 for o in obs if o["unknown"])
print(f"cells with an 'unknown' mutation mark: {n_unknown} of {len(cells)}")
for tname, t in session_py.TARGETS.items():
    for policy in (True, False):
        cs, _ = slicer.backward_slice(obs, t, unknown_is_write=policy)
        o = recs[t - 1]["observed"]
        bound = sorted(x for x in set(o["binds"]) | set(o["mutates"]) if not x.startswith("<"))
        full = evaluate.replay(cells, list(range(1, t + 1)), t, bound)["signature"]
        got = evaluate.replay(cells, cs + [t], t, bound)["signature"]
        print(f"{tname} unknown_is_write={policy!s:5s} size {len(cs):2d} replay "
              f"{'same' if got == full else 'DIFFERENT'}")
