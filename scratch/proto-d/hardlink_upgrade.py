"""Q2: how do inode / size / mtime / ctime behave across upgrades in a
conda-style hard-linked layout (built here, APFS)?

pkgs/<name>-<ver>-<build>/bin/tool  = extracted package (mtime = package build time)
envA/bin/tool                       = hard link into pkgs (conda's default link type)
Each scenario starts from a fresh layout and records stat() of envA/bin/tool
before and after, and which candidate cache keys would still say "same".
"""
import os, shutil, subprocess, sys, tempfile, time
from common import write_json

ROOT = os.environ.get("PROTO_D_SCRATCH") or tempfile.mkdtemp(prefix="proto-d-hl-")
ROOT = os.path.join(ROOT, "hardlink")
T_BUILD_OLD = 1_700_000_000  # 2023-11-14, "package 1.17 built"
T_BUILD_NEW = 1_710_000_000  # 2024-03-09, "package 1.18 built"
T_REPRO = 315_532_800        # 1980-01-01: a typical SOURCE_DATE_EPOCH / zip epoch

def st(path):
    s = os.stat(path)
    return {"ino": s.st_ino, "size": s.st_size, "mtime_ns": s.st_mtime_ns,
            "ctime_ns": s.st_ctime_ns, "nlink": s.st_nlink}

def content(version, pad_to=None):
    body = f"#!/bin/sh\necho 'tool {version}'\n"
    return body.encode()

def make_pkg(name, version, build, data, mtime):
    d = os.path.join(ROOT, "pkgs", f"{name}-{version}-{build}", "bin")
    os.makedirs(d, exist_ok=True)
    p = os.path.join(d, "tool")
    with open(p, "wb") as f:
        f.write(data)
    os.chmod(p, 0o755)
    os.utime(p, ns=(mtime * 10**9, mtime * 10**9))
    return p

def fresh():
    shutil.rmtree(ROOT, ignore_errors=True)
    os.makedirs(os.path.join(ROOT, "envA", "bin"))
    old = make_pkg("tool", "1.17", "h0", content("1.17"), T_BUILD_OLD)
    env = os.path.join(ROOT, "envA", "bin", "tool")
    os.link(old, env)
    time.sleep(0.02)
    return old, env

KEYS = {
    "path+mtime+size": ("size", "mtime_ns"),
    "path+mtime+size+ino": ("size", "mtime_ns", "ino"),
    "path+mtime+size+ino+ctime": ("size", "mtime_ns", "ino", "ctime_ns"),
}

def verdict(before, after, content_changed):
    out = {}
    for k, fields in KEYS.items():
        same = all(before[f] == after[f] for f in fields)
        if same and content_changed:
            out[k] = "FALSE HIT (stale version served)"
        elif not same and not content_changed:
            out[k] = "spurious miss (re-probe)"
        elif same:
            out[k] = "hit (correct)"
        else:
            out[k] = "miss (correct)"
    return out

results = []

def record(name, desc, before, after, content_changed, extra=None):
    row = {"scenario": name, "description": desc, "before": before, "after": after,
           "content_changed": content_changed, "keys": verdict(before, after, content_changed)}
    if extra:
        row.update(extra)
    results.append(row)
    print(name, row["keys"], file=sys.stderr)

# S1 conda upgrade: unlink + hard link the new package's file
old, env = fresh(); b = st(env)
new = make_pkg("tool", "1.18", "h0", content("1.18"), T_BUILD_NEW)
time.sleep(0.02)
os.unlink(env); os.link(new, env)
record("S1_conda_relink", "conda-style upgrade: unlink, hard link from new package (new build mtime)", b, st(env), True)

# S2 same as S1 but reproducible builds: both packages carry the same epoch mtime and same size
shutil.rmtree(ROOT, ignore_errors=True); os.makedirs(os.path.join(ROOT, "envA", "bin"))
old = make_pkg("tool", "1.17", "h0", content("1.17"), T_REPRO)
env = os.path.join(ROOT, "envA", "bin", "tool"); os.link(old, env); b = st(env)
new = make_pkg("tool", "1.18", "h0", content("1.18"), T_REPRO)
time.sleep(0.02)
os.unlink(env); os.link(new, env)
record("S2_relink_same_mtime_same_size", "upgrade where old and new file have equal size and the same fixed build mtime (reproducible build / SOURCE_DATE_EPOCH)", b, st(env), True)

# S3 another environment links the SAME package file: nothing about envA changes except nlink/ctime
old, env = fresh(); b = st(env)
os.makedirs(os.path.join(ROOT, "envB", "bin"))
os.link(old, os.path.join(ROOT, "envB", "bin", "tool"))
record("S3_other_env_links_same_pkg", "a second environment is created that hard-links the same package file", b, st(env), False)

# S3b package cache cleaned (conda clean -p): pkgs copy removed, nlink drops
old, env = fresh(); b = st(env)
os.unlink(old)
record("S3b_pkg_cache_cleaned", "package cache entry removed (conda clean): only nlink/ctime change", b, st(env), False)

# S4 in-place overwrite through the hard link (cp new over env file)
old, env = fresh(); b = st(env)
new = make_pkg("tool", "1.18", "h0", content("1.18"), T_BUILD_NEW)
subprocess.run(["cp", new, env], check=True)
record("S4_inplace_cp", "`cp new env/bin/tool`: writes through the shared inode (also corrupts pkgs/1.17!)", b, st(env), True,
       {"pkgs_cache_corrupted": open(old, "rb").read() != content("1.17")})

# S5 in-place overwrite preserving mtime (cp -p), same size, equal build mtime
shutil.rmtree(ROOT, ignore_errors=True); os.makedirs(os.path.join(ROOT, "envA", "bin"))
old = make_pkg("tool", "1.17", "h0", content("1.17"), T_REPRO)
env = os.path.join(ROOT, "envA", "bin", "tool"); os.link(old, env); b = st(env)
new = make_pkg("tool", "1.18", "h0", content("1.18"), T_REPRO)
subprocess.run(["cp", "-p", new, env], check=True)
record("S5_inplace_cp_p_same_mtime", "`cp -p` over the file, same size, same fixed mtime: only ctime can tell", b, st(env), True)

# S6 rsync -a style replace (temp file + rename), preserving mtime
shutil.rmtree(ROOT, ignore_errors=True); os.makedirs(os.path.join(ROOT, "envA", "bin"))
old = make_pkg("tool", "1.17", "h0", content("1.17"), T_REPRO)
env = os.path.join(ROOT, "envA", "bin", "tool"); os.link(old, env); b = st(env)
new = make_pkg("tool", "1.18", "h0", content("1.18"), T_REPRO)
tmp = env + ".tmp"; shutil.copy2(new, tmp); os.rename(tmp, env)
record("S6_copy2_rename_same_mtime", "copy with preserved mtime to temp + rename (rsync -a / install style)", b, st(env), True)

# S7 APFS clone (cp -c = clonefile): what does a clone keep?
old, env = fresh()
clone = os.path.join(ROOT, "envA", "bin", "tool.clone")
subprocess.run(["cp", "-c", old, clone], check=True)
results.append({"scenario": "S7_apfs_clone", "description": "cp -c (clonefile, uv's default link mode on macOS): attributes of the clone vs source",
                "source": st(old), "clone": st(clone)})
print("S7", st(old), st(clone), file=sys.stderr)

# S8 chmod / touch without content change
old, env = fresh(); b = st(env)
os.chmod(env, 0o775)
record("S8_chmod_only", "permissions changed, content not", b, st(env), False)

# S9 mtime granularity on this file system: two writes 1 ms apart
p = os.path.join(ROOT, "gran"); open(p, "w").write("a"); m1 = os.stat(p).st_mtime_ns
time.sleep(0.001); open(p, "w").write("b"); m2 = os.stat(p).st_mtime_ns
results.append({"scenario": "S9_mtime_granularity", "mtime1_ns": m1, "mtime2_ns": m2, "differ": m1 != m2})

# Wrapper scripts: identical launcher bytes, different jar behind it
shutil.rmtree(ROOT, ignore_errors=True)
for ver, mt in (("2.27.5", T_BUILD_OLD), ("3.1.1", T_BUILD_NEW)):
    share = os.path.join(ROOT, "pkgs", f"picard-{ver}", "share", "picard")
    os.makedirs(share, exist_ok=True)
    open(os.path.join(share, "picard.jar"), "wb").write(os.urandom(1000 + len(ver)))
    w = os.path.join(share, "picard")
    open(w, "w").write('#!/bin/sh\nDIR=$(dirname "$(readlink -f "$0")")\nexec java -jar "$DIR/picard.jar" "$@"\n')
    os.utime(w, ns=(T_REPRO * 10**9,) * 2)
import hashlib
hw = [hashlib.sha256(open(os.path.join(ROOT, "pkgs", f"picard-{v}", "share", "picard", "picard"), "rb").read()).hexdigest()[:16] for v in ("2.27.5", "3.1.1")]
sw = [st(os.path.join(ROOT, "pkgs", f"picard-{v}", "share", "picard", "picard")) for v in ("2.27.5", "3.1.1")]
results.append({"scenario": "W1_wrapper_identical", "description": "launcher script byte-identical across versions; only the jar differs",
                "wrapper_sha256_prefix": hw, "wrapper_size": [s["size"] for s in sw], "wrapper_mtime_ns": [s["mtime_ns"] for s in sw],
                "conclusion": "hashing or stat-ing only the wrapper cannot tell the versions apart: the key must include the jar (or the resolved directory)"})

write_json("hardlink_upgrade.json", results)
