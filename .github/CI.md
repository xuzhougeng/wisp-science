# CI routing

`ci-changes.yml` calls `scripts/ci_scope.py` for the complete PR merge-base diff
or push before/after diff. NUL-delimited paths with rename detection disabled
include deletions and both sides of renames. Unknown build inputs and missing
commits/events/diffs conservatively select all groups.

| Change | Selected jobs |
| --- | --- |
| `apps/ios/**`, `ios.yml` | iOS protocol tests, app compilation and unit tests |
| `apps/android/**` | Independent Android workflow filters |
| Shared DTO/sync, Tauri, contracts, root Cargo/config | Rust, headless, desktop, WebView, iOS |
| Other Rust crates, skills, runtime assets | Backend/headless, desktop regressions |
| `ui/**`, `ui-tests/**`, Leptos vendor | WebView; fast asset inputs also select frontend-assets |
| Tao vendor | Rust and desktop regressions |
| Relay JavaScript | Relay worker checks |
| Website/docs | Existing Website filters; no application builds |
| Release notes/helper | Release-notes helper |

SwiftUI/WinUI desktop jobs, the GPUI desktop jobs, generated design checks and
the parity-ledger gate have been removed; the Tauri WebView is the only
desktop. `ios.yml` retains protocol tests, unsigned simulator builds, app unit
tests and result artifacts. Android remains independent.

When changing routing, update `scripts/test_ci_scope.py`. Local execution needs
permission under `AGENTS.md`. Cover iOS-only, WebView-only, mixed backend,
renamed/deleted, large and unknown-path diffs. Require `changes / detect` so a
failed selector cannot pass through skipped dependent jobs.
