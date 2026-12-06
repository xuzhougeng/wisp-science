"""Q3: misbehaving executables built here (scratch dir only), run through the
probe wrapper, to see which safety rule catches what.

Each fake tool is run with argv [--version] under combinations of:
  stdin closed vs open pipe; Seatbelt (no network, no writes outside cwd) on/off
  for the harmless ones; RLIMIT_FSIZE=0 on/off; HOME pointed at a scratch dir.
A per-probe token in the environment lets us find escaped (daemonised) children.
"""
import os, stat, subprocess, sys, tempfile, textwrap, uuid
from common import run_limited, minimal_env, write_json

BIN = tempfile.mkdtemp(prefix="proto-d-fakebins-")
PY = "/opt/homebrew/bin/python3.12"
FAKES = {
 "reads_stdin":  "#!/bin/sh\ncat >/dev/null\necho 'reads_stdin 1.0'\n",
 "does_work":    "#!/bin/sh\necho started > result.txt\nsleep 20\necho 'does_work 1.0'\n",
 "arg_as_file":  "#!/bin/sh\necho 'payload payload payload' > \"$1\"\necho 'arg_as_file 1.0'\n",
 "writes_home":  "#!/bin/sh\necho x >> \"$HOME/.fake_toolrc\" && echo wrote-home\necho 'writes_home 1.0'\n",
 "daemonizes":   f"#!{PY}\nimport os,sys,time\nif os.fork()==0:\n    os.setsid()\n    for fd in (0,1,2): os.close(fd)\n    time.sleep(30); os._exit(0)\nprint('daemonizes 1.0')\n",
 "huge_output":  "#!/bin/sh\nyes 'xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx' | head -c 209715200\necho 'huge 1.0'\n",
 "network":      f"#!{PY}\nimport socket\ntry:\n    socket.create_connection(('1.1.1.1', 53), timeout=2); print('network: connected')\nexcept OSError as e:\n    print('network: blocked', e)\nprint('network 1.0')\n",
 "tty_prompt":   "#!/bin/sh\nif exec 3</dev/tty; then read -r answer <&3; echo got=$answer; else echo no-tty; fi\necho 'tty_prompt 1.0'\n",
 "ignores_term": "#!/bin/sh\ntrap '' TERM\nsleep 20\n",
}
for name, body in FAKES.items():
    p = os.path.join(BIN, name)
    open(p, "w").write(body)
    os.chmod(p, 0o755)

def escaped(token, path):
    # macOS 27: `ps -E` no longer shows other processes' environment (measured),
    # so the env token finds nothing; fall back to matching the executable path
    # in argv. On Linux /proc/<pid>/environ or a cgroup would be used instead.
    r = subprocess.run(["ps", "-Ewwo", "pid=,command="], capture_output=True, text=True)
    by_token = [l.split()[0] for l in r.stdout.splitlines() if token in l]
    r = subprocess.run(["pgrep", "-f", path], capture_output=True, text=True)
    by_path = r.stdout.split()
    pids = sorted(set(by_token) | set(by_path))
    for pid in pids:
        try: os.kill(int(pid), 9)
        except Exception: pass
    return {"by_env_token": len(by_token), "by_argv_path": len(by_path)}

rows = []
for name in FAKES:
    for stdin_mode in ("devnull", "open_pipe"):
        for fsize in (False, True):
            if stdin_mode == "open_pipe" and fsize:
                continue
            token = uuid.uuid4().hex
            home = tempfile.mkdtemp(prefix="probe-home-")
            env = minimal_env({"WISP_PROBE_TOKEN": token, "HOME": home})
            r = run_limited([os.path.join(BIN, name), "--version"], timeout=3.0,
                            stdin_mode=stdin_mode, fsize_zero=fsize, sandbox=True, env=env)
            esc = escaped(token, os.path.join(BIN, name))
            rows.append({"fake": name, "stdin": stdin_mode, "fsize_zero": fsize,
                         "exit": r.get("exit"), "timed_out": r.get("timed_out"),
                         "elapsed_ms": r.get("elapsed_ms"), "stdout_bytes": r.get("stdout_bytes"),
                         "stdout_tail": r.get("stdout", "")[-120:], "stderr_head": r.get("stderr", "")[:160],
                         "created_in_cwd": r.get("created_in_cwd"),
                         "home_written": os.listdir(home), "escaped": esc})
            print(name, stdin_mode, fsize, r.get("exit"), r.get("timed_out"), r.get("created_in_cwd"), os.listdir(home), esc, r.get("stdout", "")[-60:].strip(), file=sys.stderr)

# Real tools under RLIMIT_FSIZE=0: does the guard break legitimate probes?
real = []
for argv in (["java", "-version"], ["Rscript", "--version"], ["python3.12", "--version"],
             ["node", "--version"], ["git", "--version"], ["brew", "--version"], ["uv", "--version"]):
    import shutil
    p = shutil.which(argv[0])
    if not p: continue
    a = run_limited([p] + argv[1:], timeout=5, fsize_zero=True)
    b = run_limited([p] + argv[1:], timeout=5, fsize_zero=False)
    real.append({"argv": argv, "fsize0_exit": a.get("exit"), "normal_exit": b.get("exit"),
                 "same_output": (a.get("stdout"), a.get("stderr")) == (b.get("stdout"), b.get("stderr"))})
    print(real[-1], file=sys.stderr)

write_json("safety_tests.json", {"fakes": rows, "real_tools_fsize0": real})
