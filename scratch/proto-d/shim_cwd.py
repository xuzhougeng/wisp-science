"""Q2: a path-keyed cache assumes one resolved file = one version. Version-manager
shims (rustup, pyenv, asdf, mise, ...) break that: the same file picks the
toolchain from the CWD (rust-toolchain.toml) or the environment. Measured with
rustup, which is installed here with two toolchains (stable = 1.99.0, 1.99.1).
Runs under the Seatbelt profile (no network), so a missing toolchain cannot
trigger a download.
"""
import os, shutil, tempfile
from common import run_limited, write_json

rustc = shutil.which("rustc")
rows = []
for label, toolchain_file, env_override in [
    ("plain scratch cwd", None, None),
    ("cwd with rust-toolchain.toml channel=1.99.1", '[toolchain]\nchannel = "1.99.1"\n', None),
    ("plain cwd + RUSTUP_TOOLCHAIN=1.99.1", None, "1.99.1"),
]:
    d = tempfile.mkdtemp(prefix="shim-")
    if toolchain_file:
        open(os.path.join(d, "rust-toolchain.toml"), "w").write(toolchain_file)
    env = None
    if env_override:
        from common import minimal_env
        env = minimal_env({"RUSTUP_TOOLCHAIN": env_override})
    r = run_limited([rustc, "--version"], cwd=d, env=env)
    st = os.stat(os.path.realpath(rustc))
    rows.append({"case": label, "invoked": rustc, "resolved": os.path.realpath(rustc),
                 "resolved_ino": st.st_ino, "resolved_size": st.st_size, "resolved_mtime_ns": st.st_mtime_ns,
                 "stdout": r["stdout"].strip(), "exit": r["exit"]})
    shutil.rmtree(d)
    print(rows[-1]["case"], "->", rows[-1]["stdout"])
write_json("shim_cwd.json", rows)
