# Prototype B (throwaway): what basis can an input edge reach?

Throwaway P0 prototype for Wisp 2.0, not product code. It measures which file reads a Step can observe on macOS: the Python audit hook (`py/readers_coverage.py`, `py/hook_overhead.py`), API-entry wrappers for C/C++ readers (`py/entry_shims.py`), a `DYLD_INSERT_LIBRARIES` open interposer (`macos/openlog.c`), Seatbelt report-mode tracing through `sandbox-exec` + `log stream` (`macos/sandbox_*.py`), libproc fd sampling (`macos/fd_sampling_probe.py`), and atime/FSEvents/`fs_usage`/`dtrace` probes (`macos/probes.sh`). `r/trace_reads.R` (driven by `r/run_r_coverage.py`) does the same for R with `trace()` on connection constructors and package entry points. Raw outputs are in `results/` and the Chinese report is `REPORT.zh-CN.md`.

To rerun, use a scratch directory outside the project (`S`) and a non-SIP Python 3.12 with numpy and PIL. For the library rows, also use a venv with pandas, pyarrow, h5py, anndata, pysam and polars:
1. Build the shim: `cc -dynamiclib -O2 -o $S/openlog.dylib macos/openlog.c`.
2. Run `$VENV/bin/python -B py/readers_coverage.py --python $VENV/bin/python --work $S/cov --shim $S/openlog.dylib --entry-shims --sandbox --out results/coverage_venv_macos.json`.
3. Run `python3 py/hook_overhead.py --work $S/bench --shim $S/openlog.dylib --out results/hook_overhead_py312_macos.json` (add `--unique 50000` for the all-distinct variant).
4. Run `macos/probes.sh $S/probes > results/macos_probes.txt`.
5. For R, run `python3 r/run_r_coverage.py --work $S/rcov --rlib $RLIB --shim $S/openlog.dylib --out results/coverage_r_macos.json` (needs Rscript, and data.table/readr in `$RLIB`).
6. Run each of `sandbox_report_probe.py`, `sandbox_report_dedup_scale.py`, `sandbox_report_dedup_window.py`, `sandbox_kernel_cells.py`, `fd_sampling_probe.py` and `py/hash_throughput.py` with `--work $S/<name> --out results/<name>.json`.

None of these needs sudo. The Seatbelt scripts need `log stream`, which worked here for an admin user; it has not been tried as a standard user.
