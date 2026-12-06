"""Write the synthetic input files a session starts from (deterministic)."""
import os
import sys
import numpy as np


def make(workdir, genes=4000, samples=8):
    os.makedirs(os.path.join(workdir, "data"), exist_ok=True)
    rng = np.random.default_rng(42)
    base = rng.gamma(2.0, 50.0, size=genes)
    effect = np.where(rng.random(genes) < 0.08, rng.normal(0, 2.0, genes), 0.0)
    names = [f"S{i + 1}" for i in range(samples)]
    group = ["ctrl"] * (samples // 2) + ["trt"] * (samples - samples // 2)
    with open(os.path.join(workdir, "data", "counts.csv"), "w") as fh:
        fh.write("gene,gene_len," + ",".join(names) + "\n")
        for g in range(genes):
            vals = []
            for s in range(samples):
                mu = base[g] * (2 ** effect[g] if group[s] == "trt" else 1.0)
                vals.append(str(rng.poisson(mu)))
            if rng.random() < 0.01:
                vals[rng.integers(samples)] = ""  # missing value -> NaN row
            fh.write(f"g{g},{int(rng.integers(300, 9000))}," + ",".join(vals) + "\n")
    with open(os.path.join(workdir, "data", "samples.csv"), "w") as fh:
        fh.write("sample,group,batch\n")
        for i, s in enumerate(names):
            fh.write(f"{s},{group[i]},b{i % 2}\n")
    with open(os.path.join(workdir, "mathutil.py"), "w") as fh:
        fh.write(
            "import numpy as _np\n"
            "PSEUDO = 1.0\n"
            "def log2p(x):\n    return _np.log2(_np.asarray(x) + PSEUDO)\n"
            "def zscore(x):\n    x = _np.asarray(x, dtype=float)\n"
            "    return (x - x.mean()) / (x.std() or 1.0)\n"
        )


if __name__ == "__main__":
    make(sys.argv[1])
