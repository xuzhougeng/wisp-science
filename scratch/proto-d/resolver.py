"""Q1: batched resolve / probe protocol, run over a persistent local `sh` that
uses the same framing as Wisp's ssh_master (heredoc into `sh -s`, then a nonce
exit marker). With a real SSH context the only difference is the network RTT
per RPC and ssh's per-packet crypto, so the numbers here are the remote-side
floor; the report adds RTT x number_of_RPCs on top.

Pieces
  RESOLVE_LIB   POSIX sh functions: resolve one name -> path, realpath, stat,
                magic, env markers, conda owner, venv python, jar siblings
  PROBE_LIB     POSIX sh probe wrapper: own process group, scratch cwd + HOME,
                closed stdin, RLIMIT_FSIZE=0, CPU limit, wall-clock kill, FIFOs +
                head -c so output is capped and the FSIZE limit does not hit it
  gate_script   resolve + check against a shipped allow-list of cache keys;
                all hit -> run the Step in the same RPC; any miss -> probe the
                misses in the same RPC and return without running the Step
"""

from __future__ import annotations

import json
import os
import re
import statistics
import subprocess
import sys
import time
import tomllib
import uuid

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
from cmdparse import parse  # noqa: E402

RULES = {r["id"]: r for r in tomllib.load(open(os.path.join(HERE, "rules.toml"), "rb"))["tool"]}
NAME_TO_RULE = {n: r for r in RULES.values() for n in r["names"]}


# ----------------------------------------------------------------------------
# Transport: a persistent sh with Wisp's ssh_master framing
# ----------------------------------------------------------------------------
class Master:
    def __init__(self, env=None):
        self.p = subprocess.Popen(["sh"], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                  stderr=subprocess.DEVNULL, env=env)

    def rpc(self, script: str) -> tuple[int, str, float]:
        nonce = uuid.uuid4().hex
        delim = f"__WISP_MASTER_{nonce}__"
        frame = (f"sh -s <<'{delim}' 2>&1\n{script}\n{delim}\n"
                 f"printf '\\n__WISP_RPC_EXIT_{nonce}__:%s\\n' \"$?\"\n")
        marker = f"\n__WISP_RPC_EXIT_{nonce}__:".encode()
        t0 = time.perf_counter()
        self.p.stdin.write(frame.encode())
        self.p.stdin.flush()
        buf = b""
        while True:
            chunk = os.read(self.p.stdout.fileno(), 65536)
            if not chunk:
                raise RuntimeError("master died")
            buf += chunk
            i = buf.find(marker)
            if i >= 0 and buf.endswith(b"\n") and buf.find(b"\n", i + len(marker)) >= 0:
                code = int(buf[i + len(marker):].split(b"\n")[0])
                return code, buf[:i].decode("utf-8", "replace"), (time.perf_counter() - t0) * 1000

    def close(self):
        self.p.stdin.close()
        self.p.wait()


# ----------------------------------------------------------------------------
# Remote-side shell library
# ----------------------------------------------------------------------------
RESOLVE_LIB = r'''
_stat() {  # dev ino size mtime ctime, GNU then BSD
  stat -L -c '%d %i %s %.9Y %.9Z' -- "$1" 2>/dev/null && return
  stat -L -c '%d %i %s %Y %Z' -- "$1" 2>/dev/null && return
  stat -L -f '%d %i %z %Fm %Fc' -- "$1" 2>/dev/null
}
_real() { readlink -f -- "$1" 2>/dev/null || realpath -- "$1" 2>/dev/null || printf '%s\n' "$1"; }
resolve() {
  n=$1
  p=$(command -v -- "$n" 2>/dev/null) || { printf 'R|%s|missing\n' "$n"; return; }
  case $p in /*) ;; *) printf 'R|%s|nonfile|%s\n' "$n" "$p"; return;; esac
  r=$(_real "$p")
  # open() before stat(): on NFS this forces close-to-open attribute revalidation
  m=$(head -c 2 -- "$r" 2>/dev/null | od -An -tx1 | tr -d ' \n')
  sh_line=""
  [ "$m" = "2321" ] && sh_line=$(head -c 160 -- "$r" | head -n 1 | tr '|' '/')
  s=$(_stat "$r")
  printf 'R|%s|file|%s|%s|%s|%s|%s\n' "$n" "$p" "$r" "$s" "$m" "$sh_line"
  for pre in "${p%/bin/*}" "${r%/bin/*}"; do
    if [ -d "$pre/conda-meta" ]; then
      fp=$(ls "$pre/conda-meta" | cksum | tr ' ' ':')
      hs=$(_stat "$pre/conda-meta/history" | tr ' ' ':')
      own=$(grep -l "\"bin/${p##*/}\"" "$pre"/conda-meta/*.json 2>/dev/null | head -n 1)
      printf 'C|%s|%s|%s|%s|%s\n' "$n" "$pre" "$fp" "$hs" "${own##*/}"
      break
    fi
    if [ -f "$pre/pyvenv.cfg" ]; then
      printf 'V|%s|%s|%s\n' "$n" "$pre" "$(grep -E '^(version|version_info) *=' "$pre/pyvenv.cfg" | head -n 1 | tr -d ' ')"
      break
    fi
  done
  for j in "${r%/*}"/*.jar; do
    [ -f "$j" ] && printf 'J|%s|%s|%s\n' "$n" "$j" "$(_stat "$j")"
  done
}
node_info() { printf 'N|%s|%s|%s\n' "$(uname -sm)" "${LOADEDMODULES:-}" "${CONDA_PREFIX:-}"; }
'''

PROBE_LIB = r'''
probe() {  # probe <id> <path> <timeout_s> args...
  id=$1; path=$2; to=$3; shift 3
  d=$(mktemp -d 2>/dev/null || mktemp -d -t wispprobe) || { printf 'P|%s|error|mktemp\n' "$id"; return; }
  mkdir "$d/w"; mkfifo "$d/o" "$d/e"
  head -c 65536 <"$d/o" >"$d/o.txt" 2>/dev/null & h1=$!
  head -c 65536 <"$d/e" >"$d/e.txt" 2>/dev/null & h2=$!
  set -m
  ( cd "$d/w" && ulimit -f "${PROBE_FSIZE:-0}" 2>/dev/null; ulimit -t $((to + 1)) 2>/dev/null
    HOME="$d/w"; TMPDIR="$d/w"; export HOME TMPDIR
    exec "$path" "$@" </dev/null >"$d/o" 2>"$d/e" ) &
  pid=$!
  set +m
  ( sleep "$to"; kill -9 -"$pid" 2>/dev/null ) </dev/null >/dev/null 2>&1 &
  k=$!
  wait "$pid"; rc=$?
  kill "$k" 2>/dev/null; wait "$k" 2>/dev/null
  kill -9 -"$pid" 2>/dev/null
  wait "$h1" "$h2" 2>/dev/null
  printf 'P|%s|%s|%s|%s\n' "$id" "$rc" "$(od -An -tx1 "$d/o.txt" | tr -d ' \n')" "$(od -An -tx1 "$d/e.txt" | tr -d ' \n')"
  ls -A "$d/w" | sed "s/^/W|$id|/"
  rm -rf "$d"
}
'''


FAST_LIB = r'''
NL='
'
fast_resolve() {  # fast_resolve name... : ~5 forks + 1 per name
  IFS=$NL
  found=""; miss=""
  for n in "$@"; do
    case $(command -v -- "$n" 2>/dev/null) in
      /*) found="$found$n$NL";;
      *) printf 'F|%s|missing\n' "$n";;
    esac
  done
  set -f
  set -- $found
  [ $# -eq 0 ] && { unset IFS; set +f; return; }
  paths=$(for n; do command -v -- "$n"; done)
  reals=$(readlink -f -- $paths 2>/dev/null || for x in $paths; do realpath -- "$x"; done)
  head -c 1 -- $reals >/dev/null 2>&1          # open each file first (NFS close-to-open)
  stats=$(stat -L -c '%d %i %s %.9Y %.9Z' -- $reals 2>/dev/null || stat -L -f '%d %i %z %Fm %Fc' -- $reals)
  # parallel blocks, zipped by the client: printf is a builtin, so no fork per name
  printf 'FN|%s\n' "$@"; printf 'FP|%s\n' $paths; printf 'FR|%s\n' $reals; printf 'FS|%s\n' $stats
  unset IFS; set +f
}
'''


def fast_resolve_script(names: list[str]) -> str:
    return FAST_LIB + "\nnode_info() { printf 'N|%s\\n' \"$(uname -sm)\"; }\nnode_info\nfast_resolve " + " ".join(f"'{n}'" for n in names)


def resolve_script(names: list[str], setup: list[str] | None = None) -> str:
    lines = [RESOLVE_LIB]
    for s in setup or []:
        lines.append(f"{s} >/dev/null 2>&1")
    lines.append("node_info")
    for n in names:
        lines.append(f"resolve '{n}'")
    return "\n".join(lines)


def probe_script(items: list[tuple[str, str, float, list[str]]], no_fsize: set[str] = frozenset()) -> str:
    """no_fsize: ids to probe without RLIMIT_FSIZE=0 (retry after SIGXFSZ)."""
    lines = [PROBE_LIB]
    for pid, path, to, args in items:
        argv = " ".join("'" + a.replace("'", "'\\''") + "'" for a in args)
        pre = "PROBE_FSIZE=unlimited " if pid in no_fsize else ""
        lines.append(f"{pre}probe '{pid}' '{path}' {max(1, int(round(to)))} {argv}")
    return "\n".join(lines)


def gate_script(names: list[str], allowed: set[str], node_class: str, step: str,
                probes: dict[str, tuple[float, list[str]]]) -> str:
    """One RPC. Hit path: fast_resolve (~5 forks), compare every key with the
    shipped allow-list, run the Step. Miss path: full resolve (magic, conda
    owner, jars) + rule probe for the missed names only, then exit 98 without
    running the Step; the client decides and sends the launch."""
    allow = "\n".join(sorted(allowed))
    probe_cases = "\n".join(
        f"    {n}) probe '{n}' \"$(command -v {n})\" {max(1, int(to))} " + " ".join("'" + a + "'" for a in args) + ";;"
        for n, (to, args) in probes.items())
    return "\n".join([
        RESOLVE_LIB, PROBE_LIB, FAST_LIB,
        "ALLOW='" + allow + "'",
        f"NC='{node_class}'",
        "out=$(fast_resolve " + " ".join(f"'{n}'" for n in names) + ")",
        'printf "%s\\n" "$out"',
        # rebuild keys exactly like key_for(): nc|real|ino|size|mtime|ctime
        "keys=$(printf '%s\\n' \"$out\" | awk -F'|' -v nc=\"$NC\" '"
        "$1==\"FN\"{n[++a]=$2} $1==\"FR\"{r[++b]=$2} $1==\"FS\"{s[++c]=$2} $1==\"F\"{print $2 \"\\t-\"} "
        "END{for(i=1;i<=a;i++){split(s[i],x,\" \"); print n[i] \"\\t\" nc \"|\" r[i] \"|\" x[2] \"|\" x[3] \"|\" x[4] \"|\" x[5]}}')",
        "MISSES=''",
        "TAB=$(printf '\\t')",
        'while IFS="$TAB" read -r n key; do',
        '  [ -z "$n" ] && continue',
        '  case "$NL$ALLOW$NL" in *"$NL$key$NL"*) ;; *) MISSES="$MISSES $n"; printf "M|%s|%s\\n" "$n" "$key";; esac',
        "done <<__KEYS__",
        "$keys",
        "__KEYS__",
        'if [ -z "$MISSES" ]; then printf "G|run\\n"; ' + step + '; exit $?; fi',
        "for n in $MISSES; do",
        "  resolve \"$n\"",
        '  case "$n" in',
        probe_cases,
        "  esac",
        "done",
        'printf "G|blocked\\n"; exit 98',
    ])


# ----------------------------------------------------------------------------
# Client side: parse records, cache, version extraction
# ----------------------------------------------------------------------------
def zip_fast(out: str) -> dict:
    cols = {"FN": [], "FP": [], "FR": [], "FS": []}
    missing = []
    for line in out.splitlines():
        t, _, rest = line.partition("|")
        if t in cols:
            cols[t].append(rest)
        elif t == "F":
            missing.append(rest.split("|")[0])
    res = {n: ["file", p, r, st, "", ""] for n, p, r, st in zip(cols["FN"], cols["FP"], cols["FR"], cols["FS"])}
    for n in missing:
        res[n] = ["missing"]
    return res


def parse_records(out: str) -> dict:
    recs = {"N": None, "R": {}, "C": {}, "V": {}, "J": {}, "P": {}, "W": {}, "M": {}, "G": None}
    for line in out.splitlines():
        parts = line.split("|")
        t = parts[0]
        if t == "N":
            recs["N"] = parts[1:]
        elif t == "R":
            recs["R"][parts[1]] = parts[2:]
        elif t in ("C", "V", "M"):
            recs[t][parts[1]] = parts[2:]
        elif t == "J":
            recs["J"].setdefault(parts[1], []).append(parts[2:])
        elif t == "P":
            recs["P"][parts[1]] = parts[2:]
        elif t == "W":
            recs["W"].setdefault(parts[1], []).append(parts[2])
        elif t == "G":
            recs["G"] = parts[1]
    return recs


def key_for(node_class: str, r: list[str]) -> str | None:
    if r[0] != "file":
        return None
    _, _path, real, st, _magic, _sh = r[:6]
    dev, ino, size, mtime, ctime = st.split()
    return f"{node_class}|{real}|{ino}|{size}|{mtime}|{ctime}"


def version_from_probe(rule, rc: int, out_hex: str, err_hex: str):
    out = bytes.fromhex(out_hex).decode("utf-8", "replace") if out_hex else ""
    err = bytes.fromhex(err_hex).decode("utf-8", "replace") if err_hex else ""
    if rule is None:
        return None, "no-rule"
    if rc not in rule["probe"]["ok_exit"]:
        return None, f"exit {rc} not in ok_exit"
    stream = rule["probe"]["stream"]
    text = {"stdout": out, "stderr": err}.get(stream, out + "\n" + err)
    m = re.search(rule["parse"]["regex"], text)
    if not m:
        return None, "regex-miss"
    return m.group("version"), "probe"


def version_from_conda(c: list[str]):
    owner = c[3] if len(c) > 3 else ""
    m = re.match(r"(.+)-([^-]+)-([^-]+)\.json$", owner)
    return (m.group(2), f"conda-meta:{m.group(1)}={m.group(2)}={m.group(3)}") if m else (None, None)
