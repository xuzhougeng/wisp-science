"""Render SYNTHETIC runs (and whole sessions) from families.py.

A run is one execution of one workflow family, as an agent/researcher would
leave it in a session: Steps with kind/source/status and a ground-truth role:
  setup    import / library() cells and written scripts (kept in the lineage)
  lineage  template steps that produced the Finding
  retry    failed attempt (typo, wrong path) that precedes the working step
  deadend  exploratory steps that were abandoned
  display  inspection-only steps (head, ls, print)

Perturbations per run (probabilities in PERTURB): new samples/parameters
(always), omit optional steps, swap to an equivalent tool, reorder independent
steps, merge adjacent cells, wrap commands (nohup/conda run), loop over
samples, put the shell part into run.sh or a Snakefile, truncate the run,
insert retries, dead ends and display steps, Python import-alias style, R
library()-vs-pkg:: style.

Usage: python3 corpus.py [seed] [runs_per_family]  -> corpus/runs_<seed>.json
"""
import json
import os
import random
import re
import sys

from families import FAMILIES

PERTURB = dict(flag_jitter=0.5, omit_opt=0.25, swap=0.3, reorder=0.5, merge_cells=0.3, wrap=0.15, loop=0.3,
               script=0.15, snakemake=0.1, truncate=0.2, retry=0.6, deadend=0.6)
ALT_ALIAS = {"sc": "scp", "pd": "pa", "np": "npy", "plt": "pyplot", "sns": "sb"}
SAMPLE_PATTERNS = ["S{a}", "ctrl_{a}", "WT_rep{a}", "P{a:02d}_T", "sample{a}", "KO{a}", "D{a}_day{b}", "patient{a}"]
DATA_DIRS = ["data", "raw", "../raw_data", "/data/proj{a}/raw", "/scratch/proj{a}/fastq", "input/batch{a}"]
REF_DIRS = ["ref/hg38", "/refs/GRCh38", "genome/mm10", "/db/ref/hs1", "refdata"]

PY_DISPLAY = ["@v@", "@v@.head()", "print(@v@.shape)", "@v@.describe()", "type(@v@)", "len(@v@)"]
R_DISPLAY = ["head(@v@)", "dim(@v@)", "summary(@v@)", "str(@v@)", "@v@", "nrow(@v@)"]
SH_DISPLAY = ["ls -lh @d@", "head -n 4 @d@/samples.csv", "wc -l @d@/*.csv", "du -sh @d@", "nvidia-smi",
              "df -h .", "zcat @d@/@s@_R1.fastq.gz | head -n 8", "ls qc/ && cat qc/*.log | tail"]


def _fill(text, rng, fixed):
    def sub(m):
        k = m.group(1)
        if k in fixed:
            return fixed[k]
        if k == "n":
            return str(rng.choice([2, 3, 4, 5, 8, 10, 16, 20, 30, 50, 100, 200, 500, 2000, 3000]))
        if k == "f":
            return str(rng.choice([0.01, 0.05, 0.1, 0.2, 0.25, 0.5, 0.8, 1.0, 1.2]))
        raise KeyError(k)
    return re.sub(r"@(s2|s|S|d|g|n|f|v)@", sub, text)


EXTRA_FLAGS = ["--threads @n@", "-t @n@", "-v", "--verbose", "-q", "--quiet", "-p @n@", "--force",
               "--tmpdir /tmp/x", "--log run.log", "-k"]


def _jitter_flags(src, rng):
    """People pass different optional flags: drop one `-x value` / `--opt value`
    option or add a common one (threads, verbosity, temp dir)."""
    segs = src.split(" | ")
    k = rng.randrange(len(segs))
    words = segs[k].split(" ")
    if len(words) < 2:
        return src
    opts = [i for i, w in enumerate(words) if i > 1 and re.fullmatch(r"--?[A-Za-z][\w-]*", w)]
    if opts and rng.random() < 0.5:
        i = rng.choice(opts)
        has_val = i + 1 < len(words) and not words[i + 1].startswith("-")
        del words[i:i + (2 if has_val else 1)]
    else:
        pos = rng.randint(2, len(words)) if len(words) > 2 else len(words)
        words.insert(pos, rng.choice(EXTRA_FLAGS))
    segs[k] = " ".join(words)
    return " | ".join(segs)


def _corrupt_call(src, rng):
    cands = [m for m in re.finditer(r"(?:\.|::)([A-Za-z][A-Za-z0-9_]{3,})\(", src)]
    if not cands:
        return None
    m = rng.choice(cands)
    name = m.group(1)
    i = rng.randrange(1, len(name) - 1)
    return src[: m.start(1)] + name[:i] + name[i + 1:] + src[m.end(1):]


def _corrupt_path(src, rng):
    paths = list(re.finditer(r"[A-Za-z0-9_./-]+\.(?:csv|h5|h5ad|gz|bam|fa|bed|tsv|vcf\.gz|sra|txt)", src))
    if not paths:
        return src + " --bogus"
    m = rng.choice(paths)
    return src[: m.start()] + m.group(0).replace(".", "_", 1) + src[m.end():]


def _style_py(text, style):
    if style == "std":
        return text
    for a, alt in ALT_ALIAS.items():
        repl = {"full": {"sc": "scanpy", "pd": "pandas", "np": "numpy", "plt": "matplotlib.pyplot",
                         "sns": "seaborn"}[a], "alt": alt}[style]
        text = re.sub(r"(?<![\w.])" + a + r"\.", repl + ".", text)
    return text


def _py_import_cell(imports, style):
    lines = []
    for imp in imports:
        if isinstance(imp, str):
            lines.append(imp)
            continue
        mod, a = imp
        if style == "std":
            lines.append(f"import {mod} as {a}")
        elif style == "full":
            lines.append(f"import {mod}")
        else:
            lines.append(f"import {mod} as {ALT_ALIAS[a]}")
    return "\n".join(lines)


R_DEFAULT = {"utils", "stats", "graphics", "grDevices", "base", "methods"}


def _r_strip(text, attached):
    return re.sub(r"\b([A-Za-z][A-Za-z0-9.]*)::(?=[A-Za-z.])",
                  lambda m: "" if (m.group(1) in attached or m.group(1) in R_DEFAULT) else m.group(0), text)


def render_run(family, spec, rng, run_id):
    tpl = [dict(s) for s in spec["steps"]]
    pert = []
    # omit optional steps / swap / reorder / truncate on the template level
    kept = []
    for s in tpl:
        if s["opt"] and rng.random() < PERTURB["omit_opt"]:
            continue
        kept.append(s)
    if rng.random() < PERTURB["swap"]:
        cands = [s for s in kept if s["alt"]]
        if cands:
            s = rng.choice(cands)
            s["t"] = rng.choice(s["alt"])
            pert.append("swap")
    if rng.random() < PERTURB["reorder"]:
        groups = {}
        for i, s in enumerate(kept):
            if s["grp"] is not None:
                groups.setdefault(s["grp"], []).append(i)
        moved = False
        for idx in groups.values():
            if len(idx) > 1:
                items = [kept[i] for i in idx]
                rng.shuffle(items)
                for i, it in zip(idx, items):
                    moved |= kept[i] is not it
                    kept[i] = it
        if moved:
            pert.append("reorder")
    if rng.random() < PERTURB["truncate"] and len(kept) > 4:
        cut = max(3, int(len(kept) * rng.uniform(0.55, 0.8)))
        kept = kept[:cut]
        pert.append("truncate")

    a = rng.randint(1, 40)
    fixed = {"s": rng.choice(SAMPLE_PATTERNS).format(a=a, b=rng.randint(1, 9)),
             "s2": rng.choice(SAMPLE_PATTERNS).format(a=a + 1, b=rng.randint(1, 9)),
             "S": f"SRR{rng.randint(1000000, 9999999)}",
             "d": rng.choice(DATA_DIRS).format(a=rng.randint(1, 9)),
             "g": rng.choice(REF_DIRS), "v": spec.get("var") or "x"}
    py_style = rng.choice(["std", "std", "full", "alt"])
    r_style = "lib" if rng.random() < 0.6 else "qual"
    kinds = {s["k"] for s in kept}
    if py_style != "std" and "py" in kinds:
        pert.append(f"py_alias_{py_style}")
    if r_style == "qual" and "r" in kinds:
        pert.append("r_qualified")

    # R attached packages (library style): non-default packages in first-use order
    r_pkgs = []
    for s in kept:
        if s["k"] == "r":
            for p in re.findall(r"\b([A-Za-z][A-Za-z0-9.]*)::", s["t"]):
                if p not in R_DEFAULT and p not in r_pkgs:
                    r_pkgs.append(p)
    attached = set(r_pkgs) if r_style == "lib" else set()

    loop = rng.random() < PERTURB["loop"]
    steps = []  # list of dicts with role
    if "py" in kinds and spec.get("imports"):
        steps.append({"kind": "py", "source": _py_import_cell(spec["imports"], py_style), "role": "setup"})
    lib_done = False
    for s in kept:
        src = _fill(s["t"], rng, fixed)
        if s["k"] == "py":
            src = _style_py(src, py_style)
        elif s["k"] == "r":
            if r_style == "lib" and not lib_done and r_pkgs:
                steps.append({"kind": "r", "source": "\n".join(f"library({p})" for p in r_pkgs), "role": "setup"})
                lib_done = True
            src = _r_strip(src, attached)
        elif s["k"] == "shell":
            if rng.random() < PERTURB["flag_jitter"]:
                src = _fill(_jitter_flags(src, rng), rng, fixed)
                if "flag_jitter" not in pert:
                    pert.append("flag_jitter")
            if loop and fixed["s"] in src and "\n" not in src:
                src = src.replace(fixed["s"], "$s")
                src = f"for s in {fixed['s']} {fixed['s2']}; do {src}; done"
            if rng.random() < PERTURB["wrap"]:
                src = rng.choice(["nohup ", "time ", "conda run -n bio ", "OMP_NUM_THREADS=4 "]) + src
        steps.append({"kind": s["k"], "source": src, "role": "lineage"})
    if loop:
        pert.append("loop")

    # merge adjacent cells of the same kernel language
    if rng.random() < PERTURB["merge_cells"]:
        merged, i = [], 0
        while i < len(steps):
            st = steps[i]
            if (i + 1 < len(steps) and st["kind"] in ("py", "r") and steps[i + 1]["kind"] == st["kind"]
                    and st["role"] == steps[i + 1]["role"] == "lineage" and rng.random() < 0.5):
                merged.append({**st, "source": st["source"] + "\n" + steps[i + 1]["source"]})
                i += 2
            else:
                merged.append(st)
                i += 1
        if len(merged) < len(steps):
            pert.append("merge_cells")
        steps = merged

    # shell part into a script / Snakefile
    sh_idx = [i for i, st in enumerate(steps) if st["kind"] == "shell" and st["role"] == "lineage"]
    if len(sh_idx) >= 3:
        r = rng.random()
        if r < PERTURB["snakemake"] and len(sh_idx) == len(steps):
            rules = "\n\n".join(f'rule step{j}:\n    shell:\n        "{steps[i]["source"]}"'
                                for j, i in enumerate(sh_idx))
            body = 'rule all:\n    input: "done.flag"\n\n' + rules
            steps = [{"kind": "write", "path": "Snakefile", "source": body, "role": "setup"},
                     {"kind": "shell", "source": f"snakemake -j {rng.choice([4, 8, 16])} --use-conda", "role": "lineage"}]
            pert.append("snakemake")
        elif r < PERTURB["snakemake"] + PERTURB["script"]:
            name = rng.choice(["run.sh", "scripts/run_all.sh", "pipeline.sh", f"01_{family.split('_')[0]}.sh"])
            body = "#!/bin/bash\nset -euo pipefail\n" + "\n".join(steps[i]["source"] for i in sh_idx)
            first = sh_idx[0]
            new = []
            for i, st in enumerate(steps):
                if i == first:
                    new.append({"kind": "write", "path": name, "source": body, "role": "setup"})
                    new.append({"kind": "shell", "source": rng.choice([f"bash {name}", f"nohup bash {name} > run.log 2>&1 &"]),
                                "role": "lineage"})
                elif i in sh_idx:
                    continue
                else:
                    new.append(st)
            steps = new
            pert.append("script")

    # retries
    if rng.random() < PERTURB["retry"]:
        for _ in range(rng.choice([1, 1, 2])):
            cand = [i for i, st in enumerate(steps) if st["role"] == "lineage" and st["kind"] != "write"]
            if not cand:
                break
            i = rng.choice(cand)
            st = steps[i]
            bad = None
            if st["kind"] in ("py", "r") and rng.random() < 0.5:
                bad = _corrupt_call(st["source"], rng)
            if bad is None:
                bad = _corrupt_path(st["source"], rng)
            steps.insert(i, {"kind": st["kind"], "source": bad, "role": "retry", "status": "error"})
        pert.append("retry")
    # dead ends
    if rng.random() < PERTURB["deadend"] and spec.get("explore"):
        k = rng.choice([1, 2, 3])
        block = []
        for e in rng.sample(spec["explore"], min(k, len(spec["explore"]))):
            src = _fill(e["t"], rng, fixed)
            if e["k"] == "py":
                src = _style_py(src, py_style)
            elif e["k"] == "r":
                src = _r_strip(src, attached)
            block.append({"kind": e["k"], "source": src, "role": "deadend"})
        pos = rng.randint(max(1, len(steps) // 3), len(steps))
        steps[pos:pos] = block
        pert.append("deadend")
    # display steps
    for _ in range(rng.choice([0, 1, 2, 3, 4])):
        kk = rng.choice(sorted(kinds - {"write"}) or ["shell"])
        pool = {"py": PY_DISPLAY, "r": R_DISPLAY, "shell": SH_DISPLAY}[kk]
        src = _fill(rng.choice(pool), rng, fixed)
        steps.insert(rng.randint(1, len(steps)), {"kind": kk, "source": src, "role": "display"})
    for st in steps:
        st.setdefault("status", "ok")
    return {"run_id": run_id, "family": family, "perturbations": pert, "steps": steps}


def build(seed, per_family):
    rng = random.Random(seed)
    runs = []
    for fam, spec in FAMILIES.items():
        for k in range(per_family):
            runs.append(render_run(fam, spec, rng, f"{fam}#{k}"))
    return runs


def build_sessions(runs, seed):
    """For each run, a whole conversation: the run plus 0-2 runs of other
    families, interleaved in contiguous chunks (researchers switch tasks)."""
    rng = random.Random(seed + 1000)
    by_fam = {}
    for i, r in enumerate(runs):
        by_fam.setdefault(r["family"], []).append(i)
    sessions = []
    for i, r in enumerate(runs):
        others = [f for f in by_fam if f != r["family"]]
        k = rng.choice([0, 1, 1, 2, 2])
        parts = [(i, r["steps"])]
        for f in rng.sample(others, k):
            j = rng.choice(by_fam[f])
            parts.append((j, runs[j]["steps"]))
        chunks = []
        for owner, st in parts:
            n = rng.choice([1, 2, 3])
            cuts = sorted(rng.sample(range(1, len(st)), min(n - 1, len(st) - 1))) if len(st) > 1 else []
            bounds = [0] + cuts + [len(st)]
            chunks.append([(owner, st[bounds[q]:bounds[q + 1]]) for q in range(len(bounds) - 1)])
        # interleave while keeping each owner's chunk order
        seq = []
        while any(chunks):
            c = rng.choice([c for c in chunks if c])
            seq.append(c.pop(0))
        flat = []
        for owner, st in seq:
            for s in st:
                flat.append({**s, "owner": owner})
        sessions.append({"run_index": i, "n_other_runs": k, "steps": flat})
    return sessions


def load_corpus(path):
    c = json.load(open(path))
    c["sessions"] = build_sessions(c["runs"], c["seed"])
    return c


if __name__ == "__main__":
    seed = int(sys.argv[1]) if len(sys.argv) > 1 else 1
    per = int(sys.argv[2]) if len(sys.argv) > 2 else 10
    suffix = ""
    if len(sys.argv) > 3 and sys.argv[3] == "nojitter":  # sensitivity check for shell flag tokens
        PERTURB["flag_jitter"] = 0.0
        suffix = "_nojitter"
    runs = build(seed, per)
    sessions = build_sessions(runs, seed)  # not stored: rebuilt deterministically by load_corpus()
    os.makedirs(os.path.join(os.path.dirname(__file__), "corpus"), exist_ok=True)
    out = os.path.join(os.path.dirname(__file__), "corpus", f"runs_{seed}{suffix}.json")
    with open(out, "w") as f:
        json.dump({"seed": seed, "per_family": per, "perturb": PERTURB, "runs": runs}, f, separators=(",", ":"))
    n_steps = sum(len(r["steps"]) for r in runs)
    print(f"wrote {out}: {len(runs)} runs, {n_steps} steps, {len(sessions)} sessions")
