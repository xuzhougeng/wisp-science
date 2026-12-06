# Prototype C — Recipe fingerprint granularity and threshold (throwaway)

P0 prototype for the 2.0 execution checklist; not product code. It decides
what one token per Step is, how a Recipe fingerprint is built and compared,
the similarity threshold and minimum length, and how skill coverage is
checked. The report is `REPORT.zh-CN.md`.

No real Wisp session with shell/Python/R tool calls exists on this machine
(checked on read-only copies of the Wisp databases), so every accuracy number
comes from a **synthetic, labelled corpus**: 24 workflow families
(`families.py`; shell, Python, R and mixed, including related "hard negative"
families and 4 trivial ones) rendered into runs with perturbations
(`corpus.py`: new samples/parameters, optional steps, equivalent-tool swaps,
reordering, retries, dead ends, display steps, truncation, import-alias and
`library()` styles, wrappers, loops, run.sh/Snakefile wrapping, optional-flag
jitter). Prototype A's synthetic 52-cell session and its observed slices are
reused (`proto_a_session.py`, `proto_a_slices.json`, copied from branch
`claude/proto-a-repl-lineage-e67154`). `synthetic_skills/` holds three
synthetic SKILL.md files used next to the bundled `skills/`.

Needs Python ≥ 3.10 (standard library only) and `Rscript` (base R only).

```bash
cd scratch/proto-c
python3 corpus.py 1 10 && python3 corpus.py 2 10                    # calibration / test corpora
python3 corpus.py 1 10 nojitter && python3 corpus.py 2 10 nojitter  # flag-sensitivity corpora
python3 evaluate.py      # E1-E9 -> results/evaluate.md|json
python3 skills.py        # skill coverage -> results/skills.md|json
python3 proto_a.py       # prototype A session -> results/proto_a.md|json
python3 cost.py          # costs -> results/cost.md|json
python3 diagnose.py 12 wJ 0.225   # misses / false alarms by family and perturbation
```

Files: `tokenize_steps.py` (Step → tokens; shell via `shlex`, Python via
`ast`, R via `r_calls.R` + `getParseData`), `fp.py` (n-grams, Jaccard /
containment / IDF-weighted variants, pair and event-level evaluation),
`corpus/` (generated corpora, committed so results are reproducible),
`results/` (raw outputs). Nothing here reads or writes Wisp data.
