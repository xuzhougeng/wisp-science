# CI routing

`scripts/ci_scope.py` decides what a change builds and tests. `ci-changes.yml`
runs it for `test.yml`, and `scripts/affected_tests.py` uses it for local runs.

- **A pull request tests the modules it changes.** A crate is tested when its own
  files change, or files its code reads. Those outside files are found by
  scanning for `include_str!`, `include_bytes!` and `#[path]`; directories opened
  at run time are listed in `READ_AT_RUN_TIME`.
- **Modules that only depend on a changed one are compiled, not tested**
  (`cargo check --all-targets` in the MSRV leg of the `rust` job). `wisp-dto`
  additionally runs its serde contract tests, which live in `wisp-tauri`.
- **A push to `main` tests everything.** That is where a change that breaks the
  behavior of an unchanged module is caught. Its path filter skips pushes no job
  reads, so a documentation merge cannot cancel the complete run before it.
- **Shared build inputs and unknown files select everything**, as does a missing
  or unreadable diff. Deleted files and both sides of renames count as changed.

| Change on a pull request | Tested | Also |
| --- | --- | --- |
| One crate, e.g. `crates/wisp-store` | That crate (Windows and macOS too for its per-OS regressions) | Dependents compiled; headless agent suite when the CLI contains it |
| `src-tauri/**` | `wisp-tauri` | Native window regressions on Windows and macOS |
| `ui/**`, `ui-tests/**`, Leptos vendor | UI unit tests and wasm check (not for `ui-tests/`), Playwright | |
| `crates/wisp-dto/**` | `wisp-dto`, DTO contract | All dependents and the UI compiled, UI unit tests |
| `python/**`, skill `*.py` | Python tests on three OSes, `wisp-runtime` or `wisp-skills` | Dependents compiled |
| `docs/*.md`, `apps/**` | None here | See the workflows below |
| `Cargo.toml`, `Cargo.lock`, `.cargo/**`, toolchain, `test.yml`, `ci-changes.yml`, the selection scripts, unknown files | Everything | |

`tests-passed` is the check to require in branch rules. It waits for every job
and accepts skipped ones. Do not require the others: a skipped matrix job never
reports the names of its legs, and a workflow with path filters may not start.

These workflows do not use `ci_scope.py`. Each has its own path filters:

| Workflow | Starts on |
| --- | --- |
| `ios.yml` | `apps/ios/**`, `contracts/**` |
| `android.yml` | `apps/android/**`, the iOS `DemoData` it packages, `contracts/**` |
| `android-icons.yml` | Desktop icon set, iOS app icon, exported drawables |
| `server.yml` | `crates/wisp-server/**` and deployment files; on `main` also the crates it depends on |
| `relay-image.yml` | `crates/wisp-sync/**` except the Cloudflare relay |
| `website.yml`, `pages.yml`, `docs-cloudflare-deploy.yml` | Published site files; `docs/*.md` is not published |

Releases are separate too: `v*` tags build the desktop installers and the relay
image, `android-v*` tags build only the APK. iOS has no release workflow.

SwiftUI/WinUI desktop jobs, the GPUI desktop jobs, generated design checks and
the parity-ledger gate have been removed; the Tauri WebView is the only
desktop. `ios.yml` runs protocol tests, unsigned simulator builds and app unit
tests, and keeps the result artifacts.

When changing routing, update `scripts/test_ci_scope.py`
(`python3 -m unittest discover -s scripts -p 'test_*.py'`, about a second). It
checks the typical changes, the fallback to everything, that every output is
used by `test.yml`, that `tests-passed` waits for every job, and that the push
filter agrees with the script for every file in the repository.
