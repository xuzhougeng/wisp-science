"""One tiny session per case that breaks naive analysis. The last cell of
each case is the target. Same evaluation as the main session: slice by each
method, replay the slice in a fresh interpreter, compare with the full run,
and compare with the leave-one-out necessity set."""
import concurrent.futures as cf
import json
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import evaluate  # noqa: E402

H = "import numpy as np\nimport minipd as pd"
CASES = {
    "inplace_dropna": [H, 'df = pd.read_csv("data/counts.csv")', "df.dropna(inplace=True)", "print(len(df))"],
    "setitem_column": [H, 'df = pd.read_csv("data/counts.csv")', 'df["x"] = df["S1"] * 2', 'print(df["x"][:3])'],
    "list_append": ["lst = []", "lst.append(1)", "print(len(lst))"],
    "alias_then_mutate": ["a = [1]", "b = a", "b.append(2)", "print(a)"],
    "ndarray_element_write": [H, "arr = np.zeros(5)", "arr[2] = 7", "print(arr.sum())"],
    "frame_element_write": [H, 'df = pd.read_csv("data/counts.csv")', 'df["S1"][0] = 999', 'print(df["S1"][0])'],
    "list_element_replace": ["lst = [1, 2]", "lst[0] = 5", "print(lst)"],
    "attribute_assignment": ["class C:\n    pass", "o = C()", "o.v = 3", "print(o.v)"],
    "nested_container_alias": [H, 'df = pd.read_csv("data/counts.csv")', 'cfg = {"df": df}',
                               'cfg["df"].dropna(inplace=True)', "print(len(df))"],
    "function_mutates_global": ["items = []", "def add():\n    items.append(1)", "add()", "print(items)"],
    "function_arg_mutation": [H, 'df = pd.read_csv("data/counts.csv")', 'def tag(d):\n    d["z"] = 1',
                              "tag(df)", 'print(df["z"][:2])'],
    "function_reads_global_defined_later": ["def f():\n    return K * 2", "K = 3", "print(f())"],
    "class_method_reads_global": ["class S:\n    def r(self):\n        return A", "s = S()", "A = 4", "print(s.r())"],
    "global_statement": ["def setk():\n    global K\n    K = 5", "setk()", "print(K)"],
    "exec_constant": ['exec("z = 4")', "print(z)"],
    "exec_nonconstant": ['code = "z = " + "4"', "exec(code)", "print(z)"],
    "globals_dynamic_key": ['name = "w"', "globals()[name] = 1", "print(w)"],
    "star_import": ["from mathutil import *", "print(PSEUDO)"],
    "del_and_rebind": ["x = 1", "x = 9", "del x", "x = 2", "print(x)"],
    "failed_partway": ["y = 1\nundefined_name", "print(y)"],
    "module_state_mutation": ["from mathutil import log2p", "import mathutil\nmathutil.PSEUDO = 3.0",
                              "print(log2p(1))"],
    "rng_global_state": ["import numpy as np\nnp.random.seed(1)", "a = np.random.rand()", "b = np.random.rand()",
                         "print(b)"],
    "chdir": ["import os\nos.chdir('data')", "import minipd as pd\ndf = pd.read_csv('counts.csv')", "print(len(df))"],
    "callback_in_container": ["fns = {'f': lambda: K}", "K = 7", "print(fns['f']())"],
    "partial_of_kernel_function": ["import functools\ndef h(x):\n    return x + K", "p = functools.partial(h, 1)",
                                   "K = 5", "print(p())"],
    "lambda_default_capture": ["k = 2", "f = lambda x, k=k: x * k", "k = 10", "print(f(1))"],
}


def main():
    rows = {}
    with cf.ThreadPoolExecutor(max_workers=os.cpu_count() or 4) as pool:
        # evaluate() runs the observed pass in-process (it chdirs), so cases
        # run one at a time; only the replays inside go to the pool.
        for name, cells in CASES.items():
            e = evaluate.evaluate(cells, {"t": len(cells)}, pool)["targets"]["t"]
            rows[name] = {"n_before": e["cells_before_target"], "loo": e["loo_necessary"],
                          **{m: {k: v[k] for k in ("slice", "replay", "missing_vs_loo", "extra_vs_loo",
                                                    "unresolved", "replay_errored_cells")}
                             for m, v in e["methods"].items()}}
    with open(os.path.join(HERE, "results", "edge_cases.json"), "w") as fh:
        json.dump(rows, fh, indent=1)
    ms = ["M2a_static_precise", "M2b_static_conservative", "M3a_observed_L1", "M3b_observed_L1L2",
          "M3c_observed_lite"]
    short = {"M2a_static_precise": "static", "M2b_static_conservative": "static-cons",
             "M3a_observed_L1": "obs-L1", "M3b_observed_L1L2": "obs-L1L2",
             "M3c_observed_lite": "obs-lite"}
    print(f"{'case':38s} " + " ".join(f"{short[m]:>20s}" for m in ms))
    for name, r in rows.items():
        cells = []
        for m in ms:
            v = r[m]
            if v["replay"] == "same":
                tag = "ok" + ("+extra" if v["extra_vs_loo"] else "")
            elif v["replay"].startswith("target error"):
                tag = "ERR"
            else:
                tag = "WRONG"
            if v["missing_vs_loo"]:
                tag += f" miss{v['missing_vs_loo']}"
            if v["unresolved"]:
                tag += " ?" + ",".join(v["unresolved"])
            cells.append(f"{tag:>20s}")
        print(f"{name:38s} " + " ".join(cells))


if __name__ == "__main__":
    main()
