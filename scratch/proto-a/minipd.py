"""Tiny pandas stand-in (pandas is not installed on this machine).

Only what the synthetic session needs. Semantics that matter for lineage are
kept faithful: `dropna(inplace=True)` and `frame[col] = ...` mutate the same
object in place, `frame[mask]` / `copy()` return a new object.
"""
import csv
import numpy as np


class Series(np.ndarray):
    pass


class Frame:
    def __init__(self, cols):
        self._cols = dict(cols)

    # --- construction / io -------------------------------------------------
    @property
    def columns(self):
        return list(self._cols)

    @property
    def shape(self):
        n = len(next(iter(self._cols.values()))) if self._cols else 0
        return (n, len(self._cols))

    def __len__(self):
        return self.shape[0]

    def __repr__(self):
        return f"<Frame {self.shape[0]}x{self.shape[1]} {self.columns[:6]}>"

    def head(self, n=5):
        return Frame({k: v[:n] for k, v in self._cols.items()})

    def copy(self):
        return Frame({k: v.copy() for k, v in self._cols.items()})

    def to_csv(self, path):
        with open(path, "w", newline="") as fh:
            w = csv.writer(fh)
            w.writerow(self.columns)
            for i in range(len(self)):
                w.writerow([self._cols[c][i] for c in self.columns])

    def to_array(self, cols):
        return np.column_stack([self._cols[c] for c in cols]).astype(float)

    # --- access ------------------------------------------------------------
    def __getitem__(self, key):
        if isinstance(key, str):
            return self._cols[key]
        if isinstance(key, list):
            return Frame({k: self._cols[k] for k in key})
        mask = np.asarray(key)
        return Frame({k: v[mask] for k, v in self._cols.items()})

    def __setitem__(self, key, value):
        n = len(self)
        value = np.asarray(value)
        if value.ndim == 0:
            value = np.full(n, value)
        self._cols[key] = value

    # --- transforms --------------------------------------------------------
    def dropna(self, inplace=False):
        keep = np.ones(len(self), dtype=bool)
        for v in self._cols.values():
            if v.dtype.kind == "f":
                keep &= ~np.isnan(v)
        new = {k: v[keep] for k, v in self._cols.items()}
        if inplace:
            self._cols = new
            return None
        return Frame(new)

    def sort_values(self, col, ascending=True):
        order = np.argsort(self._cols[col], kind="stable")
        if not ascending:
            order = order[::-1]
        return Frame({k: v[order] for k, v in self._cols.items()})

    def row_sum(self, cols):
        return self.to_array(cols).sum(axis=1)

    def row_mean(self, cols):
        return self.to_array(cols).mean(axis=1)

    def col_sums(self, cols):
        return {c: float(np.nansum(self._cols[c])) for c in cols}


def _convert(values):
    try:
        return np.array([float(x) if x != "" else np.nan for x in values])
    except ValueError:
        return np.array(values, dtype=object)


def read_csv(path):
    with open(path, newline="") as fh:
        rows = list(csv.reader(fh))
    header, body = rows[0], rows[1:]
    cols = {h: _convert([r[i] for r in body]) for i, h in enumerate(header)}
    return Frame(cols)
