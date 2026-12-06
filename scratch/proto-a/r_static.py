"""Method 2 for R, approximated with a token-level analyzer written in Python
(R is not installed on this machine, so `parse()` + `getParseData()` /
`codetools::findGlobals` could not be used). Run on real R code: the AUCell
Bioconductor vignette found on disk (third-party code, not a Wisp session).

Handles: `<-`, `=`, `->`, `<<-`, `->>`, replacement forms
(`names(x)[2] <- v`, `x$a <- v`, `x[i] <- v`) as read+mutate of the root
variable, `assign("x", ...)`, `library()/require()` as star-like attaches,
`$`/`@` member names, named arguments, `pkg::fn`, `function(args)` locals,
top-level for/if/while bodies (still global scope in R), set.seed / sampling
as <rng>, graphics calls as <dev> (the Wisp R kernel keeps one device across
cells), and setwd / knitr root.dir as <cwd>."""
import json
import os
import re
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import slicer  # noqa: E402

TOKEN = re.compile(r"""
 (?P<comment>\#[^\n]*)
|(?P<string>"(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)*')
|(?P<num>(?:\d+\.?\d*|\.\d+)(?:[eE][+-]?\d+)?L?|0[xX][0-9a-fA-F]+)
|(?P<ident>`[^`]+`|[A-Za-z.][A-Za-z0-9._]*)
|(?P<op><<-|->>|<-|->|:::|::|==|!=|<=|>=|&&|\|\||%[^%]*%|\|>|[-+*/^~!&|<>=$@:?,;(){}\[\]])
|(?P<nl>\n)
|(?P<ws>[ \t\r]+)
""", re.X)

KEYWORDS = {"function", "if", "else", "for", "while", "repeat", "in", "next", "break",
            "TRUE", "FALSE", "NULL", "NA", "NaN", "Inf", "NA_integer_", "NA_real_",
            "NA_character_", "T", "F"}
RNG_CALLS = {"sample", "rnorm", "runif", "rbinom", "rpois", "sample.int", "rexp", "rgamma"}
# high-level plots start a new page on the persistent device (kill), low-level
# calls draw on the current page (mutate); par() state persists across pages.
DEV_NEW_PAGE = {"plot", "hist", "barplot", "boxplot", "image", "heatmap", "aheatmap",
                "AUCell_plotHist", "AUCell_plotTSNE", "AUCell_exploreThresholds", "plot.new"}
DEV_DRAW = {"lines", "points", "abline", "text", "polygon", "legend", "title", "axis", "mtext"}
STAR_LIKE = {"library", "require", "load", "data", "attach"}
# well-known base/recommended functions: reads of these are not session state
BASE_FUNS = set("""c list paste paste0 file.path system.file sum mean apply sapply lapply vapply
names rownames colnames nrow ncol dim length unique table t head tail which grep sort order
cbind rbind max min quantile setNames split cut log2 colMeans rowMeans as.numeric as.matrix as
unname unlist print cat seq seq_len seq_along is.na read.table load save dir.create date
library require suppressPackageStartupMessages requireNamespace install file.remove
download.file adjustcolor function return invisible matrix data.frame factor levels
""".split())


def tokenize(code):
    out = []
    for m in TOKEN.finditer(code):
        kind = m.lastgroup
        if kind in ("ws", "comment"):
            continue
        out.append((kind, m.group(kind).strip("`") if kind == "ident" else m.group(kind)))
    return out


def _header_only(cur):
    """cur is exactly `for|while|if|function (...)` or `else`: body follows."""
    toks = [t for t in cur if t[0] != "nl"]
    if toks and toks[-1] == ("ident", "else"):
        return True
    if len(toks) >= 3 and toks[0][0] == "ident" and toks[0][1] in ("for", "while", "if", "function") \
            and toks[1] == ("op", "("):
        return _match(toks, 1) == len(toks) - 1
    return False


def split_statements(toks):
    """Top-level statements: newline/; at bracket depth 0 that does not follow
    a binary operator, a bare control header, or precede `else`. Newline
    tokens inside brackets are kept so nested blocks can be split again."""
    stmts, cur, depth = [], [], 0
    cont_ops = {"<-", "<<-", "=", "->", "+", "-", "*", "/", "^", "&", "|", "&&", "||", ",",
                "~", "$", "@", "::", ":", "==", "!=", "<", ">", "<=", ">=", "|>"}
    for i, (k, v) in enumerate(toks):
        if k == "op" and v in "([{":
            depth += 1
        elif k == "op" and v in ")]}":
            depth -= 1
        if (k == "nl" or (k == "op" and v == ";")) and depth == 0:
            prev = next((t for t in reversed(cur) if t[0] != "nl"), None)
            nxt = next((t for t in toks[i + 1:] if t[0] != "nl"), None)
            if prev and (prev[0] == "op" and (prev[1] in cont_ops or prev[1].startswith("%"))):
                continue
            if nxt and nxt == ("ident", "else"):
                continue
            if cur and _header_only(cur):
                continue
            if any(t[0] != "nl" for t in cur):
                stmts.append([t for t in cur])
            cur = []
            continue
        if k != "nl" or depth > 0:
            cur.append((k, v))
    if any(t[0] != "nl" for t in cur):
        stmts.append(cur)
    return stmts


def _match(toks, i):
    """index of the bracket matching toks[i]"""
    pairs = {"(": ")", "[": "]", "{": "}"}
    open_, close, depth = toks[i][1], pairs[toks[i][1]], 0
    for j in range(i, len(toks)):
        if toks[j] == ("op", open_):
            depth += 1
        elif toks[j] == ("op", close):
            depth -= 1
            if depth == 0:
                return j
    return len(toks) - 1


def _root_of_lhs(lhs):
    """`names(x)[2]` -> x ; `x$a$b` -> x ; `x[i]` -> x ; `x` -> x"""
    lhs = [t for t in lhs if t[0] != "nl"]
    toks = [t for t in lhs if t[0] != "nl"]
    if not toks:
        return None, False
    if len(toks) == 1 and toks[0][0] in ("ident", "string"):
        return toks[0][1], False
    if toks[0][0] == "ident" and len(toks) > 1 and toks[1] == ("op", "("):
        # replacement function: f(ARG, ...) <- v ; recurse into ARG
        end = _match(toks, 1)
        inner, depth = [], 0
        for t in toks[2:end]:
            if t == ("op", ",") and depth == 0:
                break
            if t[0] == "op" and t[1] in "([{":
                depth += 1
            if t[0] == "op" and t[1] in ")]}":
                depth -= 1
            inner.append(t)
        root, _ = _root_of_lhs(inner)
        return root, True
    if toks[0][0] == "ident":
        return toks[0][1], True
    return None, True


class RAnalyzer:
    def __init__(self):
        self.functions = {}  # session-defined function name -> free names

    def reads_in(self, toks, local=frozenset()):
        """identifiers read in an expression token list."""
        toks = [t for t in toks if t[0] != "nl"]
        reads, i = set(), 0
        while i < len(toks):
            k, v = toks[i]
            prev = toks[i - 1] if i else None
            nxt = toks[i + 1] if i + 1 < len(toks) else None
            if k == "ident" and v == "function" and nxt == ("op", "("):
                end = _match(toks, i + 1)
                params = {t[1] for j, t in enumerate(toks[i + 2:end]) if t[0] == "ident"
                          and (j == 0 or toks[i + 2 + j - 1] == ("op", ","))}
                # default values are read in the function's own scope: ignore
                body_start = end + 1
                if body_start < len(toks) and toks[body_start] == ("op", "{"):
                    body_end = _match(toks, body_start)
                else:
                    depth, body_end = 0, body_start
                    while body_end < len(toks):
                        t = toks[body_end]
                        if t[0] == "op" and t[1] in "([{":
                            depth += 1
                        elif t[0] == "op" and t[1] in ")]}":
                            if depth == 0:
                                break
                            depth -= 1
                        elif t == ("op", ",") and depth == 0:
                            break
                        body_end += 1
                    body_end -= 1
                body = toks[body_start:body_end + 1]
                inner_local = set(local) | params | self.assigned_names(body)
                reads |= self.reads_in(body, inner_local)
                i = body_end + 1
                continue
            if k == "ident" and v not in KEYWORDS and v not in local:
                if prev and prev[0] == "op" and prev[1] in ("$", "@", "::", ":::"):
                    pass  # member name or pkg::fn
                elif nxt and nxt[0] == "op" and nxt[1] in ("::", ":::"):
                    pass  # package name
                elif nxt == ("op", "=") and self._inside_call(toks, i):
                    pass  # named argument
                else:
                    reads.add(v)
            i += 1
        return reads

    @staticmethod
    def _inside_call(toks, i):
        depth = 0
        for j in range(i - 1, -1, -1):
            t = toks[j]
            if t[0] == "op" and t[1] in ")]}":
                depth += 1
            elif t[0] == "op" and t[1] in "([{":
                if depth == 0:
                    return t[1] in "(["
                depth -= 1
        return False

    def assigned_names(self, toks):
        toks = [t for t in toks if t[0] != "nl"]
        names = set()
        for j, t in enumerate(toks):
            if t[0] == "op" and t[1] in ("<-", "=") and j > 0 and toks[j - 1][0] == "ident" \
                    and not self._inside_call(toks, j - 1):
                names.add(toks[j - 1][1])
        return names

    def analyze(self, code):
        rec = {"reads": set(), "binds": set(), "mutates": set(), "dynamic": [], "star": []}
        bound = set()
        toks = tokenize(code)
        calls = {toks[j][1] for j in range(len(toks) - 1)
                 if toks[j][0] == "ident" and toks[j + 1] == ("op", "(")}
        for st in split_statements(toks):
            self._statement(st, rec, bound)
        rec["calls"] = calls
        # library(X)/require(X) arguments are package names (NSE), not reads
        pkgs = {x.split(":", 1)[1] for x in rec["star"] if x.startswith(("library:", "require:"))}
        rec["reads"] -= pkgs
        rec["reads"].add("<cwd>")
        return {k: sorted(v) if isinstance(v, set) else v for k, v in rec.items()}

    def _statement(self, st, rec, bound):
        while st and st[0][0] == "nl":
            st = st[1:]
        if not st:
            return
        # control flow at top level: body is still global scope
        if st and st[0][0] == "ident" and st[0][1] in ("for", "while", "if") and len(st) > 1 \
                and st[1] == ("op", "("):
            end = _match(st, 1)
            head = st[2:end]
            if st[0][1] == "for" and head and head[0][0] == "ident":
                rec["binds"].add(head[0][1])
                bound.add(head[0][1])
                head = head[2:]  # skip `var in`
            self._reads(head, rec, bound)
            rest = [t for t in st[end + 1:]]
            while rest and rest[0][0] == "nl":
                rest = rest[1:]
            if rest and rest[0] == ("op", "{"):
                close = _match(rest, 0)
                for sub in split_statements(rest[1:close] + [("nl", "\n")]):
                    self._statement(sub, rec, bound)
                rest = [t for t in rest[close + 1:] if t[0] != "nl"]
                if rest and rest[0] == ("ident", "else"):
                    self._statement(rest[1:], rec, bound)
            elif rest:
                self._statement(rest, rec, bound)
            return
        if st and st[0] == ("op", "{"):
            close = _match(st, 0)
            for sub in split_statements(st[1:close] + [("nl", "\n")]):
                self._statement(sub, rec, bound)
            return
        # assignment operators at statement level (not inside calls)
        if not (st[0] == ("op", "{")):
            st = [t for t in st if t[0] != "nl"] if not any(
                t == ("ident", "function") for t in st) else st
        depth, assign_at = 0, None
        for j, (k, v) in enumerate(st):
            if k == "op" and v in "([{":
                depth += 1
            elif k == "op" and v in ")]}":
                depth -= 1
            elif depth == 0 and k == "op" and v in ("<-", "<<-", "=", "->", "->>"):
                assign_at = j
                break
        if assign_at is None:
            self._reads(st, rec, bound)
            self._calls(st, rec, bound)
            return
        op = st[assign_at][1]
        if op in ("->", "->>"):
            lhs, rhs = st[assign_at + 1:], st[:assign_at]
        else:
            lhs, rhs = st[:assign_at], st[assign_at + 1:]
        # chained a <- b <- value: handle the right side as its own statement
        self._statement(rhs, rec, bound) if any(
            t[0] == "op" and t[1] in ("<-", "<<-") for t in rhs) else (
            self._reads(rhs, rec, bound), self._calls(rhs, rec, bound))
        root, is_mutation = _root_of_lhs(lhs)
        if is_mutation:
            # x[i] <- v / names(x) <- v / x$a <- v : reads x, rebinds a modified copy
            self._reads(lhs, rec, bound)
            if root:
                if root not in bound:
                    rec["reads"].add(root)
                    rec["mutates"].add(root)
        elif root:
            rec["binds"].add(root)
            bound.add(root)
            if op in ("<<-", "->>"):
                rec["dynamic"].append(f"<<- {root} (lands in globalenv, not runtime_env)")
        if rhs and rhs[0] == ("ident", "function") and root:
            self.functions[root] = self.reads_in(rhs)

    def _reads(self, toks, rec, bound):
        for n in self.reads_in(toks):
            if n not in bound and n not in BASE_FUNS:
                rec["reads"].add(n)
            for g in self.functions.get(n, ()):
                if g not in bound and g not in BASE_FUNS:
                    rec["reads"].add(g)

    def _calls(self, toks, rec, bound):
        toks = [t for t in toks if t[0] != "nl"]
        for j, (k, v) in enumerate(toks):
            nxt = toks[j + 1] if j + 1 < len(toks) else None
            if k != "ident" or nxt != ("op", "("):
                continue
            prev = toks[j - 1] if j else None
            if prev and prev[0] == "op" and prev[1] in ("$", "@"):
                continue
            end = _match(toks, j + 1)
            args = toks[j + 2:end]
            if v in STAR_LIKE and args:
                rec["star"].append(f"{v}:{args[0][1]}".strip("\"'"))
            elif v == "assign" and args and args[0][0] == "string":
                name = args[0][1].strip("\"'")
                rec["binds"].add(name)
                bound.add(name)
            elif v in ("assign", "get", "mget", "eval", "evalq", "attach", "sys.source", "source",
                       "local", "rm", "with", "within", "list2env"):
                rec["dynamic"].append(v)
            if v == "set.seed":
                rec["binds"].add("<rng>")
                bound.add("<rng>")
            elif v in RNG_CALLS:
                if "<rng>" not in bound:
                    rec["reads"].add("<rng>")
                rec["mutates"].add("<rng>")
            if v in DEV_NEW_PAGE:
                if "<par>" not in bound:
                    rec["reads"].add("<par>")
                rec["binds"].add("<dev>")
                bound.add("<dev>")
            elif v in DEV_DRAW:
                if "<dev>" not in bound:
                    rec["reads"].add("<dev>")
                rec["mutates"].add("<dev>")
            elif v == "par":
                if "<par>" not in bound:
                    rec["reads"].add("<par>")
                rec["mutates"].add("<par>")
            if v in ("setwd",) or (v == "set" and "root.dir" in [a[1] for a in args]):
                rec["binds"].add("<cwd>")
                bound.add("<cwd>")


def load_rmd(path):
    src = open(path, encoding="utf-8").read()
    chunks = re.findall(r"```\{r([^}]*)\}\n(.*?)```", src, re.S)
    out = []
    for i, (hdr, body) in enumerate(chunks, 1):
        out.append({"chunk": i, "header": hdr.strip(), "code": body,
                    "evaluated": "eval=FALSE" not in hdr.replace(" ", "")})
    return out


def main(path, targets):
    chunks = load_rmd(path)
    session = [c for c in chunks if c["evaluated"]]
    an = RAnalyzer()
    recs = []
    for c in session:
        r = an.analyze(c["code"])
        r["chunk"] = c["chunk"]
        r["calls"] = sorted(r["calls"])
        recs.append(r)
    pos = {c["chunk"]: i + 1 for i, c in enumerate(session)}
    report = {"source": os.path.basename(path), "chunks_total": len(chunks),
              "chunks_evaluated": len(session), "targets": {}, "records": recs}
    fn_names = set().union(*(set(r["calls"]) for r in recs))

    def star_filter(rec, needed):
        # library()/require() can only supply functions (called names);
        # load()/data()/attach() can supply any data name.
        kinds = {x.split(":", 1)[0] for x in rec["star"]}
        if kinds & {"load", "data", "attach"}:
            return bool({n for n in needed if n not in fn_names})
        return bool(needed & fn_names)

    for t in targets:
        p = pos[t]
        cells_sorted, unresolved = slicer.backward_slice(recs, p, star_filter=star_filter)
        sl = [session[i - 1]["chunk"] for i in cells_sorted]
        before = [c["chunk"] for c in session[: p - 1]]
        fn_names = set().union(*(set(r["calls"]) for r in recs))
        data_unresolved = [u for u in unresolved if u.split("?")[0] not in fn_names]
        report["targets"][t] = {"chunks_before": len(before), "slice": sl, "size": len(sl),
                                "not_in_slice": [c for c in before if c not in sl],
                                "unresolved_data_names": data_unresolved,
                                "unresolved_function_names": len(unresolved) - len(data_unresolved)}
        unresolved = data_unresolved
        print(f"target chunk {t}: {len(before)} evaluated chunks before it, static slice {len(sl)}: {sl}")
        print(f"   excluded: {report['targets'][t]['not_in_slice']}")
        print(f"   unresolved data names: {unresolved}")
    with open(os.path.join(HERE, "results", "r_static_aucell.json"), "w") as fh:
        json.dump(report, fh, indent=1)
    return report


if __name__ == "__main__":
    path = sys.argv[1] if len(sys.argv) > 1 else os.path.expanduser(
        "~/Code/AUcell/AUCell/vignettes/AUCell.Rmd")
    main(path, [31, 36, 39, 42])
