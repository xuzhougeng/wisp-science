"""Prototype C main experiments on the SYNTHETIC corpus.

Calibrate the threshold on corpus seed 1, report counts on corpus seed 2
(same families, independently generated runs). Writes results/evaluate.json
and results/evaluate.md.

Usage: python3 evaluate.py
"""
import itertools
import json
import os

from corpus import load_corpus
import time

from families import LANG
from fp import (IDF, THETAS, best_theta, counts_at, event_level, ngrams, pair_table,
                prepare_corpus_r, recipes_for, register_family_exports)
from tokenize_steps import TokOpts

HERE = os.path.dirname(os.path.abspath(__file__))


def load(name):
    return load_corpus(os.path.join(HERE, "corpus", name))


CAL, TEST = load("runs_1.json"), load("runs_2.json")
register_family_exports()
prepare_corpus_r(CAL["runs"] + TEST["runs"])

DEFAULT_TOK = TokOpts(flags="mode", py_methods="name", scripts="inline")
DEFAULT_VIEW = "lineage_sim"
MINLEN = 4
# the recommendation (chosen from E1-E3, see REPORT)
REC_N = 12  # unigrams + bigrams
REC = {"J": None, "C": None, "wJ": None, "wC": None}  # thresholds filled from calibration
INDISTINGUISHABLE = {frozenset(("atacseq_sh", "chipseq_sh")), frozenset(("plot_box_r", "plot_scatter_r"))}
_cache = {}


def prepared(corpus, opts, view, n):
    key = (id(corpus), opts, view, n)
    if key not in _cache:
        rec = recipes_for(corpus, opts, view)
        sets = [ngrams(r, n) for r in rec]
        lens = [len(set(r)) for r in rec]
        fams = [r["family"] for r in corpus["runs"]]
        trunc = ["truncate" in r["perturbations"] for r in corpus["runs"]]
        _cache[key] = (rec, sets, lens, fams, trunc, IDF(sets))
    return _cache[key]


def evaluate(opts, view, n, measure, minlen=MINLEN, theta=None, pair_filter=None, cal=None, test=None):
    """Calibrate theta (max F1) on the calibration corpus unless given; report both."""
    cal, test = cal or CAL, test or TEST
    out = {}
    for name, corpus in (("cal", cal), ("test", test)):
        rec, sets, lens, fams, trunc, idf = prepared(corpus, opts, view, n)
        rows = pair_table(fams, sets, measure, idf, trunc)
        if pair_filter:
            rows = [r for r in rows if pair_filter(fams[r[0]], fams[r[1]])]
        if name == "cal":
            out["cal_best"] = best_theta(rows, lens, minlen)
            if theta is None:
                theta = out["cal_best"]["theta"]
        out[name] = counts_at(rows, lens, theta, minlen)
        out["_rows_" + name] = rows
        out["_lens_" + name] = lens
    out["theta"] = theta
    return out


def strip(d):
    return {k: v for k, v in d.items() if not k.startswith("_")}


def row(t):
    return (f"{t['fn']}/{t['npos']} ({t['fn_trunc']} trunc) | {t['fp']}/{t['nneg']} | {t['fp_hard']} | {t['fp_sub']} | "
            f"{t['triv_fired']}/{t['ntriv']} | {t['precision']:.3f} | {t['recall']:.3f} | {t['f1']:.3f}")


HDR = "test FN (of which truncated) | test FP | FP hard | FP sub-workflow | trivial repeats fired | P | R | F1"
HDR_SEP = "|".join(["---"] * 8)


def lang_of_pair(a, b):
    return LANG[a] if LANG[a] == LANG[b] else "cross"


def main():
    results, md = {}, ["# Prototype C — evaluation on the SYNTHETIC corpus", "",
                       "Calibrate θ (max F1) on corpus seed 1, report counts on corpus seed 2. "
                       "Positive = same non-trivial family; trivial-family repeats are counted separately "
                       "(a suggestion there is unwanted) and are not in FN/FP.", ""]
    t0 = time.time()
    for name, corpus in (("cal", CAL), ("test", TEST)):
        rec, sets, lens, fams, trunc, idf = prepared(corpus, DEFAULT_TOK, DEFAULT_VIEW, 1)
        nsteps = sum(len(r["steps"]) for r in corpus["runs"])
        roles = {}
        for r in corpus["runs"]:
            for s in r["steps"]:
                roles[s["role"]] = roles.get(s["role"], 0) + 1
        md.append(f"- corpus {name}: {len(fams)} runs, {len(set(fams))} families, {nsteps} steps {roles}; "
                  f"{sum(trunc)} truncated runs; recipe length (distinct tokens, lineage view) "
                  f"median {sorted(lens)[len(lens)//2]}, min {min(lens)}, max {max(lens)}")
    md.append("")

    # ---- E1
    md += ["## E1 n-gram size × measure (tokens: mode flags, method names, inline scripts; minlen 4; lineage view)", "",
           f"| n | measure | θ (cal) | {HDR} |", f"|---|---|---|{HDR_SEP}|"]
    e1 = {}
    for n in (1, 2, 3, 12):
        for m in ("J", "C", "wJ", "wC"):
            r = evaluate(DEFAULT_TOK, DEFAULT_VIEW, n, m)
            e1[f"{n}-{m}"] = strip(r)
            md.append(f"| {n if n != 12 else '1+2'} | {m} | {r['theta']:.3f} | {row(r['test'])} |")
    results["E1"] = e1
    md.append("")

    # ---- E1b: excluding the two structurally indistinguishable family pairs
    md += ["## E1b same, without the two indistinguishable family pairs (ATAC vs ChIP, ggplot box vs scatter)", "",
           f"| n | measure | θ (cal) | {HDR} |", f"|---|---|---|{HDR_SEP}|"]
    flt = lambda a, b: frozenset((a, b)) not in INDISTINGUISHABLE
    e1b = {}
    for n in (1, 2, 3, 12):
        for m in ("J", "C", "wJ", "wC"):
            r = evaluate(DEFAULT_TOK, DEFAULT_VIEW, n, m, pair_filter=flt)
            e1b[f"{n}-{m}"] = strip(r)
            md.append(f"| {n if n != 12 else '1+2'} | {m} | {r['theta']:.3f} | {row(r['test'])} |")
    results["E1b"] = e1b
    md.append("")

    # ---- E2 tokenization
    md += ["## E2 tokenization variants (n=1+2, wJ, minlen 4, θ calibrated per variant)", "",
           "| shell flags | py methods | scripts | θ | test FN | test FP | FP hard | F1 | FN shell | FN python | FN R | FN mixed |",
           "|---|---|---|---|---|---|---|---|---|---|---|---|"]
    e2 = {}
    for flags, pym, scr in itertools.product(("none", "mode", "all"), ("drop", "name", "typed"), ("opaque", "inline")):
        opts = TokOpts(flags=flags, py_methods=pym, scripts=scr)
        r = evaluate(opts, DEFAULT_VIEW, REC_N, "wJ")
        by = {}
        for lang in ("shell", "python", "R", "mixed"):
            rr = evaluate(opts, DEFAULT_VIEW, REC_N, "wJ", theta=r["theta"],
                          pair_filter=lambda a, b, L=lang: LANG[a] == L and LANG[b] == L)
            by[lang] = rr["test"]
        e2[f"{flags}/{pym}/{scr}"] = {"all": strip(r), "by_lang": by}
        t = r["test"]
        md.append(f"| {flags} | {pym} | {scr} | {r['theta']:.3f} | {t['fn']} | {t['fp']} | {t['fp_hard']} | {t['f1']:.3f} | "
                  + " | ".join(f"{by[L]['fn']}/{by[L]['npos']}" for L in ("shell", "python", "R", "mixed")) + " |")
    results["E2"] = e2
    md.append("")

    # ---- E2b flag sensitivity: corpus where nobody varies optional flags
    cal_nj, test_nj = load("runs_1_nojitter.json"), load("runs_2_nojitter.json")
    prepare_corpus_r(cal_nj["runs"] + test_nj["runs"])
    md += ["## E2b shell flag tokens vs how much optional flags vary (n=1+2, wJ; shell-only and mixed pairs)", "",
           "| corpus | shell flags | θ | FN shell+mixed | FP shell+mixed | FP hard |", "|---|---|---|---|---|---|"]
    e2b = {}
    shellish = lambda a, b: LANG[a] in ("shell", "mixed") and LANG[b] in ("shell", "mixed")
    for cname, (c1, c2) in (("flags jittered (p=0.5/step)", (CAL, TEST)), ("flags never vary", (cal_nj, test_nj))):
        for flags in ("none", "mode", "all"):
            opts = TokOpts(flags=flags, py_methods="name", scripts="inline")
            r = evaluate(opts, DEFAULT_VIEW, REC_N, "wJ", pair_filter=shellish, cal=c1, test=c2)
            e2b[f"{cname}/{flags}"] = strip(r)
            t = r["test"]
            md.append(f"| {cname} | {flags} | {r['theta']:.3f} | {t['fn']}/{t['npos']} | {t['fp']}/{t['nneg']} | {t['fp_hard']} |")
    results["E2b"] = e2b
    md.append("")

    # ---- E3 minimum length
    md += ["## E3 minimum recipe length (distinct tokens) below which nothing is suggested (n=1+2)", "",
           f"| measure | minlen | θ | {HDR} | recipes below minlen (test) |", f"|---|---|---|{HDR_SEP}|---|"]
    e3 = {}
    for m in ("wJ", "wC"):
        for L in (1, 2, 3, 4, 5, 6, 8):
            r = evaluate(DEFAULT_TOK, DEFAULT_VIEW, REC_N, m, minlen=L)
            below = sum(1 for x in r["_lens_test"] if x < L)
            e3[f"{m}-{L}"] = strip(r)
            md.append(f"| {m} | {L} | {r['theta']:.3f} | {row(r['test'])} | {below} |")
    results["E3"] = e3
    md.append("")

    # ---- E4 trade-off tables
    md += ["## E4 threshold trade-off at n=1+2, minlen 4 (test corpus; θ* = calibrated on seed 1)", ""]
    e4 = {}
    for m in ("J", "C", "wJ", "wC"):
        r = evaluate(DEFAULT_TOK, DEFAULT_VIEW, REC_N, m)
        REC[m] = r["theta"]
        th = r["theta"]
        grid = sorted({round(th + d, 3) for d in (-0.1, -0.075, -0.05, -0.025, 0, 0.025, 0.05, 0.075, 0.1, 0.15) if 0 < th + d < 1})
        md += [f"### {m} (θ* = {th:.3f})", "", f"| θ | {HDR} |", f"|---|{HDR_SEP}|"]
        e4[m] = []
        for t in grid:
            c = counts_at(r["_rows_test"], r["_lens_test"], t, MINLEN)
            e4[m].append(c)
            md.append(f"| {t:.3f}{' *' if abs(t - th) < 1e-9 else ''} | {row(c)} |")
        md.append("")
    results["E4"] = e4

    # ---- E5 source of the sequence
    md += ["## E5 source of the sequence (n=1+2; θ calibrated on the lineage_sim view of seed 1 and on each view itself)", "",
           "| view | measure | at lineage θ: FN | FP | FP hard | F1 | own best θ | FN | FP | F1 | median distinct tokens |",
           "|---|---|---|---|---|---|---|---|---|---|---|"]
    e5 = {}
    for m in ("wJ", "wC"):
        base_theta = REC[m]
        for view in ("lineage_oracle", "lineage_sim", "run_ok", "run_all", "session_ok", "session_all"):
            a = evaluate(DEFAULT_TOK, view, REC_N, m, theta=base_theta)
            b = evaluate(DEFAULT_TOK, view, REC_N, m)
            lens = a["_lens_test"]
            e5[f"{view}-{m}"] = {"at_lineage_theta": strip(a), "own_theta": strip(b)}
            ta, tb = a["test"], b["test"]
            md.append(f"| {view} | {m} | {ta['fn']} | {ta['fp']} | {ta['fp_hard']} | {ta['f1']:.3f} | {b['theta']:.3f} | "
                      f"{tb['fn']} | {tb['fp']} | {tb['f1']:.3f} | {sorted(lens)[len(lens)//2]} |")
    results["E5"] = e5
    md.append("")
    md += ["### E5b event-level by view (test corpus, n=1+2, wJ at the lineage θ)", "",
           "| view | repeated workflows | detected | missed | false alarms | best match is other family |", "|---|---|---|---|---|---|"]
    e5b = {}
    for view in ("lineage_sim", "run_all", "session_all"):
        rec_, sets_, lens_, fams_, trunc_, idf_ = prepared(TEST, DEFAULT_TOK, view, REC_N)
        ev = event_level(fams_, sets_, "wJ", idf_, REC["wJ"], MINLEN, lens_)
        e5b[view] = ev
        md.append(f"| {view} | {ev['repeats']} | {ev['hit']} | {ev['miss']} | {ev['false_alarm']} | {ev['wrong_best_match']} |")
    results["E5b"] = e5b
    md.append("")

    # ---- E6 event-level simulation
    md += ["## E6 event-level: runs arrive one at a time and are compared with every stored recipe (test corpus, n=1+2, minlen 4)", "",
           "| measure | θ | repeated workflows | detected | missed | false alarms (other family or trivial ≥ θ) | best match is other family |",
           "|---|---|---|---|---|---|---|"]
    e6 = {}
    rec, sets, lens, fams, trunc, idf = prepared(TEST, DEFAULT_TOK, DEFAULT_VIEW, REC_N)
    for m in ("J", "C", "wJ", "wC"):
        ev = event_level(fams, sets, m, idf, REC[m], MINLEN, lens)
        e6[m] = ev
        md.append(f"| {m} | {REC[m]:.3f} | {ev['repeats']} | {ev['hit']} | {ev['miss']} | {ev['false_alarm']} | {ev['wrong_best_match']} |")
    results["E6"] = e6
    md.append("")

    # ---- E7 sub-workflow pairs: Jaccard vs containment
    md += ["## E7 sub-workflow and truncated pairs (n=1+2, test corpus): mean similarity", "",
           "| pair type | n pairs | J | C | wJ | wC |", "|---|---|---|---|---|---|"]
    e7 = {}
    groups = {}
    for m in ("J", "C", "wJ", "wC"):
        r = evaluate(DEFAULT_TOK, DEFAULT_VIEW, REC_N, m, theta=REC[m])
        for i, j, s, lab in r["_rows_test"]:
            groups.setdefault(lab, {}).setdefault(m, []).append(s)
    names = {"pos": "same workflow, both complete", "post": "same workflow, ≥1 truncated",
             "sub": "sub-workflow (QC ⊂ QC+clustering)", "hard": "related, different", "neg": "unrelated",
             "triv": "trivial workflow repeated"}
    for lab in ("pos", "post", "sub", "hard", "neg", "triv"):
        g = groups[lab]
        e7[lab] = {m: sum(v) / len(v) for m, v in g.items()}
        md.append(f"| {names[lab]} | {len(g['J'])} | " + " | ".join(f"{e7[lab][m]:.3f}" for m in ("J", "C", "wJ", "wC")) + " |")
    results["E7"] = e7
    md.append("")

    # ---- E8 two-tier rule: same workflow if wJ >= θJ; "sub-workflow / prefix" if only wC >= θC
    md += ["## E8 two-tier rule on the test corpus (n=1+2): wJ ≥ θ_wJ → same workflow; else wC ≥ θ_wC → prefix/sub-workflow", "",
           "| pair type | n | wJ ≥ θ_wJ | only wC ≥ θ_wC | neither |", "|---|---|---|---|---|"]
    rj = evaluate(DEFAULT_TOK, DEFAULT_VIEW, REC_N, "wJ", theta=REC["wJ"])
    rc = evaluate(DEFAULT_TOK, DEFAULT_VIEW, REC_N, "wC", theta=REC["wC"])
    lens = rj["_lens_test"]
    e8 = {}
    for (i, j, sj, lab), (_, _, sc, _) in zip(rj["_rows_test"], rc["_rows_test"]):
        ok = lens[i] >= MINLEN and lens[j] >= MINLEN
        k = "same" if ok and sj >= REC["wJ"] else ("prefix" if ok and sc >= REC["wC"] else "none")
        e8.setdefault(lab, {"same": 0, "prefix": 0, "none": 0})[k] += 1
    for lab in ("pos", "post", "sub", "hard", "neg", "triv"):
        d = e8[lab]
        md.append(f"| {names[lab]} | {sum(d.values())} | {d['same']} | {d['prefix']} | {d['none']} |")
    results["E8"] = e8
    md.append("")
    # ---- E9 per language at the recommended setting
    md += [f"## E9 per workflow language at the recommendation (n=1+2, wJ ≥ {REC['wJ']:.3f}, minlen 4; test corpus)", "",
           "| pair language | positive pairs | FN (truncated) | negative pairs | FP | median distinct tokens |", "|---|---|---|---|---|---|"]
    r = evaluate(DEFAULT_TOK, DEFAULT_VIEW, REC_N, "wJ", theta=REC["wJ"])
    lens = r["_lens_test"]
    fams = [x["family"] for x in TEST["runs"]]
    e9 = {}
    for i, j, sc, lab in r["_rows_test"]:
        L = lang_of_pair(fams[i], fams[j])
        d = e9.setdefault(L, {"pos": 0, "fn": 0, "fn_trunc": 0, "neg": 0, "fp": 0})
        pred = sc >= REC["wJ"] and lens[i] >= MINLEN and lens[j] >= MINLEN
        if lab in ("pos", "post"):
            d["pos"] += 1
            d["fn"] += not pred
            d["fn_trunc"] += (not pred) and lab == "post"
        elif lab != "triv":
            d["neg"] += 1
            d["fp"] += pred
    for L in ("shell", "python", "R", "mixed", "cross"):
        d = e9[L]
        ls = sorted(lens[k] for k in range(len(lens)) if LANG[fams[k]] == L) if L != "cross" else []
        md.append(f"| {L} | {d['pos']} | {d['fn']} ({d['fn_trunc']}) | {d['neg']} | {d['fp']} | {ls[len(ls)//2] if ls else '—'} |")
    results["E9"] = e9
    md.append("")
    md.append(f"elapsed {time.time() - t0:.1f}s")

    json.dump(results, open(os.path.join(HERE, "results", "evaluate.json"), "w"), indent=1, default=str)
    open(os.path.join(HERE, "results", "evaluate.md"), "w").write("\n".join(md) + "\n")
    print("\n".join(md))


if __name__ == "__main__":
    main()
