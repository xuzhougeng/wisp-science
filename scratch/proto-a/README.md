# Prototype A — lineage slicing inside a stateful REPL session (throwaway)

P0 prototype for the 2.0 execution checklist; not product code. It compares
three ways to pick the "key steps" behind a Finding made in a Python/R kernel
session: the whole session (M1), static def/use analysis (M2: `static_py.py`,
`r_static.py`), and kernel-reported dependencies (M3: `tracer_py.py`, traced
`dict`-subclass namespace or the "lite" plain-dict observer with wrapped
`exec`/`eval`/`globals`/`vars`; `r_observed_sketch.R` is an unexecuted R
design because R is not installed here). No real Wisp REPL session existed on
the machine, so the Python numbers come from a labelled SYNTHETIC 52-cell
session (`session_py.py`, pandas/pyplot replaced by `minipd.py`/`miniplot.py`
because pandas is not installed); the R numbers are static-only on the real
AUCell vignette found at `~/Code/AUcell/AUCell/vignettes/AUCell.Rmd`. To
rerun (needs only Python ≥3.9 with numpy; writes a temp data template under
the system temp dir and results under `results/`): `cd scratch/proto-a &&
python3 evaluate.py` (slices, leave-one-out ground truth and fresh-interpreter
replays for the three targets), `python3 edge_cases.py` (per-case
correctness matrix), `python3 overhead.py` (per-cell and worst-case overhead;
run it with each interpreter you care about), `python3 budget_effect.py`
(slice growth when content hashes exceed budget), and `python3 r_static.py
[path/to/file.Rmd]` (R static slices). Nothing here touches Wisp databases;
the real-data search copied databases into a scratch directory read-only.
