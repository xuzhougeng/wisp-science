"""Which positive pairs are missed and which negative pairs fire, by family and
perturbation, for one configuration. Usage: python3 diagnose.py n measure theta"""
import sys, json, collections
from evaluate import prepared, TEST, DEFAULT_TOK, DEFAULT_VIEW, MINLEN
from fp import pair_table
n = int(sys.argv[1]); m = sys.argv[2]; th = float(sys.argv[3])
rec, sets, lens, fams, trunc, idf = prepared(TEST, DEFAULT_TOK, DEFAULT_VIEW, n)
rows = pair_table(fams, sets, m, idf, trunc)
runs = TEST["runs"]
fn_fam = collections.Counter(); fn_pert = collections.Counter(); pos_pert = collections.Counter()
fp_pairs = collections.Counter()
for i, j, s, lab in rows:
    pred = s >= th and lens[i] >= MINLEN and lens[j] >= MINLEN
    if lab == "triv":
        continue
    if lab in ("pos", "post"):
        pp = set(runs[i]["perturbations"]) | set(runs[j]["perturbations"])
        for p in pp: pos_pert[p] += 1
        if not pred:
            fn_fam[fams[i] + (" (trunc)" if lab == "post" else "")] += 1
            if lab == "pos":
                print("FN complete:", fams[i], round(s, 3), rec[i], rec[j])
            for p in pp: fn_pert[p] += 1
    elif pred:
        fp_pairs[tuple(sorted((fams[i], fams[j])))] += 1
print("FN by family (of 45):", fn_fam.most_common())
print("FN rate by perturbation present in either run:")
for p, c in sorted(pos_pert.items(), key=lambda x: -fn_pert[x[0]] / x[1]):
    print(f"  {p:16s} {fn_pert[p]:4d}/{c:4d} = {fn_pert[p]/c:.2f}")
print("FP pairs:", fp_pairs.most_common())
short = [ (fams[i], lens[i]) for i in range(len(lens)) if lens[i] < MINLEN]
print("recipes below minlen:", short)
