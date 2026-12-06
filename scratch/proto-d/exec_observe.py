"""Q5: tools hidden behind `bash run.sh`. Compare one-level static parsing of
the script (basis=inferred) with macOS Seatbelt exec reporting
(`(allow process-exec* (with report))` + `log stream`, basis=observed).
Requires the fake world from protocol_bench.py (PROTO_D_SCRATCH/world).
"""
import os, re, subprocess, tempfile, time
from cmdparse import parse, parse_script
from common import write_json

SCR = os.environ.get("PROTO_D_SCRATCH") or tempfile.mkdtemp()
W = os.path.join(SCR, "world")
d = tempfile.mkdtemp(prefix="q5-", dir=SCR)
script = os.path.join(d, "run.sh")
open(script, "w").write(f"""#!/bin/sh
W={W}
"$W/envs/rnaseq/bin/samtools" --version >/dev/null
"$W/envs/rnaseq/bin/bwa" 2>/dev/null
T=bzip2
$T --help >/dev/null 2>&1
git --version >/dev/null
""")
profile = os.path.join(d, "exec.sb")
open(profile, "w").write("(version 1)\n(allow default)\n(allow process-exec* (with report))\n")

static = parse_script(open(script).read())
log = subprocess.Popen(["/usr/bin/log", "stream", "--style", "compact", "--predicate", 'sender == "Sandbox"'],
                       stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
time.sleep(1.5)
t0 = time.perf_counter(); subprocess.run(["sandbox-exec", "-f", profile, "bash", script]); t_sb = time.perf_counter() - t0
t0 = time.perf_counter(); subprocess.run(["bash", script]); t_plain = time.perf_counter() - t0
time.sleep(2); log.terminate(); out = log.communicate()[0]
observed = re.findall(r"allow (process-exec\S*) (\S+)", out)
write_json("exec_observe.json", {
    "static_one_level": [{k: e.get(k) for k in ("name", "via", "error")} for e in static],
    "observed_execs": [{"op": op, "path": p} for op, p in observed],
    "wall_ms_seatbelt": round(t_sb * 1000, 1), "wall_ms_plain": round(t_plain * 1000, 1),
    "note": "static parse sees $T only as a variable; Seatbelt reports bzip2 and that /usr/bin/git execs the Xcode git",
})
print(static, observed)
