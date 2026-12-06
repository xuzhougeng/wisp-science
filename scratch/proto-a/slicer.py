"""Backward slice over per-cell read/bind/mutate records (methods 2 and 3).

Walk from the target backwards. A cell joins the slice when it binds or
mutates a name the slice still needs. A bind *kills* the need for earlier
definitions of that name; a mutation does not (the object it changed must
still be created earlier). The joining cell's own reads become needed.
"""
import builtins

BUILTINS = set(dir(builtins))


def backward_slice(recs, target, *, mutates_key="mutates", unknown_is_write=True,
                   dynamic_is_write=False, skip_failed=False, star_filter=None):
    """recs: list indexed 0..n-1 of dicts with reads/binds/mutates[/unknown,
    dynamic, star, error]. target: 1-based. Returns (cells, unresolved)."""
    t = recs[target - 1]
    needed = set(t["reads"])
    cells = []
    star_maybe = set()
    for j in range(target - 1, 0, -1):
        r = recs[j - 1]
        if skip_failed and r.get("error"):
            continue
        writes = set(r["binds"]) | set(r.get(mutates_key, r["mutates"]))
        if unknown_is_write:
            writes |= set(r.get("unknown", ()))
        hit = bool(writes & needed)
        user_needed = {n for n in needed if not n.startswith("<") and n not in BUILTINS}
        if r.get("star") and user_needed and (star_filter is None or star_filter(r, user_needed)):
            hit = True  # a star import may define any still-unresolved name
            star_maybe |= user_needed
        if dynamic_is_write and r.get("dynamic") and user_needed:
            hit = True
        if not hit:
            continue
        cells.append(j)
        kills = set(r["binds"]) - set(r.get(mutates_key, r["mutates"]))
        needed -= kills
        needed |= set(r["reads"])
    unresolved = sorted(
        (n + "?star" if n in star_maybe else n)
        for n in needed if not n.startswith("<") and n not in BUILTINS)
    return sorted(cells), unresolved
