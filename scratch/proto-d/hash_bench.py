"""Q2: what does hashing a tool binary cost?

Real installed binaries of typical sizes (page cache warm: they were just
executed or are hot) plus synthetic files 1 MiB .. 1 GiB. For the synthetic
files we also measure an approximately cold read: the file is written and read
with F_NOCACHE (macOS) so the read comes from the SSD, not the unified buffer
cache. Algorithms: sha256, blake2b, md5 (hashlib / OpenSSL), plus the
`shasum -a 256` CLI (Perl) and a partial hash (size + first/last 64 KiB).
"""
import fcntl, hashlib, os, shutil, subprocess, sys, tempfile, time
from common import write_json

SCRATCH = os.environ.get("PROTO_D_SCRATCH") or tempfile.mkdtemp(prefix="proto-d-hash-")
CHUNK = 1 << 20

def hash_file(path, algo, nocache=False):
    h = hashlib.new(algo)
    fd = os.open(path, os.O_RDONLY)
    if nocache:
        fcntl.fcntl(fd, fcntl.F_NOCACHE, 1)
    t0 = time.perf_counter()
    with os.fdopen(fd, "rb", buffering=0) as f:
        while True:
            b = f.read(CHUNK)
            if not b:
                break
            h.update(b)
    return (time.perf_counter() - t0) * 1000

def partial(path):
    t0 = time.perf_counter()
    size = os.path.getsize(path)
    h = hashlib.sha256(str(size).encode())
    with open(path, "rb") as f:
        h.update(f.read(65536))
        if size > 65536:
            f.seek(max(0, size - 65536))
            h.update(f.read(65536))
    return (time.perf_counter() - t0) * 1000

def real_targets():
    cands = []
    for name in ["bzip2", "git", "Rscript", "python3.12", "openssl", "uv", "node", "go", "rustc", "java"]:
        p = shutil.which(name)
        if p:
            cands.append(os.path.realpath(p))
    for extra in ["~/.rustup/toolchains", "~/Library/Java/JavaVirtualMachines"]:
        root = os.path.expanduser(extra)
        for dirpath, _, files in os.walk(root):
            for fn in files:
                if fn.startswith("librustc_driver") or fn == "libjvm.dylib" or fn == "modules":
                    cands.append(os.path.join(dirpath, fn))
    seen, out = set(), []
    for c in cands:
        if c not in seen and os.path.isfile(c):
            seen.add(c); out.append(c)
    return out

rows = []
for path in real_targets():
    size = os.path.getsize(path)
    for algo in ("sha256", "blake2b", "md5"):
        hash_file(path, algo)  # warm
        ts = sorted(hash_file(path, algo) for _ in range(3))
        rows.append({"kind": "real", "path": path, "size": size, "algo": algo,
                     "warm_ms": round(ts[1], 2), "MBps": round(size / 1e6 / (ts[1] / 1000), 0)})
    rows.append({"kind": "real", "path": path, "size": size, "algo": "partial-128KiB",
                 "warm_ms": round(sorted(partial(path) for _ in range(5))[2], 3)})
    t0 = time.perf_counter(); subprocess.run(["shasum", "-a", "256", path], capture_output=True)
    rows.append({"kind": "real", "path": path, "size": size, "algo": "shasum-cli",
                 "warm_ms": round((time.perf_counter() - t0) * 1000, 2)})
    print(os.path.basename(path), size, file=sys.stderr)

for mib in (1, 10, 100, 400, 1024):
    path = os.path.join(SCRATCH, f"blob_{mib}MiB")
    fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o644)
    fcntl.fcntl(fd, fcntl.F_NOCACHE, 1)
    block = os.urandom(CHUNK)
    for _ in range(mib):
        os.write(fd, block)
    os.fsync(fd); os.close(fd)
    size = mib * CHUNK
    cold = hash_file(path, "sha256", nocache=True)
    cold2 = hash_file(path, "sha256", nocache=True)
    hash_file(path, "sha256")
    warm = sorted(hash_file(path, "sha256") for _ in range(3))[1]
    bl = sorted(hash_file(path, "blake2b") for _ in range(3))[1]
    rows.append({"kind": "synthetic", "size": size, "sha256_nocache_ms": round(cold, 1),
                 "sha256_nocache_repeat_ms": round(cold2, 1),
                 "sha256_warm_ms": round(warm, 1), "blake2b_warm_ms": round(bl, 1),
                 "sha256_warm_MBps": round(size / 1e6 / (warm / 1000)),
                 "sha256_nocache_MBps": round(size / 1e6 / (cold / 1000)),
                 "partial_ms": round(partial(path), 3)})
    print(mib, rows[-1], file=sys.stderr)
    os.unlink(path)

write_json("hash_bench.json", rows)
