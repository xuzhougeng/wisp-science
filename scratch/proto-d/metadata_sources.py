"""Q2/Q4: cost and reliability of reading versions from package metadata
instead of executing tools.

1. Homebrew (real, this machine): version from Cellar path; mtime semantics.
2. Python dist-info (real): dir-name scan vs importlib.metadata.
3. R DESCRIPTION files (real): direct read vs Rscript installed.packages().
4. conda-meta (simulated env with 300 packages, conda's documented JSON shape):
   owner lookup for one file, and an environment fingerprint.
"""
import glob, hashlib, json, os, random, re, shutil, subprocess, sys, tempfile, time
from common import write_json

out = {}

# 1. Homebrew ---------------------------------------------------------------
rows = []
t0 = time.perf_counter()
for link in sorted(glob.glob("/opt/homebrew/bin/*"))[:400]:
    real = os.path.realpath(link)
    m = re.search(r"/Cellar/([^/]+)/([^/]+)/", real)
    if not m or not os.path.isfile(real):
        continue
    receipt = os.path.join(real[: m.end()], "INSTALL_RECEIPT.json")
    rtime = None
    if os.path.exists(receipt):
        rtime = json.load(open(receipt)).get("time")
    s = os.stat(real)
    with open(real, "rb") as f:
        head = f.read(4)
    kind = "script" if head[:2] == b"#!" else ("macho" if head in (b"\xcf\xfa\xed\xfe", b"\xca\xfe\xba\xbe") else "other")
    rows.append({"formula": m.group(1), "version": m.group(2), "kind": kind,
                 "mtime": int(s.st_mtime), "ctime": int(s.st_ctime), "receipt_time": rtime})
elapsed = (time.perf_counter() - t0) * 1000
def cls(r):
    if r["receipt_time"] is None:
        return "no-receipt"
    d = r["mtime"] - r["receipt_time"]
    return "mtime≈install" if abs(d) < 600 else ("mtime<install (bottle build time kept)" if d < 0 else "mtime>install")
from collections import Counter
out["homebrew"] = {
    "binaries": len(rows),
    "formulae": len({r["formula"] for r in rows}),
    "elapsed_ms_total": round(elapsed, 1),
    "mtime_class_by_kind": {k: dict(Counter(cls(r) for r in rows if r["kind"] == k)) for k in ("macho", "script", "other")},
    "ctime_vs_receipt": dict(Counter("ctime≈install" if r["receipt_time"] and abs(r["ctime"] - r["receipt_time"]) < 600 else "ctime later/other" for r in rows)),
}
print("brew", out["homebrew"], file=sys.stderr)

# 2. Python dist-info -------------------------------------------------------
site = "/opt/homebrew/lib/python3.12/site-packages"
t0 = time.perf_counter()
names = [d for d in os.listdir(site) if d.endswith(".dist-info")]
parsed = [re.match(r"(.+?)-([^-]+)\.dist-info$", d).groups() for d in names]
fp = hashlib.sha256("\n".join(sorted(names)).encode()).hexdigest()
dirscan_ms = (time.perf_counter() - t0) * 1000
r = subprocess.run(["/opt/homebrew/bin/python3.12", "-I", "-c",
    "import time;t=time.perf_counter();import importlib.metadata as m;"
    "d=[(x.metadata['Name'],x.version) for x in m.distributions()];"
    "print(len(d), (time.perf_counter()-t)*1000)"], capture_output=True, text=True)
n, ms = r.stdout.split()
t0 = time.perf_counter()
subprocess.run(["/opt/homebrew/bin/python3.12", "-I", "-c",
    "import importlib.metadata as m;[(x.metadata['Name'],x.version) for x in m.distributions()]"], capture_output=True)
total_ms = (time.perf_counter() - t0) * 1000
out["python_distinfo"] = {"site_packages": site, "dist_info_dirs": len(names),
    "dirname_scan_plus_fingerprint_ms": round(dirscan_ms, 3),
    "importlib_metadata_in_process_ms": round(float(ms), 1), "importlib_distributions": int(n),
    "importlib_including_interpreter_start_ms": round(total_ms, 1)}
print("py", out["python_distinfo"], file=sys.stderr)

# 3. R ---------------------------------------------------------------------
libs = ["/opt/homebrew/lib/R/4.6/site-library", "/opt/homebrew/Cellar/r/4.6.2/lib/R/library"]
t0 = time.perf_counter()
vers = {}
for lib in libs:
    for pkg in os.listdir(lib):
        desc = os.path.join(lib, pkg, "DESCRIPTION")
        if os.path.exists(desc):
            with open(desc, encoding="utf-8", errors="replace") as f:
                for line in f:
                    if line.startswith("Version:"):
                        vers[pkg] = line.split(":", 1)[1].strip(); break
rdirect_ms = (time.perf_counter() - t0) * 1000
t0 = time.perf_counter()
r = subprocess.run(["/opt/homebrew/bin/Rscript", "--vanilla", "-e",
    "ip <- installed.packages()[, c('Package','Version')]; cat(nrow(ip))"], capture_output=True, text=True, stdin=subprocess.DEVNULL)
rscript_ms = (time.perf_counter() - t0) * 1000
out["r_description"] = {"packages": len(vers), "direct_read_ms": round(rdirect_ms, 2),
    "rscript_installed_packages_ms": round(rscript_ms, 1), "rscript_count": r.stdout.strip()}
print("r", out["r_description"], file=sys.stderr)

# 4. conda-meta simulation --------------------------------------------------
root = tempfile.mkdtemp(prefix="proto-d-condameta-")
meta = os.path.join(root, "conda-meta"); os.makedirs(meta)
random.seed(1)
target = None
for i in range(300):
    name = f"pkg{i:03d}" if i != 137 else "samtools"
    ver = "1.17" if name == "samtools" else f"{random.randint(0,9)}.{random.randint(0,30)}.{random.randint(0,9)}"
    build = f"h{random.randint(0,0xffffff):06x}_{random.randint(0,3)}"
    nfiles = 2000 if i == 5 else random.randint(5, 80)
    files = [f"lib/{name}/f{j}.so" for j in range(nfiles)]
    if name == "samtools":
        files.insert(0, "bin/samtools"); target = "bin/samtools"
    rec = {"name": name, "version": ver, "build": build, "build_number": 0,
           "channel": "https://conda.anaconda.org/bioconda/linux-64",
           "files": files,
           "paths_data": {"paths_version": 1, "paths": [{"_path": f, "path_type": "hardlink",
                           "sha256": hashlib.sha256(f.encode()).hexdigest(), "size_in_bytes": 1234} for f in files]},
           "link": {"source": f"/opt/conda/pkgs/{name}-{ver}-{build}", "type": 1}}
    json.dump(rec, open(os.path.join(meta, f"{name}-{ver}-{build}.json"), "w"))
open(os.path.join(meta, "history"), "w").write("==> 2024-01-01 00:00:00 <==\n# cmd: conda create ...\n" * 20)
size_total = sum(os.path.getsize(os.path.join(meta, f)) for f in os.listdir(meta))
# (a) env fingerprint from file names only
t0 = time.perf_counter()
fn = sorted(f for f in os.listdir(meta) if f.endswith(".json"))
env_fp = hashlib.sha256("\n".join(fn).encode()).hexdigest()
fp_ms = (time.perf_counter() - t0) * 1000
# (b) history stat
t0 = time.perf_counter(); hs = os.stat(os.path.join(meta, "history")); hist_ms = (time.perf_counter() - t0) * 1000
# (c) owner lookup: full scan with json.load
t0 = time.perf_counter()
owner = None
for f in fn:
    rec = json.load(open(os.path.join(meta, f)))
    if target in rec["files"]:
        owner = (rec["name"], rec["version"], rec["build"]); break
scan_json_ms = (time.perf_counter() - t0) * 1000
# (d) owner lookup: grep the raw text (what a remote shell can do cheaply)
t0 = time.perf_counter()
g = subprocess.run(["grep", "-l", '"bin/samtools"', *[os.path.join(meta, f) for f in fn]], capture_output=True, text=True)
grep_ms = (time.perf_counter() - t0) * 1000
out["conda_meta_sim"] = {"packages": 300, "conda_meta_bytes": size_total,
    "fingerprint_from_filenames_ms": round(fp_ms, 3), "history_stat_ms": round(hist_ms, 4),
    "owner_lookup_json_scan_ms": round(scan_json_ms, 1), "owner_found": owner,
    "owner_lookup_grep_ms": round(grep_ms, 1), "grep_hit": os.path.basename(g.stdout.strip())}
print("conda", out["conda_meta_sim"], file=sys.stderr)
shutil.rmtree(root)
write_json("metadata_sources.json", out)
