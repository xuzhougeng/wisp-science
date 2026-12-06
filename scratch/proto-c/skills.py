"""Q4 skill coverage: fingerprint the code of each skill (SKILL.md and
references/*.md code blocks, bundled scripts) like Steps and decide whether an
enabled skill already covers a recipe.

Coverage score = weighted directional containment of the recipe in the skill:
  cov(R, S) = sum_{g in R ∩ S} w(g) / sum_{g in R} w(g)
(IDF weights from the recipe store, i.e. the calibration corpus). A recipe that
runs one of the skill's bundled scripts is covered directly (path rule).

Ground truth (which skill covers which family) is in COVERS / PARTIAL below.
Writes results/skills.json and results/skills.md.
"""
import glob
import json
import os
import random
import re

from corpus import load_corpus
from families import FAMILIES, TRIVIAL
from fp import IDF, ngrams, prepare_corpus_r, recipes_for, register_family_exports
from tokenize_steps import Session, TokOpts, dedupe_consecutive, r_prepare

HERE = os.path.dirname(os.path.abspath(__file__))
REPO = os.path.abspath(os.path.join(HERE, "..", ".."))
OPTS = TokOpts(flags="mode", py_methods="name", scripts="inline")
MINLEN = 4
FENCE_LANG = {"bash": "shell", "sh": "shell", "shell": "shell", "console": "shell", "zsh": "shell",
              "python": "py", "py": "py", "r": "r", "R": "r"}
EXT_LANG = {".py": "py", ".R": "r", ".r": "r", ".sh": "shell"}

COVERS = {"singlecell-qc": {"scrna_qc_py", "scrna_qc_r", "skillscript_qc"},
          "bulk-rnaseq-deseq2": {"bulk_de_deseq2_r"},
          "germline-variant-calling": {"variant_call_sh"},
          "chipseq-peaks": {"chipseq_sh"}}
# partial: the skill covers part of the workflow; reported separately
PARTIAL = {"singlecell-qc": {"scrna_cluster_py", "scrna_cluster_r"},
           "bulk-rnaseq-deseq2": {"rnaseq_salmon_mixed"}}


def skill_dirs():
    out = []
    for root, tag in ((os.path.join(REPO, "skills"), "bundled"),
                      (os.path.join(REPO, "community-skills", "examples"), "community"),
                      (os.path.join(HERE, "synthetic_skills"), "synthetic")):
        for d in sorted(glob.glob(os.path.join(root, "*", "SKILL.md"))):
            out.append((os.path.basename(os.path.dirname(d)), os.path.dirname(d), tag))
    return out


def code_units(name, d):
    """[(lang, [sources...])] — one unit per markdown document (blocks share a
    kernel, in reading order) and one per script file."""
    units = []
    for md in [os.path.join(d, "SKILL.md")] + sorted(glob.glob(os.path.join(d, "references", "*.md"))):
        text = open(md, encoding="utf-8").read()
        blocks = []
        for m in re.finditer(r"```([A-Za-z]*)[^\n]*\n(.*?)```", text, re.S):
            lang = FENCE_LANG.get(m.group(1))
            if not lang:
                continue
            src = m.group(2).replace("<skill-root>", f"skills/{name}")
            src = re.sub(r"<[A-Za-z_][\w-]*>", "x", src)
            blocks.append((lang, src))
        if blocks:
            units.append(("md:" + os.path.relpath(md, d), blocks))
    for f in sorted(glob.glob(os.path.join(d, "scripts", "*")) + glob.glob(os.path.join(d, "*.py"))
                    + glob.glob(os.path.join(d, "*.r")) + glob.glob(os.path.join(d, "*.R"))):
        lang = EXT_LANG.get(os.path.splitext(f)[1])
        if lang:
            units.append(("file:" + os.path.relpath(f, d), [(lang, open(f, encoding="utf-8").read())]))
    return units


def skill_fingerprint(name, d, n):
    units = code_units(name, d)
    r_prepare([src for _, blocks in units for lang, src in blocks if lang == "r"])
    grams, toks_all, nblocks = set(), [], 0
    for _, blocks in units:
        sess = Session()
        for lang, src in blocks:
            nblocks += 1
            toks = dedupe_consecutive(sess.tokens({"kind": lang, "source": src, "status": "ok"}, OPTS))
            toks_all += toks
            grams |= ngrams(toks, n)
    # the skill's own scripts, as a recipe would reference them
    scripts = {f"skillscript:{name}/{os.path.basename(f)}" for f in glob.glob(os.path.join(d, "scripts", "*"))}
    return grams, scripts, nblocks, len(set(toks_all))


def skillscript_runs(rng, k=10):
    """Runs that call singlecell-qc's bundled scripts instead of writing scanpy code."""
    runs = []
    for i in range(k):
        s = f"S{rng.randint(1, 40)}"
        steps = [
            {"kind": "shell", "role": "lineage", "status": "ok",
             "source": f"python ~/.wisp/skills/singlecell-qc/scripts/calculate_metrics.py --matrix-dir data/{s}/outs/raw_feature_bc_matrix --sample-id {s} --species human --output-dir result/qc/{s}"},
            {"kind": "shell", "role": "lineage", "status": "ok",
             "source": f"python ~/.wisp/skills/singlecell-qc/scripts/inspect_qc_metadata.py result/qc/*/metadata.tsv"},
        ]
        if rng.random() < 0.5:
            steps.append({"kind": "py", "role": "lineage", "status": "ok",
                          "source": f'import pandas as pd\nmd = pd.read_csv("result/qc/{s}/metadata.tsv", sep="\\t")\nmd["mito_frac"].describe()'})
        runs.append({"run_id": f"skillscript_qc#{i}", "family": "skillscript_qc", "perturbations": [], "steps": steps})
    return runs


def main():
    register_family_exports()
    cal = load_corpus(os.path.join(HERE, "corpus", "runs_1.json"))
    test = load_corpus(os.path.join(HERE, "corpus", "runs_2.json"))
    test["runs"] = test["runs"] + skillscript_runs(random.Random(5))
    prepare_corpus_r(cal["runs"] + test["runs"])
    skills = skill_dirs()
    results = {"skills": {}, "sweep": {}}
    md = ["# Prototype C — skill coverage (Q4)", "",
          "Recipes: SYNTHETIC test corpus (seed 2, lineage view) plus 10 synthetic runs that call singlecell-qc's bundled scripts; "
          "only recipes with ≥ 4 distinct tokens (the ones that could trigger a suggestion) are checked. "
          "Skills: bundled `skills/`, `community-skills/examples/`, and 3 SYNTHETIC skills in `synthetic_skills/`.", "",
          "## Skill fingerprints", "", "| skill | source | code blocks/files tokenized | distinct tokens | covers (ground truth) |",
          "|---|---|---|---|---|"]
    fps = {}
    for n in (1, 12):
        for name, d, tag in skills:
            grams, scripts, nb, nt = skill_fingerprint(name, d, n)
            fps[(name, n)] = (grams, scripts)
            if n == 1:
                results["skills"][name] = {"source": tag, "blocks": nb, "distinct_tokens": nt}
                if nb:
                    md.append(f"| {name} | {tag} | {nb} | {nt} | {', '.join(sorted(COVERS.get(name, []))) or '—'} |")
    md.append("")
    md.append(f"Skills with no fenced shell/Python/R code and no scripts (never match anything): "
              f"{', '.join(n for n, v in results['skills'].items() if v['blocks'] == 0)}")
    md.append("")

    for n in (1, 12):
        rec_cal = recipes_for(cal, OPTS, "lineage_sim")
        idf = IDF([ngrams(r, n) for r in rec_cal])
        rec = recipes_for(test, OPTS, "lineage_sim")
        fams = [r["family"] for r in test["runs"]]
        rows = []  # (run idx, skill, score, direct, label)
        # suppression is only consulted for recipes that could trigger a suggestion
        eligible = [i for i, r in enumerate(rec) if len(set(r)) >= MINLEN]
        for i in eligible:
            r = rec[i]
            g = ngrams(r, n)
            wr = sum(idf.w(x) for x in g) or 1.0
            for name, d, tag in skills:
                grams, scripts = fps[(name, n)]
                direct = any(t in scripts or t.split(" ")[0] in scripts for t in r)
                score = sum(idf.w(x) for x in g & grams) / wr
                lab = ("cover" if fams[i] in COVERS.get(name, ()) else
                       "partial" if fams[i] in PARTIAL.get(name, ()) else "none")
                rows.append((i, name, score, direct, lab))
        sweep = []
        for th in [x / 20 for x in range(4, 20)]:
            c = dict(theta=th, cover_missed=0, cover_total=0, false_suppress_runs=set(), partial_suppressed=0,
                     partial_total=0, direct_hits=0)
            covered_runs = set()
            for i, name, score, direct, lab in rows:
                pred = direct or score >= th
                if lab == "cover":
                    c["cover_total"] += 1
                    c["direct_hits"] += direct
                    if pred:
                        covered_runs.add(i)
                    else:
                        c["cover_missed"] += 1
                elif lab == "partial":
                    c["partial_total"] += 1
                    c["partial_suppressed"] += pred
                elif pred:
                    c["false_suppress_runs"].add(i)
            # a run is wrongly suppressed if a non-covering, non-partial skill fires and no covering skill exists
            uncovered = {i for i in eligible if not any(fams[i] in v for v in COVERS.values())}
            c["false_suppress"] = len(c["false_suppress_runs"] & uncovered)
            c["false_suppress_pairs_any"] = len(c["false_suppress_runs"])
            c["n_uncovered_runs"] = len(uncovered)
            c["false_suppress_families"] = sorted({fams[i] for i in c["false_suppress_runs"] & uncovered})
            del c["false_suppress_runs"]
            sweep.append(c)
        results["sweep"][str(n)] = sweep
        md += [f"## Coverage threshold sweep (n={'1+2' if n == 12 else n}, weighted directional containment of the recipe in the skill)", "",
               "| θ_cov | covered runs missed (→ redundant suggestion) | of which caught by path rule | runs wrongly suppressed (no covering skill) | families wrongly suppressed | partial runs suppressed |",
               "|---|---|---|---|---|---|"]
        for c in sweep:
            md.append(f"| {c['theta']:.2f} | {c['cover_missed']}/{c['cover_total']} | {c['direct_hits']} direct | {c['false_suppress']}/{c['n_uncovered_runs']} | "
                      f"{', '.join(c['false_suppress_families']) or '—'} | {c['partial_suppressed']}/{c['partial_total']} |")
        md.append("")
        # score distribution per label
        dist = {}
        for i, name, score, direct, lab in rows:
            dist.setdefault(lab, []).append(score)
        md.append("Score distribution: " + "; ".join(
            f"{lab}: n={len(v)}, median {sorted(v)[len(v)//2]:.2f}, max {max(v):.2f}" for lab, v in sorted(dist.items())))
        top_none = sorted(((round(s, 2), name, fams[i]) for i, name, s, d, lab in rows if lab == "none"), reverse=True)
        seen_pairs, tn = set(), []
        for s_, nm, f in top_none:
            if (nm, f) not in seen_pairs:
                seen_pairs.add((nm, f)); tn.append((s_, nm, f))
        top_none = tn[:10]
        md.append("")
        md.append("Highest scores among non-covering (run, skill) pairs: " +
                  "; ".join(f"{f} vs {nm}: {s:.2f}" for s, nm, f in top_none))
        md.append("")
    json.dump(results, open(os.path.join(HERE, "results", "skills.json"), "w"), indent=1)
    open(os.path.join(HERE, "results", "skills.md"), "w").write("\n".join(md) + "\n")
    print("\n".join(md))


if __name__ == "__main__":
    main()
