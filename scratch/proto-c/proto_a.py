"""Q3 on prototype A's labelled SYNTHETIC 52-cell bulk RNA-seq session.

Fingerprint the whole session, the observed (M3 lite) lineage slices of its
three Findings (T1 key number, T2 volcano, T3 PCA figure) and the leave-one-out
necessary sets, and compare them with each other and with the stored runs of
the calibration corpus. `minipd`/`miniplot` (prototype A's stand-ins for
pandas/pyplot) are canonicalized to pandas / matplotlib.pyplot.
Writes results/proto_a.md and results/proto_a.json.
"""
import json
import os

from corpus import load_corpus

from fp import IDF, ngrams, prepare_corpus_r, recipes_for, register_family_exports, sim
from proto_a_session import CELLS
from tokenize_steps import TokOpts, recipe_tokens

HERE = os.path.dirname(os.path.abspath(__file__))
OPTS = TokOpts(flags="mode", py_methods="name", scripts="inline")
N = 12
REC = {"wJ": 0.225, "wC": 0.45}  # calibrated thresholds from evaluate.py (n=1+2)


def main():
    register_family_exports()
    slices = json.load(open(os.path.join(HERE, "proto_a_slices.json")))
    steps = [{"kind": "py", "source": c, "status": "ok"} for c in CELLS]
    for bad in (4, 36):  # cells that raised in prototype A's session
        steps[bad - 1]["status"] = "error"
    views = {"whole session (52 cells)": set(range(len(CELLS))),
             "whole session, failed cells dropped": {i for i in range(len(CELLS)) if steps[i]["status"] == "ok"}}
    for t, v in slices.items():
        tgt = v["target"]
        views[f"{t} observed slice (M3 lite)"] = {c - 1 for c in v["M3c_observed_lite"]} | {tgt - 1}
        views[f"{t} LOO-necessary"] = {c - 1 for c in v["loo"]} | {tgt - 1}
        views[f"{t} session up to target"] = set(range(tgt))
    toks = {k: recipe_tokens(steps, OPTS, include=v) for k, v in views.items()}
    cal = load_corpus(os.path.join(HERE, "corpus", "runs_1.json"))
    prepare_corpus_r(cal["runs"])
    store = recipes_for(cal, OPTS, "lineage_sim")
    idf = IDF([ngrams(r, N) for r in store])
    # stored recipes below the minimum length never take part in matching
    keep = [i for i, r in enumerate(store) if len(set(r)) >= 4]
    store_sets = [ngrams(store[i], N) for i in keep]
    fams = [cal["runs"][i]["family"] for i in keep]
    md = ["# Prototype C — prototype A's SYNTHETIC 52-cell session", "",
          f"Tokens: mode flags, method names, inline scripts; n=1+2; IDF from the calibration corpus store ({len(store)} recipes). "
          f"Thresholds used: wJ ≥ {REC['wJ']}, wC ≥ {REC['wC']}; stored recipes with < 4 distinct tokens are excluded. "
          "Note: the session calls prototype A's stand-in methods (`row_sum`, `col_sums`, `row_mean`, `to_array`), which "
          "real pandas code in the corpus never calls, so its similarity to the corpus family is not a recall measurement.", "",
          "## Recipes", "", "| view | cells | distinct tokens | tokens |", "|---|---|---|---|"]
    out = {"views": {}}
    for k, v in views.items():
        md.append(f"| {k} | {len(v)} | {len(set(toks[k]))} | {' → '.join(toks[k])} |")
        out["views"][k] = {"cells": len(v), "tokens": toks[k]}
    md += ["", "## Nearest stored recipes (calibration corpus)", "",
           "| view | best wJ (family) | best wC (family) | families with wJ ≥ θ | families with wC ≥ θ |", "|---|---|---|---|---|"]
    for k in views:
        g = ngrams(toks[k], N)
        sj = [(sim(g, s, "wJ", idf), f) for s, f in zip(store_sets, fams)]
        sc = [(sim(g, s, "wC", idf), f) for s, f in zip(store_sets, fams)]
        bj, bc = max(sj), max(sc)
        fj = sorted({f for s, f in sj if s >= REC["wJ"]})
        fc = sorted({f for s, f in sc if s >= REC["wC"]})
        out["views"][k].update(best_wJ=bj, best_wC=bc, fam_wJ=fj, fam_wC=fc)
        md.append(f"| {k} | {bj[0]:.2f} ({bj[1]}) | {bc[0]:.2f} ({bc[1]}) | {', '.join(fj) or '—'} | {', '.join(fc) or '—'} |")
    md += ["", "## Similarity between the three Findings of the same session", "",
           "| pair | slices wJ | slices wC | whole-session-up-to-target wJ |", "|---|---|---|---|"]
    ts = list(slices)
    for a in range(len(ts)):
        for b in range(a + 1, len(ts)):
            ga = ngrams(toks[f"{ts[a]} observed slice (M3 lite)"], N)
            gb = ngrams(toks[f"{ts[b]} observed slice (M3 lite)"], N)
            ha = ngrams(toks[f"{ts[a]} session up to target"], N)
            hb = ngrams(toks[f"{ts[b]} session up to target"], N)
            md.append(f"| {ts[a]} vs {ts[b]} | {sim(ga, gb, 'wJ', idf):.2f} | {sim(ga, gb, 'wC', idf):.2f} | {sim(ha, hb, 'wJ', idf):.2f} |")
    open(os.path.join(HERE, "results", "proto_a.md"), "w").write("\n".join(md) + "\n")
    json.dump(out, open(os.path.join(HERE, "results", "proto_a.json"), "w"), indent=1)
    print("\n".join(md))


if __name__ == "__main__":
    main()
