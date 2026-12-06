"""SYNTHETIC Python REPL session (no real Wisp REPL session exists on this
machine). Modelled on a typical bulk RNA-seq differential-expression session
driven by an agent: typo retries, a part-failed cell, display-only cells,
an exploratory dead end, in-place mutation, aliasing, helper functions and a
class that read globals at call time, exec/globals(), `from x import *`,
`del`, and pyplot-style hidden figure state.

Cell numbers are 1-based and match the report.
"""

CELLS = [
    # 1
    "import numpy as np\nimport minipd as pd\nimport miniplot as plt",
    # 2
    'counts = pd.read_csv("data/counts.csv")',
    # 3 display
    "counts.shape",
    # 4 typo -> FileNotFoundError (retry follows)
    'meta = pd.read_csv("data/sample.csv")',
    # 5
    'meta = pd.read_csv("data/samples.csv")',
    # 6 display
    "meta.head()",
    # 7 in-place mutation
    "counts.dropna(inplace=True)",
    # 8
    'sample_cols = [c for c in counts.columns if c.startswith("S")]',
    # 9 alias
    "raw = counts",
    # 10 mutation through the alias (counts gains 'total')
    'raw["total"] = raw.row_sum(sample_cols)',
    # 11 rebinding filter that reads the alias-written column
    'counts = counts[counts["total"] > 10]',
    # 12 display
    "len(counts), len(raw)",
    # 13 function reading a global (sample_cols) at call time
    "def cpm(frame):\n"
    "    lib = frame.col_sums(sample_cols)\n"
    "    out = frame.copy()\n"
    "    for c in sample_cols:\n"
    "        out[c] = frame[c] / lib[c] * 1e6\n"
    "    return out",
    # 14
    "norm = cpm(counts)",
    # 15 display
    "norm.head()",
    # 16 star import from a project helper module
    "from mathutil import *",
    # 17 item assignment in a loop through a star-imported function
    "for c in sample_cols:\n    norm[c] = log2p(norm[c])",
    # 18 dict/list mutation
    'groups = {}\nfor s, g in zip(meta["sample"], meta["group"]):\n'
    "    groups.setdefault(g, []).append(s)",
    # 19 display
    "groups",
    # 20
    'ctrl = groups["ctrl"]\ntrt = groups["trt"]',
    # 21
    'norm["lfc"] = norm.row_mean(trt) - norm.row_mean(ctrl)',
    # 22 exploratory PCA starts
    "X = norm.to_array(sample_cols)\nX = X - X.mean(axis=0)",
    # 23
    "U, S, Vt = np.linalg.svd(X, full_matrices=False)",
    # 24 display
    "S[:3] / S.sum()",
    # 25 PCA figure (target T3)
    'plt.figure()\nplt.scatter(Vt[0], Vt[1])\nplt.savefig("pca.svg")',
    # 26 dead end: z-scored PCA tried and abandoned
    "Z = np.apply_along_axis(zscore, 0, X)\nU2, S2, Vt2 = np.linalg.svd(Z, full_matrices=False)",
    # 27 display
    "S2[:3] / S2.sum()",
    # 28 global RNG state
    "np.random.seed(0)",
    # 29 permutation null (consumes RNG)
    "null = []\n"
    "for _ in range(200):\n"
    "    perm = list(np.random.permutation(sample_cols))\n"
    "    a, b = perm[:len(trt)], perm[len(trt):]\n"
    "    null.append(norm.row_mean(a) - norm.row_mean(b))\n"
    "null = np.array(null)",
    # 30
    'pvals = (np.abs(null) >= np.abs(norm["lfc"])).mean(axis=0)',
    # 31
    'norm["p"] = pvals',
    # 32 exec-defined name
    'exec("alpha = 0.05")',
    # 33 first significance call
    'norm["sig"] = (norm["p"] < alpha) & (np.abs(norm["lfc"]) > 1)',
    # 34 display
    'int(norm["sig"].sum())',
    # 35 threshold changed through globals()
    'globals()["alpha"] = 0.01',
    # 36 binds thr, then fails part-way (NameError)
    'thr = 1.0\nnorm["sig"] = (norm["p"] < alpha) & (np.abs(norm["lfc"]) > LFC_CUT)',
    # 37 retry that uses thr from the failed cell
    'norm["sig"] = (norm["p"] < alpha) & (np.abs(norm["lfc"]) > thr)',
    # 38 key number (target T1)
    'n_sig = int(norm["sig"].sum())\nprint("significant genes:", n_sig)',
    # 39 deletion
    "del raw",
    # 40 class whose method reads a global at call time
    "class Summary:\n"
    "    def __init__(self, frame):\n"
    "        self.n = len(frame)\n"
    "    def report(self):\n"
    '        return f"{self.n} genes, alpha={alpha}"',
    # 41
    "s = Summary(norm)\ns.report()",
    # 42
    'top = norm[norm["sig"]].sort_values("p")\ntop.head()',
    # 43 dead end on a copy
    'tmp = top.copy()\ntmp["lfc"] = tmp["lfc"] * 2',
    # 44 volcano: start figure
    'plt.figure()\nplt.scatter(norm["lfc"], -np.log10(norm["p"] + 1e-3))',
    # 45 draws on the current figure (hidden state)
    "plt.axhline(-np.log10(alpha))",
    # 46 display check in between
    "len(top)",
    # 47 title on the current figure
    'plt.title(f"Volcano: {n_sig} significant")',
    # 48 save volcano (target T2) - reads only `plt`
    'plt.savefig("volcano.svg")',
    # 49
    'top.to_csv("top_genes.csv")',
    # 50 noise
    "x = 1\nx += 1",
    # 51 display
    "print(s.report())",
    # 52 display
    "counts.shape",
]

# target cell (1-based) -> description
TARGETS = {
    "T1_key_number": 38,
    "T2_volcano_svg": 48,
    "T3_pca_svg": 25,
}
