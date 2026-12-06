"""Q1/Q5: pull executable invocations out of a shell command line.

Deliberately one level deep and conservative: it returns what the command
line *shows*, tagged with how it was found, and flags what it cannot see.

Output per invocation:
  name      the word the shell will look up (or an absolute/relative path)
  via       direct | wrapper:<w> | env-runner:<r> | container:<image> | script:<file>
  setup     environment-changing commands that precede it in the same line
            (module load, conda activate, source .../activate, export PATH=)
  basis     inferred (always: this is parsing, not observation)
  hidden    True when the invocation is an interpreter/engine running a script or
            workflow whose inner tools are not on the command line
"""

from __future__ import annotations

import os
import re
import shlex

SEPARATORS = {"|", "||", "&&", ";", "&", "(", ")", "\n", "|&"}
BUILTINS = {
    "cd", "echo", "printf", "test", "[", "[[", "export", "set", "unset", "true", "false",
    "read", "if", "then", "else", "elif", "fi", "for", "do", "done", "while", "until",
    "case", "esac", "in", "function", "return", "exit", "local", "shift", "trap", "wait",
    "eval", "exec", "command", "builtin", ":", "{", "}", "!", "source", ".", "alias",
    "pushd", "popd", "umask", "ulimit",
}
# wrappers whose next non-option word is the real command; value = number of
# positional args the wrapper itself consumes before the command
WRAPPERS = {"time": 0, "nice": 0, "nohup": 0, "stdbuf": 0, "env": 0, "sudo": 0,
            "timeout": 1, "taskset": 1, "xargs": 0, "srun": 0, "mpirun": 0, "mpiexec": 0,
            "ionice": 0, "chrt": 1, "numactl": 0}
# options of wrappers that take a value
WRAPPER_VALUE_OPTS = {"-n", "-np", "-c", "-N", "-p", "-u", "-s", "-k", "-o", "-e", "-i",
                      "--cpus-per-task", "--mem", "-t", "--time", "-I", "-L", "-P", "-a"}
ENV_RUNNERS = {
    ("conda", "run"), ("mamba", "run"), ("micromamba", "run"), ("pixi", "run"),
    ("uv", "run"), ("poetry", "run"), ("pipenv", "run"),
}
CONTAINER = {("docker", "run"), ("podman", "run"), ("singularity", "exec"),
             ("singularity", "run"), ("apptainer", "exec"), ("apptainer", "run")}
CONTAINER_VALUE_OPTS = {"-v", "--volume", "-e", "--env", "-w", "--workdir", "--name",
                        "-u", "--user", "--entrypoint", "-B", "--bind", "--network",
                        "--platform", "--gpus", "-m", "--memory", "--cpus", "--mount",
                        "-H", "--home", "--pwd", "--overlay"}
INTERPRETERS = {"bash", "sh", "zsh", "dash", "ksh", "python", "python3", "Rscript", "R",
                "perl", "ruby", "node", "julia", "java"}
ENGINES = {"snakemake", "nextflow", "cromwell", "miniwdl", "cwltool", "make"}
SETUP_RE = re.compile(r"^(module|ml|conda|mamba|micromamba|source|\.|export|spack|eval)$")


def tokenize(command: str) -> list[str]:
    # keep fd duplications (2>&1, >&2) away from the & separator
    command = re.sub(r"(\d*[<>])&(\d+|-)", r"\1__DUP__\2", command)
    lex = shlex.shlex(command, posix=True, punctuation_chars="|&;()")
    lex.whitespace_split = True
    lex.commenters = "#"
    tokens = []
    for tok in lex:
        tokens.append(tok)
    return tokens


def simple_commands(tokens: list[str]) -> list[list[str]]:
    out, cur = [], []
    for t in tokens:
        if t in SEPARATORS or set(t) <= set("|&;()"):
            if cur:
                out.append(cur)
            cur = []
        else:
            cur.append(t)
    if cur:
        out.append(cur)
    return out


def strip_assignments_and_redirects(words: list[str]) -> list[str]:
    i = 0
    while i < len(words) and re.match(r"^[A-Za-z_][A-Za-z0-9_]*=", words[i]):
        i += 1
    rest, skip = [], False
    for w in words[i:]:
        if skip:
            skip = False
            continue
        if "__DUP__" in w:
            continue
        if re.match(r"^\d*[<>]{1,2}&?$", w):
            skip = True
            continue
        if re.match(r"^\d*[<>]{1,2}&?\S+", w):
            continue
        rest.append(w)
    return rest


def skip_options(words: list[str], i: int, value_opts: set[str]) -> int:
    while i < len(words) and words[i].startswith("-"):
        if words[i] in value_opts:
            i += 2
        else:
            i += 1
    return i


def parse(command: str) -> list[dict]:
    try:
        tokens = tokenize(command)
    except ValueError as exc:
        return [{"name": None, "error": f"unparseable: {exc}", "basis": "inferred"}]
    found: list[dict] = []
    setup: list[str] = []
    for words in simple_commands(tokens):
        words = strip_assignments_and_redirects(words)
        if not words:
            continue
        head = words[0]
        if SETUP_RE.match(head) and not (head in ("conda", "mamba", "micromamba") and len(words) > 1 and words[1] == "run"):
            if head in ("source", ".") and len(words) > 1 and words[1].endswith(".sh") and "activate" not in words[1]:
                found.append({"name": head, "via": f"script:{words[1]}", "setup": list(setup),
                              "basis": "inferred", "hidden": True})
            setup.append(" ".join(words))
            continue
        via = "direct"
        i = 0
        while i < len(words) and words[i] in WRAPPERS:
            w = words[i]
            via = f"wrapper:{w}" if via == "direct" else via
            i = skip_options(words, i + 1, WRAPPER_VALUE_OPTS)
            if w == "env":
                while i < len(words) and "=" in words[i]:
                    i += 1
            i += WRAPPERS[w]
        if i >= len(words):
            continue
        head = words[i]
        nxt = words[i + 1] if i + 1 < len(words) else None
        if (head, nxt) in ENV_RUNNERS:
            j = i + 2
            env_name = None
            while j < len(words) and words[j].startswith("-"):
                if words[j] in ("-n", "--name", "-p", "--prefix", "-e", "--environment"):
                    env_name = words[j + 1] if j + 1 < len(words) else None
                    j += 2
                else:
                    j += 1
            found.append({"name": head, "via": "direct", "setup": list(setup), "basis": "inferred", "hidden": False})
            if j < len(words):
                found.append({"name": words[j], "via": f"env-runner:{head}:{env_name or 'default'}",
                              "setup": list(setup), "basis": "inferred", "hidden": False})
            continue
        if (head, nxt) in CONTAINER:
            j = skip_options(words, i + 2, CONTAINER_VALUE_OPTS)
            image = words[j] if j < len(words) else None
            found.append({"name": head, "via": "direct", "setup": list(setup), "basis": "inferred", "hidden": False})
            if j + 1 < len(words):
                found.append({"name": words[j + 1], "via": f"container:{image}", "setup": [],
                              "basis": "inferred", "hidden": False})
            continue
        if head in BUILTINS:
            continue
        if head.startswith("$"):
            found.append({"name": head, "via": "variable", "setup": list(setup), "basis": "inferred",
                          "hidden": True, "error": "command is a variable: unresolvable before run"})
            continue
        entry = {"name": head, "via": via, "setup": list(setup), "basis": "inferred", "hidden": False}
        base = os.path.basename(head)
        if base in INTERPRETERS:
            j = i + 1
            while j < len(words) and words[j].startswith("-"):
                if words[j] in ("-c", "-e"):
                    entry["inline_code"] = True
                    break
                if words[j] == "-m" and j + 1 < len(words):
                    entry["module"] = words[j + 1]
                    entry["hidden"] = True
                    break
                j += 1
            if j < len(words) and not entry.get("inline_code") and "module" not in entry:
                entry["script"] = words[j]
                entry["hidden"] = True
            if entry.get("inline_code"):
                entry["hidden"] = True
        elif base in ENGINES:
            entry["engine"] = base
            entry["hidden"] = True
        elif "/" in head and not head.startswith("/"):
            entry["project_relative"] = True  # ./run.sh, bin/tool: project-local executable
            entry["hidden"] = True
        found.append(entry)
    return found


def parse_script(text: str) -> list[dict]:
    """One level of a shell script: line by line, with plain VAR=value
    assignments tracked and substituted (no functions, loops, sourcing or
    command substitution: those stay unknown)."""
    env: dict[str, str] = {}
    found: list[dict] = []
    for raw in text.splitlines():
        line = raw.strip()
        if not line or line.startswith("#"):
            continue
        m = re.match(r"^([A-Za-z_][A-Za-z0-9_]*)=(\S*)$", line)
        if m and "$(" not in line and "`" not in line:
            env[m.group(1)] = m.group(2).strip("'\"")
            continue
        def sub(mm):
            return env.get(mm.group(1) or mm.group(2), mm.group(0))
        line = re.sub(r"\$\{([A-Za-z_][A-Za-z0-9_]*)\}|\$([A-Za-z_][A-Za-z0-9_]*)", sub, line)
        for e in parse(line):
            e["via"] = "script-line" if e.get("via") == "direct" else e.get("via")
            found.append(e)
    return found


if __name__ == "__main__":
    import json
    import sys
    for line in sys.argv[1:]:
        print(json.dumps(parse(line), indent=1))
