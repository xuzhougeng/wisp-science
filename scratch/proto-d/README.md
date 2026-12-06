# Prototype D: tool-version cache key and probing protocol (throwaway)

Not product code. Answers the 2.0 design question "how do we learn, cheaply and
safely, which tool versions a Step will call on a (remote) execution context?"
The report is `REPORT.zh-CN.md`.

## Files

| File | What it does |
|---|---|
| `common.py` | probe wrapper (`run_limited`: closed stdin, setsid, scratch cwd, timeout + group kill, RLIMIT_FSIZE, Seatbelt profile) and `sanitize()` for results |
| `rules.toml` | the rule table (41 entries; `status` says measured-macos / measured-linux / regex-only / untested) |
| `probe_matrix.py` | Q3: `--version`, `-V`, `version` x closed/open stdin against 36 installed tools |
| `rules_eval.py` | Q3/Q4: run rule probes for installed tools, check regexes against documented samples, timings |
| `safety_tests.py` | Q3: fake misbehaving executables (stdin readers, workers, daemons, network, tty, huge output) |
| `hash_bench.py` | Q2: sha256/blake2b/md5/partial hash cost, warm and F_NOCACHE (uncached) |
| `hardlink_upgrade.py` | Q2: ino/size/mtime/ctime across conda-style upgrades in a scratch hard-link layout |
| `shim_cwd.py` | Q2: rustup shim gives different versions for the same file depending on cwd/env |
| `metadata_sources.py` | Q2/Q4: Homebrew, dist-info, R DESCRIPTION, simulated conda-meta: cost and mtime semantics |
| `cmdparse.py` | Q1/Q5: executable names from a command line; one level of script parsing |
| `resolver.py` | Q1: remote-side sh library (fast resolve, full resolve, safe probe, fused gate) + client parsing |
| `protocol_bench.py` | Q1: runs the protocol over a persistent local `sh` with Wisp's ssh_master framing |
| `exec_observe.py` | Q5: static one-level parse vs Seatbelt `process-exec` reports for `bash run.sh` |
| `sanitize_results.py` | re-applies `sanitize()` to `results/*.json` |
| `remote/remote_bench.sh`, `remote/client_rtt.sh` | kit for a real Linux SSH host; run once on a user-approved CentOS 8 host |
| `remote/ingest_remote.py` | sanitizes the raw remote output (kept outside the repo) into `results/remote_linux.json`; host and user come from `PROTO_D_REMOTE_SECRETS` |
| `results/*.json` | raw results, sanitized (no home dir, user, host or scratch paths) |

## Rerun (macOS, stdlib Python 3.11+)

```bash
export PROTO_D_SCRATCH="$(mktemp -d)"
cd scratch/proto-d
python3 probe_matrix.py && python3 rules_eval.py && python3 safety_tests.py
python3 hash_bench.py && python3 hardlink_upgrade.py && python3 shim_cwd.py
python3 metadata_sources.py && python3 protocol_bench.py && python3 exec_observe.py
python3 sanitize_results.py
```

`protocol_bench.py` must run before `exec_observe.py` (it builds the fake world).
`shim_cwd.py` expects rustup with a `1.99.1` toolchain; `exec_observe.py` needs
`log stream` to be readable. Every probe of a real tool runs under a Seatbelt
profile that denies network and writes outside a scratch dir; the bare
`version` form is only ever run that way.
