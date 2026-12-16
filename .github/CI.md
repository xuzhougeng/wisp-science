# CI routing

`ci-changes.yml` calls `scripts/ci_scope.py` for the complete PR merge-base diff
or push before/after diff. NUL-delimited paths with rename detection disabled
include deletions and both sides of renames. Unknown build inputs and missing
commits/events/diffs conservatively select all groups.

| Change | Selected jobs |
| --- | --- |
| Shared DTO/sync, Tauri, contracts, root Cargo/config | Rust, headless, desktop, WebView |
| Other Rust crates, skills, runtime assets | Backend/headless, desktop regressions |
| `ui/**`, `ui-tests/**`, Leptos vendor | WebView; fast asset inputs also select frontend-assets |
| Tao vendor | Rust and desktop regressions |
| Relay JavaScript | Relay worker checks |
| `docs/skill-authoring.md` | Rust (its examples are compiled into a test) |
| Website and other docs | None here; see `website.yml` below |
| Release notes/helper | Release-notes helper |
| Desktop packaging workflows, `pages.yml` | WebView (a Playwright test reads them) |
| Workflows with their own triggers (below) | None |

These workflows do not use `ci_scope.py`. Each has its own path filters:

| Workflow | Starts on |
| --- | --- |
| `ios.yml` | `apps/ios/**`, `contracts/**` |
| `android.yml` | `apps/android/**`, the iOS `DemoData` it packages, `contracts/**` |
| `android-icons.yml` | Desktop icon set, iOS app icon, exported drawables |
| `server.yml` | Crates `wisp-server` depends on, its deployment files |
| `relay-image.yml` | `crates/wisp-sync/**` except the Cloudflare relay |
| `website.yml`, `pages.yml`, `docs-cloudflare-deploy.yml` | Published site files; `docs/*.md` is not published |

Releases are separate too: `v*` tags build the desktop installers and the relay
image, `android-v*` tags build only the APK. iOS has no release workflow.

SwiftUI/WinUI desktop jobs, the GPUI desktop jobs, generated design checks and
the parity-ledger gate have been removed; the Tauri WebView is the only
desktop. `ios.yml` runs protocol tests, unsigned simulator builds and app unit
tests, and keeps the result artifacts.

When changing routing, update `scripts/test_ci_scope.py`. Local execution needs
permission under `AGENTS.md`. Cover mobile-only, WebView-only, mixed backend,
renamed/deleted, large and unknown-path diffs. Require `changes / detect` so a
failed selector cannot pass through skipped dependent jobs.
