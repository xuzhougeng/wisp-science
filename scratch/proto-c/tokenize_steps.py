"""Prototype C tokenizer: one Step -> a short list of normalized tokens.

Deterministic, no model involvement. Paths, sample names, numbers, option
values and variable names never reach a token.

Step dict: {"kind": "shell"|"py"|"r"|"write", "source": str, "path": str (write
only), "status": "ok"|"error"}. A *Session* carries kernel state across cells
(Python import aliases / variable types / user functions, R attached packages /
user functions) and the files written so far (for script inlining).

Options (TokOpts):
  flags      "none" | "mode" | "all"   shell: which flags join the token
  py_methods "drop" | "name" | "typed" Python method calls on non-module receivers
  scripts    "opaque" | "inline"       `bash x.sh` / `python x.py` / snakemake
"""
from __future__ import annotations

import ast
import builtins
import hashlib
import os
import re
import shlex
import subprocess
import tempfile
from dataclasses import dataclass, field

HERE = os.path.dirname(os.path.abspath(__file__))


@dataclass(frozen=True)
class TokOpts:
    flags: str = "mode"
    py_methods: str = "typed"
    scripts: str = "inline"


# ----------------------------------------------------------------- shell ----

# Pure navigation / inspection commands: never part of a recipe.
SHELL_DROP = set("""cd ls pwd echo printf cat head tail less more wc mkdir rm rmdir cp mv ln
touch export set unset true false test [ [[ sleep which whereis type date du df tree file stat
chmod chown nproc free top htop nvidia-smi history clear source activate deactivate alias
read wait jobs kill pkill ps exit return local declare md5sum sha256sum tee basename dirname
realpath readlink""".split())
SHELL_KEYWORDS = {"do", "then", "else", "elif", "!", "{", "}", "(", ")"}
SHELL_BLOCK_START = {"for", "while", "until", "case", "select", "function"}
SHELL_BLOCK_END = {"done", "fi", "esac"}
# wrappers whose real command follows
WRAPPERS = {"nohup", "time", "nice", "sudo", "env", "command", "exec", "stdbuf", "ionice"}
VALUE_WRAPPERS = {"timeout": 1}  # wrapper + N positional args to skip
RUNNERS = {  # tool run -n env CMD ...
    "conda": "run", "mamba": "run", "micromamba": "run", "pixi": "run",
}
# tools whose first positional argument is a subcommand
SUBCMD_TOOLS = set("""samtools bcftools bedtools gatk picard salmon kallisto bwa bwa-mem2
cellranger seqkit csvtk macs2 macs3 conda mamba pip git docker nextflow sambamba umi_tools
trimmomatic computeMatrix seqtk cellbender velocyto htsfile kraken-biom bismark_methylation_extractor
STARsolo apptainer singularity R""".split())
# options (per tool) that take a value and may precede the subcommand
PRE_SUBCMD_VALUE_OPTS = {"gatk": {"--java-options"}, "bwa": set(), "salmon": set()}
# curated "mode" flags: flags that select an operation rather than tune it
MODE_FLAGS = {
    ("samtools", "view"): {"-b", "-c", "-C", "-u"},
    ("STAR", ""): {"--runMode"},          # value kept: --runMode=genomeGenerate
    ("macs2", "callpeak"): {"--broad", "--nomodel"},
    ("macs3", "callpeak"): {"--broad", "--nomodel"},
    ("plink", ""): set("""--make-bed --pca --glm --assoc --logistic --linear --indep-pairwise
--freq --missing --hardy --het --check-sex --genome --bmerge --recode --clump --extract""".split()),
    ("plink2", ""): set("""--make-bed --make-pgen --pca --glm --freq --missing --hardy --het
--indep-pairwise --extract""".split()),
}
MODE_FLAGS_KEEP_VALUE = {"--runMode"}
INTERPRETERS = {"python": "py", "python3": "py", "Rscript": "r", "bash": "shell", "sh": "shell",
                "zsh": "shell", "source": "shell"}
SCRIPT_EXT = {".py": "py", ".R": "r", ".r": "r", ".sh": "shell", ".bash": "shell"}
WORD = re.compile(r"^[A-Za-z][A-Za-z0-9_.+-]*$")


def _norm_tool(name: str) -> str:
    base = os.path.basename(name)
    if re.fullmatch(r"python3?(\.\d+)?", base):
        return "python"
    if base.endswith(".jar"):
        base = re.sub(r"[-_.]?\d[\d.]*$", "", base[:-4]).lower()
    return base


def _script_stem(path: str) -> str:
    stem = os.path.splitext(os.path.basename(path))[0].lower()
    return re.sub(r"^[\d_\-.]+", "", stem) or stem


def _skill_script(path: str):
    m = re.search(r"(?:^|/)skills/([^/]+)/scripts/([^/]+)$", path) or \
        re.search(r"<skill-root>/scripts/([^/]+)$", path)
    if not m:
        return None
    return m.group(0).split("/scripts/")[-1] if m.lastindex == 1 else f"{m.group(1)}/{m.group(2)}"


def _expand_flags(args):
    out = []
    for a in args:
        if a.startswith("--"):
            out.append(a.split("=", 1)[0])
        elif re.fullmatch(r"-[A-Za-z]+", a):
            out.extend("-" + c for c in a[1:])
        elif a.startswith("-") and len(a) > 1 and not re.fullmatch(r"-\d.*", a):
            out.append(a[:2])
    return out


def split_shell(src: str):
    """Yield (pipeline_index, argv) for each simple command in source order."""
    src = re.sub(r"\\\n", " ", src)
    for line in src.split("\n"):
        line = line.strip()
        if not line or line.startswith("#"):
            continue
        lex = shlex.shlex(line, posix=True, punctuation_chars=";&|<>()")
        lex.whitespace_split = True
        lex.commenters = "#"
        try:
            words = list(lex)
        except ValueError:
            words = line.split()
        cmd, skip_next = [], False
        for w in words:
            if skip_next:
                skip_next = False
                continue
            if w in (";", "&&", "||", "&", "|", "|&", "(", ")", ";;"):
                if cmd:
                    yield cmd
                cmd = []
                continue
            if w in (">", ">>", "<", ">&", "<<", "<<<", "&>", ">|"):
                if cmd and re.fullmatch(r"\d", cmd[-1]):
                    cmd.pop()
                skip_next = True
                continue
            cmd.append(w)
        if cmd:
            yield cmd


def shell_argv_tokens(argv, opts: TokOpts, sess: "Session", depth: int):
    # strip block keywords, assignments, wrappers
    while argv:
        a = argv[0]
        if a in SHELL_KEYWORDS:
            argv = argv[1:]
        elif a in SHELL_BLOCK_START or a in SHELL_BLOCK_END:
            return []  # `for s in A B`, `done` ...
        elif re.fullmatch(r"[A-Za-z_][A-Za-z0-9_]*=.*", a):
            argv = argv[1:]
        elif a in WRAPPERS:
            argv = [x for x in argv[1:]]
            while argv and (argv[0].startswith("-") or re.fullmatch(r"[A-Za-z_]\w*=.*", argv[0])
                            or re.fullmatch(r"\d+", argv[0])):
                argv = argv[1:]
        elif a in VALUE_WRAPPERS:
            argv = argv[1 + VALUE_WRAPPERS[a]:]
        elif a in RUNNERS and len(argv) > 1 and argv[1] == RUNNERS[a]:
            rest = argv[2:]
            while rest and rest[0].startswith("-"):
                rest = rest[2:] if rest[0] in ("-n", "-p", "--name", "--prefix", "-e") else rest[1:]
            argv = rest
        elif a in ("xargs", "parallel"):
            rest = argv[1:]
            while rest and rest[0].startswith("-"):
                rest = rest[2:] if rest[0] in ("-n", "-P", "-j", "-I", "-L") else rest[1:]
            if ":::" in rest:
                rest = rest[: rest.index(":::")]
            argv = rest
        else:
            break
    if not argv:
        return []
    tool = _norm_tool(argv[0])
    args = argv[1:]
    if tool in SHELL_DROP or tool.startswith("$"):
        return []
    # java -jar x.jar Sub
    if tool == "java":
        if "-jar" in args:
            i = args.index("-jar")
            if i + 1 < len(args):
                tool = _norm_tool(args[i + 1])
                args = args[i + 2:]
                if tool == "picard":
                    pass
            else:
                return ["java"]
    # interpreters and scripts
    script = None
    lang = INTERPRETERS.get(tool)
    if lang:
        rest = [a for a in args]
        if tool == "python" and rest[:1] == ["-m"] and len(rest) > 1:
            tool, args = rest[1].split(".")[0], rest[2:]
            lang = None
        elif tool == "python" and rest[:1] == ["-c"]:
            code = rest[1] if len(rest) > 1 else ""
            return sess.tokens({"kind": "py", "source": code, "status": "ok"}, opts, depth + 1)
        else:
            while rest and rest[0].startswith("-"):
                rest = rest[1:]
            if not rest:
                return [tool] if tool not in ("bash", "sh", "zsh", "source") else []
            script, args = rest[0], rest[1:]
    elif tool.startswith("./") or os.path.splitext(argv[0])[1] in SCRIPT_EXT or "/" in argv[0]:
        ext = os.path.splitext(argv[0])[1]
        if ext in SCRIPT_EXT:
            script, lang = argv[0], SCRIPT_EXT[ext]
    if script is not None:
        sk = _skill_script(script)
        if sk:
            sub = ""
            pos = [a for a in args if not a.startswith("-")]
            if pos and WORD.match(pos[0]) and "." not in pos[0]:
                sub = " " + pos[0]
            return [f"skillscript:{sk}{sub}"]
        if lang is None:
            lang = SCRIPT_EXT.get(os.path.splitext(script)[1], "shell")
        if opts.scripts == "inline" and depth < 3:
            content = sess.lookup_file(script)
            if content is not None:
                return sess.tokens({"kind": lang, "source": content, "status": "ok"}, opts, depth + 1,
                                   fresh_kernel=True)
        return [f"{lang}-script:{_script_stem(script)}"]
    # workflow engines
    if tool in ("snakemake", "nextflow"):
        if opts.scripts == "inline" and depth < 3:
            wf = sess.lookup_workflow(tool, args)
            if wf is not None:
                toks = []
                for shell_src in wf:
                    toks += sess.tokens({"kind": "shell", "source": shell_src, "status": "ok"}, opts,
                                        depth + 1)
                return toks
        return [tool]
    # subcommand
    sub = ""
    if tool in SUBCMD_TOOLS:
        skip = PRE_SUBCMD_VALUE_OPTS.get(tool, set())
        i = 0
        while i < len(args):
            a = args[i]
            if a.startswith("-"):
                i += 2 if a in skip else 1
                continue
            if WORD.match(a) and "/" not in a and not re.search(r"\.(fa|fq|gz|bam|sam|vcf|bed|txt|csv|tsv)$", a):
                sub = a
            break
    token = tool + (" " + sub if sub else "")
    if opts.flags == "mode":
        keep = MODE_FLAGS.get((tool, sub)) or MODE_FLAGS.get((tool, ""), set())
        if keep:
            fl = []
            for j, a in enumerate(args):
                for f in _expand_flags([a]):
                    if f in keep:
                        if f in MODE_FLAGS_KEEP_VALUE:
                            val = a.split("=", 1)[1] if "=" in a else (args[j + 1] if j + 1 < len(args) else "")
                            fl.append(f"{f}={val}")
                        else:
                            fl.append(f)
            if fl:
                token += " " + " ".join(sorted(set(fl)))
    elif opts.flags == "all":
        fl = sorted(set(_expand_flags(args)))
        if fl:
            token += " " + " ".join(fl)
    return [token]


# ---------------------------------------------------------------- python ----

PY_BUILTINS = set(dir(builtins)) | {"display", "get_ipython"}
MODULE_CANON = {"minipd": "pandas", "miniplot": "matplotlib.pyplot", "mathutil": "mathutil"}
# plumbing modules: dropped (paths, process, typing)
PY_PLUMBING = ("os", "os.path", "pathlib", "glob", "sys", "warnings", "logging", "typing", "time",
               "datetime", "re", "itertools", "functools", "collections", "shutil", "json",
               "argparse", "subprocess", "math", "random", "string", "textwrap", "copy")
RETURN_TYPES = {
    "pandas.read_csv": "pandas.DataFrame", "pandas.read_table": "pandas.DataFrame",
    "pandas.read_excel": "pandas.DataFrame", "pandas.read_parquet": "pandas.DataFrame",
    "pandas.DataFrame": "pandas.DataFrame", "pandas.concat": "pandas.DataFrame",
    "pandas.merge": "pandas.DataFrame",
    "scanpy.read_10x_mtx": "anndata.AnnData", "scanpy.read_10x_h5": "anndata.AnnData",
    "scanpy.read_h5ad": "anndata.AnnData", "scanpy.read": "anndata.AnnData",
    "anndata.read_h5ad": "anndata.AnnData", "anndata.AnnData": "anndata.AnnData",
    "anndata.concat": "anndata.AnnData",
    "numpy.array": "numpy.ndarray", "numpy.loadtxt": "numpy.ndarray", "numpy.zeros": "numpy.ndarray",
    "matplotlib.pyplot.figure": "matplotlib.figure.Figure",
    "matplotlib.pyplot.subplots": ("matplotlib.figure.Figure", "matplotlib.axes.Axes"),
    "matplotlib.pyplot.gca": "matplotlib.axes.Axes",
    "seaborn.clustermap": "seaborn.matrix.ClusterGrid",
    "seaborn.heatmap": "matplotlib.axes.Axes", "seaborn.scatterplot": "matplotlib.axes.Axes",
    "scrublet.Scrublet": "scrublet.Scrublet",
    "pydeseq2.dds.DeseqDataSet": "pydeseq2.dds.DeseqDataSet",
    "pydeseq2.ds.DeseqStats": "pydeseq2.ds.DeseqStats",
}
SAME_TYPE_METHODS = {"copy", "dropna", "fillna", "query", "sort_values", "set_index", "reset_index",
                     "rename", "transpose", "astype", "loc", "iloc", "filter", "assign", "merge",
                     "drop", "head", "tail", "to_memory", "subset"}


def _attr_chain(node):
    parts = []
    while isinstance(node, ast.Attribute):
        parts.append(node.attr)
        node = node.value
    parts.reverse()
    return node, parts


def _canon_module(q: str) -> str:
    head = q.split(".")[0]
    if head in MODULE_CANON:
        q = MODULE_CANON[head] + q[len(head):]
    return ".".join(p for p in q.split(".") if not p.startswith("_"))


class PyState:
    def __init__(self):
        self.alias = {}       # local name -> qualified
        self.vtype = {}       # var -> qualified type
        self.userfn = set()
        self.star = []


def _py_type_of(expr, st: PyState, resolve):
    if isinstance(expr, ast.Call):
        q = resolve(expr.func, typed_only=True)
        if q:
            if q in RETURN_TYPES:
                return RETURN_TYPES[q]
            if "." in q and q.rsplit(".", 1)[1] in SAME_TYPE_METHODS:
                return q.rsplit(".", 1)[0]
        return None
    if isinstance(expr, ast.Subscript):
        return _py_type_of(expr.value, st, resolve)
    if isinstance(expr, ast.Name):
        return st.vtype.get(expr.id)
    return None


def py_tokens(src: str, st: PyState, opts: TokOpts, sess: "Session", depth: int, failed=False):
    lines, shell_lines = [], []
    if src.lstrip().startswith("%%bash"):
        return sess.tokens({"kind": "shell", "source": src.split("\n", 1)[1] if "\n" in src else "",
                            "status": "ok"}, opts, depth + 1)
    for ln in src.split("\n"):
        s = ln.lstrip()
        if s.startswith("!"):
            shell_lines.append(s[1:])
            lines.append("")
        elif s.startswith("%"):
            lines.append("")
        else:
            lines.append(ln)
    try:
        tree = ast.parse("\n".join(lines))
    except SyntaxError:
        return []

    def resolve(func, typed_only=False):
        if isinstance(func, ast.Name):
            n = func.id
            if n in st.alias:
                return _canon_module(st.alias[n])
            return None
        if isinstance(func, ast.Attribute):
            root, parts = _attr_chain(func)
            if isinstance(root, ast.Name):
                if root.id in st.alias:
                    return _canon_module(st.alias[root.id] + "." + ".".join(parts))
                if root.id in st.vtype and len(parts) == 1:
                    t = st.vtype[root.id]
                    return (t if isinstance(t, str) else None) and f"{t}.{parts[0]}"
            elif isinstance(root, (ast.Call, ast.Subscript)) and len(parts) == 1:
                t = _py_type_of(root, st, resolve)
                if isinstance(t, str):
                    return f"{t}.{parts[0]}"
        return None

    # phase 1: imports, defs, assignments (source order)
    for node in ast.walk(tree):
        if isinstance(node, ast.Import):
            for a in node.names:
                if a.asname:
                    st.alias[a.asname] = a.name
                else:
                    st.alias[a.name.split(".")[0]] = a.name.split(".")[0]
        elif isinstance(node, ast.ImportFrom) and node.module:
            for a in node.names:
                if a.name == "*":
                    st.star.append(node.module)
                else:
                    st.alias[a.asname or a.name] = f"{node.module}.{a.name}"
        elif isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef)):
            st.userfn.add(node.name)
    for node in ast.walk(tree):
        # a failed cell is assumed not to have rebound anything (the kernel's
        # capture-time record would say exactly what it bound before failing)
        if isinstance(node, ast.Assign) and opts.py_methods == "typed" and not failed:
            t = _py_type_of(node.value, st, resolve)
            for tgt in node.targets:
                if isinstance(tgt, ast.Name):
                    if isinstance(t, str):
                        st.vtype[tgt.id] = t
                    else:
                        st.vtype.pop(tgt.id, None)
                elif isinstance(tgt, ast.Tuple) and isinstance(t, tuple):
                    for el, tt in zip(tgt.elts, t):
                        if isinstance(el, ast.Name):
                            st.vtype[el.id] = tt

    calls = [n for n in ast.walk(tree) if isinstance(n, ast.Call)]
    calls.sort(key=lambda c: (c.end_lineno, c.end_col_offset, -c.lineno, -c.col_offset))
    toks = []
    for c in calls:
        q = resolve(c.func)
        if q:
            if q.split(".")[0] in PY_PLUMBING or any(q.startswith(p + ".") for p in PY_PLUMBING):
                continue
            if q.startswith("builtins."):
                continue
            # typed methods only count in "typed" mode; module calls always
            toks.append(q)
            continue
        # unresolved
        if isinstance(c.func, ast.Name):
            if c.func.id in PY_BUILTINS or c.func.id in st.userfn:
                continue
            if opts.py_methods != "drop":
                toks.append(f"?.{c.func.id}")
        elif isinstance(c.func, ast.Attribute) and opts.py_methods != "drop":
            toks.append(f"?.{c.func.attr}")
    for sl in shell_lines:
        toks += sess.tokens({"kind": "shell", "source": sl, "status": "ok"}, opts, depth + 1)
    return toks


# --------------------------------------------------------------------- R ----

R_KEEP_BASE = {"readRDS", "saveRDS", "load", "save", "readLines", "writeLines", "source", "set.seed",
               "read.csv", "read.table", "read.delim", "write.csv", "write.table", "download.file",
               "sink", "system", "system2"}
R_TRIVIAL_PKGS = {"base", "methods", "utils"}
R_DEFAULT_SEARCH = ["stats", "graphics", "grDevices", "utils", "datasets", "methods", "base"]
_R_CACHE: dict[str, list] = {}
_R_EXPORTS: dict[str, set] = {}
_R_BASE_LOADED = [False]


def r_prepare(sources):
    """Parse all R sources in one Rscript call and cache the call rows."""
    todo = {hashlib.sha1(s.encode()).hexdigest(): s for s in sources}
    todo = {h: s for h, s in todo.items() if h not in _R_CACHE}
    if not todo and _R_BASE_LOADED[0]:
        return
    with tempfile.TemporaryDirectory() as d:
        for h, s in todo.items():
            with open(os.path.join(d, h + ".R"), "w") as f:
                f.write(s)
        out = os.path.join(d, "calls.tsv")
        subprocess.run(["Rscript", os.path.join(HERE, "r_calls.R"), d, out], check=True,
                       capture_output=True)
        for h in todo:
            _R_CACHE.setdefault(h, [])
        with open(out) as f:
            for line in f:
                parts = line.rstrip("\n").split("\t")
                if len(parts) == 4:
                    _R_CACHE[parts[0]].append(tuple(parts[1:]))
        if not _R_BASE_LOADED[0]:
            _R_BASE_LOADED[0] = True
            with open(out + ".exports") as f:
                for line in f:
                    p, fn = line.rstrip("\n").split("\t")
                    _R_EXPORTS.setdefault(p, set()).add(fn)


def r_register_exports(table):
    for p, fns in table.items():
        _R_EXPORTS.setdefault(p, set()).update(fns)


class RState:
    def __init__(self):
        self.attached = []  # most recent first
        self.userfn = set()


def _r_keep(pkg, fn):
    if pkg in R_TRIVIAL_PKGS and fn not in R_KEEP_BASE:
        return False
    return True


def r_tokens(src: str, st: RState, opts: TokOpts):
    h = hashlib.sha1(src.encode()).hexdigest()
    if h not in _R_CACHE:
        r_prepare([src])
    rows = _R_CACHE[h]
    for kind, pkg, name in rows:
        if kind == "fundef":
            st.userfn.add(name)
    toks = []
    for kind, pkg, name in rows:
        if kind == "library":
            if name in st.attached:
                st.attached.remove(name)
            st.attached.insert(0, name)
            continue
        if kind != "call":
            continue
        if pkg:
            if _r_keep(pkg, name):
                toks.append(f"{pkg}::{name}")
            continue
        if name in st.userfn:
            continue
        found = None
        for p in st.attached + R_DEFAULT_SEARCH:
            if name in _R_EXPORTS.get(p, ()):
                found = p
                break
        if found is None:
            toks.append(f"?::{name}")
        elif _r_keep(found, name):
            toks.append(f"{found}::{name}")
    return toks


# --------------------------------------------------------------- session ----

class Session:
    """Kernel and file state for one sequence of Steps (one conversation)."""

    def __init__(self, skill_files=None):
        self.py = PyState()
        self.r = RState()
        self.files = {}  # basename -> content (written by write Steps)
        self.skill_files = skill_files or {}

    def lookup_file(self, path):
        return self.files.get(os.path.basename(path))

    def lookup_workflow(self, tool, args):
        if tool == "snakemake":
            content = self.files.get("Snakefile")
            if content is None:
                return None
            # rule bodies in file order; `shell:` strings only
            return [m.group(2) for m in re.finditer(r'shell:\s*\n?\s*("""|")(.*?)\1', content, re.S)]
        if tool == "nextflow":
            nf = next((self.files[k] for k in self.files if k.endswith(".nf")), None)
            if nf is None:
                return None
            return [m.group(1) for m in re.finditer(r'"""(.*?)"""', nf, re.S)]
        return None

    def tokens(self, step, opts: TokOpts, depth=0, fresh_kernel=False):
        kind = step["kind"]
        if kind == "write":
            self.files[os.path.basename(step["path"])] = step["source"]
            return []
        if kind == "shell":
            toks = []
            for argv in split_shell(step["source"]):
                toks += shell_argv_tokens(argv, opts, self, depth)
            return toks
        if kind == "py":
            st = PyState() if fresh_kernel else self.py
            return py_tokens(step["source"], st, opts, self, depth, failed=step.get("status") == "error")
        if kind == "r":
            st = RState() if fresh_kernel else self.r
            return r_tokens(step["source"], st, opts)
        raise ValueError(kind)


def dedupe_consecutive(seq):
    out = []
    for t in seq:
        if not out or out[-1] != t:
            out.append(t)
    return out


def recipe_tokens(steps, opts: TokOpts, include=None):
    """Tokenize a sequence of Steps in one Session; return the deduped token
    sequence. `include` (set of indices) restricts which Steps contribute
    tokens, but every Step still updates kernel state (imports, library(),
    written files), as the capture-time record would."""
    sess = Session()
    out = []
    for i, s in enumerate(steps):
        t = sess.tokens(s, opts)
        if include is None or i in include:
            out += t
    return dedupe_consecutive(out)


def per_step_tokens(steps, opts: TokOpts):
    sess = Session()
    return [sess.tokens(s, opts) for s in steps]
