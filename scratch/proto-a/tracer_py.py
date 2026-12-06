"""Method 3: kernel-reported dependencies.

How it would fit `python/kernel_worker.py`: the worker already keeps one
`namespace` dict and runs every cell with `exec(compile(...), namespace)`.
Replacing that dict with `TracingNamespace` (a dict subclass) is enough for
CPython to route every module-level LOAD_NAME/STORE_NAME/DELETE_NAME, and the
LOAD_GLOBAL of functions *defined in the kernel* (their __globals__ is this
namespace), through Python-level __getitem__/__setitem__/__delitem__.
Verified on CPython 3.9, 3.10, 3.11, 3.12 (3.13+ not installed here).
STORE_GLOBAL (`global x; x = ...` inside a function) bypasses __setitem__, so
binds are taken from a before/after snapshot diff instead of the hooks.

Per cell it reports:
  reads    names whose value the cell actually loaded from the namespace
  binds    names added / rebound (identity changed) / deleted
  mutates  names whose object stayed the same but whose content changed,
           including every alias bound to the same object
  unknown  names read whose content could not be fingerprinted within budget
  pseudo   hidden process state read/written (<plt>, <rng>, <cwd>)

Fingerprints:
  L1 (all user names, every cell): id, type, len/shape, column keys.
  L2 (only objects the cell read, lazily at first read): content hash with a
     byte budget; over budget -> sampled hash + "unknown" mark.
"""
import hashlib
import os
import pickle
import sys
import types

import numpy as np

L2_BUDGET_BYTES = 64 * 1024 * 1024
SAMPLE_BYTES = 1024 * 1024


def _is_user_name(name):
    return not (name.startswith("__") and name.endswith("__"))


def l1(value):
    t = type(value)
    if isinstance(value, (types.ModuleType, types.FunctionType, type)):
        return (t.__name__,)
    shape = getattr(value, "shape", None)
    cols = getattr(value, "_cols", None)  # minipd.Frame; pandas: value.columns
    try:
        n = len(value)
    except Exception:
        n = None
    key = (t.__name__, n, tuple(shape) if isinstance(shape, tuple) else None)
    if isinstance(cols, dict):
        key += (tuple(cols), tuple(id(v) for v in cols.values()))
    if isinstance(value, np.ndarray):
        key += (value.__array_interface__["data"][0],)
    return key


def _hash_array(a, h):
    a = np.ascontiguousarray(a)
    if a.dtype == object:
        h.update(pickle.dumps(a.tolist(), protocol=4))
        return True
    buf = a.view(np.uint8).reshape(-1) if a.size else np.zeros(0, np.uint8)
    h.update(str((a.dtype.str, a.shape)).encode())
    if buf.nbytes <= L2_BUDGET_BYTES:
        h.update(memoryview(buf))
        return True
    step = max(1, buf.nbytes // SAMPLE_BYTES)
    h.update(memoryview(np.ascontiguousarray(buf[::step])))
    return False  # sampled: a single-element write may be missed


MAX_DEPTH = 6
MAX_NODES = 200_000


def _deep(v, h, depth, count):
    """Structural content hash for containers and plain objects."""
    count[0] += 1
    if depth > MAX_DEPTH or count[0] > MAX_NODES:
        h.update(b"<cut>")
        return False
    if v is None or isinstance(v, (bool, int, float, complex, str, bytes)):
        h.update(repr(v).encode()[:4096] if not isinstance(v, bytes) else v[:4096])
        return True
    if isinstance(v, np.ndarray):
        return _hash_array(v, h)
    if isinstance(v, (types.ModuleType, types.FunctionType, type, types.MethodType,
                      types.BuiltinFunctionType)):
        h.update(f"<{type(v).__name__}:{id(v)}>".encode())
        return True
    h.update(type(v).__name__.encode())
    ok = True
    if isinstance(v, dict):
        for k, x in v.items():
            ok &= _deep(k, h, depth + 1, count)
            ok &= _deep(x, h, depth + 1, count)
        return ok
    if isinstance(v, (list, tuple, set, frozenset)):
        items = sorted(v, key=repr) if isinstance(v, (set, frozenset)) else v
        for x in items:
            ok &= _deep(x, h, depth + 1, count)
        return ok
    cols = getattr(v, "_cols", None)
    if isinstance(cols, dict):
        return _deep(cols, h, depth + 1, count)
    d = getattr(v, "__dict__", None)
    if isinstance(d, dict):
        return _deep(d, h, depth + 1, count)
    try:
        data = pickle.dumps(v, protocol=4)
        h.update(data[:L2_BUDGET_BYTES])
        return len(data) <= L2_BUDGET_BYTES
    except Exception:
        return False


def l2(value):
    """(digest, complete) or (None, False) when the type is not hashable."""
    h = hashlib.blake2b(digest_size=16)
    try:
        if isinstance(value, (types.ModuleType, types.FunctionType, type, types.MethodType)):
            return ("code-object", True)
        if isinstance(value, np.ndarray):
            ok = _hash_array(value, h)
            return (h.hexdigest(), ok)
        cols = getattr(value, "_cols", None)
        if isinstance(cols, dict):  # pandas would use pd.util.hash_pandas_object
            ok = True
            for k, v in cols.items():
                h.update(str(k).encode())
                ok &= _hash_array(np.asarray(v), h)
            return (h.hexdigest(), ok)
        ok = _deep(value, h, 0, [0])
        return (h.hexdigest(), ok)
    except Exception:
        return (None, False)


class TracingNamespace(dict):
    __slots__ = ("active", "reads", "misses", "before_l2", "deep", "stored")

    def __init__(self, *a, **k):
        super().__init__(*a, **k)
        self.active = False
        self.reads = set()
        self.misses = set()
        self.before_l2 = {}
        self.deep = True
        self.stored = set()

    def __setitem__(self, key, value):
        if self.active:
            self.stored.add(key)
        dict.__setitem__(self, key, value)

    def __delitem__(self, key):
        if self.active:
            self.stored.add(key)
        dict.__delitem__(self, key)

    def __getitem__(self, key):
        if self.active and key not in self.reads and key not in self.stored:
            try:
                value = dict.__getitem__(self, key)
            except KeyError:
                self.misses.add(key)  # builtins, or a NameError
                raise
            self.reads.add(key)
            if self.deep and id(value) not in self.before_l2:
                self.before_l2[id(value)] = (value, l2(value))
            return value
        return dict.__getitem__(self, key)


# ---- hidden process state adapters ------------------------------------------
def _plt_state():
    m = sys.modules.get("miniplot") or sys.modules.get("matplotlib.pyplot")
    if m is None:
        return None
    cur = getattr(m, "_current", None)
    if cur is not None:  # miniplot: (identity, version)
        return (id(cur), len(cur.ops))
    try:  # matplotlib: figure numbers + artist count of the current figure
        figs = m.get_fignums()
        fig = m.gcf() if figs else None
        return (id(fig), (tuple(figs), len(fig.get_children()) if fig else 0, getattr(fig, "stale", None)))
    except Exception:
        return None


def _rng_state():
    np_ = sys.modules.get("numpy")
    if np_ is None:
        return None
    s = np_.random.get_state()
    return (None, (hashlib.blake2b(s[1].tobytes(), digest_size=8).hexdigest(), s[2]))


def _cwd_state():
    return (os.getcwd(), None)


# each adapter returns (identity, version): identity change = rebind (kills
# the earlier state, e.g. plt.figure()), version change = in-place mutation.
PSEUDO = {"<plt>": _plt_state, "<rng>": _rng_state, "<cwd>": _cwd_state}
STATEFUL_MODULES = {"miniplot": "<plt>", "matplotlib.pyplot": "<plt>"}


class Observer:
    def __init__(self, namespace: TracingNamespace, deep=True):
        self.ns = namespace
        self.ns.deep = deep
        self.deep = deep

    def _snapshot(self):
        snap = {}
        for k, v in (self.ns.items() if isinstance(self.ns, _NSView) else dict.items(self.ns)):
            if _is_user_name(k):
                snap[k] = (id(v), l1(v))
        return snap

    def begin(self):
        self.before = self._snapshot()
        self.pseudo_before = {k: f() for k, f in PSEUDO.items()}
        self.ns.reads = set()
        self.ns.misses = set()
        self.ns.before_l2 = {}
        self.ns.stored = set()
        self.ns.active = True

    def finish(self):
        self.ns.active = False
        after = self._snapshot()
        reads = {k for k in self.ns.reads if _is_user_name(k)}
        binds, mutates, unknown = set(), set(), set()
        for k in set(self.before) | set(after):
            b, a = self.before.get(k), after.get(k)
            if b is None or a is None or b[0] != a[0]:
                binds.add(k)
            elif b[1] != a[1]:
                mutates.add(k)
        changed_ids = {after[k][0] for k in mutates}
        if self.deep:
            for oid, (value, (digest, complete)) in self.ns.before_l2.items():
                now, ok_now = l2(value)
                if digest is None:
                    continue
                if now != digest:
                    changed_ids.add(oid)
                elif not (complete and ok_now):
                    changed_ids.add(("unknown", oid))
        unknown_ids = {x[1] for x in changed_ids if isinstance(x, tuple)}
        changed_ids = {x for x in changed_ids if not isinstance(x, tuple)}
        # alias propagation: every name bound to a changed object
        for k, (oid, _) in after.items():
            if k in binds:
                continue
            if oid in changed_ids:
                mutates.add(k)
            elif oid in unknown_ids:
                unknown.add(k)
        pseudo_r, pseudo_w = set(), set()
        for k in reads:
            v = self.ns.get(k) if isinstance(self.ns, _NSView) else dict.get(self.ns, k)
            if isinstance(v, types.ModuleType) and v.__name__ in STATEFUL_MODULES:
                pseudo_r.add(STATEFUL_MODULES[v.__name__])
        pseudo_b = set()
        for k, f in PSEUDO.items():
            before, now = self.pseudo_before[k], f()
            if now == before:
                continue
            if before is None or now is None or before[0] != now[0]:
                pseudo_b.add(k)
                pseudo_r.discard(k)
            else:
                pseudo_w.add(k)
                pseudo_r.add(k)  # consuming RNG / drawing depends on prior state
        pseudo_r.add("<cwd>")  # every cell may resolve relative paths
        return {
            "reads": sorted(reads | pseudo_r),
            "binds": sorted(binds | pseudo_b),
            "mutates": sorted(mutates | pseudo_w),
            "unknown": sorted(unknown),
            "misses": sorted(m for m in self.ns.misses if _is_user_name(m)),
        }


# ---- "lite" observer: no per-access hook ------------------------------------
DYNAMIC_NAMES = {"exec", "eval", "globals", "vars", "locals", "__import__", "compile"}


def _code_names(code, acc):
    acc.update(code.co_names)
    for c in code.co_consts:
        if isinstance(c, types.CodeType):
            _code_names(c, acc)
    return acc


def candidate_reads(code, ns):
    """Names the cell may read: its bytecode names, closed over the code of
    kernel-defined functions/classes/instances it references (call-time
    global reads). Over-approximates (attribute names that collide with a
    variable name also count), never under-approximates without exec/eval."""
    names = _code_names(code, set())
    seen_objs = set()
    frontier = [n for n in names if n in ns]
    while frontier:
        n = frontier.pop()
        v = dict.get(ns, n)
        objs = [v]
        if not isinstance(v, (type, types.FunctionType)) and isinstance(getattr(type(v), "__dict__", None), types.MappingProxyType) \
                and getattr(type(v), "__module__", None) == ns.get("__name__"):
            objs.append(type(v))
        for o in objs:
            if id(o) in seen_objs:
                continue
            seen_objs.add(id(o))
            codes = []
            if isinstance(o, types.FunctionType) and o.__globals__ is ns:
                codes.append(o.__code__)
            elif isinstance(o, type) and o.__module__ == ns.get("__name__"):
                for attr in vars(o).values():
                    f = getattr(attr, "__func__", attr)
                    if isinstance(f, types.FunctionType) and f.__globals__ is ns:
                        codes.append(f.__code__)
            for c in codes:
                new = _code_names(c, set()) - names
                names |= new
                frontier.extend(x for x in new if x in ns)
    return names


class LiteObserver(Observer):
    """Plain-dict execution; reads from bytecode, writes from snapshot diff.
    Cells whose bytecode mentions exec/eval/globals()... should be run with
    the traced namespace instead (the caller decides; see needs_tracing)."""

    def __init__(self, namespace, deep=True):
        self.ns = namespace
        self.deep = deep

    @staticmethod
    def needs_tracing(code):
        return bool(_code_names(code, set()) & DYNAMIC_NAMES)

    def begin(self, code=None):
        if not hasattr(self, "dynamic_reads"):
            self.dynamic_reads = set()
        self.before = self._snapshot()
        self.pseudo_before = {k: f() for k, f in PSEUDO.items()}
        cands = candidate_reads(code, self.ns) if code is not None else set()
        self.cands = {n for n in cands if n in self.ns and _is_user_name(n)}
        self.before_l2 = {}
        if self.deep:
            for n in self.cands:
                v = dict.__getitem__(self.ns, n)
                if id(v) not in self.before_l2:
                    self.before_l2[id(v)] = (v, l2(v))

    def finish(self):
        # reuse Observer.finish by faking the traced fields
        class _Shim:
            pass
        real_ns = self.ns
        shim = _Shim()
        dyn = {n for n in self.dynamic_reads if _is_user_name(n)}
        for n in dyn - self.cands:  # dynamically read objects: hash now (may be late)
            if n in self.ns and self.deep:
                v = dict.__getitem__(self.ns, n)
                self.before_l2.setdefault(id(v), (v, l2(v)))
        shim.reads, shim.misses, shim.before_l2 = self.cands | dyn, set(), self.before_l2
        self.ns = _NSView(real_ns, shim)
        try:
            return Observer.finish(self)
        finally:
            self.ns = real_ns


class _NSView(dict):
    """Lets Observer.finish read from a plain dict plus lite read set."""

    def __init__(self, ns, shim):
        super().__init__()
        self._ns, self.reads, self.misses, self.before_l2 = ns, shim.reads, shim.misses, shim.before_l2
        self.active = False

    def items(self):
        return self._ns.items()

    def get(self, k, d=None):
        return self._ns.get(k, d)

    def __iter__(self):
        return iter(self._ns)


# ---- lite mode: observe dynamic access through wrapped builtins --------------
import builtins as _builtins
from collections.abc import MutableMapping as _MM


class _GlobalsProxy(_MM):
    """What globals()/vars() return in lite mode when called at kernel level:
    forwards to the real namespace and records the keys it touches."""

    def __init__(self, ns, sink):
        self._ns, self._sink = ns, sink

    def __getitem__(self, k):
        self._sink.add(k)
        return self._ns[k]

    def __setitem__(self, k, v):
        self._ns[k] = v

    def __delitem__(self, k):
        del self._ns[k]

    def __iter__(self):
        return iter(self._ns)

    def __len__(self):
        return len(self._ns)


def make_lite_builtins(ns, sink):
    real_exec, real_eval = _builtins.exec, _builtins.eval

    def _unwrap(g):
        return g._ns if isinstance(g, _GlobalsProxy) else g

    def _note_source(src, mode):
        if isinstance(src, (str, bytes)):
            try:
                code = compile(src, "<dynamic>", mode)
            except SyntaxError:
                return
        elif isinstance(src, types.CodeType):
            code = src
        else:
            return
        names = candidate_reads(code, ns)
        sink.update(n for n in names if n in ns)

    def _call(real, mode, src, g, l):
        g, l = _unwrap(g), _unwrap(l)
        frame = sys._getframe(2)
        if g is None:
            g, l = frame.f_globals, frame.f_locals if l is None else l
        if g is ns:
            _note_source(src, mode)
        return real(src, g, l) if l is not None else real(src, g)

    def exec_(src, globals=None, locals=None, *a, **k):  # noqa: A002
        return _call(real_exec, "exec", src, globals, locals)

    def eval_(src, globals=None, locals=None):  # noqa: A002
        return _call(real_eval, "eval", src, globals, locals)

    def globals_():
        g = sys._getframe(1).f_globals
        return _GlobalsProxy(g, sink) if g is ns else g

    def vars_(*obj):
        if obj:
            return _builtins.vars(*obj)
        f = sys._getframe(1)
        return _GlobalsProxy(ns, sink) if f.f_locals is ns else f.f_locals

    b = dict(_builtins.__dict__)
    b.update(exec=exec_, eval=eval_, globals=globals_, vars=vars_)
    return b
