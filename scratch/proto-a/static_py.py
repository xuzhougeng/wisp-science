"""Method 2: static definition/use analysis of each cell (Python `ast`).

Produces, per cell, the same record shape as the kernel observer:
  reads    names the cell needs from earlier cells
  binds    names the cell (re)binds or deletes  -> kills earlier definitions
  mutates  names whose existing object the cell may change in place
  dynamic  reasons static analysis could not see everything
  star     modules star-imported (names unknown statically)

Two variants are produced from one pass:
  precise       mutation only for item/attr assignment, aug-assign, and a
                list of well-known mutating methods / inplace=True
  conservative  additionally: any method call on a name, or passing a name
                to any call, counts as a possible in-place mutation
"""
import ast
import builtins

BUILTINS = set(dir(builtins))
MUTATORS = {
    "append", "extend", "insert", "pop", "remove", "clear", "sort", "reverse",
    "update", "setdefault", "popitem", "add", "discard", "difference_update",
    "intersection_update", "symmetric_difference_update", "fill", "resize",
    "put", "itemset", "setflags", "sort_index", "set_index", "reset_index",
}
# module aliases whose calls touch hidden process state
STATEFUL_CALLS = {
    ("plt",): "<plt>",          # pyplot current figure
    ("np", "random"): "<rng>",  # numpy global RNG
    ("random",): "<rng_py>",
    ("os", "chdir"): "<cwd>",
}

RESETS = {"<plt>": {"figure", "close", "clf"}, "<rng>": {"seed"}}


def _attr_chain(node):
    parts = []
    while isinstance(node, ast.Attribute):
        parts.append(node.attr)
        node = node.value
    if isinstance(node, ast.Name):
        parts.append(node.id)
        return list(reversed(parts))
    return None


def _root_name(node):
    while isinstance(node, (ast.Attribute, ast.Subscript, ast.Starred)):
        node = node.value
    return node.id if isinstance(node, ast.Name) else None


class _FreeGlobals(ast.NodeVisitor):
    """Free (global) names read by a function or class body."""

    def __init__(self):
        self.loads, self.local = set(), set()

    def visit_Name(self, node):
        if isinstance(node.ctx, ast.Load):
            self.loads.add(node.id)
        else:
            self.local.add(node.id)

    def visit_arg(self, node):
        self.local.add(node.arg)

    def visit_Global(self, node):
        # `global x` -> x is global for this body; treat later stores as
        # module binds (handled by the caller as a dynamic note).
        self.loads.update(node.names)

    def visit_FunctionDef(self, node):
        self.local.add(node.name)
        self.generic_visit(node)

    visit_AsyncFunctionDef = visit_FunctionDef

    def visit_ClassDef(self, node):
        self.local.add(node.name)
        self.generic_visit(node)

    def free(self):
        return {n for n in self.loads - self.local if n not in BUILTINS}


def _body_free_globals(node):
    v = _FreeGlobals()
    for stmt in node.body:
        v.visit(stmt)
    if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef, ast.Lambda)):
        args = node.args
        for a in args.posonlyargs + args.args + args.kwonlyargs:
            v.local.add(a.arg)
        if args.vararg:
            v.local.add(args.vararg.arg)
        if args.kwarg:
            v.local.add(args.kwarg.arg)
    return v.free()


def _has_global_stmt(node):
    return any(isinstance(n, ast.Global) for n in ast.walk(node))


class StaticState:
    """Cross-cell state a static analyzer can legitimately keep: which names
    are functions/classes (with their free globals) and instance->class."""

    def __init__(self):
        self.callables = {}  # name -> set(free globals)
        self.classes = set()
        self.instance_of = {}  # name -> class name


def analyze_cell(code, state, upto_lineno=None):
    rec = {"reads": set(), "binds": set(), "mutates": set(), "mutates_conservative": set(),
           "dynamic": [], "star": []}
    try:
        tree = ast.parse(code)
    except SyntaxError as exc:
        rec["dynamic"].append(f"syntax error: {exc.msg}")
        return rec
    stmts = tree.body
    if upto_lineno is not None:
        # cell failed at `upto_lineno`: statements starting after it never ran;
        # the failing statement may have partially run -> keep its reads only.
        stmts = [s for s in stmts if s.lineno <= upto_lineno]
    bound_here = set()

    def read(name):
        if name in BUILTINS and name not in state.callables:
            return
        if name not in bound_here:
            rec["reads"].add(name)
        # calling/referencing a known function pulls in its free globals
        if name in state.callables:
            for g in state.callables[name]:
                if g not in bound_here:
                    rec["reads"].add(g)
        if name in state.instance_of:
            cls = state.instance_of[name]
            for g in state.callables.get(cls, ()):
                rec["reads"].add(g)

    def bind(name):
        rec["binds"].add(name)
        bound_here.add(name)
        state.callables.pop(name, None)
        state.instance_of.pop(name, None)

    def mutate(name, conservative_only=False):
        if name is None or name in bound_here:
            return  # building an object this cell created is not a mutation
        rec["mutates_conservative"].add(name)
        if not conservative_only:
            rec["mutates"].add(name)

    def handle_dynamic_call(call):
        fn = call.func
        if isinstance(fn, ast.Name) and fn.id in ("exec", "eval"):
            arg = call.args[0] if call.args else None
            if isinstance(arg, ast.Constant) and isinstance(arg.value, str):
                sub = analyze_cell(arg.value, state)
                for n in sub["reads"]:
                    if n not in bound_here:
                        rec["reads"].add(n)
                for n in sub["binds"]:
                    bind(n)
                rec["mutates"].update(sub["mutates"])
                rec["mutates_conservative"].update(sub["mutates_conservative"])
                rec["dynamic"].extend(sub["dynamic"])
            else:
                rec["dynamic"].append(f"{fn.id}(<non-constant>)")
        if isinstance(fn, ast.Name) and fn.id in ("globals", "vars", "locals"):
            rec["dynamic"].append(f"{fn.id}()")
        if isinstance(fn, ast.Name) and fn.id in ("setattr", "delattr", "__import__"):
            rec["dynamic"].append(fn.id)

    def visit_expr(node):
        skip = set()  # Name nodes that refer to lambda args / comprehension vars
        for sub in ast.walk(node):
            if isinstance(sub, ast.Lambda):
                a = sub.args
                names = {x.arg for x in a.posonlyargs + a.args + a.kwonlyargs}
                skip |= {id(n) for n in ast.walk(sub.body) if isinstance(n, ast.Name) and n.id in names}
            elif isinstance(sub, (ast.ListComp, ast.SetComp, ast.GeneratorExp, ast.DictComp)):
                names = {t.id for g in sub.generators for t in ast.walk(g.target) if isinstance(t, ast.Name)}
                parts = [getattr(sub, "elt", None), getattr(sub, "key", None), getattr(sub, "value", None)]
                parts += [x for g in sub.generators for x in g.ifs]
                parts += [g.iter for g in sub.generators[1:]]
                for p in parts:
                    if p is not None:
                        skip |= {id(n) for n in ast.walk(p) if isinstance(n, ast.Name) and n.id in names}
        for sub in ast.walk(node):
            if isinstance(sub, ast.Name) and isinstance(sub.ctx, ast.Load):
                if id(sub) not in skip:
                    read(sub.id)
            elif isinstance(sub, ast.Call):
                handle_dynamic_call(sub)
                chain = _attr_chain(sub.func)
                if chain:
                    for prefix, pseudo in STATEFUL_CALLS.items():
                        if tuple(chain[: len(prefix)]) == prefix:
                            if chain[-1] in RESETS.get(pseudo, ()):
                                bind(pseudo)  # e.g. plt.figure(): new current figure
                            else:
                                rec["reads"].add(pseudo) if pseudo not in bound_here else None
                                mutate(pseudo)
                if isinstance(sub.func, ast.Attribute):
                    owner = _root_name(sub.func.value)
                    inplace = any(k.arg == "inplace" and isinstance(k.value, ast.Constant)
                                  and k.value.value is True for k in sub.keywords)
                    if owner and (sub.func.attr in MUTATORS or inplace):
                        mutate(owner)
                    elif owner:
                        mutate(owner, conservative_only=True)
                for a in list(sub.args) + [k.value for k in sub.keywords]:
                    n = _root_name(a)
                    if n:
                        mutate(n, conservative_only=True)
            elif isinstance(sub, (ast.Lambda,)):
                pass

    def assign_target(t):
        if isinstance(t, ast.Name):
            bind(t.id)
        elif isinstance(t, (ast.Tuple, ast.List)):
            for e in t.elts:
                assign_target(e)
        elif isinstance(t, ast.Starred):
            assign_target(t.value)
        elif isinstance(t, (ast.Subscript, ast.Attribute)):
            visit_expr(t.value)
            if isinstance(t, ast.Subscript):
                visit_expr(t.slice)
            owner = _root_name(t)
            # globals()["x"] = ... with a constant key
            if (isinstance(t, ast.Subscript) and isinstance(t.value, ast.Call)
                    and isinstance(t.value.func, ast.Name) and t.value.func.id == "globals"
                    and isinstance(t.slice, ast.Constant) and isinstance(t.slice.value, str)):
                bind(t.slice.value)
            elif owner:
                rec["reads"].add(owner) if owner not in bound_here else None
                mutate(owner)

    def visit_stmt(s):
        if isinstance(s, (ast.Import, ast.ImportFrom)):
            for a in s.names:
                if a.name == "*":
                    rec["star"].append(s.module)
                else:
                    bind((a.asname or a.name).split(".")[0])
        elif isinstance(s, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef)):
            for d in s.decorator_list:
                visit_expr(d)
            if isinstance(s, ast.ClassDef):
                for b in s.bases:
                    visit_expr(b)
            else:
                for d in s.args.defaults + [d for d in s.args.kw_defaults if d]:
                    visit_expr(d)
            free = _body_free_globals(s)
            if isinstance(s, ast.ClassDef):
                free = set()
                for item in s.body:
                    if isinstance(item, (ast.FunctionDef, ast.AsyncFunctionDef)):
                        free |= _body_free_globals(item)
            if _has_global_stmt(s):
                rec["dynamic"].append(f"`global` inside {s.name}")
            bind(s.name)
            state.callables[s.name] = free - {s.name}
            if isinstance(s, ast.ClassDef):
                state.classes.add(s.name)
        elif isinstance(s, ast.Assign):
            visit_expr(s.value)
            for t in s.targets:
                assign_target(t)
            if (len(s.targets) == 1 and isinstance(s.targets[0], ast.Name)
                    and isinstance(s.value, ast.Call) and isinstance(s.value.func, ast.Name)
                    and s.value.func.id in state.classes):
                state.instance_of[s.targets[0].id] = s.value.func.id
        elif isinstance(s, ast.AnnAssign):
            if s.value:
                visit_expr(s.value)
            assign_target(s.target)
        elif isinstance(s, ast.AugAssign):
            visit_expr(s.value)
            if isinstance(s.target, ast.Name):
                if s.target.id not in bound_here:
                    read(s.target.id)
                    mutate(s.target.id)  # int += rebinds, list += mutates: no kill
            else:
                assign_target(s.target)
        elif isinstance(s, ast.Delete):
            for t in s.targets:
                if isinstance(t, ast.Name):
                    bind(t.id)
                else:
                    assign_target(t)
        elif isinstance(s, (ast.For, ast.AsyncFor)):
            visit_expr(s.iter)
            assign_target(s.target)
            for b in s.body + s.orelse:
                visit_stmt(b)
        elif isinstance(s, (ast.While, ast.If)):
            visit_expr(s.test)
            for b in s.body + s.orelse:
                visit_stmt(b)
        elif isinstance(s, (ast.With, ast.AsyncWith)):
            for it in s.items:
                visit_expr(it.context_expr)
                if it.optional_vars is not None:
                    assign_target(it.optional_vars)
            for b in s.body:
                visit_stmt(b)
        elif isinstance(s, ast.Try):
            for b in s.body + s.orelse + s.finalbody:
                visit_stmt(b)
            for h in s.handlers:
                if h.name:
                    bind(h.name)
                for b in h.body:
                    visit_stmt(b)
        elif isinstance(s, ast.Global):
            rec["dynamic"].append("module-level global")
        else:
            visit_expr(s)

    for s in stmts:
        visit_stmt(s)
    if "<cwd>" not in rec["binds"]:
        rec["reads"].add("<cwd>")  # every cell may resolve relative paths
    return rec


def analyze_session(cells, error_linenos=None):
    """cells: list of source strings; error_linenos: {index0: lineno or None}
    for cells that failed (kernel reports error_lineno today)."""
    state = StaticState()
    out = []
    for i, code in enumerate(cells):
        upto = None
        if error_linenos and i in error_linenos:
            upto = error_linenos[i]
        rec = analyze_cell(code, state, upto_lineno=upto)
        out.append({k: sorted(v) if isinstance(v, set) else v for k, v in rec.items()})
    return out
