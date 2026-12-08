"""Aggregate task.py result directories into Markdown tables.

Usage: python3 report.py OUTDIR [OUTDIR...]

PRICE is USD per 1M tokens (uncached input, cached input, output); a model
without an entry is costed at 0.
"""
import json, glob, statistics as S, sys, collections
PRICE = {  # USD per 1M tokens: uncached input, cached input, output (gateway /models pricing)
 "deepseek/deepseek-flash": (0.15, 0.003, 0.6), "deepseek/deepseek-v4-pro": (0.66, 0.022, 1.98),
 "kimi/k3": (3.0, 0.3, 15.0), "kimi/k3.1-pro": (2.0, 0.2, 10.0)}
def load(d):
    g = collections.defaultdict(list)
    for f in sorted(glob.glob(d + "/*.json")):
        r = json.load(open(f))
        q = [x for x in r["requests"] if x.get("status") == 200]
        P = sum(x["prompt"] for x in q); C = sum(x["cached"] for x in q); O = sum(x["completion"] for x in q)
        pi, pc, po = PRICE.get(r["model"], (0.0, 0.0, 0.0))
        g[(r["model"], r["mode"])].append(dict(
            correct=sum(t["correct"] for t in r["turns"]), turns=3, done=len(r["turns"]) == 3 and not any(t["error"] for t in r["turns"]),
            reqs=len(q), prompt=P, cached=C, uncached=P - C, out=O, reasoning=sum(x["reasoning"] for x in q),
            latency=sum(x["latency"] for x in q), cost=((P - C) * pi + C * pc + O * po) / 1e6,
            errors=sum(1 for x in r["requests"] if x.get("status") != 200)))
    return g
def ms(v): return "%.0f±%.0f" % (S.mean(v), S.pstdev(v)) if len(v) > 1 else "%.0f" % v[0]
for d in sys.argv[1:]:
    g = load(d)
    print("\n## %s" % d)
    print("| model | replay | n | correct turns | requests | prompt tok | uncached tok | hit % | reasoning tok | output tok | latency s | cost $ (x1000) | http errors |")
    print("|---|---|---|---|---|---|---|---|---|---|---|---|---|")
    for (m, mode), v in sorted(g.items(), key=lambda kv: (kv[0][0], ["none", "turn", "all"].index(kv[0][1]))):
        f = lambda k: [x[k] for x in v]
        print("| %s | %s | %d | %d/%d | %s | %s | %s | %.1f | %s | %s | %s | %.2f±%.2f | %d |" % (
            m, mode, len(v), sum(f("correct")), 3 * len(v), ms(f("reqs")), ms(f("prompt")), ms(f("uncached")),
            100.0 * sum(f("cached")) / sum(f("prompt")), ms(f("reasoning")), ms(f("out")), ms(f("latency")),
            1000 * S.mean(f("cost")), 1000 * (S.pstdev(f("cost")) if len(v) > 1 else 0), sum(f("errors"))))
