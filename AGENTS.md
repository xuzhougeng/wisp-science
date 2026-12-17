# AGENTS.md

## Project Orientation

wisp-science is a Rust local-first scientific computing agent. The long-term product direction is a research workbench: local, WSL, SSH servers, GPU hosts, schedulers, literature tools, runs, data assets, artifacts, papers, and decisions should be represented as one project-level control plane. The durable product nouns are `Project`, `ExecutionContext`, `DataAsset`, `Run`, `Artifact`, `Paper`, and `Decision`.

Do not implement broad product vision in one change. Prefer small PRs that add one durable abstraction, persistence table, tool, UI surface, or testable behavior at a time.

## Repository Layout

- `crates/wisp-core/`: agent loop, context management, memory, provenance helpers.
- `crates/wisp-tools/`: built-in tools such as read/write/edit/search/grep/shell.
- `crates/wisp-store/`: sqlx SQLite store. The base schema is `crates/wisp-store/migrations/0000_init.sql`; later migrations are either numbered `.sql` files in that directory or inline Rust steps, and all of them are applied by the idempotent, name-recorded migration code in `crates/wisp-store/src/lib.rs` (a new `.sql` file does nothing until it is wired in there).
- `crates/wisp-runtime/`: managed runtime support (currently the persistent Python REPL tool).
- `crates/wisp-skills/`: SKILL.md discovery and use_skill tool.
- `crates/wisp-dto/`: shared serde DTOs for the UI ⇄ Tauri invoke/event contract. Compiles for wasm32 and native; data only, no Leptos/Tauri deps. `ui/src/dto.rs` re-exports it, and `src-tauri/src/dto_contract_tests.rs` deserializes backend payloads into these types to catch serde drift. Add new cross-boundary shapes here, not as hand-mirrored copies.
- `crates/wisp-runs/`: shared Run control plane (`run_in_context`, `monitor_run`, harvest/cleanup/transfer) used by the CLI and the desktop shell.
- `crates/wisp-cli/`: headless `wisp-science` binary (interactive, `run`, `rpc`, `eval`).
- `crates/wisp-llm/`: provider-agnostic LLM client (OpenAI-compatible and Anthropic Messages, SSE streaming).
- `crates/wisp-mcp/`: stdio and HTTP JSON-RPC MCP client for user-configured servers.
- `crates/wisp-acp/`: process and protocol boundary for local ACP agents.
- `crates/wisp-bio/`: native biological and literature data retrieval tools shared by the desktop, CLI, and MCP bridge.
- `crates/wisp-paths/`: bundled asset and resource path resolution for dev checkouts and Tauri bundles.
- `crates/wisp-sync/`: encrypted project snapshot sync protocol, self-hosted relay, and remote web access rendezvous.
- `crates/wisp-app/`: host-independent application services shared by Wisp clients.
- `crates/wisp-service/`: local project-browser query and command service for the native clients.
- `crates/wisp-server/`: headless Wisp host with built-in encrypted mobile web access (`deploy/server/` holds its container setup).
- `crates/wisp-dev/`: dependency-free repository build launcher; the workspace `default-members` entry.
- `apps/`: mobile clients (`ios`, `android`). `contracts/` holds the JSON fixtures the Rust host and those clients both honour.
- `vendor/`: patched third-party crates (`tao`, `leptos_reactive`, `leptos_dom`); provenance and removal criteria live beside each.
- `src-tauri/`: desktop shell, Tauri commands, app state, SSH host registry. `src/app_state.rs` owns `AppState`/`SessionRuntime`/`ActiveProject`; `src/agent_turn.rs` owns the send_message turn pipeline, turn queue, and stop_agent; `src/turn_hooks.rs` owns what runs when a turn ends (Stop: automatic review/correction before `Done`; AfterTurn: memory proposal and follow-up questions after it) and the shared side-model call `side_complete`; `lib.rs` keeps command registration, setup, and shared helpers.
- `src-tauri/src/model_catalog_shared.rs`: distilled models.dev catalog types and exact-id lookup, compiled into both `build.rs` and the runtime. `build.rs` fetches `https://models.dev/api.json` at build time and falls back to the checked-in `src-tauri/model_catalog.snapshot.json` when offline (`WISP_CATALOG_OFFLINE=1` skips the fetch); run `scripts/refresh_model_catalog.sh` to refresh the snapshot before releases.
- `ui/`: Leptos/WebView frontend of the desktop app.
- `ui-tests/`: Playwright tests with mocked Tauri bridge.
- `skills/`: bundled scientific workflows.
- `docs/`: user and developer documentation, one page per feature or area. Durable architecture and design rules belong in the relevant page; do not keep dated design specs or step-by-step implementation plans in the repository (`docs/superpowers/` was removed for that reason) — put working plans in the PR description or an issue.

## Engineering Rules

- Keep Windows and macOS behavior explicit. Avoid Unix-only assumptions unless gated behind an SSH/WSL context.
- Never require a real SSH host, GPU, SLURM cluster, WSL distro, API key, or network access in automated tests. Use pure parsing tests, fake command runners, temporary directories, and mocked Tauri commands.
- Store secrets in the existing keyring path, not SQLite. SSH private key contents must never be copied into SQLite.
- For long-running compute, do not extend the existing `shell` tool timeout as the main solution. Add a structured run/job abstraction.
- For large scientific data, do not default to local sync. Represent large data as remote references with checksums/metadata where possible.
- Keep schemas backward-compatible and migrations idempotent, following the existing `wisp-store` style.
- Model context/output ceilings come from the baked models.dev catalog via exact model-ID match (gateway `vendor/model` ids match on the tail segment). Never reintroduce prefix or family matching — a family id must not absorb a longer sibling.
- Do not refactor or split modules solely because a file is long. Require a concrete reason tied to the active change, such as mixed responsibilities causing repeated edits, a needed dependency or test boundary, or a measured maintenance problem, and stop once that problem is solved. Large composition/root modules are acceptable; do not pursue arbitrary line-count targets or speculative abstractions.
- Every dismissible overlay, dialog, menu, and popover must participate in a window-level Escape stack ordered from the visually topmost surface down. Root-owned state belongs in the app stack; component-local state may use a scoped window listener that is removed on cleanup. Do not rely on a DOM `keydown` handler receiving a bubbled event or on `autofocus`. A local handler is only appropriate when an inner state must consume Escape before its parent; it must prevent propagation. Tests must press Escape immediately after opening, without first moving focus inside, and verify that one press closes only the topmost layer while its parent remains open.
- WebView UI icons come from one shared set: `compose_icon()` in `ui/src/app_support/messages.rs` (Lucide-style 24×24 stroke SVGs, `stroke="currentColor"`). Never introduce icon fonts, emoji/unicode glyphs, or per-component CSS mask icons (the removed `.gi` system); add a new `compose_icon` kind instead. Give each action a distinct, semantically matching icon — do not reuse the same icon for two different entries in one menu. Size icons via a component-scoped `svg` CSS selector, not by adding wrapper classes to the shared set.
- After changing code, run the tests of the modules you changed with `python3 scripts/affected_tests.py --run`; no permission is needed. Do not run anything broader without the user's explicit permission. See Verification Commands for the exact line.
- Add or update test code with every behavior change.
- Keep tests fast, because a slow one is paid for on every change to its module. Do not wait out real delays (rate limits, poll intervals, retries) against a local fake: inject the delay or use paused Tokio time. A test that needs more than about two seconds needs a reason. Never buy speed by deleting tests or weakening assertions.
- Playwright tests in `ui-tests/` run fully parallel and sharded in CI: each test boots its own page and must not depend on another test running first or on module-level state another test mutated. Do not add `retries`; a failing test is a bug to fix.
- The Tauri WebView (`src-tauri/` + `ui/`) is the only desktop. The SwiftUI, WinUI and GPUI desktops were retired; do not reintroduce a second desktop frontend.
- Update docs when user-visible behavior changes. Update release notes only when explicitly requested or when preparing a release (see Cutting a release).
- If `cargo fmt --all -- --check` fails because of formatting drift, run `cargo fmt --all` and keep formatting-only changes in a separate commit.

## Verification Commands

Test what you changed, not the repository. A module is tested when its own files, or files its code reads, change; modules that only depend on it are compiled, not tested. `scripts/ci_scope.py` holds that rule for CI and for local runs.

**Run without asking**, once the change is ready to check and again after fixing a failure:

```bash
python3 scripts/affected_tests.py        # print what the changes against origin/main need
python3 scripts/affected_tests.py --run  # run it
cargo fmt --all -- --check
```

(`python` instead of `python3` on Windows.) While iterating, anything narrower is fine too:

```bash
cargo test -p wisp-store project_memos                # one crate, one filter
cd ui && cargo test                                   # UI unit tests, no browser
python3 -m unittest discover -s python -p 'test_*.py' # Python worker and skill helpers
cd ui-tests && npx playwright test tests/<changed>.spec.ts # only a spec you changed, with its tools already installed
swift test --package-path apps/ios                     # after changing apps/ios
cd apps/android && ./gradlew :remote:test             # after changing apps/android, with the SDK installed
```

Do not test an unchanged module to be safe, and do not repeat a run that passed when nothing it covers has changed. When the script says a shared file (`Cargo.lock`, the root `Cargo.toml`, a toolchain or CI file) affects every module, leave the complete run to CI and say so.

**Ask first**, and stay within what was approved:

- `python3 scripts/affected_tests.py --full`, `cargo test --workspace`, or the test suites of modules you did not change
- the complete Playwright suite, or installing its browsers, Trunk or other tools
- `cargo run -p wisp-cli -- eval`, `cargo run -p wisp-mcp --example smoke`, the native window smoke examples, simulators and emulators, and anything that opens the app or starts a development server
- anything that needs a real host, account, API key or network service

In the final report, name what ran and what is left to CI.

References for the broader suites:

```bash
cargo test --workspace
cd ui-tests && npm ci && npx playwright test
cargo run -p wisp-mcp --example smoke
```

Website changes under `docs/` have their own CI workflow, `.github/workflows/website.yml`, and need no Trunk. The script runs the first two:

```bash
npm test --prefix docs
python3 -m unittest discover -s docs -p 'test_build_*.py' # needs docs/requirements-pages.txt
npm run build --prefix docs
cd ui-tests && npm ci && npx playwright test --config playwright.website.config.ts
```

On a pull request CI applies the same selection; every push to `main` that touches tested files runs everything. [.github/CI.md](.github/CI.md) has the details.

## Cutting a release

When asked to release, follow this section. Create the GitHub Release with `gh` **before** CI uploads installers, so platform jobs never write the title or notes.

1. Bump `workspace.package.version` in `Cargo.toml`, `ui/Cargo.toml`, and `src-tauri/tauri.conf.json`. The Android app is released separately (see Cutting an Android release); do not bump it here. Update workspace package versions in `Cargo.lock` and `ui/Cargo.lock` (only `name = "wisp-*"` entries — do not bump third-party crates that happen to share the same version). Afterwards no `wisp-*` entry in either lockfile should still carry the old version.
2. Write bilingual notes at `.github/release-notes/vX.Y.Z.md`. Put the GitHub title in an HTML comment on the first line:

   ```markdown
   <!-- release-title: v1.6.0: Theme -->
   ```

3. Commit as `Release vX.Y.Z` and push `main`. Do not push a tag yet.
4. Publish the release with `gh` from that commit. This creates the tag and the notes in one step; the tag push then starts CI:

   ```bash
   TITLE="$(scripts/github_release_notes.sh .github/release-notes/vX.Y.Z.md vX.Y.Z | sed 's/^title=//')"
   gh release create vX.Y.Z \
     --title "$TITLE" \
     --notes-file .github/release-notes/vX.Y.Z.md \
     --target "$(git rev-parse HEAD)"
   ```

   On Windows PowerShell:

   ```powershell
   $title = (bash scripts/github_release_notes.sh .github/release-notes/vX.Y.Z.md vX.Y.Z) -replace '^title=',''
   gh release create vX.Y.Z --title $title --notes-file .github/release-notes/vX.Y.Z.md --target (git rev-parse HEAD)
   ```

5. Confirm the release exists, then wait until CI has **started** (Create Release, Windows Release, macOS Release, Linux Release, Relay Image):

   ```bash
   gh release view vX.Y.Z
   gh run list --branch vX.Y.Z
   ```

   Create Release is a no-op when the release already exists. Platform workflows attach installers only; they must not be given a release body. Windows Release signs with eSigner and fails when any `ESIGNER_*` secret is missing; `publish=false` is the signing dry-run. Relay Image publishes `ghcr.io/xuzhougeng/wisp-relay:X.Y.Z` and `latest` and attaches nothing to the release. Only watch those runs to completion when the user asked to ship or verify the published assets.

Do not `git push origin vX.Y.Z` after `gh release create` — the tag already exists on GitHub. To fix notes on an existing release, edit the notes file and run the Create Release workflow with `overwrite_notes`, or `gh release edit`. Never use `tauri-action` / `action-gh-release` with a body on a published release.

To rebuild one platform for an existing tag, dispatch that workflow **from `main`** (so the upload-only YAML is used) with the tag input. Do not `gh run rerun` a tag-push job whose workflow still rewrites the release body:

```bash
gh workflow run "Windows Release" --ref main -f tag=vX.Y.Z -f publish=true
```

Details: [docs/app-updates.md](docs/app-updates.md).

## Cutting an Android release

Android has its own version, tag and GitHub Release. Desktop `v*` tags do not build it, and an Android release builds nothing else.

1. Bump `wisp.android.version` in `apps/android/gradle.properties`. It must only go up, because phones refuse an APK with a lower `versionCode`.
2. Write bilingual notes at `.github/release-notes/android-vX.Y.Z.md`, with the title comment on the first line as for the desktop.
3. Commit as `Release Android vX.Y.Z` and push `main`.
4. Push the tag: `git tag android-vX.Y.Z && git push origin android-vX.Y.Z`. Do not run `gh release create`: Android Release creates the release with the signed APK attached, after checking the version, the notes and that the signer matches `ANDROID_SIGNING_CERT_SHA256`.

Never mark an Android release as Latest. Desktop updaters and the website read `releases/latest`, which must stay a desktop release.

Details: [apps/android/README.md](apps/android/README.md).

## PR Expectations

Every PR should include:

- A clear statement of the user-facing problem solved.
- A summary of changed files and new abstractions.
- Tests added or updated.
- Manual smoke steps when UI or platform behavior is affected.
- Known limitations and explicit follow-up tasks.

For the research-workbench roadmap, use this ordering:

1. ExecutionContext v0: context registry, SSH/WSL modeling, probe result model, no real long-running jobs yet.
2. Run Manager v1: persisted run/job records, status lifecycle, local/shell/SSH-direct mockable runner, harvest model.
3. Workspace Manifest v1: typed project layout, save/register APIs for scripts/data/results/literature/figures.
4. Research Graph v0: link questions, decisions, data assets, runs, artifacts, and papers.
5. UI integration: contexts panel, runs timeline, artifact/data/literature side panels.

## Cursor Cloud specific instructions

Linux compiles of `src-tauri` need `libwebkit2gtk-4.1-dev`, `libayatana-appindicator3-dev`, `librsvg2-dev`, `libxdo-dev`, and `libdbus-1-dev` (keyring). Reinstall those packages with `Dpkg::Options::=--force-confdef` and `--force-confold`; otherwise `fuse3` stops on the existing `/etc/fuse.conf`.

`rust-toolchain.toml` selects stable Rust plus `wasm32-unknown-unknown`, rustfmt, and clippy. UI builds need `trunk` (`cargo install trunk --locked`). `cargo tauri` needs Tauri CLI v2. `uv` must be on `PATH` for `cargo run -p wisp-mcp --example smoke`.

Test as described in Verification Commands: start with `python3 scripts/affected_tests.py --run`. `cargo run -p wisp-cli -- eval` is the offline agent check and needs no API key; the complete UI suite is `cd ui-tests && npx playwright test` (it starts Trunk). Both need permission. `cargo tauri dev` opens a native window and needs a graphical session. If the `src-tauri` build cannot reach `https://models.dev/api.json`, set `WISP_CATALOG_OFFLINE=1`.
