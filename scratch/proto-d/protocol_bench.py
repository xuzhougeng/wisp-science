"""Q1: measure the resolve / probe / gate protocol over a persistent local sh
(Wisp ssh_master framing). Builds a fake world in a scratch dir:

  conda env  envs/rnaseq/bin/{samtools,bwa} hard-linked from pkgs/, with conda-meta
  module-ish apps/software/STAR/2.7.11b/bin/STAR, symlinked from bin/STAR
  jar tool   apps/picard/3.1.1/{picard,picard.jar}, symlinked from bin/picard
plus real tools on PATH (java, Rscript, python3.12, git, curl, bzip2).
Fake tools are shell scripts that print the documented --version text.
"""
import json, os, shutil, statistics, sys, tempfile, time
from resolver import (Master, resolve_script, fast_resolve_script, zip_fast, probe_script, gate_script, parse_records,
                      key_for, version_from_probe, version_from_conda, NAME_TO_RULE)
from common import write_json, sanitize

ROOT = os.path.join(os.environ.get("PROTO_D_SCRATCH") or tempfile.mkdtemp(), "world")
shutil.rmtree(ROOT, ignore_errors=True)

def w(path, text, mode=0o755, mtime=None):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    open(path, "w").write(text)
    os.chmod(path, mode)
    if mtime:
        os.utime(path, (mtime, mtime))

def conda_pkg(name, ver, build, script):
    pk = os.path.join(ROOT, "pkgs", f"{name}-{ver}-{build}", "bin", name)
    w(pk, script, mtime=1_700_000_000)
    return pk

def conda_install(env, name, ver, build, script):
    pk = conda_pkg(name, ver, build, script)
    dst = os.path.join(env, "bin", name)
    os.makedirs(os.path.dirname(dst), exist_ok=True)
    for f in os.listdir(os.path.join(env, "conda-meta")):
        if f.startswith(name + "-"):
            os.unlink(os.path.join(env, "conda-meta", f))
    if os.path.exists(dst):
        os.unlink(dst)
    os.link(pk, dst)
    json.dump({"name": name, "version": ver, "build": build, "files": [f"bin/{name}"]},
              open(os.path.join(env, "conda-meta", f"{name}-{ver}-{build}.json"), "w"))
    with open(os.path.join(env, "conda-meta", "history"), "a") as h:
        h.write(f"+{name}-{ver}-{build}\n")

ENV = os.path.join(ROOT, "envs", "rnaseq")
os.makedirs(os.path.join(ENV, "conda-meta"))
SAM = lambda v: f"#!/bin/sh\necho 'samtools {v}'\necho 'Using htslib {v}'\n"
conda_install(ENV, "samtools", "1.17", "h0", SAM("1.17"))
conda_install(ENV, "bwa", "0.7.17", "h1", "#!/bin/sh\nprintf '\\nProgram: bwa\\nVersion: 0.7.17-r1188\\n' >&2\nexit 1\n")
star = os.path.join(ROOT, "apps", "software", "STAR", "2.7.11b", "bin", "STAR")
w(star, "#!/bin/sh\necho 2.7.11b\n")
os.makedirs(os.path.join(ROOT, "bin"))
os.symlink(star, os.path.join(ROOT, "bin", "STAR"))
pic = os.path.join(ROOT, "apps", "picard", "3.1.1", "picard")
w(pic, "#!/bin/sh\necho 'Version:3.1.1' >&2\nexit 1\n")
w(os.path.join(ROOT, "apps", "picard", "3.1.1", "picard.jar"), "PK-fake-jar", 0o644)
os.symlink(pic, os.path.join(ROOT, "bin", "picard"))

PATH = ":".join([os.path.join(ENV, "bin"), os.path.join(ROOT, "bin"), "/opt/homebrew/bin",
                 os.path.expanduser("~/Library/Java/JavaVirtualMachines/jdk-21.0.12.1+1/Contents/Home/bin"),
                 "/usr/bin", "/bin"])
env = {"PATH": PATH, "HOME": os.path.expanduser("~"), "LC_ALL": "C"}
m = Master(env)

def med(xs): return round(statistics.median(xs), 2)
res = {"world": "scratch", "rpc": {}}

# floor
fl = [m.rpc("true")[2] for _ in range(40)]
res["rpc"]["empty_rpc_ms"] = {"first": round(fl[0], 2), "median": med(fl[1:]), "p90": round(sorted(fl)[int(len(fl)*.9)], 2)}

SETS = {
    "2_names": ["bwa", "samtools"],
    "5_names": ["bwa", "samtools", "STAR", "picard", "java"],
    "10_names": ["bwa", "samtools", "STAR", "picard", "java", "Rscript", "python3.12", "git", "curl", "bzip2"],
}
for label, names in SETS.items():
    ts = []
    for _ in range(21):
        code, out, ms = m.rpc(resolve_script(names))
        ts.append(ms)
    res["rpc"][f"resolve_{label}_ms"] = {"first": round(ts[0], 2), "median": med(ts[1:]), "bytes_out": len(out)}
for label, names in list(SETS.items()) + [("30_names", SETS["10_names"] * 3)]:
    ts = []
    for _ in range(21):
        code, out, ms = m.rpc(fast_resolve_script(names))
        ts.append(ms)
    res["rpc"][f"fast_resolve_{label}_ms"] = {"first": round(ts[0], 2), "median": med(ts[1:]), "bytes_out": len(out)}
recs = parse_records(m.rpc(resolve_script(SETS["10_names"]))[1])
res["resolve_sample"] = {n: r for n, r in recs["R"].items()}
res["conda_records"] = recs["C"]
res["jar_records"] = recs["J"]
node_class = "|".join(recs["N"][:1])

# per-name local cost of the resolve function, to extrapolate to many names
ts = [m.rpc(resolve_script(SETS["10_names"] * 3))[2] for _ in range(5)]
res["rpc"]["resolve_30_names_ms"] = {"median": med(ts)}

# probe misses
def probe_items(names, recs):
    items = []
    for n in names:
        r = recs["R"][n]
        rule = NAME_TO_RULE.get(n)
        if r[0] != "file" or rule is None:
            continue
        items.append((n, r[1], rule["probe"]["timeout_ms"] / 1000, rule["probe"]["args"]))
    return items

for label, names in {"probe_1_native": ["samtools"], "probe_1_jvm": ["java"],
                     "probe_3_mixed": ["samtools", "bwa", "STAR"],
                     "probe_10": SETS["10_names"]}.items():
    items = probe_items(names, recs)
    ts, outs = [], None
    for _ in range(6):
        code, out, ms = m.rpc(probe_script(items))
        ts.append(ms); outs = out
    pr = parse_records(outs)
    retry = {n for n, p in pr["P"].items() if p[0] in ("153", "-25")}
    if retry:
        code, out2, ms2 = m.rpc(probe_script([it for it in items if it[0] in retry], no_fsize=retry))
        pr2 = parse_records(out2)
        pr["P"].update(pr2["P"])
        res.setdefault("sigxfsz_retries", {})[label] = {"ids": sorted(retry), "retry_ms": round(ms2, 2)}
    versions = {}
    for n in names:
        rule = NAME_TO_RULE.get(n)
        p = pr["P"].get(n)
        versions[n] = version_from_probe(rule, int(p[0]), p[1], p[2]) if p else (None, "not probed")
    res["rpc"][f"{label}_ms"] = {"first": round(ts[0], 2), "median": med(ts[1:]), "versions": versions,
                                  "files_left_in_probe_cwd": pr["W"]}

# conda metadata answer without probing
res["conda_metadata_versions"] = {n: version_from_conda(c) for n, c in recs["C"].items()}

# ---- gate: build cache + lock, then hit, then upgrade -> miss -> blocked --------
LOCK = {"samtools": "1.17", "bwa": "0.7.17-r1188", "STAR": "2.7.11b", "java": "21.0.12.1"}
names = list(LOCK)
cache = {}
for n in names:
    k = key_for(node_class, recs["R"][n])
    cache[k] = LOCK[n]  # versions established above by probe / metadata
allowed = {k for k, v in cache.items()}
probes = {n: (NAME_TO_RULE[n]["probe"]["timeout_ms"] / 1000, NAME_TO_RULE[n]["probe"]["args"]) for n in names}
step = "echo STEP-RAN"
ts = []
for _ in range(11):
    code, out, ms = m.rpc(gate_script(names, allowed, node_class, step, probes))
    ts.append(ms)
g = parse_records(out)
res["gate_hit"] = {"rpcs": 1, "median_ms": med(ts[1:]), "first_ms": round(ts[0], 2), "exit": code,
                   "decision": g["G"], "step_output_seen": "STEP-RAN" in out}
# two-phase equivalent: resolve RPC + launch RPC
ts2 = []
for _ in range(11):
    a = m.rpc(resolve_script(names))[2]; b = m.rpc(step)[2]; ts2.append(a + b)
res["two_phase_hit"] = {"rpcs": 2, "median_ms": med(ts2[1:])}
ts3 = []
for _ in range(11):
    a = m.rpc(fast_resolve_script(names))[2]; b = m.rpc(step)[2]; ts3.append(a + b)
res["two_phase_fast_hit"] = {"rpcs": 2, "median_ms": med(ts3[1:])}

# conda-style upgrade samtools 1.17 -> 1.18 in place in the env
conda_install(ENV, "samtools", "1.18", "h0", SAM("1.18"))
code, out, ms = m.rpc(gate_script(names, allowed, node_class, step, probes))
g = parse_records(out)
gate_miss_out = out
p = g["P"].get("samtools")
new_v = version_from_probe(NAME_TO_RULE["samtools"], int(p[0]), p[1], p[2]) if p else None
res["gate_after_upgrade"] = {"rpcs": 1, "ms": round(ms, 2), "exit": code, "decision": g["G"],
                             "misses": list(g["M"].keys()), "probed_version": new_v,
                             "conda_meta_version": version_from_conda(g["C"]["samtools"]) if "samtools" in g["C"] else None,
                             "lock": LOCK["samtools"], "step_output_seen": "STEP-RAN" in out,
                             "report": f"samtools resolved to {new_v[0] if new_v else '?'} but lock is {LOCK['samtools']}: Step not started"}
# after the client accepts (e.g. user re-locks to 1.18) the cache learns the new key and the next gate hits again
newkey = "|".join(g["M"]["samtools"])
allowed2 = (allowed - {key_for(node_class, recs["R"]["samtools"])}) | {newkey}
code, out, ms = m.rpc(gate_script(names, allowed2, node_class, step, probes))
res["gate_after_relock"] = {"ms": round(ms, 2), "decision": parse_records(out)["G"], "exit": code}
res["gate_miss_raw_tail"] = gate_miss_out[-600:]
m.close()
print(json.dumps(sanitize(res), indent=1)[:6000])
write_json("protocol_bench.json", res)
