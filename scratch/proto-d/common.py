"""Shared helpers for prototype D (throwaway, not product code).

- sanitize(): strip home directory, user name and host name from anything we
  write to results/ (the branch may become public).
- run_limited(): run one argv with the probe safety rules applied:
  closed stdin, scratch cwd, minimal env, wall-clock timeout that kills the
  whole process group, output cap, optional RLIMIT_FSIZE=0 and an optional
  macOS Seatbelt profile that denies network and writes outside the scratch dir.
"""

from __future__ import annotations

import getpass
import json
import os
import re
import resource
import signal
import socket
import subprocess
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
RESULTS = HERE / "results"
HOME = str(Path.home())
USER = getpass.getuser()
HOST = socket.gethostname().split(".")[0]


_TMP = os.path.realpath(tempfile.gettempdir())
_SCRATCH = os.environ.get("PROTO_D_SCRATCH", "")


def sanitize(value):
    if isinstance(value, str):
        s = value
        if _SCRATCH:
            s = s.replace(os.path.realpath(_SCRATCH), "<scratch>").replace(_SCRATCH, "<scratch>")
        s = re.sub(r"/private/tmp/claude-\d+/[^\s\"'|]*?/scratchpad", "<scratch>", s)
        s = s.replace(_TMP, "<tmp>").replace(_TMP.replace("/private", ""), "<tmp>")
        s = s.replace(HOME, "~")
        if USER:
            s = s.replace(USER, "<user>")
        if HOST and len(HOST) > 3:
            s = s.replace(HOST, "<host>")
        return s
    if isinstance(value, dict):
        return {sanitize(k): sanitize(v) for k, v in value.items()}
    if isinstance(value, (list, tuple)):
        return [sanitize(v) for v in value]
    return value


def write_json(name: str, data) -> Path:
    RESULTS.mkdir(exist_ok=True)
    path = RESULTS / name
    path.write_text(json.dumps(sanitize(data), indent=2, ensure_ascii=False) + "\n")
    return path


SAFE_ENV_KEYS = ("PATH", "HOME", "LANG", "TERM")


def minimal_env(extra: dict | None = None) -> dict:
    env = {k: os.environ[k] for k in SAFE_ENV_KEYS if k in os.environ}
    env["LC_ALL"] = "C"
    # Pagers and interactive prompts are a classic way for --version /
    # help output to block: force them off.
    env["PAGER"] = "cat"
    env["GIT_PAGER"] = "cat"
    env["MANPAGER"] = "cat"
    env["NO_COLOR"] = "1"
    env["HOMEBREW_NO_AUTO_UPDATE"] = "1"
    env["HOMEBREW_NO_ANALYTICS"] = "1"
    env["NXF_OFFLINE"] = "true"
    if extra:
        env.update(extra)
    return env


def seatbelt_profile(scratch: str) -> str:
    """Allow everything except network and writes outside scratch + /dev."""
    scratch = os.path.realpath(scratch)
    tmp = os.path.realpath(tempfile.gettempdir())
    return f"""(version 1)
(allow default)
(deny network*)
(deny file-write*)
(allow file-write* (subpath "{scratch}") (subpath "/dev") (subpath "{tmp}") (subpath "/private/var/folders"))
"""


def run_limited(
    argv: list[str],
    *,
    timeout: float = 5.0,
    stdin_mode: str = "devnull",  # devnull | open_pipe
    cwd: str | None = None,
    sandbox: bool = True,
    fsize_zero: bool = False,
    max_output: int = 64 * 1024,
    env: dict | None = None,
) -> dict:
    own_cwd = cwd is None
    if own_cwd:
        cwd = tempfile.mkdtemp(prefix="probe-cwd-")
    before = set(os.listdir(cwd))
    full = list(argv)
    profile_path = None
    if sandbox:
        fd, profile_path = tempfile.mkstemp(suffix=".sb")
        with os.fdopen(fd, "w") as fh:
            fh.write(seatbelt_profile(cwd))
        full = ["/usr/bin/sandbox-exec", "-f", profile_path] + full

    def preexec():
        os.setsid()
        if fsize_zero:
            resource.setrlimit(resource.RLIMIT_FSIZE, (0, 0))
        # CPU limit as a second line of defence against busy loops.
        resource.setrlimit(resource.RLIMIT_CPU, (int(timeout) + 2, int(timeout) + 3))

    # An "open pipe" stdin models a caller that never closes stdin (the
    # parent's terminal or an ssh channel): we hold the write end until the
    # child exits or the timeout fires.
    hold_w = None
    if stdin_mode == "devnull":
        stdin = subprocess.DEVNULL
    else:
        stdin, hold_w = os.pipe()
    t0 = time.perf_counter()
    try:
        proc = subprocess.Popen(
            full,
            stdin=stdin,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            cwd=cwd,
            env=env or minimal_env(),
            preexec_fn=preexec,
        )
    except OSError as exc:
        return {"argv": argv, "spawn_error": str(exc), "elapsed_ms": 0.0}
    if hold_w is not None:
        os.close(stdin)
    timed_out = False
    try:
        out, err = proc.communicate(timeout=timeout)
    except subprocess.TimeoutExpired:
        timed_out = True
        try:
            os.killpg(proc.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        try:
            out, err = proc.communicate(timeout=2)
        except subprocess.TimeoutExpired:
            # A child left the group (setsid) and still holds our pipes.
            out, err = b"", b"<pipes held open by an escaped child>"
    if hold_w is not None:
        os.close(hold_w)
    elapsed = (time.perf_counter() - t0) * 1000
    if profile_path:
        os.unlink(profile_path)
    after = set(os.listdir(cwd))
    created = sorted(after - before)
    # Leftover processes in the group (daemonised children)?
    survivors = False
    try:
        os.killpg(proc.pid, 0)
        survivors = True
        os.killpg(proc.pid, signal.SIGKILL)
    except (ProcessLookupError, PermissionError):
        pass
    result = {
        "argv": argv,
        "exit": proc.returncode,
        "timed_out": timed_out,
        "elapsed_ms": round(elapsed, 2),
        "stdout": out[:max_output].decode("utf-8", "replace"),
        "stderr": err[:max_output].decode("utf-8", "replace"),
        "stdout_bytes": len(out),
        "stderr_bytes": len(err),
        "created_in_cwd": created,
        "group_survivors": survivors,
    }
    if own_cwd:
        subprocess.run(["rm", "-rf", cwd])
    return result
