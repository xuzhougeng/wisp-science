"""Costs: tokenizing a Step, building a fingerprint, and comparing a new
recipe with N stored ones (brute force vs an inverted n-gram index).

The N-recipe stores are SYNTHETIC random recipes (Zipf-distributed vocabulary
of 5,000 tokens, 5-30 tokens each) — they measure cost, not accuracy.
Pure CPython 3.12 timings on this machine; a Rust implementation would be
faster (not measured). Writes results/cost.md and results/cost.json.
"""
import hashlib
import json
import math
import os

from corpus import load_corpus
import random
import statistics
import subprocess
import tempfile
import time

from fp import IDF, ngrams, prepare_corpus_r, register_family_exports
from tokenize_steps import Session, TokOpts, dedupe_consecutive

HERE = os.path.dirname(os.path.abspath(__file__))
OPTS = TokOpts(flags="mode", py_methods="name", scripts="inline")


def per_step_tokenize_cost(corpus):
    by_kind = {"py": [], "shell": []}
    for r in corpus["runs"]:
        sess = Session()
        for s in r["steps"]:
            if s["kind"] in by_kind:
                t0 = time.perf_counter()
                sess.tokens(s, OPTS)
                by_kind[s["kind"]].append(time.perf_counter() - t0)
            else:
                sess.tokens(s, OPTS)
    out = {}
    for k, v in by_kind.items():
        v.sort()
        out[k] = dict(n=len(v), median_us=1e6 * statistics.median(v), p90_us=1e6 * v[int(0.9 * len(v))],
                      max_us=1e6 * v[-1])
    return out


def r_parse_cost(corpus):
    """Cost of parse()+getParseData() inside one R process (what an in-kernel
    capture would pay), excluding Rscript start-up."""
    srcs = [s["source"] for r in corpus["runs"] for s in r["steps"] if s["kind"] == "r"]
    with tempfile.TemporaryDirectory() as d:
        for i, s in enumerate(srcs):
            open(os.path.join(d, f"{i:05d}.R"), "w").write(s)
        code = ("fs <- list.files(commandArgs(TRUE)[1], full.names=TRUE); t <- numeric(length(fs));"
                "for (i in seq_along(fs)) { s <- proc.time()[[3]]; for (k in 1:20) { p <- parse(fs[i], keep.source=TRUE);"
                " d <- utils::getParseData(p) }; t[i] <- (proc.time()[[3]] - s) / 20 };"
                "cat(median(t)*1e6, quantile(t, 0.9)*1e6, max(t)*1e6)")
        out = subprocess.run(["Rscript", "-e", code, d], capture_output=True, text=True, check=True).stdout.split()
    med, p90, mx = map(float, out)
    t0 = time.perf_counter()
    subprocess.run(["Rscript", "-e", "invisible(0)"], check=True, capture_output=True)
    startup = time.perf_counter() - t0
    return dict(n=len(srcs), median_us=med, p90_us=p90, max_us=mx, rscript_startup_ms=1e3 * startup)


def h64(g):
    return int.from_bytes(hashlib.blake2b("\x1f".join(g).encode(), digest_size=8).digest(), "little")


def synth_store(n, rng, vocab=5000):
    weights = [1 / (k + 1) ** 1.1 for k in range(vocab)]
    toks = [f"tok{k}" for k in range(vocab)]
    store = []
    for _ in range(n):
        L = rng.randint(5, 30)
        store.append(rng.choices(toks, weights, k=L))
    return store


def main():
    register_family_exports()
    corpus = load_corpus(os.path.join(HERE, "corpus", "runs_2.json"))
    prepare_corpus_r(corpus["runs"])
    res = {"tokenize": per_step_tokenize_cost(corpus), "r_parse": r_parse_cost(corpus)}

    rng = random.Random(3)
    big = synth_store(10000, rng)
    # fingerprint build: n-grams (1+2) hashed to u64
    t0 = time.perf_counter()
    fps = [frozenset(h64(g) for g in ngrams(r, 12)) for r in big]
    build = (time.perf_counter() - t0) / len(big)
    sizes = [len(f) for f in fps]
    res["fingerprint"] = dict(us_per_recipe=1e6 * build, median_ngrams=statistics.median(sizes),
                              bytes_per_recipe_u64=8 * statistics.median(sizes))

    queries = [frozenset(h64(g) for g in ngrams(r, 12)) for r in synth_store(50, random.Random(9))]
    res["lookup"] = {}
    for N in (100, 1000, 10000):
        store = fps[:N]
        df = {}
        for f in store:
            for g in f:
                df[g] = df.get(g, 0) + 1
        w = lambda g: math.log(1 + N / (df.get(g, 0) + 1))
        W = [sum(w(g) for g in f) for f in store]
        # brute force weighted Jaccard
        t0 = time.perf_counter()
        for q in queries:
            wq = sum(w(g) for g in q)
            best = 0.0
            for f, wf in zip(store, W):
                inter = q & f
                if inter:
                    wi = sum(w(g) for g in inter)
                    best = max(best, wi / (wq + wf - wi))
        brute = (time.perf_counter() - t0) / len(queries)
        # inverted index: only recipes sharing at least one n-gram are scored
        index = {}
        for i, f in enumerate(store):
            for g in f:
                index.setdefault(g, []).append(i)
        t0 = time.perf_counter()
        cand_counts = []
        for q in queries:
            wq = sum(w(g) for g in q)
            acc = {}
            for g in q:
                wg = w(g)
                for i in index.get(g, ()):
                    acc[i] = acc.get(i, 0.0) + wg
            cand_counts.append(len(acc))
            best = max((wi / (wq + W[i] - wi) for i, wi in acc.items()), default=0.0)
        inv = (time.perf_counter() - t0) / len(queries)
        postings = sum(len(v) for v in index.values())
        res["lookup"][N] = dict(brute_ms=1e3 * brute, inverted_ms=1e3 * inv,
                                median_candidates=statistics.median(cand_counts),
                                distinct_ngrams=len(index), postings=postings,
                                index_bytes_est=len(index) * (8 + 4 + 8) + postings * 4,
                                fingerprint_bytes=sum(8 * len(f) for f in store))
    md = ["# Prototype C — costs (CPython 3.12, Apple silicon, single thread)", "",
          "## Tokenizing one Step (synthetic corpus seed 2)", "", "| kind | n | median | p90 | max |", "|---|---|---|---|---|"]
    for k, v in res["tokenize"].items():
        md.append(f"| {k} | {v['n']} | {v['median_us']:.0f} µs | {v['p90_us']:.0f} µs | {v['max_us']:.0f} µs |")
    r = res["r_parse"]
    md.append(f"| r (parse+getParseData in one R process) | {r['n']} | {r['median_us']:.0f} µs | {r['p90_us']:.0f} µs | {r['max_us']:.0f} µs |")
    md.append(f"\nRscript start-up alone: {r['rscript_startup_ms']:.0f} ms (paid once per batch here; zero inside a running R kernel).")
    f = res["fingerprint"]
    md += ["", "## Fingerprint", "", f"- n-grams (1+2) hashed to u64: {f['us_per_recipe']:.1f} µs per recipe; median {f['median_ngrams']:.0f} n-grams → {f['bytes_per_recipe_u64']:.0f} bytes per recipe.",
           "", "## Lookup of one new recipe against N stored (weighted Jaccard, best match)", "",
           "| N | brute force | inverted index | median candidates scored | distinct n-grams | postings | index size (est.) | fingerprints |",
           "|---|---|---|---|---|---|---|---|"]
    for N, v in res["lookup"].items():
        md.append(f"| {N} | {v['brute_ms']:.2f} ms | {v['inverted_ms']:.2f} ms | {v['median_candidates']:.0f} | {v['distinct_ngrams']} | "
                  f"{v['postings']} | {v['index_bytes_est']/1024:.0f} KiB | {v['fingerprint_bytes']/1024:.0f} KiB |")
    open(os.path.join(HERE, "results", "cost.md"), "w").write("\n".join(md) + "\n")
    json.dump(res, open(os.path.join(HERE, "results", "cost.json"), "w"), indent=1)
    print("\n".join(md))


if __name__ == "__main__":
    main()
