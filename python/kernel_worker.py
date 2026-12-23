#!/usr/bin/env python3
"""Wisp kernel worker — persistent Python execution over a JSON-per-line
stdin/stdout protocol.

Ready:    {"type": "ready", "protocol": 1, "language": "python", ...}
Request:  {"type": "execute", "id": "<uuid>", "code": "<python source>"}
Inspect:  {"type": "inspect", "id": "<uuid>"}
Streamed: {"type": "stdout_chunk", "id": "<uuid>", "data": "<text>"}
Response: {"type": "result", "id": "<uuid>", "stdout": "...", "stderr": "...",
           "error": null|"<traceback>", "interrupted": false,
           "trace": {"error_lineno": null, "error_call": null},
           "usage": {"wall_s": 0.0, "cpu_s": 0.0, "rss_kb": 0},
           "files_written": ["<path>", ...],  # omitted if unobserved/truncated
           "files_written_base": "project",  # present for configured relative reports
           "files_read": ["<path>", ...],  # project-relative; omitted if unobserved
           "plots": ["<base64 png>", ...],  # omitted when the cell drew nothing
           "environment": {"language": "python", "version": "...", "platform": "...",
                           "packages": [{"name": "...", "version": "..."}]},
                                            # omitted if it could not be listed
           "session": {"call": "<id of this call>", "complete": true,
                       "uses": [{"name": "adata", "calls": ["<id>", ...],
                                 "complete": true}],
                       "sets": ["<name>", ...]}}
                                            # omitted if it could not be told

`session` names what the cell took from the session's memory and which
earlier calls made it or may have changed it; see `_SessionNames`.

`files_written` lists the files this cell actually changed, not the ones it
opened for writing; see `_WriteObserver`. `files_read` lists the project files
it opened for reading, whatever its code calls them; see `_note_read`.

This is a Windows-friendly port of the upstream wisp-science
`kernels/kernel_worker.py`: the POSIX-only `resource`, `/proc`, and
delivered-SIGINT discipline are dropped. RSS comes from `psutil` when
installed (else 0). Per-cell interrupt is not supported in this MVP —
long-running cells block until they return.
"""

import ast
import base64
import builtins
from collections import deque
import dis
import functools
import io
import json
import os
import stat
import sys
import time
import traceback
import types
import uuid

MAX_OUTPUT_SIZE = 1024 * 1024  # 1 MB head cap on stdout/stderr
MAX_OBJECTS = 200
MAX_NAME_SIZE = 256
MAX_META_SIZE = 160
MAX_LINECACHE_CELLS = 64
MAX_LINECACHE_BYTES = 8 * 1024 * 1024
MAX_CODE_SIZE = 1024 * 1024
MAX_CODE_LINES = 20_000
MAX_REQUEST_SIZE = 8 * 1024 * 1024
# Cap on actual, project-eligible changes reported per cell. Exceeding it
# omits the field entirely: a truncated list would look authoritative while
# being wrong. Candidate intent has a separate, larger memory guard so paths
# later proven unchanged do not consume this semantic cap.
MAX_REPORTED_WRITES = 512
MAX_OBSERVED_WRITE_CANDIDATES = 4096
MAX_OBSERVED_WRITE_PATH_BYTES = 4 * 1024 * 1024
# Project files a cell is said to have read. Past it the field is omitted: the
# host then goes by the paths the code spells out, as it did before.
MAX_REPORTED_READS = 512
# Different paths a cell may open for reading, inside the project or not, before
# the worker stops keeping track and reports no reads for it.
MAX_OBSERVED_READ_PATHS = 50000
MAX_PLOTS_PER_CELL = 8
# Names a call is said to use or set, and earlier calls named for one of them.
# Past either, the report says it is not complete.
MAX_SESSION_NAMES = 64
# Code objects of the session's own functions that are read for the names one
# cell takes through them, and how many names that may come to.
MAX_FOLLOWED_CODE = 256
MAX_FOLLOWED_NAMES = 1024
MAX_SESSION_CALLS = 32
_WRITE_FLAGS = (
    os.O_WRONLY | os.O_RDWR | os.O_APPEND | os.O_CREAT | os.O_TRUNC
)

# Force a non-interactive matplotlib backend before matplotlib is ever imported.
# Without this, generated plotting code (plt.show(), scanpy sc.pl.*) selects the
# platform GUI backend (MacOSX/Tk/Qt) and plt.show() opens a window that BLOCKS
# the kernel until the user closes it, stalling the whole analysis (issue #37).
# Figures are meant to be surfaced via savefig, never a GUI window.
os.environ["MPLBACKEND"] = "Agg"


def _open_has_write_intent(mode, flags) -> bool:
    if isinstance(mode, str) and any(ch in mode for ch in "wax+"):
        return True
    if isinstance(flags, int) and flags & _WRITE_FLAGS:
        return True
    return False


def _file_state(path):
    """`(size, mtime_ns)` of a regular file, or None when it is not one.

    Sampled twice per candidate path — once when the audit event fires and
    once after the cell — so an unchanged pair proves the bytes never moved.
    """
    try:
        info = os.stat(path)
    except Exception:
        return None
    if not stat.S_ISREG(info.st_mode):
        return None
    return (info.st_size, info.st_mtime_ns)


def _is_bytecode_cache(path) -> bool:
    """True for anything under a `__pycache__` directory.

    Importing a project-local module writes bytecode through `os.replace`,
    which the hook sees. The host discards those paths anyway (its workspace
    snapshot skips the directory), but they used to consume the report cap
    first, so a cell that imported enough modules lost its real outputs.
    Separators are normalized only on Windows: on Unix a literal `\\` is a
    legal filename character.
    """
    normalized = path.replace("\\", "/") if os.name == "nt" else path
    return "__pycache__" in normalized.split("/")[:-1]


def _path_components(path):
    """Split an OS-native relative path without rewriting Unix backslashes."""
    normalized = path.replace(os.altsep, os.sep) if os.altsep else path
    return [part for part in normalized.split(os.sep) if part not in ("", ".")]


class _WriteObserver:
    """Collect the paths this interpreter changed during one cell.

    Audit hooks cannot be unregistered, so per-cell collection is toggled
    with begin() / finish(). The hook body is wrapped in a broad
    try/except and returns immediately while collection is off: a raise
    would propagate into arbitrary user code, including C-extension I/O.

    The `open` audit event carries write *intent*, not proof of a write, and
    it fires before the OS call completes. So each candidate's pre-open state
    is sampled when the event arrives and compared again in finish(): a cell
    that opens a file `'r+'` or `'a'` and writes nothing must not be credited
    with it (`h5py.File(p, "a")` is the idiomatic way to open a store you
    then only read).
    """

    def __init__(self):
        self._active = False
        self._paths = []
        self._before = {}
        self._relative = {}
        self._path_bytes = 0
        self._truncated = False
        self._project_root = None
        self._skip_dirs = frozenset()
        self._read_skip_dirs = frozenset()
        self._own_roots = ()
        self._reads = []
        self._read_seen = set()
        self._reads_truncated = False
        self._last_reads = None

    @staticmethod
    def _directory_names(names, label):
        if not isinstance(names, list):
            raise ValueError("write scope %s must be a list" % label)
        cleaned = []
        for name in names:
            if (
                not isinstance(name, str)
                or not name
                or name in (".", "..")
                or "/" in name
                or "\\" in name
            ):
                raise ValueError("write scope %s contains an invalid name" % label)
            cleaned.append(name)
        return frozenset(cleaned)

    def configure(self, root, skip_dirs, read_skip_dirs=None):
        """Set the host-owned project boundary used by subsequent cells.

        `read_skip_dirs` are the folders whose files are not reported as read.
        Left out, they are the ones that are not reported as written.
        """
        if self._active:
            raise ValueError("cannot configure write scope during a cell")
        if not isinstance(root, str) or not root:
            raise ValueError("write scope root must be a non-empty string")
        cleaned = self._directory_names(skip_dirs, "skip_dirs")
        read_cleaned = (
            cleaned if read_skip_dirs is None
            else self._directory_names(read_skip_dirs, "read_skip_dirs")
        )
        project_root = os.path.realpath(os.path.abspath(root))
        if not os.path.isdir(project_root):
            raise ValueError("write scope root is not an existing directory")
        self._project_root = project_root
        self._skip_dirs = cleaned
        self._read_skip_dirs = read_cleaned
        self._own_roots = _interpreter_roots(project_root)

    @property
    def report_base(self):
        return "project" if self._project_root is not None else None

    def begin(self):
        self._active = True
        self._paths = []
        self._before = {}
        self._relative = {}
        self._path_bytes = 0
        self._truncated = False
        self._reads = []
        self._read_seen = set()
        self._reads_truncated = False
        self._last_reads = None

    def finish(self):
        self._active = False
        self._last_reads = None
        if self._truncated:
            self._finish_reads(None)
            self._reset_cell()
            return None
        out = []
        changed = set()
        for path in self._paths:
            try:
                after = _file_state(path)
                # Gone or never created (a failed open fires the event too),
                # or byte-for-byte the file we saw before the open.
                if after is None or after == self._before[path]:
                    continue
                out.append(self._relative.get(path, path))
                changed.add(path)
                if len(out) > MAX_REPORTED_WRITES:
                    self._finish_reads(None)
                    self._reset_cell()
                    return None
            except Exception:
                pass
        self._finish_reads(changed)
        self._reset_cell()
        return out

    def _finish_reads(self, changed):
        """Keep what the cell read for `reads`. `changed` are the files it
        also wrote, which the host follows by what the code says; `None` when
        nobody knows which those are."""
        if self._project_root is None or self._reads_truncated or changed is None:
            return
        self._last_reads = [
            relative for resolved, relative in self._reads if resolved not in changed
        ]

    def reads(self):
        """The project files the last cell opened for reading and did not
        write, or None when that could not be observed completely."""
        return self._last_reads

    def _reset_cell(self):
        self._paths = []
        self._before = {}
        self._relative = {}
        self._path_bytes = 0
        self._reads = []
        self._read_seen = set()

    def _project_relative(self, resolved, skip_dirs=None):
        if self._project_root is None:
            return None
        if skip_dirs is None:
            skip_dirs = self._skip_dirs
        candidate = os.path.realpath(resolved)
        try:
            common = os.path.commonpath([self._project_root, candidate])
        except (OSError, ValueError):
            return False
        if os.path.normcase(common) != os.path.normcase(self._project_root):
            return False
        relative = os.path.relpath(candidate, self._project_root)
        if relative in ("", "."):
            return False
        components = _path_components(relative)
        if any(name in skip_dirs for name in components[:-1]):
            return False
        return "/".join(components)

    def _note_read(self, path):
        """A file of the project that the cell opens for reading.

        The paths a cell's code spells out say nothing of `open(path)` with a
        path that an earlier cell set, or of the files a loop goes through.
        What is opened for reading is what was read, so it is reported whatever
        the code calls it. A file the cell opened for writing first is its own
        and no input, and the interpreter's own files are its environment,
        which the environment report names.
        """
        if (
            not self._active
            or self._reads_truncated
            or self._project_root is None
        ):
            return
        try:
            resolved = os.path.abspath(os.fspath(path))
            if isinstance(resolved, bytes):
                resolved = os.fsdecode(resolved)
            resolved.encode("utf-8", "strict")
        except Exception:
            return
        if resolved in self._read_seen:
            return
        # Imports open thousands of these: told apart before anything is asked
        # of the file system.
        if resolved.startswith(self._own_roots):
            return
        if len(self._read_seen) >= MAX_OBSERVED_READ_PATHS:
            self._reads_truncated = True
            return
        self._read_seen.add(resolved)
        if resolved.endswith(".pyc"):
            # A module of the project that was imported from its bytecode ran
            # as its source says: the cache is checked against the source.
            try:
                import importlib.util

                resolved = os.path.abspath(importlib.util.source_from_cache(resolved))
            except Exception:
                return
            if resolved in self._read_seen:
                return
            self._read_seen.add(resolved)
        real = os.path.realpath(resolved)
        if real != resolved:
            if real in self._read_seen or real.startswith(self._own_roots):
                return
            self._read_seen.add(real)
        if real in self._before:
            return
        relative = self._project_relative(real, self._read_skip_dirs)
        if not relative:
            return
        if _file_state(real) is None:
            # Not there, or no regular file: nothing was read.
            return
        if len(self._reads) >= MAX_REPORTED_READS:
            self._reads_truncated = True
            return
        self._reads.append((real, relative))

    def library_open(self, path, mode):
        """A file that a library opens without Python's `open`, as h5py does:
        for reading with mode `r`, else with the intent to write."""
        try:
            if not self._active or not isinstance(path, (str, bytes, os.PathLike)):
                return
            if mode == "r":
                self._note_read(path)
            else:
                self._note(path)
        except Exception:
            return

    def _note(self, path):
        if not self._active or self._truncated:
            return
        try:
            resolved = os.path.abspath(os.fspath(path))
            if isinstance(resolved, bytes):
                resolved = os.fsdecode(resolved)
            # The path must survive the JSON protocol: bytes are not
            # serializable at all, and surrogate escapes from undecodable
            # filenames are rejected by the host's strict JSON parser.
            # Skip such paths — the host's snapshot inference still covers
            # them, and skipping can never suppress it (reports only add).
            resolved.encode("utf-8", "strict")
        except Exception:
            return
        if self._project_root is not None:
            resolved = os.path.realpath(resolved)
        relative = self._project_relative(resolved)
        if relative is False:
            return
        if relative is None and _is_bytecode_cache(resolved):
            return
        if resolved in self._before:
            return
        encoded_bytes = len(resolved.encode("utf-8"))
        if (
            len(self._paths) >= MAX_OBSERVED_WRITE_CANDIDATES
            or self._path_bytes + encoded_bytes > MAX_OBSERVED_WRITE_PATH_BYTES
        ):
            self._truncated = True
            return
        self._before[resolved] = _file_state(resolved)
        self._paths.append(resolved)
        self._path_bytes += encoded_bytes
        if relative is not None:
            self._relative[resolved] = relative

    def hook(self, event, args):
        try:
            if not self._active or self._truncated:
                return
            if event == "open":
                path = args[0] if args else None
                mode = args[1] if len(args) > 1 else None
                flags = args[2] if len(args) > 2 else None
                if path is None:
                    return
                if _open_has_write_intent(mode, flags):
                    self._note(path)
                else:
                    self._note_read(path)
            elif event in ("os.rename", "os.replace") and len(args) > 1:
                self._note(args[1])
        except Exception:
            return


def _interpreter_roots(project_root):
    """Where this interpreter and its packages live, each with a trailing
    separator, for `str.startswith`. A file under one of them is part of the
    environment, also when the environment sits inside the project folder.
    A folder that holds the project itself is left out, or nothing of the
    project would ever count as read."""
    candidates = [
        sys.prefix, sys.exec_prefix,
        getattr(sys, "base_prefix", None), getattr(sys, "base_exec_prefix", None),
    ]
    try:
        import sysconfig

        candidates.extend(sysconfig.get_paths().values())
    except Exception:
        pass
    try:
        import site

        candidates.extend(site.getsitepackages())
        candidates.append(site.getusersitepackages())
    except Exception:
        pass
    project = project_root.rstrip(os.sep) + os.sep
    roots = set()
    for candidate in candidates:
        if not isinstance(candidate, str) or not candidate:
            continue
        for spelled in (os.path.abspath(candidate), os.path.realpath(candidate)):
            root = spelled.rstrip(os.sep) + os.sep
            if not project.startswith(root):
                roots.add(root)
    return tuple(sorted(roots))


_WRITE_OBSERVER = _WriteObserver()


def _observe_h5py() -> None:
    """Tell the observer which HDF5 files are opened. h5py opens them in its
    own compiled code, where no audit event is raised, and `.h5ad`, `.h5` and
    `.loom` are what single-cell work reads most."""
    module = sys.modules.get("h5py")
    file_class = getattr(module, "File", None) if module is not None else None
    if not isinstance(file_class, type) or file_class.__dict__.get("_wisp_observed"):
        return
    original = file_class.__dict__.get("__init__")
    if not callable(original):
        return
    try:
        import inspect

        default = inspect.signature(original).parameters["mode"].default
        if default is inspect.Parameter.empty:
            default = None
    except Exception:
        # Older h5py opens for reading and writing when no mode is given.
        default = None

    import functools

    @functools.wraps(original)
    def observed(self, *args, **kwargs):
        try:
            name = args[0] if args else kwargs.get("name")
            mode = args[1] if len(args) > 1 else kwargs.get("mode", default)
            _WRITE_OBSERVER.library_open(name, mode)
        except Exception:
            pass
        return original(self, *args, **kwargs)

    try:
        file_class.__init__ = observed
        file_class._wisp_observed = True
    except Exception:
        pass


def _neutralize_pyplot_show() -> None:
    """Belt-and-suspenders: make plt.show() a no-op so code that explicitly
    forces a GUI backend (matplotlib.use("MacOSX")) still can't block the kernel."""
    plt = sys.modules.get("matplotlib.pyplot")
    show = getattr(plt, "show", None) if plt is not None else None
    if show is None or getattr(show, "_wisp_noop", False):
        return

    def _noop_show(*_a, **_k):  # ponytail: figures go to savefig, not a GUI
        return None

    _noop_show._wisp_noop = True
    plt.show = _noop_show


def _collect_plots():
    """Base64 PNGs of the matplotlib figures a cell left open, oldest first.

    Notebook semantics: figures are harvested and closed at the end of every
    cell, so the next cell starts fresh and nothing is reported twice. Empty
    figures (a bare `plt.figure()`) are skipped. Never raises — plot capture
    is a courtesy, not a reason to lose the cell's result.
    """
    plt = sys.modules.get("matplotlib.pyplot")
    if plt is None:
        return []
    out = []
    try:
        for num in plt.get_fignums()[:MAX_PLOTS_PER_CELL]:
            fig = plt.figure(num)
            if not fig.get_axes():
                continue
            buf = io.BytesIO()
            fig.savefig(buf, format="png")
            out.append(base64.b64encode(buf.getvalue()).decode("ascii"))
    except Exception:
        pass
    finally:
        try:
            plt.close("all")
        except Exception:
            pass
    return out


def _try_psutil_rss_kb() -> int:
    try:
        import psutil  # type: ignore

        return int(psutil.Process().memory_info().rss // 1024)
    except Exception:
        return 0


class _CappedStream(io.StringIO):
    """StringIO with a hard byte cap; reports dropped bytes on read-out."""

    CAP = MAX_OUTPUT_SIZE - 256

    def __init__(self):
        super().__init__()
        self._buffered = 0
        self._dropped = 0

    def write(self, s):
        n = len(s.encode("utf-8", "surrogatepass"))
        if self._buffered >= self.CAP:
            self._dropped += n
            return len(s)
        remaining = self.CAP - self._buffered
        if n <= remaining:
            self._buffered += n
            return super().write(s)
        head = s.encode("utf-8", "surrogatepass")[:remaining].decode("utf-8", "ignore")
        self._buffered = self.CAP
        self._dropped = n - remaining
        super().write(head)
        return len(s)

    def getvalue(self):
        v = super().getvalue()
        if self._dropped:
            return v + f"\n...(buffer capped at {self.CAP // 1024} KB; {self._dropped} further bytes dropped)\n"
        return v


class _StreamingStdout(_CappedStream):
    """Write-through stdout: captures to a buffer AND streams each write as a
    `stdout_chunk` JSON line on the protocol-out pipe."""

    STREAM_CAP = 10 * 1024 * 1024

    def __init__(self, protocol_out, lock, request_id):
        super().__init__()
        self._streamed = 0
        self._protocol_out = protocol_out
        self._lock = lock
        self._request_id = request_id
        self._active = True

    def write(self, s):
        if s and self._active and self._streamed < self.STREAM_CAP:
            try:
                n = len(s.encode("utf-8", "surrogatepass"))
                remaining = self.STREAM_CAP - self._streamed
                payload = s if n <= remaining else s.encode("utf-8", "surrogatepass")[:remaining].decode("utf-8", "ignore")
                self._streamed += min(n, remaining)
                line = json.dumps({"type": "stdout_chunk", "id": self._request_id, "data": payload}) + "\n"
                with self._lock:
                    self._protocol_out.write(line)
                    self._protocol_out.flush()
            except Exception:
                pass
        return super().write(s)


_SCOPES = (
    ast.FunctionDef, ast.AsyncFunctionDef, ast.Lambda, ast.ClassDef,
    ast.ListComp, ast.SetComp, ast.DictComp, ast.GeneratorExp,
)


def _bound_by_import(node):
    return [
        alias.asname or alias.name.split(".")[0]
        for alias in node.names
        if alias.name != "*"
    ]


def _taken_from_outside(scope):
    """Names a function, lambda, class body or comprehension reads without
    binding them itself, in the order it reads them.

    A name a function assigns anywhere is its own for the whole function,
    unless it declares the name global.
    """
    own, declared, read = set(), set(), []
    arguments = getattr(scope, "args", None)
    if isinstance(arguments, ast.arguments):
        for argument in (
            arguments.posonlyargs + arguments.args + arguments.kwonlyargs
            + [arguments.vararg, arguments.kwarg]
        ):
            if argument is not None:
                own.add(argument.arg)

    def walk(node):
        for child in ast.iter_child_nodes(node):
            if isinstance(child, _SCOPES):
                if hasattr(child, "name"):
                    own.add(child.name)
                read.extend(_taken_from_outside(child))
            elif isinstance(child, (ast.Global, ast.Nonlocal)):
                declared.update(child.names)
            elif isinstance(child, ast.Name):
                if isinstance(child.ctx, ast.Load):
                    read.append(child.id)
                else:
                    own.add(child.id)
            elif isinstance(child, (ast.Import, ast.ImportFrom)):
                own.update(_bound_by_import(child))
            else:
                if isinstance(child, ast.ExceptHandler) and child.name:
                    own.add(child.name)
                walk(child)

    walk(scope)
    own -= declared
    return [name for name in read if name not in own]


class _CellNames(ast.NodeVisitor):
    """Names a cell reads before it binds them itself: what it takes from the
    session. Statements are followed in the order they run, so `x = x + 1`
    reads `x` and `x = 1; print(x)` does not.

    A name is rather listed once too often than missed: a call that is named
    for an object it did not need is only one step more to look at.
    """

    def __init__(self, behind=None):
        self.bound = set()
        self.read = []
        # Asked for the names that reading a name reads as well.
        self.behind = behind

    def _read(self, name):
        if name in self.bound or name in self.read:
            return
        self.read.append(name)
        if self.behind is not None:
            for inner in self.behind(name):
                self._read(inner)

    def visit_Name(self, node):
        if isinstance(node.ctx, ast.Load):
            self._read(node.id)
        elif isinstance(node.ctx, ast.Store):
            self.bound.add(node.id)
        else:
            self.bound.discard(node.id)

    def visit_Assign(self, node):
        self.visit(node.value)
        for target in node.targets:
            self.visit(target)

    def visit_AugAssign(self, node):
        if isinstance(node.target, ast.Name):
            self._read(node.target.id)
        self.visit(node.value)
        self.visit(node.target)

    def visit_AnnAssign(self, node):
        if node.value is not None:
            self.visit(node.value)
            self.visit(node.target)

    def visit_NamedExpr(self, node):
        self.visit(node.value)
        self.visit(node.target)

    def visit_For(self, node):
        self.visit(node.iter)
        self.visit(node.target)
        for statement in node.body + node.orelse:
            self.visit(statement)

    visit_AsyncFor = visit_For

    def visit_With(self, node):
        for item in node.items:
            self.visit(item.context_expr)
            if item.optional_vars is not None:
                self.visit(item.optional_vars)
        for statement in node.body:
            self.visit(statement)

    visit_AsyncWith = visit_With

    def visit_Import(self, node):
        self.bound.update(_bound_by_import(node))

    visit_ImportFrom = visit_Import

    def visit_ExceptHandler(self, node):
        if node.type is not None:
            self.visit(node.type)
        if node.name:
            self.bound.add(node.name)
        for statement in node.body:
            self.visit(statement)

    def _scope(self, node):
        # What runs where the scope is written: decorators, defaults, bases.
        for outside in getattr(node, "decorator_list", []):
            self.visit(outside)
        arguments = getattr(node, "args", None)
        if isinstance(arguments, ast.arguments):
            for default in arguments.defaults + arguments.kw_defaults:
                if default is not None:
                    self.visit(default)
        for outside in getattr(node, "bases", []):
            self.visit(outside)
        for keyword in getattr(node, "keywords", []):
            self.visit(keyword.value)
        for name in _taken_from_outside(node):
            self._read(name)
        if hasattr(node, "name"):
            self.bound.add(node.name)

    visit_FunctionDef = visit_AsyncFunctionDef = visit_Lambda = visit_ClassDef = _scope
    visit_ListComp = visit_SetComp = visit_DictComp = visit_GeneratorExp = _scope

    def visit_Global(self, node):
        pass

    visit_Nonlocal = visit_Global


def _code_of(value, namespace):
    """The code that runs when a function, class or object of the session is
    used: the session's own, which reads the session's names as they are then."""
    if isinstance(value, functools.partial):
        value = value.func
    if isinstance(value, types.MethodType):
        value = value.__func__
    if isinstance(value, types.FunctionType):
        return [value.__code__] if value.__globals__ is namespace else []
    owner = value if isinstance(value, type) else type(value)
    codes = []
    for scope in getattr(owner, "__mro__", ()):
        if getattr(scope, "__module__", None) != "__main__":
            continue
        for member in vars(scope).values():
            if isinstance(member, property):
                parts = (member.fget, member.fset, member.fdel)
            else:
                parts = (getattr(member, "__func__", member),)
            for part in parts:
                if isinstance(part, types.FunctionType) and part.__globals__ is namespace:
                    codes.append(part.__code__)
    return codes


def _globals_read(codes):
    """The global names that code reads, with those of the code written inside
    it, and whether all of it was read: it is asked before every cell."""
    names, waiting, seen = [], list(codes), 0
    while waiting and seen < MAX_FOLLOWED_CODE:
        code = waiting.pop()
        seen += 1
        for instruction in dis.get_instructions(code):
            if instruction.opname in ("LOAD_GLOBAL", "LOAD_NAME"):
                if instruction.argval not in names:
                    names.append(instruction.argval)
        waiting.extend(const for const in code.co_consts if isinstance(const, types.CodeType))
    return names, not waiting


_VALUES = (
    int, float, complex, str, bytes, bool, type(None), range, frozenset,
    types.FunctionType, types.BuiltinFunctionType, type,
)
_CODE = (types.FunctionType, types.BuiltinFunctionType, type)


class _SessionNames:
    """Which earlier calls made what a call takes from the session's memory.

    The files a call opens say nothing of `adata` that another call loaded.
    For every name a cell reads before binding it itself, this names the call
    that bound the name last and, for an object that can be changed in place,
    every later call that had it in hand: `sc.pp.normalize_total(adata)` binds
    nothing and changes everything. A call that only looked is named with
    them, because the two cannot be told apart from here.

    A function, class or object of the session reads the session's names when
    it is used, and not when it was written. So a cell that names one also
    takes the names its code reads, as they are bound at that time.

    Modules and what was imported from them are left out; the interpreter's
    report names the packages.
    """

    def __init__(self):
        self.boot = uuid.uuid4().hex[:12]
        self.count = 0
        self.call = None
        # name -> the call that bound it last
        self.bound_by = {}
        # id(object) -> the calls that had it in hand since it was made
        self.held_by = {}
        self.before = {}
        self.uses = None
        self.held = []
        self.followed = True

    def begin(self, code, namespace):
        self.count += 1
        self.call = "%s:%d" % (self.boot, self.count)
        self.before = {name: id(value) for name, value in namespace.items()}
        self.uses, self.held = None, []
        self.followed = True

        def behind(name):
            try:
                if name not in namespace:
                    return []
                read, whole = _globals_read(_code_of(namespace[name], namespace))
                if not whole:
                    self.followed = False
                return [inner for inner in read if inner in namespace]
            except Exception:
                self.followed = False
                return []

        try:
            names = _CellNames(behind)
            names.visit(ast.parse(code))
        except Exception:
            # A cell that cannot be parsed fails when it runs.
            return
        if len(names.read) > MAX_FOLLOWED_NAMES:
            self.followed = False
        uses = []
        for name in names.read:
            if name.startswith("__") or name not in namespace:
                continue
            value = namespace[name]
            if isinstance(value, types.ModuleType):
                continue
            if isinstance(value, _CODE) and getattr(value, "__module__", None) != "__main__":
                continue
            made = self.bound_by.get(name)
            calls = [made] if made else []
            if not isinstance(value, _VALUES):
                self.held.append(id(value))
                for call in self.held_by.get(id(value), ()):
                    if call not in calls:
                        calls.append(call)
            uses.append({
                "name": name,
                "calls": calls[:MAX_SESSION_CALLS],
                # Bound by the worker's own start, or by more calls than are named.
                "complete": made is not None and len(calls) <= MAX_SESSION_CALLS,
            })
        self.uses = uses

    def finish(self, namespace):
        sets = sorted(
            name for name, value in namespace.items()
            if not name.startswith("__") and self.before.get(name) != id(value)
        )
        for name in sets:
            self.bound_by[name] = self.call
        for name in self.before:
            if name not in namespace:
                self.bound_by.pop(name, None)
        for held in self.held:
            calls = self.held_by.setdefault(held, [])
            if self.call not in calls:
                calls.append(self.call)
        # An object nothing names any more is gone, and its id may be given
        # to another.
        alive = {id(value) for value in namespace.values()}
        self.held_by = {held: calls for held, calls in self.held_by.items() if held in alive}
        if self.uses is None:
            return None
        return {
            "call": self.call,
            "uses": self.uses[:MAX_SESSION_NAMES],
            "sets": sets[:MAX_SESSION_NAMES],
            "complete": (
                self.followed
                and len(self.uses) <= MAX_SESSION_NAMES
                and len(sets) <= MAX_SESSION_NAMES
            ),
        }


_SESSION_NAMES = _SessionNames()


def _truncate(text, max_size=MAX_OUTPUT_SIZE):
    if len(text) > max_size:
        return text[:max_size] + f"\n... (truncated, {len(text) - max_size} bytes omitted)"
    return text


_ENVIRONMENT = {"key": None, "value": None}


def _environment():
    """This interpreter and its installed distributions, or None if unlisted.

    Listing reads every distribution's metadata, so it is repeated only when
    the search path changed or something was installed (which touches the
    folder it was installed to).
    """
    try:
        key = [str(entry) for entry in sys.path]
        for entry in list(key):
            if os.path.basename(entry) in ("site-packages", "dist-packages"):
                try:
                    key.append(os.stat(entry).st_mtime_ns)
                except OSError:
                    pass
        if _ENVIRONMENT["key"] == key:
            return _ENVIRONMENT["value"]

        from importlib import metadata
        import sysconfig

        versions = {}
        for distribution in metadata.distributions():
            try:
                described = distribution.metadata
                name, version = described["Name"], described["Version"]
                if not name or not version:
                    continue
                name, version = str(name), str(version)
                # The host rejects a whole frame over one lone surrogate.
                (name + version).encode("utf-8")
            except Exception:
                continue
            # The first one on the search path is the one that is imported.
            versions.setdefault(name.lower(), (name, version))
        value = {
            "language": "python",
            "version": sys.version.split()[0],
            "platform": sysconfig.get_platform(),
            "packages": [
                {"name": name, "version": version}
                for _, (name, version) in sorted(versions.items())
            ],
        }
        _ENVIRONMENT["key"], _ENVIRONMENT["value"] = key, value
        return value
    except Exception:
        return None


def _object_summary(value):
    value_type = type(value)
    if value is None or value_type in (bool, int, float, complex):
        return repr(value)
    if value_type is str:
        return repr(value) if len(value) <= 80 else f"{len(value)} chars"
    if value_type in (bytes, bytearray):
        return f"{len(value)} bytes"
    if value_type is dict:
        return f"{len(value)} keys"
    if value_type in (list, tuple, set, frozenset):
        return f"{len(value)} items"

    module = value_type.__module__.split(".", 1)[0]
    if module in {"anndata", "numpy", "pandas", "polars", "pyarrow", "scipy", "torch", "xarray"}:
        try:
            shape = value.shape
            if (
                isinstance(shape, (list, tuple))
                and len(shape) <= 8
                and all(item is None or type(item) is int for item in shape)
            ):
                return " × ".join("?" if item is None else str(item) for item in shape)
        except Exception:
            pass
    return ""


def _object_size(value):
    value_type = type(value)
    module = value_type.__module__.split(".", 1)[0]
    try:
        if module == "numpy":
            return int(value.nbytes)
        if module == "pandas":
            usage = value.memory_usage(index=True, deep=False)
            return int(usage.sum() if hasattr(usage, "sum") else usage)
        if value_type.__module__ == "builtins":
            return int(sys.getsizeof(value))
    except Exception:
        pass
    return None


def _inspect_objects(namespace):
    values = [
        (name, value)
        for name, value in namespace.items()
        if isinstance(name, str)
        and not name.startswith("_")
        and not isinstance(value, types.ModuleType)
    ]
    values.sort(key=lambda item: item[0].casefold())
    objects = [
        {
            "name": name[:MAX_NAME_SIZE],
            "typeName": type(value).__name__[:MAX_META_SIZE],
            "summary": _object_summary(value)[:MAX_META_SIZE],
            "sizeBytes": _object_size(value),
        }
        for name, value in values[:MAX_OBJECTS]
    ]
    return {"objects": objects, "totalCount": len(values)}


def _error_lineno(exc, cell_tag):
    tb = getattr(exc, "__traceback__", None)
    lineno = None
    while tb is not None:
        if tb.tb_frame.f_code.co_filename == cell_tag:
            lineno = tb.tb_lineno
        tb = tb.tb_next
    return lineno


def _configure_pandas():
    try:
        import pandas as pd  # type: ignore

        pd.set_option("display.max_columns", None)
        pd.set_option("display.max_rows", 500)
        pd.set_option("display.max_colwidth", None)
        pd.set_option("display.width", None)
        pd.set_option("display.expand_frame_repr", False)
    except Exception:
        pass


_EXEC_PREFIXES = (
    "import ", "from ", "def ", "class ", "if ", "for ", "while ",
    "with ", "try:", "try ", "except ", "finally:", "elif ", "else:",
    "raise ", "return ", "del ", "global ", "nonlocal ", "assert ",
    "async ", "match ", "case ", "yield ", "@",
)


def _looks_like_exec(code: str) -> bool:
    """Heuristic: multi-line or statement-leading cells should skip eval."""
    stripped = code.strip()
    if not stripped:
        return True
    if "\n" in stripped:
        return True
    head = stripped.lstrip()
    return any(head.startswith(p) for p in _EXEC_PREFIXES)


def _kernel_init(namespace: dict) -> None:
    """Pre-import common stdlib and optional deps into the persistent namespace."""
    exec(compile(
        "import json, math, os, re, sys, urllib.parse, urllib.request",
        "<wisp-kernel:init>",
        "exec",
    ), namespace)
    for mod in ("requests", "numpy", "pandas"):
        try:
            namespace[mod] = __import__(mod)
        # These are conveniences, not runtime dependencies. A missing package
        # or broken optional native wheel must not prevent the ready handshake.
        except Exception:
            pass
    _configure_pandas()


def _execute_cell(code: str, cell_tag: str, namespace: dict) -> None:
    """Run one cell as eval (expression) or exec (statements)."""
    if _looks_like_exec(code):
        exec(compile(code, cell_tag, "exec"), namespace)
        return
    try:
        compiled = compile(code, cell_tag, "eval")
    except SyntaxError:
        try:
            exec(compile(code, cell_tag, "exec"), namespace)
        except SyntaxError as e:
            raise e from None
        return
    result = eval(compiled, namespace)
    if result is not None:
        print(repr(result))


def _execute_script(code: str, source_name: str, namespace: dict) -> None:
    """Execute saved source with a temporary file identity in the same namespace.

    On SSH, source_name is a logical project-relative path under the runtime
    workdir: the host sends source content, not a remote file deployment.
    """
    missing = object()
    previous_file = namespace.get("__file__", missing)
    namespace["__file__"] = os.path.abspath(source_name)
    try:
        try:
            exec(compile(code, source_name, "exec"), namespace)
        except SystemExit as exc:
            # A successful CLI-style return must not fail the cell or kill the
            # worker. Nonzero/string exits remain errors with source traceback.
            if exc.code is not None and not (isinstance(exc.code, int) and exc.code == 0):
                raise
    finally:
        if previous_file is missing:
            namespace.pop("__file__", None)
        else:
            namespace["__file__"] = previous_file


def main():
    import threading

    # Move the protocol pipes off fd 0/1 so user subprocesses inheriting the
    # handles don't corrupt the stream. On Windows we dup to new handles.
    protocol_in = os.fdopen(os.dup(0), "r", encoding="utf-8", errors="replace")
    protocol_out = os.fdopen(os.dup(1), "w", encoding="utf-8", errors="replace", buffering=1)
    devnull = os.open(os.devnull, os.O_RDONLY)
    os.dup2(devnull, 0)
    os.dup2(os.open(os.devnull, os.O_WRONLY), 1)
    protocol_lock = threading.Lock()

    namespace = {"__name__": "__main__", "__builtins__": __builtins__}
    cell_counter = 0

    # Configure pandas on first import.
    _orig_import = builtins.__import__

    def import_wrapper(name, *a, **k):
        mod = _orig_import(name, *a, **k)
        if name == "pandas":
            _configure_pandas()
        elif name.startswith("matplotlib"):
            _neutralize_pyplot_show()
        elif name == "h5py" or name.startswith("h5py."):
            _observe_h5py()
        return mod

    builtins.__import__ = import_wrapper
    sys.addaudithook(_WRITE_OBSERVER.hook)
    _kernel_init(namespace)
    protocol_out.write(json.dumps({
        "type": "ready",
        "protocol": 1,
        "language": "python",
        "pid": os.getpid(),
        "version": sys.version.split()[0],
    }) + "\n")
    protocol_out.flush()

    linecache_cells = deque()
    linecache_bytes = 0
    while True:
        line = protocol_in.readline(MAX_REQUEST_SIZE + 1)
        if not line:
            break
        if len(line) > MAX_REQUEST_SIZE:
            protocol_out.write(json.dumps({
                "type": "result", "id": "unknown", "stdout": "", "stderr": "",
                "error": f"Request exceeds {MAX_REQUEST_SIZE} character limit",
            }) + "\n")
            protocol_out.flush()
            break
        line = line.strip()
        if not line:
            continue
        try:
            req = json.loads(line)
        except json.JSONDecodeError as e:
            protocol_out.write(json.dumps({"type": "result", "id": "unknown", "stdout": "", "stderr": "", "error": f"Invalid JSON: {e}"}) + "\n")
            protocol_out.flush()
            continue
        if not isinstance(req, dict):
            continue

        rid = req.get("id", "unknown")
        if req.get("type") == "configure":
            try:
                scope = req.get("write_scope")
                if not isinstance(scope, dict):
                    raise ValueError("write_scope must be an object")
                _WRITE_OBSERVER.configure(
                    scope.get("root"),
                    scope.get("skip_dirs"),
                    scope.get("read_skip_dirs"),
                )
                configured = {"type": "configured", "id": rid}
            except Exception as error:
                configured = {
                    "type": "configure_error",
                    "id": rid,
                    "error": str(error),
                }
            protocol_out.write(json.dumps(configured) + "\n")
            protocol_out.flush()
            continue
        if req.get("type") == "inspect":
            inspection = _inspect_objects(namespace)
            with protocol_lock:
                protocol_out.write(json.dumps({
                    "type": "objects",
                    "id": rid,
                    **inspection,
                }) + "\n")
                protocol_out.flush()
            continue
        if req.get("type") != "execute":
            continue

        code = req.get("code", "")
        if not isinstance(code, str):
            code = ""
        code_size = len(code.encode("utf-8"))
        code_lines = code.count("\n") + code.count("\r") - code.count("\r\n") + 1
        if code_size > MAX_CODE_SIZE or code_lines > MAX_CODE_LINES:
            protocol_out.write(json.dumps({
                "type": "result", "id": rid, "stdout": "", "stderr": "",
                "error": (
                    f"Code exceeds {MAX_CODE_SIZE} byte or {MAX_CODE_LINES} line limit"
                ),
            }) + "\n")
            protocol_out.flush()
            continue

        required_objects = req.get("required_objects", [])
        if not isinstance(required_objects, list) or not all(
            isinstance(name, str) and name for name in required_objects
        ):
            protocol_out.write(json.dumps({
                "type": "result", "id": rid, "stdout": "", "stderr": "",
                "error": "required_objects must be an array of non-empty strings",
            }) + "\n")
            protocol_out.flush()
            continue
        missing_objects = [name for name in required_objects if name not in namespace]
        if missing_objects:
            protocol_out.write(json.dumps({
                "type": "result", "id": rid, "stdout": "", "stderr": "",
                "error": (
                    "required runtime objects are missing: "
                    + ", ".join(missing_objects)
                ),
            }) + "\n")
            protocol_out.flush()
            continue

        cell_counter += 1
        source_name = req.get("source_name")
        cell_tag = (
            source_name
            if isinstance(source_name, str) and source_name
            else f"<wisp-kernel:{cell_counter}>"
        )

        import linecache as _lc
        if cell_tag in _lc.cache:
            retained_cells = []
            for old_tag, old_size in linecache_cells:
                if old_tag == cell_tag:
                    linecache_bytes -= old_size
                else:
                    retained_cells.append((old_tag, old_size))
            linecache_cells.clear()
            linecache_cells.extend(retained_cells)
            _lc.cache.pop(cell_tag, None)
        while linecache_cells and (
            len(linecache_cells) >= MAX_LINECACHE_CELLS
            or linecache_bytes + code_size > MAX_LINECACHE_BYTES
        ):
            old_tag, old_size = linecache_cells.popleft()
            _lc.cache.pop(old_tag, None)
            linecache_bytes -= old_size
        _lc.cache[cell_tag] = (len(code), None, code.splitlines(True), cell_tag)
        linecache_cells.append((cell_tag, code_size))
        linecache_bytes += code_size

        stdout_cap = _StreamingStdout(protocol_out, protocol_lock, rid)
        stderr_cap = _CappedStream()
        error = None
        error_lineno = None

        wall0 = time.perf_counter()
        cpu0 = time.process_time()
        old_out, old_err = sys.stdout, sys.stderr
        files_written = None
        session = None
        try:
            _SESSION_NAMES.begin(code, namespace)
        except Exception:
            pass
        # Imported some other way than by an import statement.
        _observe_h5py()
        _WRITE_OBSERVER.begin()
        try:
            sys.stdout = stdout_cap
            sys.stderr = stderr_cap
            try:
                if isinstance(source_name, str) and source_name:
                    _execute_script(code, source_name, namespace)
                else:
                    _execute_cell(code, cell_tag, namespace)
            except BaseException as e:  # noqa: BLE001 — survive hostile exceptions
                error = traceback.format_exc()
                error_lineno = _error_lineno(e, cell_tag)
        finally:
            stdout_cap._active = False
            sys.stdout = old_out
            sys.stderr = old_err
            files_written = _WRITE_OBSERVER.finish()
            try:
                session = _SESSION_NAMES.finish(namespace)
            except Exception:
                session = None
        plots = _collect_plots()

        usage = {
            "wall_s": round(time.perf_counter() - wall0, 3),
            "cpu_s": round(time.process_time() - cpu0, 3),
            "rss_kb": _try_psutil_rss_kb(),
        }
        resp = {
            "type": "result",
            "id": rid,
            "stdout": _truncate(stdout_cap.getvalue()),
            "stderr": _truncate(stderr_cap.getvalue()),
            "error": error,
            "interrupted": False,
            "trace": {"error_lineno": error_lineno, "error_call": None},
            "usage": usage,
        }
        # Absent ≠ empty: omit the field when the observer could not produce a
        # complete list (cap exceeded). An explicit [] means "wrote nothing".
        if files_written is not None:
            resp["files_written"] = files_written
            if _WRITE_OBSERVER.report_base is not None:
                resp["files_written_base"] = _WRITE_OBSERVER.report_base
        files_read = _WRITE_OBSERVER.reads()
        if files_read is not None:
            resp["files_read"] = files_read
        if plots:
            resp["plots"] = plots
        environment = _environment()
        if environment is not None:
            resp["environment"] = environment
        if session is not None:
            resp["session"] = session
        with protocol_lock:
            protocol_out.write(json.dumps(resp) + "\n")
            protocol_out.flush()


if __name__ == "__main__":
    main()
