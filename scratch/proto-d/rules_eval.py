"""Q3/Q4: evaluate the rule table.

- measured-macos entries: resolve each name on PATH, run the rule's probe under
  the safety wrapper, parse, and compare with a metadata-derived version when
  the resolved path carries one (Homebrew Cellar/<formula>/<version>, jdk-<v>).
  Timing: first run (cold-ish) + 10 warm runs without Seatbelt, 5 with.
- regex-only entries: apply the regex to the documented sample.
"""
import os, re, shutil, statistics, sys, time, tomllib
from common import run_limited, write_json

RULES = tomllib.load(open(os.path.join(os.path.dirname(__file__), "rules.toml"), "rb"))["tool"]

def normalize(raw, how):
    if raw is None:
        return None
    if how == "raw":
        return raw
    if how == "java":
        if raw.startswith("1."):  # 1.8.0_392 -> 8.0.392
            raw = raw[2:]
        raw = raw.replace("_", ".")
    m = re.match(r"\d+(?:\.\d+)*", raw)
    return m.group(0) if m else raw

def parse(rule, stdout, stderr):
    stream = rule["probe"]["stream"]
    text = {"stdout": stdout, "stderr": stderr}.get(stream, stdout + "\n" + stderr)
    m = re.search(rule["parse"]["regex"], text)
    if not m:
        return None, {}
    raw = next((g for g in m.groups() if g), None)
    if "version" in m.groupdict() and m.group("version"):
        raw = m.group("version")
    comps = {}
    for name, rx in rule["parse"].get("components", {}).items():
        cm = re.search(rx, text)
        if cm:
            comps[name] = cm.group("version")
    return raw, comps

def metadata_version(real):
    m = re.search(r"/Cellar/([^/]+)/([^/]+)/", real)
    if m:
        return {"source": "brew-cellar-path", "package": m.group(1), "version": m.group(2)}
    m = re.search(r"/jdk-([\d.]+)", real)
    if m:
        return {"source": "jdk-dir-path", "version": m.group(1)}
    m = re.search(r"/(\.cargo|\.rustup)/", real)
    if m:
        return {"source": "rustup-proxy", "version": None}
    return None

def timed(argv, n, sandbox):
    out = []
    for _ in range(n):
        r = run_limited(argv, timeout=10, sandbox=sandbox)
        out.append(r["elapsed_ms"])
    return out

baseline = {
    "true_plain_ms": timed(["/usr/bin/true"], 11, False),
    "true_seatbelt_ms": timed(["/usr/bin/true"], 11, True),
}
rows = []
for rule in RULES:
    if rule["status"] == "measured-macos":
        for name in rule["names"]:
            path = shutil.which(name)
            if not path:
                continue
            real = os.path.realpath(path)
            argv = [path] + rule["probe"]["args"]
            times_plain = timed(argv, 11, False)
            times_sb = timed(argv, 5, True)
            r = run_limited(argv, timeout=rule["probe"]["timeout_ms"] / 1000, sandbox=True)
            ok_exit = r.get("exit") in rule["probe"]["ok_exit"]
            raw, comps = parse(rule, r.get("stdout", ""), r.get("stderr", "")) if ok_exit else (None, {})
            meta = metadata_version(real)
            rows.append({
                "id": rule["id"], "name": name, "path": path, "resolved": real,
                "symlink": path != real, "argv": rule["probe"]["args"],
                "exit": r.get("exit"), "ok_exit": ok_exit,
                "raw": raw, "normalized": normalize(raw, rule["parse"]["normalize"]),
                "components": comps, "metadata": meta,
                "first_run_ms": times_plain[0],
                "warm_median_ms": round(statistics.median(times_plain[1:]), 2),
                "warm_seatbelt_median_ms": round(statistics.median(times_sb), 2),
                "status": "measured-macos",
            })
            print(rows[-1]["id"], name, r.get("exit"), raw, meta and meta.get("version"), rows[-1]["warm_median_ms"], file=sys.stderr)
    else:
        sample = rule.get("sample")
        if sample is None:
            rows.append({"id": rule["id"], "status": rule["status"], "raw": None, "note": "no sample: untested"})
            continue
        stream = rule["probe"]["stream"]
        raw, comps = parse(rule, sample if stream != "stderr" else "", sample if stream == "stderr" else "")
        rows.append({"id": rule["id"], "status": "regex-only", "raw": raw,
                     "normalized": normalize(raw, rule["parse"]["normalize"]), "components": comps})
        print(rule["id"], "regex-only", raw, comps, file=sys.stderr)

write_json("rules_eval.json", {"baseline": baseline, "rows": rows})
