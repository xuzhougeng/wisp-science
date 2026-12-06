"""Fingerprint = set of token n-grams; similarity measures; pair evaluation."""
import math
import random
import re
from collections import Counter

from families import FAMILIES, RELATED, SUBWORKFLOW, LANG, TRIVIAL
from tokenize_steps import TokOpts, recipe_tokens, r_prepare, r_register_exports

RELATED_SET = {frozenset(p) for p in RELATED}
SUB_SET = {frozenset(p) for p in SUBWORKFLOW}


def register_family_exports():
    table = {}
    for spec in FAMILIES.values():
        for s in spec["steps"] + spec.get("explore", []):
            alts = [s["t"]] + s["alt"]
            for t in alts:
                for p, fn in re.findall(r"\b([A-Za-z][A-Za-z0-9.]*)::([A-Za-z.][A-Za-z0-9._]*)", t):
                    table.setdefault(p, set()).add(fn)
    r_register_exports(table)


def prepare_corpus_r(runs, extra=()):
    srcs = [s["source"] for r in runs for s in r["steps"] if s["kind"] == "r"]
    r_prepare(srcs + list(extra))


def ngrams(seq, n):
    if n == 12:
        return ngrams(seq, 1) | ngrams(seq, 2)
    if not seq:
        return set()
    if len(seq) < n:
        return {tuple(seq)}
    return {tuple(seq[i:i + n]) for i in range(len(seq) - n + 1)}


class IDF:
    def __init__(self, sets):
        self.N = len(sets)
        self.df = Counter(g for s in sets for g in s)

    def w(self, g):
        return math.log(1 + self.N / (self.df.get(g, 0) + 1))


def sim(a, b, measure, idf=None):
    if not a or not b:
        return 0.0
    inter = a & b
    if measure == "J":
        return len(inter) / len(a | b)
    if measure == "C":
        return len(inter) / min(len(a), len(b))
    wa = sum(idf.w(g) for g in a)
    wb = sum(idf.w(g) for g in b)
    wi = sum(idf.w(g) for g in inter)
    if measure == "wJ":
        return wi / (wa + wb - wi)
    if measure == "wC":
        return wi / min(wa, wb)
    raise ValueError(measure)


# ------------------------------------------------------------------ views --

def view_indices(run_steps, view, rng):
    idx = []
    for i, s in enumerate(run_steps):
        role, ok = s["role"], s["status"] == "ok"
        if view == "lineage_oracle":
            keep = role in ("setup", "lineage")
        elif view == "lineage_sim":
            # simulated slicer: oracle + some extra non-display steps (prototype A
            # observed 3/24, 3/28, 5/17 extra cells in its observed slices)
            keep = role in ("setup", "lineage") or (role in ("deadend", "retry") and rng.random() < 0.2)
        elif view == "run_all":
            keep = True
        elif view == "run_ok":
            keep = ok
        else:
            raise ValueError(view)
        if keep:
            idx.append(i)
    return set(idx)


def recipes_for(corpus, opts: TokOpts, view, seed=0):
    rng = random.Random(seed)
    out = []
    if view.startswith("session"):
        for sess in corpus["sessions"]:
            steps = sess["steps"]
            inc = {i for i, s in enumerate(steps) if view == "session_all" or s["status"] == "ok"}
            out.append(recipe_tokens(steps, opts, include=inc))
        return out
    for r in corpus["runs"]:
        inc = view_indices(r["steps"], view, rng)
        out.append(recipe_tokens(r["steps"], opts, include=inc))
    return out


# ------------------------------------------------------------- evaluation --

def pair_table(fams, sets, measure, idf, trunc=None):
    """List of (i, j, sim, label) where label in pos|post|hard|sub|neg
    (post = positive pair where at least one run was truncated)."""
    rows = []
    n = len(sets)
    if measure in ("wJ", "wC"):
        wcache = {}
        W = [sum(wcache.setdefault(g, idf.w(g)) for g in s) for s in sets]
    for i in range(n):
        for j in range(i + 1, n):
            fi, fj = fams[i], fams[j]
            if fi == fj:
                lab = "triv" if fi in TRIVIAL else ("post" if trunc and (trunc[i] or trunc[j]) else "pos")
            else:
                key = frozenset((fi, fj))
                lab = "sub" if key in SUB_SET else ("hard" if key in RELATED_SET else "neg")
            a, b = sets[i], sets[j]
            if not a or not b:
                s = 0.0
            elif measure == "J":
                k = len(a & b); s = k / (len(a) + len(b) - k)
            elif measure == "C":
                s = len(a & b) / min(len(a), len(b))
            else:
                wi = sum(wcache.setdefault(g, idf.w(g)) for g in (a & b))
                s = wi / (W[i] + W[j] - wi) if measure == "wJ" else wi / min(W[i], W[j])
            rows.append((i, j, s, lab))
    return rows


def counts_at(rows, lens, theta, minlen):
    fn = fp = fp_hard = fp_sub = tp = fn_trunc = npos_trunc = 0
    npos = ntriv = triv_fired = 0
    for i, j, s, lab in rows:
        pred = s >= theta and lens[i] >= minlen and lens[j] >= minlen
        if lab == "triv":
            ntriv += 1
            triv_fired += pred
            continue
        if lab in ("pos", "post"):
            npos += 1
            npos_trunc += lab == "post"
            if pred:
                tp += 1
            else:
                fn += 1
                fn_trunc += lab == "post"
        elif pred:
            fp += 1
            if lab == "hard":
                fp_hard += 1
            elif lab == "sub":
                fp_sub += 1
    prec = tp / (tp + fp) if tp + fp else 1.0
    rec = tp / npos if npos else 0.0
    f1 = 2 * prec * rec / (prec + rec) if prec + rec else 0.0
    return dict(theta=theta, fn=fn, fp=fp, fp_hard=fp_hard, fp_sub=fp_sub, tp=tp, npos=npos,
                fn_trunc=fn_trunc, npos_trunc=npos_trunc, ntriv=ntriv, triv_fired=triv_fired,
                nneg=len(rows) - npos - ntriv, precision=prec, recall=rec, f1=f1)


THETAS = [round(x * 0.025, 3) for x in range(4, 39)]


def best_theta(rows, lens, minlen):
    best = None
    for t in THETAS:
        c = counts_at(rows, lens, t, minlen)
        if best is None or c["f1"] > best["f1"] + 1e-12:
            best = c
    return best


def event_level(fams, sets, measure, idf, theta, minlen, lens, seed=7):
    """Runs arrive in random order; each is compared with all stored ones."""
    order = list(range(len(sets)))
    random.Random(seed).shuffle(order)
    stored = []
    seen = set()
    miss = hit = false_alarm = wrong_match = 0
    for i in order:
        best_same = 0.0
        best_other = (0.0, None)
        for j in stored:
            s = sim(sets[i], sets[j], measure, idf) if lens[i] >= minlen and lens[j] >= minlen else 0.0
            if fams[j] == fams[i]:
                best_same = max(best_same, s)
            elif s > best_other[0]:
                best_other = (s, j)
        if fams[i] in TRIVIAL:
            if max(best_same, best_other[0]) >= theta:
                false_alarm += 1
        elif fams[i] in seen:
            if best_same >= theta:
                hit += 1
                if best_other[0] > best_same:
                    wrong_match += 1
            else:
                miss += 1
                if best_other[0] >= theta:
                    false_alarm += 1
        else:
            if best_other[0] >= theta:
                false_alarm += 1
        seen.add(fams[i])
        stored.append(i)
    return dict(repeats=hit + miss, hit=hit, miss=miss, false_alarm=false_alarm, wrong_best_match=wrong_match)
