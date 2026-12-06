"""Prototype B (throwaway): API-entry wrappers for readers that open files in C/C++.

The audit hook only sees opens that go through CPython's `open` / `os.open`.
HDF5 (h5py, anndata, scanpy.read_10x_h5), htslib (pysam), Arrow C++ (pyarrow
readers called directly), Rust (polars) open files natively. This module wraps
their Python entry points and records the path argument and mode, which is
"observed at API level": the call with that path really happened, but whether
the library read every byte is taken from the API contract, not the kernel.

`install(record)` patches whatever target modules are already imported and
returns the list of patched entry points; `record(kind, path, mode)` is the
caller's sink. A P1 kernel would call `install` from its post-import hook
(kernel_worker.py already wraps `builtins.__import__`).
"""

import functools
import os
import sys


def _as_path(obj):
    if isinstance(obj, (str, bytes, os.PathLike)):
        try:
            return os.fsdecode(os.fspath(obj))
        except Exception:
            return None
    return None  # file objects / buffers are already seen by the audit hook


def _wrap_function(module, attr, kind, record, path_arg=0, path_kw=("source", "path", "file", "filename", "name")):
    original = getattr(module, attr, None)
    if original is None or getattr(original, "_wisp_wrapped", False):
        return None

    @functools.wraps(original)
    def wrapper(*args, **kwargs):
        path = None
        if len(args) > path_arg:
            path = _as_path(args[path_arg])
        if path is None:
            for k in path_kw:
                if k in kwargs:
                    path = _as_path(kwargs[k])
                    break
        if path is not None:
            record(kind, path, "r")
        return original(*args, **kwargs)

    wrapper._wisp_wrapped = True
    setattr(module, attr, wrapper)
    return f"{module.__name__}.{attr}"


def _wrap_class(module, attr, kind, record, mode_arg=1, default_mode="r"):
    """Replace an extension class with a thin subclass that records its path."""
    original = getattr(module, attr, None)
    if original is None or getattr(original, "_wisp_wrapped", False):
        return None
    try:
        class Wrapped(original):  # type: ignore[misc, valid-type]
            _wisp_wrapped = True

            def __init__(self, *args, **kwargs):
                path = _as_path(args[0]) if args else _as_path(kwargs.get("filename") or kwargs.get("name"))
                mode = args[mode_arg] if len(args) > mode_arg else kwargs.get("mode", default_mode)
                if path is not None:
                    record(kind, path, mode if isinstance(mode, str) else default_mode)
                # Cython extension types construct in __cinit__ and inherit
                # object.__init__, which rejects arguments.
                if original.__init__ is not object.__init__:
                    super().__init__(*args, **kwargs)

        Wrapped.__name__ = original.__name__
        Wrapped.__qualname__ = original.__qualname__
        Wrapped.__module__ = original.__module__
    except TypeError:
        return None  # final extension type: cannot subclass
    setattr(module, attr, Wrapped)
    return f"{module.__name__}.{attr}"


def install(record):
    patched = []
    m = sys.modules.get("h5py")
    if m is not None:
        # h5py.File is a pure-Python class; anndata and scanpy go through it.
        cls = m.File
        if not getattr(cls.__init__, "_wisp_wrapped", False):
            orig = cls.__init__

            @functools.wraps(orig)
            def init(self, name, mode="r", *a, **k):
                p = _as_path(name)
                if p is not None:
                    record("h5py", p, mode or "r")
                return orig(self, name, mode, *a, **k)

            init._wisp_wrapped = True
            cls.__init__ = init
            patched.append("h5py.File.__init__")
    m = sys.modules.get("pysam")
    if m is not None:
        for attr in ("AlignmentFile", "VariantFile", "TabixFile", "FastxFile"):
            patched.append(_wrap_class(m, attr, "pysam", record))
        patched.append(_wrap_class(m, "FastaFile", "pysam", record, mode_arg=99))
    for name, attrs in (
        ("pyarrow.parquet", ("read_table", "ParquetFile", "ParquetDataset", "read_metadata", "read_schema")),
        ("pyarrow.csv", ("read_csv", "open_csv")),
        ("pyarrow.feather", ("read_table", "read_feather")),
        ("pyarrow.dataset", ("dataset",)),
        ("pyarrow.ipc", ("open_file", "open_stream")),
        ("polars", ("read_csv", "read_parquet", "read_ipc", "read_ndjson", "read_json", "read_excel",
                    "scan_csv", "scan_parquet", "scan_ipc", "scan_ndjson")),
        ("netCDF4", ()),
    ):
        m = sys.modules.get(name)
        if m is None:
            continue
        for attr in attrs:
            obj = getattr(m, attr, None)
            if isinstance(obj, type):
                patched.append(_wrap_class(m, attr, name, record, mode_arg=99))
            else:
                patched.append(_wrap_function(m, attr, name, record))
    m = sys.modules.get("netCDF4")
    if m is not None:
        patched.append(_wrap_class(m, "Dataset", "netCDF4", record))
    return [p for p in patched if p]
