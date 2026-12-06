"""Tiny matplotlib.pyplot stand-in: a module-level *current figure* state
machine, which is exactly the hidden state that breaks name-based slicing."""
import hashlib
import numpy as np

_current = None


class _Figure:
    def __init__(self):
        self.ops = []


def figure():
    global _current
    _current = _Figure()
    return _current


def _fig():
    global _current
    if _current is None:
        _current = _Figure()
    return _current


def _digest(a):
    a = np.asarray(a, dtype=float)
    return hashlib.sha1(np.round(a, 6).tobytes()).hexdigest()[:12]


def scatter(x, y, **kw):
    _fig().ops.append(("scatter", len(np.asarray(x)), _digest(x), _digest(y)))


def axhline(y, **kw):
    _fig().ops.append(("axhline", round(float(y), 6)))


def title(text):
    _fig().ops.append(("title", str(text)))


def savefig(path):
    ops = _fig().ops
    with open(path, "w") as fh:
        fh.write("<svg xmlns='http://www.w3.org/2000/svg'>\n")
        for op in ops:
            fh.write(f"<!-- {op!r} -->\n")
        fh.write("</svg>\n")


def close():
    global _current
    _current = None
