"""Turn the raw output of remote_bench.sh + client_rtt.sh (kept outside the
worktree) into sanitized results/remote_linux.json.

  PROTO_D_REMOTE_RAW=<dir with remote_bench.txt, client_rtt.txt>
  PROTO_D_REMOTE_SECRETS="<address> <user>"   # strings scrubbed from everything

Install paths under /opt/<dir>/ are rewritten to /opt/<site>/..., home paths to
/home/<user>/..., mount sources (server addresses) are dropped. File-system
types, mount options, timings, versions and stat fields are kept. Rule-table
regexes are applied to the probe output.
"""
import json, os, re, statistics, tomllib

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
RAW = os.environ["PROTO_D_REMOTE_RAW"]
SECRETS = os.environ.get("PROTO_D_REMOTE_SECRETS", "").split()
RULES = {n: r for r in tomllib.load(open(os.path.join(ROOT, "rules.toml"), "rb"))["tool"] for n in r["names"]}


def scrub(s: str) -> str:
    for x in SECRETS:
        s = s.replace(x, "<redacted>")
    s = re.sub(r"/home/[^/\s|]+", "/home/<user>", s)
    s = re.sub(r"/opt/(?!<site>)[^/\s|]+/", "/opt/<site>/", s)
    return s


def normalize(raw, how):
    if raw is None or how == "raw":
        return raw
    if how == "java" and raw.startswith("1."):
        raw = raw[2:].replace("_", ".")
    m = re.match(r"\d+(?:\.\d+)*", raw)
    return m.group(0) if m else raw


bench = open(os.path.join(RAW, "remote_bench.txt")).read().splitlines()
out = {"host": {}, "resolve": [], "mounts": [], "probes": {}, "hash": None, "fork": None}
section = None
for line in bench:
    if line.startswith("== "):
        section = line[3:]
        continue
    if section == "node":
        out["host"].setdefault("os", []).append(line)
    elif section and section.startswith("fork"):
        _, t0, t1 = line.split()
        out["fork"] = {"n": 200, "total_ms": round((float(t1) - float(t0)) * 1000, 1),
                       "per_spawn_ms": round((float(t1) - float(t0)) * 1000 / 200, 3)}
    elif section == "resolve" and line.startswith("R|"):
        p = line.split("|")
        if p[2] in ("missing", "nonfile"):
            out["resolve"].append({"name": p[1], "status": p[2]})
            continue
        ino, size, mtime, ctime, nlink = p[4].split()
        out["resolve"].append({"name": p[1], "status": "file", "invoked": scrub(p[2]), "real": scrub(p[3]),
                               "symlinked": p[2] != p[3], "ino": int(ino), "size": int(size),
                               "mtime": mtime, "ctime": ctime, "mtime_equals_ctime": mtime == ctime,
                               "nlink": int(nlink), "fstype": p[5], "magic": p[6]})
    elif section and section.startswith("mounts"):
        mp, fstype, opts = line.split(" ", 2)
        keep = [o for o in opts.split(",") if not o.startswith(("addr=", "mountaddr=", "mountport="))]
        out["mounts"].append({"mountpoint": scrub(mp), "fstype": fstype, "options": keep})
    elif section == "modules":
        out["host"].setdefault("modules", []).append(scrub(line))
    elif section and section.startswith("probes") and line.startswith("P|"):
        _, name, t0, t1, text = line.split("|", 4)
        ms = round((float(t1) - float(t0)) * 1000, 2)
        rule = RULES.get(name)
        raw = None
        if rule:
            # remote_bench merged stderr into stdout and joined lines with spaces,
            # so match the rule regex without its line anchors
            rx = rule["parse"]["regex"].replace("(?m)^", "").replace("\\s*$", "")
            m = re.search(rx, text)
            raw = m.group("version") if m else None
        d = out["probes"].setdefault(name, {"runs_ms": [], "output": scrub(text.strip())[:200],
                                            "rule": rule["id"] if rule else None})
        d["runs_ms"].append(ms)
        d["raw"] = raw
        d["normalized"] = normalize(raw, rule["parse"]["normalize"]) if rule else None
    elif section and section.startswith("hash") and line.startswith("H|"):
        _, size, t0, t1 = line.split("|")
        ms = (float(t1) - float(t0)) * 1000
        out["hash"] = {"tool": "sha256sum (coreutils)", "size": int(size), "ms": round(ms, 1),
                       "MBps": round(int(size) / 1e6 / (ms / 1000))}

fresh, reuse = [], []
for line in open(os.path.join(RAW, "client_rtt.txt")):
    kind, t0, t1 = line.split()
    (fresh if kind == "fresh" else reuse).append((float(t1) - float(t0)) * 1000)
out["client"] = {
    "fresh_connection_ms": {"n": len(fresh), "median": round(statistics.median(fresh), 1),
                            "min": round(min(fresh), 1), "max": round(max(fresh), 1)},
    "controlmaster_reuse_ms": {"n": len(reuse), "median": round(statistics.median(reuse), 1),
                               "min": round(min(reuse), 1), "max": round(max(reuse), 1)},
    "note": "client = this Mac; reuse = new ssh client process + new session channel over an existing ControlMaster socket, running `true`",
}
text = json.dumps(out, indent=2, ensure_ascii=False)
for x in SECRETS:
    assert x not in text, "secret leaked"
open(os.path.join(ROOT, "results", "remote_linux.json"), "w").write(text + "\n")
print(text)
