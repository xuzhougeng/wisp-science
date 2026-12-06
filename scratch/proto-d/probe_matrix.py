"""Q3: run the generic fallback forms against well-known installed tools.

Every form is run independently (not stop-at-first-success) so the matrix shows
what each form does. Two stdin modes: closed (/dev/null) and an open pipe that
never delivers EOF, to expose tools that read stdin. All runs: scratch cwd,
minimal env, 3 s timeout with process-group kill, Seatbelt profile denying
network and writes outside the scratch cwd.
"""
import re, shutil, sys
from common import run_limited, write_json

TOOLS = ["Rscript", "R", "python3", "python3.12", "java", "perl", "ruby", "node",
         "npm", "go", "rustc", "cargo", "git", "curl", "openssl", "ssh", "rsync",
         "jq", "sqlite3", "uv", "pip3", "zstd", "xz", "tar", "gzip", "bzip2",
         "make", "clang", "gcc", "brew", "micromamba", "awk", "sed", "grep",
         "sort", "find"]
FORMS = [["--version"], ["-V"], ["version"]]
VERSION_RE = re.compile(r"(?<![\w.])v?(\d+\.\d+(?:\.\d+)*(?:[-_+.]?[A-Za-z0-9]+)*)")

def first_version(text):
    m = VERSION_RE.search(text)
    return m.group(1) if m else None

rows = []
for tool in TOOLS:
    path = shutil.which(tool)
    if not path:
        continue
    for form in FORMS:
        for stdin_mode in ("devnull", "open_pipe"):
            r = run_limited([path] + form, timeout=3.0, stdin_mode=stdin_mode)
            combined = (r.get("stdout", "") + "\n" + r.get("stderr", ""))
            rows.append({
                "tool": tool, "path": path, "form": form, "stdin": stdin_mode,
                "exit": r.get("exit"), "timed_out": r.get("timed_out"),
                "elapsed_ms": r.get("elapsed_ms"),
                "stdout_head": r.get("stdout", "")[:300],
                "stderr_head": r.get("stderr", "")[:300],
                "stdout_bytes": r.get("stdout_bytes"), "stderr_bytes": r.get("stderr_bytes"),
                "created_in_cwd": r.get("created_in_cwd"),
                "group_survivors": r.get("group_survivors"),
                "first_version_token": first_version(combined),
                "sandbox_denied": "deny" in combined.lower() or "Operation not permitted" in combined,
            })
            print(tool, form, stdin_mode, r.get("exit"), r.get("timed_out"), r.get("elapsed_ms"), first_version(combined), r.get("created_in_cwd"), file=sys.stderr)
write_json("probe_matrix.json", rows)
