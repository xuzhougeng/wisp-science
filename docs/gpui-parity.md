# GPUI parity ledger

This is the working register for replacing the WebView desktop (`ui/` +
`src-tauri/`) with the GPUI desktop (`apps/gpui`). The goal is functional
parity within the native boundary below: functions should be reachable in GPUI,
with explicit gaps for those that require an embedded WebView. The two
do not have to look alike. [GPUI desktop](gpui-desktop.md) describes how the
GPUI build works; this page records what is and is not ported.

Update the row in the same change that ports a feature. Do not mark a row
`Done` until it has been used in the running app, not only compiled.

## Native implementation boundary

GPUI remains the desktop renderer. Do not add an embedded or hidden WebView
for feature parity. When a capability requires browser rendering and no
native implementation is available, record it as a gap and leave it unsupported.
In particular, HTML/JavaScript MCP App surfaces and full browser-based document
rendering are deferred; existing MCP tools and native text/table/PDF previews
remain available. The browser extension continues to control an external browser.
Functional migration comes before a separate UI optimization pass.

## Replacement acceptance gate (2026-12-05)

This migration batch is not a declaration that GPUI can fully replace the old
desktop. Review the legacy user journeys in `ui/`, `src-tauri/` and `ui-tests/`
against the native client. The detailed implementation and test notes below are
evidence for individual paths, not a completed end-to-end acceptance run.
Prioritize the following gates before UI polish or additional chemistry-format
coverage. The earlier v1.24.0 walkthrough remains historical evidence only.

| Priority | Remaining gap or acceptance gate | What closes it |
| --- | --- | --- |
| P0 — migration completeness | Settings and credential import is implemented for explicit groups, but the complete old-profile audit is still open. Workflow import holds unsupported activity/input shapes, retired skill bindings, external executors and missing model/ACP/expert/capability bindings with a reason. A successful project import alone does not establish lossless replacement. | Compare a representative old profile with its imported projects, conversations, artifacts, models/keyring credentials, MCP servers, workflows, quick actions and preferences. Verify repeat import preserves native edits and deletions; inventory every held or omitted item. See `crates/wisp-server/src/webview_import.rs`. |
| P0 — daily conversation | Core paths exist and have offline coverage. Physical IME input, live streaming, stop/queued messages, approval/question cards, restart recovery and nested Escape behavior have not all passed one current native-window acceptance run. | On Windows, complete create/open/import → configure model → compose with IME and attachments → stream/tool approval → stop/retry → restart/restore. Check immediate Escape closes only the top layer. Repeat on macOS/Linux before claiming those platforms ready. |
| P0 — research work loop | Editor/runtime/terminal, contexts, runs/artifacts, Reader/agents, workflows, research history and paper evidence have implementations. Unit tests and the long-chat benchmark do not establish their combined desktop behavior. | Edit and run a local Python/R script, inspect output/plot/artifact provenance, start/monitor/stop a run, follow an excerpt, execute/retry a workflow and reopen the project. Verify selection/copy, terminal pointer input and document navigation in the native window. Use fake/offline inputs for automated coverage. |
| P0 — installed-app lifecycle | Windows MSI and macOS signed update/replacement/rollback paths are present. Windows/Linux use manual release installation. Signed packaging, macOS authorization/relaunch and actual upgrade/data-preservation acceptance remain open. | Exercise clean install, upgrade, reopen existing data, failed-update rollback and uninstall on supported platforms. Confirm release signing and packaged resources. Do not treat a source build as installer acceptance. |
| P1 — external integrations | Remote history/contexts, ACP tasks/bridge, MCP OAuth and external-browser download/tab/side-panel flows have mock or protocol coverage; live SSH/WSL, real ACP agents, OAuth providers and browser extension acceptance remain open. | Verify each integration against an explicitly selected environment, including cancellation/reconnect, stale approval rejection and credential persistence. Automated tests must remain independent of real hosts, API keys and paid services. |
| P1 — platform behavior | Menus, accessibility, notifications, keyboard/IME behavior and rich-reader interactions need a per-platform acceptance record. Native equation layout and precise excerpt positioning are implemented but still need visual interaction checks. | Record Windows/macOS/Linux results separately, with the build, steps and observed outcome; list unsupported behavior instead of promoting compilation to a pass. |

Explicit unsupported capabilities remain separate from these acceptance gates:

- Interactive HTML/JavaScript MCP Apps and full browser document rendering that
  would require an embedded WebView. Use native previews and external browsers
  where already supported; do not add a hidden WebView.
- Browser-equivalent DOCX/PPTX layout, arbitrary HTML scripts/styles/controls and
  old custom theme CSS. Native text, tables, pictures and supported formatting
  do not imply full browser fidelity.
- Inline video playback and scanned-PDF OCR; videos can open in the system
  player, and native PDF page/text reading remains available.

The next work is to close migration omissions and execute these acceptance
journeys, fixing failures in that order. Further molecular-format edge cases
and visual redesign are deferred. Native-window launch attempts in this session
were rejected by automatic approval review (`blocked by policy`); offline tests
and CPU-rendered images must not be reported as replacement acceptance.

## After PR #1771

Track implementation separately from acceptance. The next bounded changes are:

| Capability | Implementation / remaining work | Acceptance boundary |
| --- | --- | --- |
| SSH / WSL Codex and Claude history import | Native source selector and refresh; registered contexts use the shared Rust reader, then the same import service as local files. Updates check matching history and append messages. | Targeted fake-runner tests and host regressions; native window and real SSH / WSL acceptance still pending. WSL sources are offered only on Windows. |
| ACP executor per workflow task | Native task picker and Agents badge; shared host pins the approved program/arguments, restricts permission requests and bridge tools, streams and saves the child, enforces reported usage, bounds stop/timeout, and retries in a fresh session. | Offline process and policy tests; native-window, macOS/Linux and real-agent acceptance pending. ACP-bound templates now import when their agent is already here or selected in the same import; missing bindings stay behind with a reason. |
| ACP tool context | Wisp-owned bridge calls carry native project/conversation/turn identity and use shared policy, resources, approvals and cancellation. External browser tools are offered when enabled; idle ACP sessions can discover tools but cannot execute them. Artifact and research-graph read queries use shared services scoped to the bound conversation, including exploration baselines. Task delegation and full-result reads reuse the native batch service, with foreground cancellation cleanup and explicit background ownership. The capability report uses the actual offer, shared dispatch policy and native worker availability, with explicit unsupported features and no target execution. Execution-context queries return saved probe metadata and live session selection without connection configuration, probing or selecting hosts; subtasks/explorations see only Local and selected remotes. | Targeted policy/cleanup, project-data isolation, delegation lifecycle, capability-report and execution-context query tests, plus a persistent two-turn ACP process with a fake extension; real-agent/browser/window acceptance remains open. Structured questions now use native cards and resolve their current ACP call, with shared validation, cancellation, restart expiry and stale-answer rejection covered by targeted tests. File/artifact resource links and shared composer-reference context are implemented; offline ACP process tests cover actual prompt blocks, URI encoding/deduplication, validation, Reader evidence and cancellation. |
| MCP OAuth | Native HTTP authentication choice, system-browser sign-in, scoped cancellation/sign-out, shared Rust discovery/PKCE/code exchange/refresh and keyring-only credentials. Resource changes invalidate old credentials and callbacks. | Mock protocol and host integration coverage; native-window and real-provider acceptance pending. Dynamic client registration is required; old WebView OAuth credentials import keyring to keyring, bound to their original resource; missing or unusable credentials require sign-in. |
| Interactive MCP Apps / full browser document rendering | Gap; unsupported when it requires embedding a WebView. | Revisit only with an explicit native design. |
| Scientific image / video generation | Native library of named image/video profiles with independent active selections and per-profile keyring credentials; shared OpenAI-compatible/Gemini image and xAI video tools, cancellation, versioned artifacts, PNG preview and opening videos in the system player. | Offline protocol, host-turn, library selection/migration and legacy-profile import coverage; native-window/live-provider acceptance pending. Assigned and unassigned old desktop media profiles import separately from chat models, preserving names, options and keyring credentials. Re-import preserves native choices, edits and deleted imports. Inline video decoding remains unsupported. |
| Installed-app replacement | Settings/credential migration remains under audit; native appearance/fonts, send key, selection-action and notification/sound preferences now import in protected groups. macOS has signed GPUI download/verification, replacement with rollback, one-shot administrator authorization when needed, and restart. Retained update files pause restart with a copyable backup location. Windows/Linux keep the manual release installer flow. | Native macOS authorization/install/relaunch and signing CI acceptance remain open. Platform menus, accessibility, IME and live streaming acceptance remain separate. |

The detailed rows below also retain smaller gaps. Native equation typesetting
and precise positioning inside long excerpts are implemented but await native-window
acceptance. None is
closed merely because this next-work table is shorter than the full ledger.

## MCP program working folders (2026-12-05)

The legacy connection launcher applies a saved stdio `cwd`
(`src-tauri/src/lib.rs`, `connect_mcp`). The GPUI host now preserves this
configuration through the shared `wisp-dto` transport, Connections form,
save/reopen, test connection and agent launches. Bring over imports it instead
of withholding the entire server. Import remains read-only and does not start
the program or require its folder to exist on the importing machine.

The optional Working folder field is a literal path: spaces need no quoting,
relative paths resolve from the app's working directory, and blank means inherit
that directory. Shell variables and `~` are not expanded. A missing folder fails
at launch without switching to another directory. Changing it closes the old
connection and changes delegated connector snapshots. Plugin servers retain
their own isolated working folder and environment. Environment credentials stay
in the keyring. Old native configurations without `cwd` keep their JSON shape.

Manual acceptance: add a local MCP program with a folder containing spaces,
save, reopen and Test connection; edit the folder, then clear it and reopen.
Check a missing folder reports a launch error. Import an old stdio server with
`cwd` into a fresh native profile and confirm its path, enabled state and missing
credential notices; repeat import must preserve native edits. Press Escape
immediately after opening the form to close only that layer. Native-window and
macOS/Linux acceptance remain pending. No WebView is introduced.

The same audit found that user stdio programs ignored the connector proxy and
that the native form cleared their imported per-server route on save. Route is
now editable for both program and HTTP connections. The shared native launcher
applies the resolved connector route through `HTTP_PROXY`, `HTTPS_PROXY`,
`ALL_PROXY`, `NO_PROXY` and their lowercase variants. A blank route inherits
the Network setting; a blank resolved route leaves the child environment alone.
`none` clears proxy values and sets both no-proxy variants to `*`. An explicit
route overrides inherited/configured proxy variables for user programs, matching
the legacy launcher. Plugin environment precedence is unchanged. The host
environment is never mutated. Changing the global route already closes cached
connections; changing a server's own route closes that server's connection.

Additional manual acceptance: import a program with its own proxy, reopen and
save it without changing the route, then choose direct and inherited routes in
turn. Confirm Test connection uses each selection and that switching the global
connector route affects the next program launch. These live network checks are
not part of the offline test run.

Verification on Windows (2026-12-05): 17 distinct targeted checks passed:
eight MCP validation/launch/environment tests, one host persistence/restart
test, one legacy-list import regression, one shared DTO compatibility test,
and six native form/command/translation/Escape-stack checks. The local child
test reports its working directory and verifies that an absent directory fails
without fallback; no real MCP server, SSH/WSL host or provider was contacted.
Final GPUI `cargo check --locked`, scoped formatting and `git diff --check`
passed. Actual-window and cross-platform acceptance remain open.

## 2026-12-03–04 migration audit

The comparison uses the v1.27.0 checkout (`42a2c787`) and this local GPUI
development branch. The older walkthrough below records the v1.24.0 macOS UI.
A passing host or renderer test establishes that path only. The native window
benchmark measures long-chat interaction on Windows. Other desktop platforms
and live providers still need acceptance runs.

| Priority for switching desktop clients | What still affects a researcher | Implementation entry points |
| --- | --- | --- |
| Windows interaction | On one Windows release build, p95 input dispatch to the paint callback ranged from 18.61 to 20.28 ms with 200 messages, and from 18.05 to 21.94 ms with 2,000. The list moved on all 80 wheel inputs and all 80 jumps at each size. Physical IME use and a live streaming turn still need acceptance. | [Measurements](gpui-desktop.md#windows-long-conversation-measurements), [benchmark](../apps/gpui/src/workspace/window_benchmark.rs) |
| Everyday conversation | The shared Reader searches explicitly attached conversations or the current project with the profile chosen in Settings. The composer shows a progress card for Reader and parallel tasks. It opens Agents for the details and can be dismissed when finished. Reader progress restores from its stored events. Retry failed parts recovers all failed Reader tasks, or one selected task in Agents, and queues the recovered excerpts for the next message. Saved excerpts are marked in the transcript, and Show in conversation finds the first matching message across its history and scrolls to the excerpt’s first rendered line using the current layout. The precise jump and native equation typesetting still need native-window acceptance. Inline/display LaTeX uses Rust layout and embedded glyph SVGs, including wrapping, selection, excerpt positioning and horizontal overflow; unsupported syntax remains readable as source. Copy table exports tab-separated cells. | [Native turn](../crates/wisp-server/src/runtime.rs), [shared Reader](../crates/wisp-app/src/project_reader.rs), [transcript](../apps/gpui/src/workspace/shell.rs) |
| Research workflows | Workflow tasks can use the inherited model, the fast model or a specific saved profile. The profile is checked at approval and execution. The new picker still needs native window acceptance. A task can also select a saved ACP agent, with approved capabilities, a separate child conversation, stop/timeout and retry; native-window acceptance remains open. Dedicated media endpoints now supply image/video generation tools, including native Gemini requests; generated files join the conversation artifacts. Assigned and unassigned old media profiles now import with names, options and keyring credentials, preserving native selections, edits and deleted imports; native-window/live-provider acceptance remains open. Aside can send a question to a configured ACP agent in a temporary session. The picker still needs native window acceptance. Provenance shows code, log and inputs. When an agent's Python or R call produces a recorded file, the worker supplies the installed package versions from that interpreter together with the execution target. A generated input opens the call that wrote it. Runs and artifacts can now be bound to an item or an entire paper revision with an optional supported claim. | [Model settings](../apps/gpui/src/workspace), [shared image generator](../crates/wisp-tools/src/generate_image.rs), [paper evidence](../apps/gpui/src/workspace/papers_view.rs) |
| Integrations | User MCP servers support stdio and HTTP with credentials. Each HTTP server or local program can follow the connector route, connect directly or use its own proxy. OAuth sign-in uses the system browser and shared Rust services; real-provider acceptance remains open. Interactive MCP Apps remain unsupported when they require an embedded WebView. Browser assets now download through the external extension into the project, with staging validation, checksums, cancellation and artifact notifications; offline coverage is in place, while real-browser acceptance remains open. Existing user tabs can now be shared after native confirmation, with stale approvals rejected and shared tabs excluded from automatic cleanup. Chat-site send/wait/read and external extension side-panel turns are implemented through the native host. The side panel uses the last focused project window, saved conversations, scoped approvals and cancellation; browser restart invalidates old tab grants. Isolated project browser profiles now run externally with scoped tools, startup cleanup and independent tab prompts. ACP bridge calls now carry native project/conversation/turn context, use native approvals and policy gates, and expire at turn end or Stop. Live browser/window acceptance remains open. | [MCP settings](../apps/gpui/src/workspace/settings_mcp.rs), [MCP connection](../crates/wisp-server/src/mcp.rs), [native browser bridge](../crates/wisp-server/src/browser.rs) |
| Replacing the installed app | GPUI ships preview archives, with signing on Windows and macOS. The local Windows branch adds a per-user MSI, Start menu entry, upgrades by running a newer MSI, and native background notifications. The update check opens the release page for a manual download. Project import covers part of the WebView settings and credentials. Codex and Claude Code histories can be imported locally or from a selected registered SSH / WSL source (WSL on Windows). The conversation menu exports Wisp session ZIPs, and the import dialog previews and restores their messages and available artifacts. Native-window and real SSH / WSL history acceptance remain open. | [GPUI release](../.github/workflows/release-gpui.yml), [settings import](../apps/gpui/src/webview_import.rs), [conversation imports](../apps/gpui/src/workspace/import_view.rs) |
| Script editor, terminal and documents | R and Python scripts have syntax highlighting and selection line numbers. Script output is available below the editor as well as in the interpreter console. The editor keeps a text log and a browsable plot history for each script, conversation and execution target. Native window acceptance is pending. The terminal now handles rectangular selections, drag scrolling, Alt-click cursor movement, a context menu and xterm mouse events. Windows, macOS and Linux pointer interactions still need native window acceptance. Local and remote XLSX/XLSM/XLS/XLSB/ODS previews now have native sheet tabs, sparse grids and cell/formula inspection. Other rich-document previews retain embedded pictures in native text/tables; Number-format display is preserved for XLSX/XLSM/XLS/XLSB and ODS, including ODS cells without saved display paragraphs. Spreadsheet figures and styles are outside the legacy viewer's exported data. Browser-equivalent DOCX/PPTX layout is an explicit unsupported gap. | [File previews](../apps/gpui/src/workspace/files_panel.rs), [script editor](../apps/gpui/src/workspace/file_editor_view.rs), [console](../apps/gpui/src/workspace/runtime_console_view.rs) |

The local branch adds immutable chat file versions, research graph tools,
paged PDF reading, remote document text, tracked Word revision review, Run
evidence shortcuts, recovery notices and a new discussion in the research
assistant. Windows can register and probe WSL distributions and choose a
runtime target from the script editor. Sharing supports keyword redaction
and native PNG export, including paged images. The [desktop guide](gpui-desktop.md) records operating
instructions and the measured Windows input and scroll latency.

## How the baseline was taken

The WebView column was recorded on 2026-11-14 by clicking through the
installed macOS release, **v1.24.0**: the home page, both project kinds (the
read-only sample project and a normal project), every sidebar entry, every
top-bar button, the right panel launcher, both composer menus and all twenty
Settings sections. Nothing was changed in that installation. Screens that
need live data to show anything (a running turn, an SSH host, a paired phone)
were read from `ui/src` instead and are marked *(source)*.

The walk-through was then checked against the sources: the 489 commands in
`generate_handler!` (`src-tauri/src/lib.rs`), the string table in
`ui/src/i18n.rs` and the spec names under `ui-tests/tests`. Features found
only that way are in section 10.

Chinese names in brackets are the labels the WebView shows, to make rows easy
to find in the running app.

## Status words

| Word | Meaning |
| --- | --- |
| Done | Usable in GPUI and exercised in the running app |
| Partial | Some of it works; the gap is written in the row |
| Missing | Not in GPUI |

**Host** says where the logic GPUI needs lives today:

| Word | Meaning |
| --- | --- |
| served | `wisp-server` already answers it |
| store | Persistence exists in `wisp-store`; needs a typed method in `crates/wisp-server/src/desktop.rs` |
| shared | A shared crate has the logic (`wisp-runs`, `wisp-skills`, `wisp-mcp`, `wisp-sync`, …); needs wiring |
| tauri | Only in `src-tauri`; must move to a host-independent crate first |
| ui | No host work; the feature is client-side |

## 1. Home page

| Feature | WebView | GPUI | Host |
| --- | --- | --- | --- |
| Project list with conversation and artifact counts, last-used time [项目] | Yes | Done | served |
| Open a project | Yes | Done | served |
| Star a project so it stays first [星标项目并置顶] | Yes | Done | store |
| New project [新建项目] | Name, folder | Yes: New project on the home page takes a name, a description and whether to lay the folder out in the standard research layout, then where to put it, and makes a folder named after the project there; Open folder opens an existing one. The rules for the model are set in Project settings afterwards | served |
| Import project [导入项目] | Archive import | Done: a zip archive, placed in a folder you choose, or a folder package (exported as a folder, or a folder that keeps its own database) opened where it is, from the same Import button, with a line on the home page saying the step, files and bytes done and the file it is at | tauri |
| Export project [导出项目] | Archive export | Done: as a zip archive in the WebView's format, or as a folder package in a new folder named after the project under the one you choose, with the same progress line | tauri |
| Project settings [项目设置] | Name, description, sync | Done: name, description and the rules for the model (`.wisp/WISP.md`), from the project's card and the command palette; Sync now, device code, conflict resolution and cloud-drive folder saving; and the automatic server cleanup windows for succeeded runs, failed runs and orphaned files | store |
| Remove a project from Wisp, files kept [删除] | With confirmation | Done | store |
| Delete a project together with its local data | Second choice in the same dialog, with a countdown | Done: second choice in the same question; the project's name is typed instead of a countdown, and a folder that holds more than the project is refused | tauri |
| Open in a new window [在新窗口打开] | Yes | Yes: New window (⇧⌘N, the menu or the palette) opens on the home page, and a project's card or its row in the palette opens it in a new window | ui |
| Recent conversations across projects with status [最近会话] | Yes | Done | store |
| Sample project, read-only [示例项目] | Yes | Done: Example conversations on the home page lists the six recordings that ship in `seed/` and shows the chosen one read only (requests, answers, folded thinking, plans and tool results); Copy to a project adds it to a project as a conversation to go on with, with its files, writing over nothing. The flask button also makes a small sample project with made-up data to work in | served |
| Research assistant [科研助理] | Scheduled tasks and plans | Partial: a Scheduled tasks page across projects (every few hours, daily or weekly; run now, on or off, delete; templates) that fires into a new conversation while the app is open, the daily recap run with its time, switch and Run now, the assistant's conversation with its plan for the day and dispatching to projects, and the weekly habit tidy on the Memory tab; and research mandates with their page, rounds, requests and reports | store |
| Research calendar [研究日历] | Month grid, per-project filter, day detail | Done: month grid with counts, projects can be left out, and the chosen day's records | store |
| Favorites library [收藏库] | Saved code, figures, highlights; search and kind filter; versions of saved code, edit, insert into chat | Done: a page of its own. Yes: saved code (and a figure's generating code, when it has any) lists its versions, the original first, shows the newest, is edited in a code editor from the version shown and saved as the next one (Save or Cmd/Ctrl+S; the original never changes, a passage cannot be edited), and Insert into chat puts the WebView's re-run request with the version's code into the open conversation's message box, refused in a read-only one; an edit not saved is lost on Escape, Cancel or leaving the page, with no question first | store |
| Command palette [搜索, ⌘K] | Projects, files, conversations, commands | Done: finds projects, files and conversations in every project and runs GPUI's own commands; a project found there opens in a new window from its row, and a file of the open project or another conversation joins the message from its row; the WebView's commands are there too (new project, import and export, imports from Codex or Claude Code, skills, update check, the side panel's tabs and closing it, the sidebar, light, dark or system appearance, larger and smaller text and code, the first-run guide, the project's GitHub page, privacy mode); rows of projects hidden by privacy mode are left out | served + ui |
| Documentation [文档] | Opens the docs | Done: from the home page, Settings and the command palette, in the system's browser | ui |
| Settings entry | Yes | Done | ui |

## 2. Workspace sidebar

| Feature | WebView | GPUI | Host |
| --- | --- | --- | --- |
| Back to home, project name, collapse sidebar | Yes | Yes: the sidebar hides and comes back with a button by the conversation's title or ⌘B, and stays as it was left | ui |
| New conversation [新建会话, ⌘N] | Yes | Done | served |
| Search conversations by title and message text | Yes | Done | served |
| Conversation list with status | Yes | Done | served |
| Needs-you inbox across projects | Bell with count [N 个待处理] | Done | served |
| Pin | Yes | Done | store |
| Rename | Yes | Done | store |
| Archive and restore [已收起的对话] | Yes | Done | store |
| Delete with confirmation | Yes | Done | store |
| Folders [新建分组]: create, rename, reorder, move a conversation | Yes | Done: reorder is one place at a time, no drag | store |
| Multi-select and batch actions [选择] | Yes | Done: move to group, archive or restore, delete | store |
| Sort and group options [排序与分组] | Yes | Done: date sections are elapsed spans, not calendar days | ui |
| Copy or move a conversation to another project | Yes *(source)* | Yes: a copy takes the transcript; a move takes it alone or, with Take its artifacts along, the artifacts and files the WebView's preview lists, confirmed from that preview | store |
| Files entry [文件] | Opens the Files panel | Done | served |
| Research journey [研究历程] | Section 7 | Partial: see section 7 | store |
| Memos [备忘录] | Section 6 | Done | store |
| Paper evidence [论文证据] | Section 7 | Partial: see section 7 | store |
| Favorites [收藏库] | Section 1 | Done; code versions Yes (section 1) | store |
| Capability summary [能力]: skills, MCP, memory counts, local tools found | Dialog | Done: counts of skills, connectors, MCP servers, SSH hosts and memory, and the tools found on the search path | shared |
| Feedback [反馈] | Yes | Yes: Report a problem (Settings, palette) starts a conversation with the app's version, system and model in the composer, for the model to draft the issue and a prefilled GitHub link; Known problems opens the issue tracker. The collected details are visible in the composer rather than hidden, and startup timings are not included | ui |

## 3. Composer

| Feature | WebView | GPUI | Host |
| --- | --- | --- | --- |
| Multiline text, IME, drafts kept per conversation | Yes | Done | ui |
| Send and stop | Yes | Done | served |
| Send key choice (Enter or modifier+Enter) | Setting | Yes: Return or Cmd/Ctrl+Return in Settings, General, Return by default; the other key starts a new line | ui |
| Queue a message while a turn runs | Yes *(source)* | Done: up to ten per conversation, kept by the host and sent in order as turns end whether or not the conversation is open, with take back, reorder, drop and a cut-in that gives one to the running turn now; quitting drops them, as in the WebView | tauri |
| Attach files, images, PDF [附加文件] | Yes | Done: any file through the system dialog, drop or paste, copied into `uploads/` when it is outside the project; a model that can see gets the attached pictures themselves, and one that cannot gets the paths and what a saved model that can see (the Picture model in Settings, or the first) saw in them; when the model asks to look at a picture larger than it takes, a question of its own (Resize and continue, or Cancel; never remembered) comes before a smaller copy is sent, as in the WebView; an attached picture is sent smaller without asking | served |
| Browse project files to attach [你的文件] | Yes | Done: found by name in the add-context box | served |
| Paste or drop files | Yes | Done: files dropped onto the conversation are attached, and a picture pasted into the composer (a screenshot, say) is kept in `uploads/` and attached; text pastes as text | tauri |
| `@` artifact / environment / runtime, `#` conversation / project, `/` command / workflow / skill, `/memo` mentions | Yes | Partial: typing `@` or `#` where a word starts opens the add-context picker, which lists files, artifacts, environments (this computer, SSH hosts and registered WSL distributions), runtimes, conversations, skills, workflows and memos, each under its own heading and filtered as you type; each but a memo is attached as a chip on the composer and on the sent message and told to the model as the WebView tells it (an artifact by name and current path, an environment by context id and kind and attached to the conversation, a runtime as the tool and context id to inspect, a workflow as its staged template), and a memo puts its text into the message as the WebView's `/memo` does; `/memo` itself (typed with or without words after it, or picked from the `/` menu) opens the same box with only the project's memos, every one, filtered by those words, and a project without memos gets one row that shows the Memos tab, as the WebView's memo picker has; typing `/` opens a menu of the commands that begin with what follows it, then, as the WebView's `/` lists them (`ui/src/main.rs:3343-3369`, commands, workflows, skills), the library's workflows whose name, description or goal holds it, by name, and the skills, a workflow or skill picked there being attached (`main.rs:3503`); both the slash menu and add-context picker now show and search editable native descriptions, with a goal fallback for older templates. Artifacts of other projects follow the project's own, a few of those whose file name holds what is typed, each naming its project, as the WebView's `@` searches every project (`main.rs:3182-3195`, `search_artifacts` with `allProjects`, `src-tauri/src/artifact_commands.rs:410-458`) and ranks this conversation's, this project's, then others (`main.rs:3262-3279`); the reference is the artifact id, resolved on send through the store as the WebView resolves it (`src-tauri/src/lib.rs:6494-6540`, the host's `artifact_line`), so with decentralized project storage both refuse another project's as unavailable; inside an exploration none are offered, where the WebView's search is refused. Runtimes are those the WebView's `@` offers (`ui/src/app_support/runtime.rs:644-683`, every execution context, by the shared `runtime_reference_available`): Python and R on this computer and on each saved SSH host whose interpreter is known, plus any the conversation already has; registered WSL distributions also offer known interpreters. Select a conversation or the current project to run the shared Reader. The native host grounds excerpts in saved message sequences and cancels on Stop. The Agents tab shows live Reader progress and restores the saved state when reopened. Both desktops show progress above the composer. Retry failed parts rereads failed chunks, from the progress card or for an individual task in Agents | served |
| Model picker per conversation | Yes | Done: saved API models, or follow the default | served |
| Reasoning effort / fast mode | Yes | Yes: effort, and fast mode (priority processing) where the model is OpenAI's own, per conversation and kept across restarts; fast mode has no per-model default in Settings | store |
| Permission mode [默认 / 完全权限] | Yes | Implemented: a native confirmation enables a live, per-conversation grant for eligible pending and future operations, including dangerous commands; revocation affects later operations immediately and host restart clears it. Explicit choices, mandatory review and Deny/read-only gates remain. UI acceptance pending | served |
| Plan first [先计划] | Yes | Done: the model investigates and submits a plan; tools that change things refuse until the plan is approved or plan mode is left | served |
| Expert (persona) for the conversation [专家] | Yes | Done: chosen in the composer before the first message; its instructions join the system prompt, it runs on its own model when it has one, and its conversations keep to the skills and connectors it was given | tauri |
| Automatic review toggle and review model [自动审查] | Yes | Yes: per conversation, with a default and a reviewer model in Settings; what a review finds is corrected once by resuming the conversation with the findings, and the correction is reviewed again; the result shows above the composer and stays in the transcript | tauri |
| Sub-agent model [子智能体模型] | Yes | Yes: a choice in Settings for every conversation, and each conversation's own in the composer's model menu (as in Settings, its own model, or a saved model), in the WebView's order | store |
| Compute environment for the conversation [计算环境] | Yes | Partial. Choose this computer, a saved SSH host or a registered WSL distribution. Python and R can start in the attached context. Interpreter discovery or configuration and a successful probe are required for remote runtimes. The local managed runtime still uses its own interpreter selection. | store + shared |
| Context usage meter and manual compaction | Yes | Yes: how full the context is, as a percentage that opens the list of what the model is sent, message by message; `/compact`, or Compact… in that list, asks for regular (old tool output pruned) or semantic (older turns summarised) compaction before it runs, and the percentage follows a compaction and its undo | served |
| Request a review of the conversation [请求审查] | Yes | Yes: a Review dialog lists what the reviewer model finds and puts the corrections in the composer; the report is kept with the conversation and shown in the transcript after what it read | tauri |
| Share as long image or HTML [分享为长图] | HTML, a long image and paged images with keyword redaction. | Partial. Select messages and preview redaction; thinking starts unchecked. HTML, long PNG and numbered PNGs in ZIP keep masked titles/filenames and the original project/selection snapshot. Native PNG width is 320–2400 (840 default), with bounded pixels, system fonts, Markdown styles, nested/task lists, quotes, code, tables and math. Pages use 3:4 geometry, repeated branding/titles and numbered footers; breaks retain complete lines/formulas/table fragments. Prepared data/project/absolute/file-URL/saved-host SSH/HTTP(S) images become embedded assets. GIF timing is retained in HTML and its first frame is used in PNG. Image dimensions, cell alignment/spans/groups/captions and signed/reversed/per-item list numbering are preserved. Missing/refused pictures retain alternatives and separately attributed export notes. See the detailed sharing follow-ups below for bounds and verification. Broader browser CSS/layout and native-window acceptance remain open. Automatic context-relative remote routing is a separate product follow-up outside the evidenced legacy sharing contract; see the source-scope audit. | ui |
| Save the conversation as a skill [保存为技能] | Yes | Done: puts the request for the `skill-creator` skill in the composer, after anything already typed | shared |
| Interactive runtime status (Python / R) [Local · Python · R] | Yes | Yes: the conversation's Python and R interpreters above the composer with their state and version, and in the tooltip their path, PID, generation, memory in use, when they started and last ran code, and why they stopped; Stop, and a console with their variables, code of your own and Restart | shared |

## 4. Transcript

| Feature | WebView | GPUI | Host |
| --- | --- | --- | --- |
| Markdown, code, tables, selectable text | Yes | Done | ui |
| Paginated history | Yes | Done | served |
| Tool calls: input, output, status, time | Collapsible cards | Done: one folded line each, click to unfold | served |
| Approvals: allow once / deny | Plus allow for session / always | Yes: once, for the rest of the conversation (forgotten on restart), or always in this project (listed in Settings, Permissions, where it can be revoked) | served |
| Agent question card with free-text answer [Agent 需要你的决定] | Yes | Done: options answer with one click, or type the answer | served |
| Follow-up suggestions | Yes | Done: up to three questions above the composer after an answer; picking one puts it in the composer | served |
| Thinking blocks | Yes | Yes: shown above the composer while the model thinks, and kept in the transcript as a folded Thought ahead of its answer | served |
| Images and figures inline | Yes | Yes: project pictures an answer shows with Markdown image syntax, those its turn wrote with `write` or `edit`, and those its turn recorded as artifacts (including pictures written by Python, R or shell code the model ran) are drawn under the turn's last answer, each once and none a later answer wrote again, and open in the Files tab with a click; the turn's other files are in its Generated list. Turns that ended before the host kept which answer its artifacts belong to show only the first two kinds | served |
| Token usage per turn | Yes | Yes: the running turn's usage and context above the composer, and every saved turn's input, output, thinking and cached tokens under its last answer, kept across restarts | served |
| Skill and attachment chips on the user message | Yes | Yes: file chips, and the conversations and skills a message was sent with from this window while it is open; as in the WebView, references are context for that turn only and are not kept with the message | served |
| Copy message [复制] | Yes | Done: copies the message as Markdown | ui |
| Rewind to a message [回溯 / 撤销] | Yes | Yes: goes back and returns the text to the composer, and the latest turn can be undone with the files it wrote | store |
| Branch from a message [分支] | Yes | Partial: a copy through that turn, nested under its source, that can be brought back: Bring back has the model summarise what the branch did, you read and change the summary, and it is added to the source conversation, where it shows as a Merged branch result card naming the branch that opens to the summary and to the branch. Yes: a branch, frozen or not, is not branched again, in the WebView's words ("Conversation branches cannot be branched again.") by the store's rule both hosts now share (`Store::session_is_branch`), and its answers offer no Branch from here; not yet used in the running app | store |
| Save to memory [记忆] | Yes | Done: the message is opened for trimming and saved for the project or as a habit, and Suggest has the reviewer model draft what is worth keeping from its turn and say where | store |
| Review a turn [审查] | Yes | Yes: a review button under each answer reviews the conversation as it stood when that turn ended, and the report is kept after that turn in the transcript | tauri |
| Select text, add to chat, ask aside, highlight | Yes | Drag across a user message or answer and use the selection bar to quote the passage, ask aside or save it to Highlights. In a local file's selectable text preview, use its menu to quote the passage with its file path, ask aside, or save it to Highlights. | store |
| Full record / model view toggles [完整记录 / 模型视角] | Yes | Yes: the transcript is the full record; What the model is sent lists the model's working set in a dialog, with each message's share and the set by kind (tool definitions, made when a turn starts, not counted), and undoes the latest compaction until the conversation goes on (there only when it shows a summary; the transcript's compaction line undoes either kind) | served |
| Conversation outline [展开对话目录] | Yes | Yes: your messages, to jump to; while the start is not loaded, Load earlier in the outline loads the whole conversation so all of it is listed | store |
| Find in conversation | Yes *(source)* | Done: Cmd/Ctrl+F over the loaded transcript, with a count and next and previous; marks rows, not words | ui |
| Sub-agent and delegation cards | No: ordinary tool cards, with swarm progress above the composer and the Agents panel *(source)* | Yes, beyond the WebView: in place of their tool rows, an `explore` call is a card with its question, status and folded findings; `dispatch_subagent` a card with the subagent conversation's title, status and task that opens it; `delegate_tasks` (in the turn or in the background) a card with the batch's goal, status, counts and a line per task that opens its conversation, with Show in Agents and Stop; `subagent_status`, `stop_subagent`, `get_delegated_result` and a background batch's result one folded line naming the subagent or batch. They follow the saved batches and conversation list, so they come back after a restart, and stay tool rows until those are read. The WebView draws these calls as ordinary tool cards and shows the work above the composer (the swarm card) and in its Agents panel; the GPUI composer also shows its progress and opens the Agents tab for task details | store |

## 5. Top bar

| Feature | WebView | GPUI | Host |
| --- | --- | --- | --- |
| Conversation tabs | Yes | Done: the conversations opened in a window show as tabs above the conversation, across projects; not kept across restarts. Yes, not yet used in the running app: the open conversation's documents in the centre have tabs after its own, and its tab brings it back while one is shown (section 10, Centre) | ui |
| Share conversation [分享对话] | The top bar and `/share` open the same dialog. | Select messages and export HTML, one PNG or a ZIP of PNG pages. The conversation menu also exports Markdown or a Wisp session ZIP for import. | shared |
| Trajectory [轨迹] | Yes | Done: a dialog with the totals and every turn's steps; a step opens to its whole text | store |
| Research archive [研究归档] | Yes | Partial: the model drafts a report, scripts and a choice for each recorded local file (Keep snapshot, Keep in place, Permanently delete, deletion only where the WebView allows it, the model's recommended deletions preselected), kept so the dialog reopens on it; you edit title, report, each script's name and text in the code editor and the file choices, the dialog names the files to be deleted, and after you confirm the review freezing runs the WebView's own code (snapshots, scripts, notebook and report into the project, the conversation read-only, then the chosen files deleted for good with per-file receipts and Retry incomplete cleanup); Continue research opens a new conversation linked to the archive that starts from its report; native Minimize/Restore keeps in-flight work and edits across conversation/project switches, with a status pill and original-notebook ownership; stale replies after close/reopen are ignored; the shared store's complete messages, executed cells and pre-compaction UI records are drafted through ordered 48,000-character fragments (4 MiB source / 600,000-byte synthesis limits, explicit failure rather than tail truncation); Settings → Conversation now selects the Archivist model using the shared specialist binding (empty/deleted follows the conversation and its expert), with catalog-capped output budgeting and at most one larger-output retry per incomplete request; unknown models retain their configured output limit, Magpie retains its own cap, and valid final JSON is not retried; offline binding/fallback/retry coverage is present; Windows native acceptance confirmed finding the model setting, selecting a profile, persistence across restart and clearing the override without changing unrelated specialist data; Windows native acceptance confirmed edited-title preservation across minimize/conversation switch/restore and immediate Escape ordering with Settings behind the review and its discard question; live model replies, native freeze/cleanup and macOS/Linux acceptance remain open | store |
| Pending decisions [N 个待处理] | Yes | Done (sidebar inbox) | served |
| Terminal [打开终端] | Yes. *(source: `ui/src/terminal.js` and the bundled xterm.js's defaults)* xterm.js types through the browser's text field, so the system's input method works and its composition is shown at the cursor; part of the screen is selected with the mouse (drag, double-click a word, triple-click a line, Shift+click to extend, Alt+drag a column; Cmd+A selects everything on macOS) and copied as text with the wrapped rows joined. On macOS Cmd+C and Cmd+V copy and paste through the Edit menu; on Windows and Linux Ctrl+C and Ctrl+V go to the shell (Ctrl+C interrupts even over a selection), and copy and paste are on the right-click menu (the WebView's own text menu over xterm.js's field), Ctrl+Shift+V pasting where the WebView engine does (WebView2). Programs that ask for the mouse (vim, htop) get it | Partial: terminals drawn in the app, in a dock under the conversation, in the project folder or the folder being browsed, on a saved SSH host or a WSL distribution, several at once as tabs, hidden and shown again, closed one by one; the system's terminal is one button away. Typing goes through the system's input method as in the WebView: a Chinese or Japanese composition, a dead key or the emoji picker's character is shown underlined at the cursor and sent once committed; Option composes characters on macOS and AltGr on Windows, and Alt sends Escape first elsewhere, as xterm.js does. The screen is selected with the mouse as there: drag, double-click a word (xterm.js's word separators), triple-click a line over its wrapped rows, Shift+click to extend, Cmd+A for everything kept on macOS; the selection stays on its lines while they scroll and goes with typing, a resize or the other screen. Cmd+C copies it on macOS (nothing when nothing is selected, as there) and Cmd+V pastes; elsewhere Ctrl+C and Ctrl+V stay the shell's and copy and paste are Ctrl+Shift+C and Ctrl+Shift+V, since there is no right-click menu. Copied as xterm.js copies: cells never written at a line's end dropped, wrapped rows joined, CRLF line ends on Windows. The right-click menu offers Copy, Paste and Select all. Right-click outside a selection selects a word on macOS. Alt+drag selects columns, Alt+click moves the terminal cursor, and dragging past the screen edge scrolls. Programs receive their requested mouse protocol. Linux middle-click uses the primary selection. These additions need native window acceptance. On macOS a held key repeats rather than offering accents: the terminal holds no typed text an accent could replace | tauri |
| Toggle right panel [切换面板] | Yes | Done: the panel opens and closes from the header with Files, Runs, Artifacts, Notebook, Provenance, Memos, Memory, Highlights, Aside and Agents tabs, one showing at a time; the open tab can be taken away (−) and any taken away added back from + (Escape closes that menu first), opening a tab from elsewhere adds it back, taking the last one away closes the panel, and which tabs are kept is remembered across starts. The WebView keeps them per conversation in memory; GPUI keeps one set | ui |

## 6. Right panel

The WebView panel is tabbed; a launcher [开始] opens each tool as a tab.

| Tool | WebView | GPUI | Host |
| --- | --- | --- | --- |
| Workspace files [工作区文件]: browse, preview, before any conversation exists | Yes | Done | served |
| Files: name search | In the panel | Yes: a field in the Files tab lists the project's files named like what is typed, with their folders, in place of the folder until it is emptied; the command palette also finds files across projects | served |
| Files: upload, new file, new folder, rename, delete, sort, grid view | Yes | Done: upload into the folder shown, new folder, new file, rename, delete as a move to the project's own trash, sorting by name, time or size, and a grid of tiles with pictures as themselves, remembered | tauri |
| Files: other locations (SSH / WSL contexts) | SSH only: list, type a path, preview, download, upload; no rename, delete or new folder on a host, and no WSL location | Partial: the Files tab lists the folders of a checked SSH host; a file there opens in place of the listing as the WebView's preview reads it, with the same scripts, now shared from `wisp_runs::remote_file` (text as its first megabyte, as text, Markdown or a table; a picture whole up to 32 MB, zoomed; a picture over that by the listing is not fetched; PDFs open in the native page reader and rich documents show native text, tables and retained embedded pictures, under the same 32 MB limit), nothing kept; a file there is copied to a place on this computer you choose, and files of this computer are sent into the folder shown, each as a run of the conversation with its progress in the transfer tray (nothing there is replaced). Type a folder path and press Enter or the arrow to list it. Original Office page layout is an explicit unsupported gap | shared |
| Files: image, PDF, Office, notebook, table previews | Yes | Partial: pictures (PNG, JPEG, GIF, WebP, SVG, BMP) up to 32 MB, zoomed and moved, with notes on their regions (section 10, Previews), CSV/TSV/TAB as native selectable tables with exact-value TSV copy and quote/aside/quick actions, and Jupyter notebooks from local and SSH files as their cells and outputs with native PNG/JPEG/SVG figures, GIF animations and cell-scoped Markdown/HTML image attachments, static HTML tables with embedded PNG/JPEG/SVG/GIF images, Markdown and LaTeX outputs (bounded, background decoding; text fallback and explicit unsupported-output notices), PDFs drawn in navigable groups of twelve pages (by `hayro`, in pure Rust) with page-aligned selectable text, cross-page copy/quote/aside/quick actions and a switch to extracted text, XLSX/XLSM/XLS/XLSB/ODS workbooks as native worksheet tabs and sparse grids with cell/formula inspection, and Word, PowerPoint, OpenDocument text/presentations, RTF and EPUB documents as native text, tables and retained embedded PNG/JPEG/GIF/SVG/WebP/BMP pictures (the shared converter's document model); local and SSH alignments (Clustal, Stockholm, aligned FASTA) and FASTA files as native rows of residues coloured by kind, a hundred columns at a time, with rectangular selection, FASTA copy and quote/aside/quick actions; Original Office page/slide layout is not reproduced, molecules (MOL, SDF, MOL2, crystal CIF and SMILES) and structures (PDB/mmCIF) through a shared native depth renderer: full first-model atoms/bonds, optional polymer backbone, free rotation, wheel/button zoom, Shift-drag pan and fit reset, available for both local and SSH text previews. Explicit double/triple/aromatic orders are retained; full polymer coordinates no longer collapse to Cα/P traces. Native secondary-structure ribbons now overlay the full model, with explicit file/estimated/unassigned provenance and a separate backbone mode. Planar MOL/SDF and SMILES now open a native chemical diagram with absolute isotope, charge, explicit hydrogen, radical and mapping labels plus directed CTfile bond marks; All atoms remains available. Implicit H labels now follow SMILES organic-subset rules and CTfile default/explicit valences, retaining explicit H counts and disclosing unresolved atoms. SMILES tetrahedral/alkene stereo and fused-ring layouts now use the optional native chemistry engine; ordinary 3D/collapsed MOL/SDF files get a separate generated 2D diagram while All atoms preserves original coordinates and bond orders. V2000 relative isotopes resolve through the native isotope table. Valid aromatic CTfile heteroatom hydrogen counts now resolve through checked native chemistry while query/invalid inputs retain omission notices. V3000 and CXSMILES enhanced stereo groups now retain source membership and native ABS/AND/OR labels with a translated legend; unsupported CX extensions fall back to source. Square-planar SMILES/3D CTfile centres now clear their omission notice only after native perception and complete ligand-angle validation. CXSMILES atomic coordinates now keep supplied planar layouts or a separate generated diagram alongside original spatial geometry. CX display aliases now replace chemical labels without changing their source chemistry; values stay source metadata and reserved semantic labels remain gaps. V2000 atom alias/value records now retain source metadata and omission notices without blocking previews or changing the chemical drawing. SMILES (including CX coordinate annotations) and V2000/V3000 coordinate bonds now retain donor-to-acceptor direction, valence-aware hydrogen labels and native diagram/spatial arrows. Basic CTfile */A/Q/R query atoms retain distinct labels, unknown hydrogen counts and separate 2D/original views; numbered R-group usage sites now retain all membership labels separately from isotope masses, and ordinary SMILES wildcards also pass native layout. Allowed/excluded element lists now retain native labels and validated query membership alongside original spatial geometry. Alternative-order query bonds now retain distinct grey split/dashed strokes in both views, with a translated legend and unknown hydrogen counts only at affected atoms. Ring/chain bond constraints now retain separate native markers and validated layout metadata without adding actual bonds. V3000 hydrogen bonds now retain non-covalent types, source display options, blue-dot depictions and a translated legend without consuming covalent valence. Multiple bond endpoints now retain ALL/ANY modes, validated membership and distinct native guide annotations without adding chemical edges. Other unrepresented non-tetrahedral stereo and complex query/extended topology remain native work (see the chemical-layout follow-ups below); local and SSH HTML pages as native text, headings, lists, tables, links and embedded PNG/JPEG/SVG/GIF images, with a source switch; relative PNG/JPEG/GIF/SVG/WebP/BMP images resolve through scoped project/SSH reads, and standalone HTML HTTP(S) images use the bounded native transport; standalone HTML also accepts absolute/file-URL images within its captured project or SSH host; scripts, styles and interactive controls remain unsupported, while notebook outputs retain their relative-only/no-network policy. Workbook grids now support range selection, TSV copy, partial formula selection and native quote/aside/quick actions for local and SSH previews; native-window acceptance remains pending (see Workbook range selections below). | ui |
| Agents [Agents]: sub-agents, parallel exploration, workflows | Yes | Partial: an Agents tab lists the explore helpers of the loaded conversation with their question, status and findings (the transcript draws those calls, subagents and batches as cards, section 4); subagent conversations (`dispatch_subagent`, `subagent_status`, `stop_subagent`) run, nest under their parent and report back; delegated task batches (`delegate_tasks`, `get_delegated_result`) run in the turn, each task in a watch-only conversation under its parent, after a plan card when a task can change something, and the Agents tab lists each batch with its tasks and stops a running one; background batches deliver their result later and resume the conversation, and a failed or stopped batch runs again keeping finished tasks; tasks can be done as one of the researcher's experts, a task that did not finish can be given another token budget before the rerun, a task granted delegation runs one nested batch of its own within the root's limits, and an isolated task works in a Git worktree of its own whose changes are merged or kept as a patch | store |
| Artifacts [产物]: figures, tables, outputs, star, open | Yes | Done: files a turn wrote are recorded with a snapshot, listed per conversation or project (By folder puts them under their folders), open in Files, and, not yet used in the running app, in the centre beside the conversation (section 10, Centre), figures can be starred, each lists its versions with Save a copy… from that version's snapshot, and each says which tool call wrote it, with its code, what it printed and the conversation to open | served |
| Environments [环境]: conversation environment, attach servers, probe, terminal | Yes | Partial: the conversation's environment is chosen in the composer, and an Environments tab of the side panel lists this computer and every saved SSH host with its last check, whether it is attached to the conversation (a run on a host that is not is refused) and where new work goes; a host is attached or taken away there (not the one new work goes to), checked again, and opened in a terminal or in the Files tab, and where the project keeps things there (uploaded data, run folders, results brought back) shown with the run manager's defaults and saved per project; the Python and R its last check found are named on its card, the project's runs there are listed (title, state, age; the WebView's Runs view of a server, without its actions, which stay in the Runs tab for the conversation's runs), and the files the project placed there are listed from the shared record with whether a run still needs each, one that no run needs deleted from the host after a dialog naming the host and the whole path (the WebView deletes on the first press). Under a host's card, its runtimes view (the WebView's Runtimes of a server) shows the conversation's Python and R there with their state, version, path, PID and why one stopped, and starts one there (Start, again once stopped), stops or dismisses it, and opens its console (variables, code of your own, Restart); the chips above the composer name the host an interpreter runs on. Its interpreter form (the WebView's, `update_execution_context_interpreters`) keeps the Python and Rscript paths on the host's execution context, with what its last check found as the hint for a field left empty; changing the host in Settings keeps them, and an interpreter already running keeps its own until restarted. Local and SSH runtime cards now read interpreter availability before enabling Start and offer Refresh; no remote probe or process starts while listing. This computer has the same runtime and interpreter-path form, sharing Local settings with Settings. Registered WSL distributions now have their own Windows panel cards with discovery, Check, Terminal and the shared runtime/path details; canonical context IDs separate them from SSH aliases, and request IDs reject replies to closed/reopened forms. The native launcher now honors saved and imported Local paths on launch/restart, rejects a missing configured file without falling back, and preserves existing workers until restarted. The model's set_runtime_interpreter also supports Local. Offline launcher/service/UI-state coverage is present; native-window acceptance remains open. Implemented with offline coverage, native-window acceptance pending: the runtime detail also lists other projects' mainline interpreters in the same environment, with project/conversation labels, Inspect variables, Stop, Restart, Dismiss and Open conversation. The current project shows only the selected conversation; an exploration sees only its own workers. Handles carry and revalidate owner/scope/context/ID/generation, so stale cards cannot control replacements; frozen/archived restart guards remain in force. Listing creates no worker or manager | store + shared |
| Runs [运行]: list, output | Yes | Done: a Runs tab with status and output tails | served |
| Runs: cancel | Yes | Done | served |
| Runs: harvest, transfer, full log, workspace review | Yes | Done: the whole log of a run on this computer, and cleaning up a finished run's workspace from its card (after a question, and a second one when outputs were never brought back), with cleaned and cleanup-failed shown; and for a finished run on an SSH host, a dialog that looks through what it left there a folder at a time (names filtered, more read on demand), brings chosen files and folders into the project as the conversation's results (a folder as one archive), deletes the chosen ones there after a question, or deletes the whole workspace; the whole log of a run on an SSH host once its workspace is cleaned up (its log is saved into the project's `runs/<run>` folder first, and read from there); and files moving between machines shown above the composer while they move and a moment after (phase, file, bytes and share done, rate, time left, files), foldable, with the same meter on the run's card; no whole log of a run still on its host, which the WebView does not read either | shared |
| Notebook [Notebook]: code cells and outputs | Yes | Done: a panel tab with the loaded conversation's cells and outputs, copy, save to favorites and show in the conversation | store |
| Highlights [划线] | Yes | Lists saved items with use, copy and remove. Chat excerpts are marked in rendered text and can reveal the first matching message, scrolling to the first selected line even within a long message. New file excerpts retain the source path. The native actions still need a window walkthrough. | store |
| Provenance [溯源]: tool evidence behind a claim | Yes: a Provenance tab listing the conversation's tool calls (failed and unfinished ones open, each opening to its input and output), opened from the panel launcher, the View menu and palette, and an artifact's menu; and a file's provenance (Code, Log, Inputs, Environment). The ledger's "tracing of a claim to its evidence" was wrong: "Trace the tool evidence behind assistant claims" is only the launcher's hint for that tab (`right.launcher.provenance_hint`); nothing in the WebView links a claim in an answer to a call | Yes: the Provenance tab as the WebView's (calls, how each went, the doubtful ones open, input and output, plus Show in the conversation), opened from the panel and the palette; an artifact and a file's preview say which call wrote it, in which conversation, with its code, what it printed (the WebView's Log) and what it read. Earlier producing calls opens an input and the prior code that generated it. Agent Python and R calls attach the producing interpreter's package inventory when the worker supplies it. Historical records without an inventory remain readable. The artifact row now opens the owning conversation's Provenance tab, including from the project-wide list and for records without a local file. It keeps the current conversation and reading position when already selected, and ignores actions from stale project lists; native-window acceptance remains pending | store |
| Side question [侧边问答]: ask without changing the main thread | Yes | Implemented; native-window acceptance pending: the Aside tab classifies the question and uses the same shared Rust evidence selector and wisp-dto response as the legacy desktop. At most eight excerpts, centered on matches and ordered chronologically, go to the responder as [S1]…; session questions prefer recent dialogue, comparisons include earlier/later sources, and an unmatched lookup returns an explicit insufficient-evidence notice without an answering-model call. Evidence is listed below the answer. The native host freezes the complete visible message log before classification, including pre-compaction facts and excluding checkpoint copies, system instructions, reasoning and image bytes. Previous side exchanges provide context but are not factual evidence. Run-card questions append the run's live snapshot after checking conversation/project/exploration scope. An uncleaned SSH-direct run also gets the shared Run manager's read-only process/file inspection with a 20-second limit, shown as a Remote server source; failures remain explicit evidence. Local/WSL and cleaned runs do not connect. Inspection does not persist a poll, change run state or harvest outputs. Its extension has 22 passing targeted host/GPUI checks and a passing locked GPUI compile; native-window and real SSH acceptance remain pending. Selected file/answer excerpts can be quoted into the question, and the responder picker offers saved ACP agents in a fresh read-only session with no tools. Forty-one targeted checks cover classification fallback, bounded and centered retrieval, no-evidence calls, context epochs, project isolation, DTO/UI presentation and fake ACP routing; locked GPUI check/build and legacy desktop compilation pass. Native-window, live-provider and macOS/Linux acceptance remain open | shared |
| Memos [备忘录]: private notes the model cannot read | Yes | Done: the Memos tab (write, change, pin, copy, delete, put into the message). Yes, not yet used in the running app: a search field over the list once there are memos, matching a title or the text without regard to case (`ProjectMemo::matches` in `wisp-dto`, which the WebView's search uses too), pinned ones still first; and `/memo` as the WebView's memo picker (section 3). The row said there was no `/memo` command while section 10 said `/memo` ran: it ran, but only showed the Memos tab | store |

## 7. Project pages

| Feature | WebView | GPUI | Host |
| --- | --- | --- | --- |
| Research journey [研究历程]: by day, relation graph, search, add record, recap, artifact sources | Yes | Partial: a month at a time by day, a filter, adding a record of your own, and a day's recap drafted by the model, changed (headline and each section, one item a line, an item left as it was keeping its sources), confirmed or dismissed. Yes: the Relationships view — the project's research graph (decisions, papers, data assets, runs, artifacts and their relations, not the journey's records), listed by kind with each relation, or drawn as the WebView draws it (a column per kind, relations as arrows, the shared layout), a relation's name opening its details (its two ends and metadata, closed by Escape); the page's filter narrows it to the matching nodes and those directly related to them, which the WebView's search does not do. Yes: an output's source details beside the days — its version, the inputs its run read, the run (title, where, how it ended, when) with its record in a dialog, and the output, an input that is a project file, or its conversation opened from there. Partial: an output or input with a captured version opens that snapshot; a reference-only input can open the current file; ordinary records now show their full details beside the days, including the occurrence date and when a manual record was added; run and archive records link to their own viewers, and conversation rows remain direct links. A native month calendar marks recorded days and reads a selected day independently of the month limit, with Show full month to return. Manual records can be dated, defaulting to the selected day. Each day initially shows three outputs, with six more per press; searching still finds collapsed outputs. Visible output cards load sequentially from checksum-verified saved versions: bounded raster thumbnails, inert SVG images, CSV/TSV cells and plain text. Missing, oversized or changed snapshots show an explicit preview failure; no current-file substitution or WebView is used. Offline date, pagination, preview and project-isolation coverage is present; native-window acceptance remains open | store |
| Paper evidence [论文证据]: papers, versions, figures and tables with their sources | Yes | Partial: a page of papers with their versions; sections, claims, figures, tables, methods and supplements (the WebView item editor's six kinds), each under a parent item or at the top level as in the WebView's outline (Parent item / Top level in the item form, listed indented in the order of the WebView's manuscript tree, `wisp_dto::publication_sources::manuscript_rows`; an item cannot go inside itself), bound to project results with a reason; readiness check, waivers, finalizing and new versions are there. Evidence is set, never searched for, in both desktops: the source pickers are removed (the WebView's Add evidence page with its Project results / Analysis runs / Research conversations tabs and its Add precise evidence dialog; the GPUI source list, passage preview and Advanced: locate by source ID dialog). It is set in a conversation by the `paper_evidence` tool (`wisp_runs::paper_evidence`, registered by both hosts: a project file by its path, registered at the content it has now, or a registered result or a run by its id, bound to a figure, table or section named by title, the paper and the item added when new; the same file set again after it changed replaces the older content), or from where the source is: the WebView's Use in publication on an artifact tile or a run card, and here Set as paper evidence on a file under Artifacts, which opens the page to choose the item (Use here), the reason and the two choices. Partial: the Runs tab and transcript Run cards open the same evidence picker. Evidence bound earlier as a conversation passage or an exact anchor still shows as it was kept. Yes: clean rerun of a finalized version's local run (Verify in a clean folder, run at once as in the WebView, SHA-256 comparison, reports listed, Reproduced shown once every run matches); the evidence capsule saved as a `.zip` where the person chooses, as in the WebView, with its builds listed. Yes: Candidate / Selected / Rejected and Public / Restricted / Private for each piece of evidence, chosen when adding it and changed on a draft's evidence (a finalized version refuses, as in the WebView and the store); each source's analysis chain and its source and environment details (lineage quality, version, checksum, capture timing, input/output/code counts, environment, bases, run), from the WebView host's lineage summary moved to `wisp_store::publication_lineage`; the note on a result the project has a newer version of. The row was wrong on three counts: the WebView cannot reorder items (it only gives a new item the next position; nothing moves one), and its reviews and supersession notes, like its item links, only display rows that nothing writes — no WebView command, agent tool or other code path creates `evidence_reviews`, `evidence_supersessions` or `publication_item_links` (only store tests and project transfer copy them), so every WebView card shows Unreviewed / Not run and no review or supersession; they are not built here, as they would be look-alikes. This branch adds binding to the whole version, an optional supported claim, and the IDs alongside both version numbers on the drift note. These controls still need a manual window walkthrough. | store |

## 8. Settings

| Section | WebView | GPUI | Host |
| --- | --- | --- | --- |
| General [常规]: language, workspace directory, per-project storage, resume last conversation, send key, selection quick actions, notifications, sound, update check, local tool paths | Yes | Partial: language, appearance, send key, notifications, sound, update check; an independent default-on project-resume switch restores the latest used conversation via the shared store, while app launch has its own destination; explicit legacy language, resume, appearance, send-key and notification choices can be imported without replacing native choices; native application menus, choices and input hints update across open windows, and System reads the native Windows/macOS preferred display language; the workspace folder (kept beside GPUI's data and used from the next start, `WISP_GPUI_WORKSPACE` still winning) and whether each new project keeps its own database (the WebView's `decentralized_project_storage`); the local tools' paths are on the Environments page; selection quick actions now have a persisted default-on switch, native right-click access when off, local/SSH action bars, and opt-in import of the legacy bool that preserves native choices; native-window acceptance remains pending | tauri |
| Network [网络]: proxy per channel (model API, account login, MCP, code requests), package mirrors | Yes | Implemented: routes for model requests, subscription sign-in, connectors and MCP, and code; a route of its own for one model or one MCP server; conda mirror, Python index and CA bundle. Bring over now validates and applies imported routes immediately, reconnects cached MCP clients, preserves native edits on repeat imports and invalidates old research-task grants. Offline route/import checks are present; the import flow still needs native-window acceptance | shared Rust |
| Conversation [对话]: iteration limit, auto-continue, auto-compaction and threshold, follow-up questions | Yes | Done: steps per turn, continuing cut-off answers and how many times, automatic compaction and its threshold, idle-hour semantic-compaction reminders, follow-up questions, review of turns and the reviewer model | tauri |
| Appearance [外观]: system/light/dark, theme, accent, fonts and sizes, live preview | Yes | Implemented: system, light or dark; the WebView's five palettes of each kind (their accent, page and text colours laid over Wisp's theme, with surfaces and borders shaded from them); the interface's and code's chosen text size (0–30 px, with readable native minimums of 8 px for controls and 1 px for code) and font by name; legacy appearance and send-key groups now import without replacing native choices, apply immediately and keep unsaved font drafts. These additions await native-window acceptance | ui |
| Pet [宠物] | Yes | Implemented, native-window acceptance pending: Pet settings select a validated v2 folder; the conversation companion walks and looks toward the pointer when idle. Windows also has one transparent GPUI desktop pet, with native dragging, cross-project conversation/background-run activity and revalidated click-to-open waiting targets; macOS/Linux keep the in-conversation companion. Windows/macOS system animation preferences and Linux Settings Portal preferences are read natively. A shared background poll refreshes package/configuration changes and invalidates replaced sprite images; actual macOS/Linux platform verification remains pending | ui |
| Models [模型]: API models with provider, URL, key, limits, effort | Several profiles, presets, default | Done: any number of models, the six presets, a default, a connection test | served |
| Models: ACP agents, subscription accounts, decision model | Yes | Done: a Decision model page with the four services, key, thinking mode, timeout and Test connection, used by `map_items`; an ACP agents page (add, change, remove, test, shared list) and conversations run by an ACP agent; subscription sign-in for ChatGPT, ChatGPT (Codex) and SuperGrok, shared through the keychain, with token refresh before turns; the Codex account pool (import from Codex CLI and CLIProxyAPI, switch, remove, usage meter); and `desktop_autopilot` offered beside an MCP server whose tools are Cua Driver's once a decision model is set, asking before it runs | tauri |
| Models: a Magpie connection (`~/.config/wisp-science/magpie.json`) | Read at startup; every built-in conversation and side call runs on it, ahead of saved models and `WISP_*`; pickers offer only `Magpie · <model>`; Settings says the saved models apply again after disconnecting and restarting | Partial: the GPUI host reads it at startup and runs turns, side calls and sub-agents on it (the connection's context, output and efforts, `X-Session-Id`, no system proxy for a gateway on this computer), ahead of saved models and `WISP_*`; the composer's model button and menu offer only `Magpie · <model>`, Fast is not offered, and Settings › Models keeps the profiles editable with one line saying when they apply again; a conversation's saved choice is kept. The effort menu lists the levels advertised by the gateway, including custom names, and the host validates the conversation choice. Manual acceptance with a live gateway is outstanding | served |
| Quick actions [快捷动作] | Yes | Implemented; native-window acceptance pending: named requests prepare the current composer, while custom workflow actions draft reviewed agents in a new conversation. Frozen transcript/local/SSH rendered-document selections retain provenance and draft ownership. Research literature prepares the same conversation with the full quote and literature-review skill, waiting for Send. Descriptions, icons, enabled state and ordering are editable; compiled literature behavior stays pinned. Legacy custom and built-in actions import with their editable fields and relative order without replacing an owned native library. See the selection, metadata and built-in action follow-ups below; raw SSH text selection is covered by the follow-up below; non-text viewer selection remains a separate audit item | store |
| Workflows [工作流]: library, graph editor, approval policy | Yes | Partial: a library of templates (goal, tasks, which earlier tasks each needs, what each may do as an agent, approval policy) run as one conversation, or as agents: drafted as a batch of one agent per task in a new conversation, approved or discarded in its Agents tab (auto-safe starts a read-only one at once), each task with its expert, model tier, own worktree, token budget, time limit and result shape; a map of the workflow by stage on which two clicks join or part two tasks, and dragging a task onto another makes that one need it, as on the WebView's graph editor (`ui/src/agent_workflows.rs:2401-2436`, drag from a task's output port, `2019-2060`, released over a task, `1763-1786` and `376-418`, `add_dependency`, which refuses a circle): only which tasks each needs is kept, since both maps are laid out from the dependencies (`agent_workflows.rs:616-724`) and neither template stores a position; a task dropped on one listed before it moves after it, as this library keeps each task after those it needs; a context told to every task; From skills writes one from skills' method documents to review and save. It now shows actual host conversion stages and cancels its local request on Cancel, Escape, page/window close or project change. Results, errors, progress and skill catalogs from earlier panel openings cannot enter a new panel. Stage/cancellation and identity checks have offline coverage. Conversion can use an exact saved profile or the sub-agent default, independently of task executors; removed/broken explicit profiles never fall back, and environment/Magpie overrides hide saved-profile choices. Templates retain the converter model, rationale, method documents, request and SHA-256 in a read-only source section with expand/copy. The snapshot saves with the template, survives source removal and later task edits, and never becomes a runtime binding. Bring over preserves valid legacy snapshots and holds corrupted ones; missing old converter identity is stated. Native-window acceptance remains open. A task can bind a saved model profile. Bring over can resolve this choice against existing profiles and profiles selected in the same import. ACP tasks and templates preserve a saved or imported agent binding; native acceptance remains pending. Token, tool-call and cost budgets now edit and reopen in Agent settings (integer microunits for cost; zero means no limit), survive skill conversion and WebView import, and reach the shared execution plan. Agents cards display all configured limits; changing retry tokens preserves the other limits. Offline parser, persistence, import and limit checks are present; native-window acceptance remains pending. Inspect images, Create figures and Delegate further now remain intact through the editor, storage, import and skill conversion; drafting applies the existing vision/runtime requirements and nested delegation limits. Unsupported converted capabilities are refused instead of silently removed. Offline coverage is present; native-window acceptance remains open. Method-search activity nodes now edit, save, import and draft through the host Run driver, with a direct preparing-task binding, required frozen-spec output and bounded budgets. Bindings follow task renames/reordering and clear when their dependency is removed. Agents cards show activity limits and link to the current attempt’s Run; activity token-limit edits are refused. Batch approval and Run review/Start remain required. Offline coverage is present; native-window acceptance remains open. Literature and external research permissions now use exact enabled native/MCP/project-plugin connector snapshots, narrowed by the selected expert and inherited by nested tasks. Discovery is offline; Native and ACP executors load only the approved tools after review, and configuration changes invalidate old plans. Editor, conversion and import preserve both choices. Native-window and real connector acceptance remain pending. Workflow references now execute the host-resolved saved graph through run_selected_workflow, preserving model/ACP bindings, experts, permissions and all budgets. Only an explicit current-turn selection with a matching template revision is accepted; review-all remains mandatory in Full access. Native-window acceptance is pending. Four compiled workflows now share their original Rust definitions with the legacy desktop, remain protected and can be copied for editing; imported/compiled task identifiers survive renames and retain contract/source references. The shared External executor variant is reserved: neither desktop registers or executes it (`src-tauri/src/delegation_runtime.rs` registers only Native/ACP and refuses other backends). Templates requesting it remain unsupported in both desktops. Packaged-script conversion is unsupported by the shared converter in both desktops, and runtime Skill bindings are retired in both | store |
| Experts [专家]: built-in and custom, default sub-agent model | Yes | Done: an Experts page lists the built-in illustrator and your own, with add, change and remove, and the model each runs on (the conversation's or one of its own); and the skills and connectors (bundled ones and your MCP servers) its conversations may use, every one or only those picked, under the WebView's fields; the sub-agent model is chosen on the Conversation page | tauri |
| Memory [记忆]: project notes, global habits, enable switch | Yes: a Settings page with a project picker, the switch, the chosen project's notes with Clear all [全部清除] under them (it deletes that project's `.md` notes at once, with no question; habits stay), and the habits | Done, as a side-panel tab rather than a Settings page, with drafts proposed after a turn that asks to remember or whose tools failed often, and the weekly tidy. Yes, not yet used in the running app: Clear all under the notes deletes every note of the open project's memory (habits and other projects' notes stay), after a question that names them, says it cannot be undone and that habits are kept. The native Memory tab now has an independent project picker: notes, edits, delete and Clear all address the selected project, while habits and the enable switch remain global. Editor/delete confirmations name the project; stale reads and drafts are discarded across selection changes, including switching away and back. Saving or reviewing memory from a transcript returns to that conversation's project. Closing the picker with Escape leaves the panel open. Native window acceptance remains pending | store |
| Hooks [钩子]: automatic review, tool-failure analysis, command hooks | Yes | Done: automatic review (with one correction), tool-failure analysis and follow-up questions on the Conversation page; a Hooks page for your command hooks (UserPromptSubmit, PreToolUse, PostToolUse, PostToolUseFailure, Stop) and the open project's `.wisp/hooks.json` with trust, run by the host under the WebView's keys | tauri |
| Skills [技能]: list, tags, enable, community, GitHub, reload | Yes | Done: list with source and tags (your own in `~/.wisp/skills` among them), search, on or off, reload, the researcher's own tags, the community directory (shipped, or refreshed) and installing from GitHub at an exact commit into your own folder | shared |
| Plugins [插件] | Yes | Done: a Plugins page installs from a folder, lists skills and MCP servers, switches a plugin on per project (its skills join that project's conversations, and its MCP servers start for that project's turns) and removes it; installs from a folder, a `.zip` or an HTTPS address checked against its published SHA-256 | store |
| Browser [浏览器]: auto-open, auto-close tabs, block and prefer lists | Yes *(source: `src-tauri/src/browser_bridge`, `ui/src/settings_view.rs`)*: Open browser automatically (on) and Automatically close browser tabs (off), the block and prefer lists; the agent gets nine tools (`browser_setup`, `web_scan`, `web_execute_js`, `web_open_tab`, `web_screenshot`, `web_save_assets`, `web_agent_send`/`wait`/`read`) over a per-project tab scope that can borrow a tab the user shares, and isolated workspace browsers; the side panel is the extension's own, whose questions start turns in the desktop | Partial: a Browser page switches on the bridge, shows whether it is connected, keeps the block and prefer lists and has the two switches under the WebView's keys, which do what they do there (from `wisp_runs::browser`, shared with the Tauri shell); conversations get all nine tools, including `web_save_assets` and `web_agent_send`/`wait`/`read` for ChatGPT, Gemini and Google AI Mode in the external browser. Chat operations check page grants, site/URL, pause/stop state and human-verification holds; waiting observes actual answer stability and excludes the previous answer after sending a new prompt. User tabs can be shared after native confirmation; other conversations' tabs remain private, and shared tabs stay out of automatic cleanup. Downloads are correlated to their staged file, checksummed, recorded in the project and cancellable. The external side panel starts saved turns in the last focused project window and streams answers/tool status/approvals; continuation, approval and Stop are limited to its own conversations and exact turn. Closing the target or focusing Home clears the new-chat destination, and browser restart clears tab grants. Isolated project browsers now use external Chromium profiles, shared Rust launch services, fresh connection tokens and project-scoped tools. Startup failure/cancellation releases the process; stopping keeps the profile. Cleanup and verification distinguish equal tab ids across browsers. Workspace side-panel turns stay in their owning project. ACP bridge calls now share native project/conversation/turn identity, approvals and policy gates; stopping or ending a turn revokes queued and in-flight calls. Browser ownership and cleanup follow that context. Chat DOM adapters and browser/window integration still need live acceptance. Not yet used in the running app | shared |
| Connections [连接]: built-in bio tools and user MCP servers, enable, add | Yes | Partial: the bundled connectors, and your own MCP servers over HTTP (with a token) or as a local program with an optional working folder and connector/own proxy route, with test and on/off, headers of their own for an HTTP server and environment variables for a program, their values in the keychain, and a server brought over from the WebView without a value names what to enter again; OAuth for HTTP servers through the system browser (dynamic client registration, PKCE, keyring storage, refresh and sign-out; live-provider acceptance pending); interactive MCP Apps remain an unsupported gap | shared |
| Remote access [远程接入]: project sync relay, Feishu, WeChat, StickS3, web access, Wisp-Lab | Yes | Partial: remote web access through your own relay (on or off, address, token, state, link and code, reset) with the headless server's command list; WeChat and Feishu on a Chat apps page (WeChat QR binding; Feishu app made by scanning or entered, owner confirmed in Settings, answers on a progress card; on or off, unbind; the owner's messages run as turns with `/project`, `/session`, `/new`, `/status`, `/stop`, and WeChat approvals by code); Wisp Lab (found or join by invite, members approved and removed by the leader, invite codes, the project that answers lab mail, token, leave; agents mail members with `lab_members`/`lab_send` and answer mail in a conversation per sender); the StickS3 desk display (LAN listener with its token, agent state, pet frames, focus and acknowledge); project sync through a relay or a shared folder, and the lab's knowledge base; the research assistant's own WeChat bot (its commands, full access, model and mandate notices); the web access link as a QR code for a phone, shown when asked for | shared |
| Credentials [凭据]: service keys in the keyring, custom env keys | Yes | Done: the NCBI and OpenAlex keys the bundled connectors use, and credentials of your own (a name, an environment variable and a value in the keychain, in the WebView's list), given to the interpreters; and the InfiniSynapse and SCIMaster keys, set up for their CLIs as the WebView does | store |
| Permissions [权限]: approval mode, remembered approvals | Yes | Done: how new conversations start; the open project's approval mode (per-tool rules, auto-approve, full bypass) and the bundled connectors' tools set to allow, ask or deny on the Connections page, with a connector's Skip approvals, under the WebView's keys; tools always allowed in a project or in every project (the WebView's global grants), each with revoke | tauri |
| Environments [环境]: default, add SSH host, import `~/.ssh/config`, paths, probe | Yes | Partial: SSH hosts with key, agent or config sign-in (add, change, remove, add from `~/.ssh/config`), a connection check that records what the host is, and where new work runs; password sign-in with the password in the keyring; the paths of the local tools (Python, Rscript, uv, Node.js, npm, sci, pixi, the computer-use driver); each host's storage locations for the open project, in the side panel's Environments tab; WSL registration and probing on Windows | store + shared |
| Storage [存储]: data directory, per-project usage breakdown | Yes | Yes: the data folder with a button to show it, the database, favorites, installed tools, plugins, the rest and the total, and each project's whole folder with what Wisp keeps in it; as in the WebView, nothing is moved or cleaned from here | store |
| Usage [用量]: tokens by day, model, workspace, skill/MCP ranking | Yes | Done: totals, thirty days, by model and by project (tokens counted from now on), and the SKILL / MCP calls ranking, counted from the model's messages | store |
| Settings search | Yes | Yes: finds pages by their name and by what they are about, as the WebView's search does (neither jumps to a single setting inside a page) | ui |

## 9. Across the app

| Feature | WebView | GPUI | Host |
| --- | --- | --- | --- |
| One Escape stack, topmost layer first | Yes | Done | ui |
| Read state: answer marked read when on screen | Yes | Done | served |
| Background status for conversations not on screen | Pushed | Done (2 s poll while a turn runs) | served |
| Shared icon set | Lucide-style | Done (same drawings, `apps/gpui/assets/icons`) | ui |
| Chinese and English | Yes | Partial: a Language choice in Settings (System, English, 中文); the fixed text of every page, panel and dialog, the names of tabs, commands and settings sections the placeholders of text fields, statuses, counts, ages, dates, token figures, run statuses and sentences with a value in them are in Chinese; host messages that carry a value (paths, addresses) and tool questions are still as the host wrote them | ui |
| Desktop notifications and sound | Yes | Partial: for the open conversation when a turn ends or a tool waits, and for a recent conversation that is not open when it stops working, while the window is in the background; a sound chosen from the system's own (the WebView's fourteen macOS alert sounds, freedesktop sound ids on Linux, the system sounds on Windows), played when chosen; Windows banners use the identity registered by the GPUI MSI | ui |
| Update check and install | Yes | Partial: macOS now has a native signed-feed update dialog with release notes, download progress, cancellation/retry, separate install/restart confirmation and all-window file/draft guards. The shared installer validates and replaces writable bundles with rollback; host activity guards and relaunch through normal shutdown are wired. Permission-denied installation now uses macOS one-shot authorization, revalidates a root-owned copy and shares a per-bundle update lock; cancellation preserves the download. Root-owned trusted ancestors are required for elevation. Signing CI dry run and native macOS authorization/install acceptance remain open. Windows/Linux keep the manual installer flow, as the legacy app does. | shared / native |
| Several windows | Yes | Yes: any number on the same host, each with its own page and conversation; a window opened for a project opens again in it at the next start until it is closed, as the WebView's project windows do | ui |
| Keyboard shortcuts (⌘N, ⌘K, ⌘B, ⌘F, ⌘⇧F, ⌘P, ⌘,) | Yes | Done: ⌘N, ⌘K, ⌘B, ⌘F, ⌘⇧F, ⌘, and ⌘P, the palette with only its commands (Ctrl off macOS) | ui |
| Import existing WebView data | n/a | Partial: projects, from Bring over on the home page or the palette: the WebView's database is found where it keeps it (or chosen) and only read, its projects listed with their folders and conversations, and the ticked ones brought over in one go, each copied into a new folder the user chooses (default: named after it under the default workspace) and never its 1.x folder, inside it or around it, so 1.x keeps opening its data, which is never written (the 1.x databases are copied out before they are read, leaving no SQLite companion files); refused folders, the size to copy and free space per disk are shown before copying, which reports progress and can be cancelled, a cancelled or failed project being removed again; one kept in the WebView's database brings its conversations, one that keeps its own database brings it with its folder, and a star comes along; the dialog opens by itself once on a first launch with 1.x data and no projects here, and closing it is remembered (native-window acceptance pending), with the settings of a copied project and its conversations (approvals, enabled skills, a conversation's expert or plan mode); the WebView's own settings that mean the same here come by group (network, skills switched off and tags, connectors switched off, experts, ACP agents, command hooks, your credentials' names, browser rules, reviews, failure analysis, compaction, continuing, memory, follow-ups, update check, the pet, the sub-agent model), each only while none of it is set here; its saved models come with their endpoints, limits and routes, the key going from the keychain to the keychain under this desktop's name and the WebView's everyday model becoming the default while there is none; under More from the WebView its lists come by group, each only while this desktop has none of its own and each item only as the WebView has it, the dialog saying how many come, which need a key or value entered again and what is left behind and why: its own MCP servers (over HTTP or as a program, on or off as they were, with their route; the values of their headers and variables go from the WebView's keychain entries to this desktop's, never through the database, and one the keychain does not give comes without it and Connections names it to enter again; OAuth server settings and usable keyring credentials come too, while missing credentials require sign-in; a program's own working folder is retained), the decision model (service, model, thinking mode, timeout, on or off, each service's key keychain to keychain; a missing key is entered again here), its own workflows (ids kept, tasks put in an order in which each follows what it needs and titled from their ids, with capabilities, expert, model or ACP agent, worktree, token budget, time limit, context and approval; one with an unsupported run activity, retired Skill bindings, a missing model profile or ACP agent, an unsupported outside executor, or a capability or expert that is not here is left behind; supported local method searches, token/tool-call/cost budgets and optional library descriptions are retained; malformed or overlong descriptions are held with a reason), the quick actions that start one of those workflows (started here on composer text or a frozen passage from the transcript or native text-file preview; descriptions, icons, enabled state and relative ordering are kept, including disabled actions; custom actions may also bind the compiled shared workflows), and its favorites from the library beside its database (ids, versions in order and figures' pictures kept, as the library holds them; a link to a conversation that is not here is dropped, so its project should come in the same go); compiled built-in workflows come from the shared catalog; the built-in literature action retains its label, enable state and relative order and prepares the current conversation with a selected quote and literature-review skill | store |

## 10. Also in the WebView

Found in the sources rather than on screen. `Missing` in GPUI unless the
row says what is there.

| Area | Feature | Host |
| --- | --- | --- |
| Home | Search across projects, conversations and recent artifacts (projects, conversations and files are in the palette; artifacts are not) | store |
| Home | Import a folder in place or a ZIP; transfer progress | tauri |
| Home | Recover conversations from a workspace [从工作区恢复会话] — Yes: More ways to start → Recover conversations on the home page; choose the folder, see each conversation that would come back and each archive left behind with its reason (unreadable, damaged, newer format, no user message, an earlier copy, already in a project here), name the project, recover in one transaction and open it. Ported to `crates/wisp-server/src/workspace_recovery.rs` (`preview_workspace_recovery`, `recover_workspace`); a conversation still in a project here and a folder with its own project database are refused up front, which the WebView does not do. Only message timelines come back, as in the WebView. Host tests are written but not yet run; native-window acceptance pending | served |
| Home | Sync now, device code, conflict resolution (use remote / use local) — **Done** in project settings, with Join a project from another device on the home page; cloud-folder badges on the project cards — **Done** | shared |
| Sidebar | Conversation menu: copy title, export conversation, export debug request, reload project rules — exporting a conversation as Markdown, copying its title and exporting its debug request (the saved messages form, without tool definitions) are **Done**, and project rules are read again every turn. The new Wisp session ZIP export includes the current context and available artifacts. Native window acceptance for archive export and import is pending | tauri |
| Sidebar | Nested children: branches are nested — **Done**; explorations are opened from the bar over their source conversation, not nested in the sidebar. Subagent conversations are nested under their parent — **Done**. "Load earlier" paging [加载更早会话] — Yes: the host gives a hundred conversations at a time and says when it cut the list off; Load earlier conversations under the list loads the next hundred, and refreshes keep every page loaded. A search of the list (titles and messages) is paged the same way (Load more matches). A pinned conversation older than the pages is listed anyway, as the WebView lists it on its first page; a branch or subagent whose parent is on a page not loaded yet stands on its own until that page is loaded | store |
| Sidebar | Update-available card [发现新版本] — Yes: when the check at start, or Check for updates in Settings, finds a newer release, a card at the foot of the sidebar (on the home page, under its column) names it, with Open releases, Don't check at start and Not now; it replaces the note that floated in the window's corner. The WebView's card opens its update dialog, which can download and install; GPUI has no installer, so it opens the release page | served |
| Across the app | Cards for conversations in other projects [其他项目的更新] — Yes: the WebView draws them in the window's lower right corner, not in the sidebar. When a conversation in a project other than the window's (any project, on the home page) finishes or fails, a card names the project, the conversation and Task completed or Task failed, with Open conversation and Close; at most three, newest first. A finished one leaves after fifteen seconds without the pointer on it, a failed one stays; one the Needs-you list had and then dropped (it was read elsewhere) goes; Escape closes the newest once nothing else is open. Open conversation uses the window that already shows that project, else a new window for it; on the home page it opens there. Only conversations among the twelve most recent are watched, and there is no fade | served |
| Composer | Slash commands: `/timer` `/archive` `/compact` `/fork` `/btw` `/rewind` `/review` `/remember` `/context` `/plan` `/permission` `/save-as-skill` `/skills` `/files` `/upload` `/share` `/trajectory` `/memo` — all eighteen run here and are listed under the composer's "/" button — **Done**; the `/` menu narrows as you type. `/share` opens the share dialog (pick messages, save an HTML page), and `/memo` the memo picker; both are Yes, not yet used in the running app | tauri |
| Composer | Conversation timer: one per conversation, repeating a prompt on an interval; a clock chip in the composer says how often and when next (or paused) and opens a dialog to edit the prompt and interval, pause, resume, cancel and see why the last run failed; each run replaces the timer's previous turn, and a busy conversation waits until idle — Partial: `/timer 30m <prompt>` gives the conversation its one timer (again changes it) and `/timer off` removes it; a strip above the composer shows the prompt, the cadence and the next firing (or paused, and the last failure) with Edit timer, Pause/Resume and Cancel timer, after a restart too; the native editor pre-fills the interval and multiline prompt, saves the existing ID while keeping pause state and run history, resets the next firing from now, rejects invalid fields and cancelled rows, and ignores UI replies after close/reopen or selection changes; immediate Escape follows the window stack (Windows native fixture verified immediate Escape, palette above the editor, invalid-field retention and paused edit persistence on 2026-12-04); a firing waits while a turn runs or messages wait there. Replacing: Yes: a timer set here is the embedded host's own row (`schedules.host`, which the WebView's scheduler skips) and each firing replaces its previous turn under the conversation's accept lock, as the WebView's does (the store's `clear_session_timer_turn`, then a new range; every other turn and every message the host adds at rest seals an open range first; a review correction or Stop-hook continuation stays in the range; no guidance during it), sent as `[Timer: …]`; GPUI drops earlier pages it loaded when the latest page's start or `user_offset` moves. Legacy migration: Yes: the composer and Scheduled tasks show a legacy timer with Move to GPUI and an instruction to close the legacy desktop first. Listing never adopts it; transfer preserves its ID, prompt, cadence, pause state, run history and previous timer-turn range, resets the next firing to about one interval from now, and refuses stale claims/edits, conflicts or invalid conversation states. Run, Resume and Edit require transfer; Cancel/Delete remain available. Firing claims recheck owner and slot. Thirty-five targeted checks and the locked GPUI compile pass; Windows native acceptance on 2026-12-04 verifies explicit transfer, paused/error/message preservation, editor Escape and persistence after restart. Remaining: project imports do not carry machine-local schedules (shared export behavior); a timer set here before replacing turns adds a turn each time until it is set again or edited; native timer firing/replacement and macOS/Linux acceptance remain | store |
| Composer | Queue panel: edit, remove, reorder, "guide now" — a waiting message can be taken back to change, removed, moved earlier, and given to the running turn now | tauri |
| Composer | Plan progress strip; read-only states: the example project (a notice, nothing offered), an archived notebook (View milestone / Continue research), a subagent's conversation (watch only, with its full-permission switch), a merged or orphaned branch, an exploration round's frozen source and an exploration that no longer runs (each a placeholder in the box) — the plan progress strip is **Yes**. Read-only states: Partial: in place of the box a card says why and offers the way on for a subagent's conversation (Open the parent; the bar that said it above the transcript is gone), an archived one (View the archive / Continue research), an exploration round's frozen source (the sentence moved from the exploration bar) and an exploration that no longer runs; sending, queueing, the send key, writing slash commands, attaching, dropping, pasting and the add-context box do nothing there. Examples are read in a dialog with Copy to a project and have no composer. A merged or orphaned branch: Yes: the host refuses every way a turn starts or waits to start there (send, queued message, resume, timer and scheduled task, review correction, subagent and background-batch reports resuming it) and guiding, compacting, undoing a compaction and rewinding, in the WebView's words, by the store's rule both hosts now share (`Store::session_branch_frozen`), and its snapshot says `read_only_reason: frozen_branch`; the card says "This branch is frozen as read-only history" and offers Open the source conversation when the list names it; not yet used in the running app. Yes: no read-only conversation's messages offer Edit and send again, as the WebView hides it on a frozen branch; a frozen branch is not handed off, reviewed or moved to another project, refused by the host in the Tauri desktop's words for its native clients ("Frozen conversation branches cannot be changed", now shared from `wisp-store`), and GPUI offers no Review there and only Copy in its Move menu (the WebView's own UI still offers Review on a frozen branch, which its `review_session` allows). The ordinary subagent's watch-only card now has a Full access switch with a native confirmation above the card. Its live grant is scoped to that child, releases its eligible pending approvals, applies to later operations (including dangerous-command confirmation), is revocable, and expires when the host restarts. Explicit Deny, plan/freeze gates, mandate/lab review and reviewed batch/workflow grants retain their boundaries; parent and sibling grants are independent. ACP permission requests and Wisp bridge calls use the same live child grant. Status revisions reject old polls, and idle child cards refresh across windows. Twenty-one targeted checks and the locked GPUI check/build pass. Windows acceptance on 2026-12-04 verifies the watch-only card, permission entry and parent navigation; permission confirmation/Escape and the UI toggle remain manual acceptance, with macOS/Linux and real ACP agents still open (details in gpui-desktop.md). Ordinary writable conversations now use the same live grant. Saved option payloads cannot re-enable access, old persisted grants are ignored, and the default applies only when creating a new conversation. Branch/exploration grants are independent memory copies. Assistant chat commands share the live state; browser side-panel turns retain their own approval flow. Explicit image-resize and personal-tab-sharing choices cannot be answered by toggling Full access. The ordinary-session extension has 25 passing host checks, 11 GPUI checks and a passing locked GPUI compile (details in gpui-desktop.md); native-window toggle/Escape acceptance remains manual | served |
| Composer | ACP agent conversations and their mode / config options — conversations run by an ACP agent are **Done** (text, thoughts, tool calls, plan, permission questions, stop); signing in is **Done** from Settings, ACP agents, and modes, config options and the agent's slash commands are **Done** in the composer once the agent runs, and the MCP bridge is **Done** for skills, memory, runs, connectors and MCP servers (over loopback HTTP or a stdio relay); the bridge's tool search is **Done**; media and external-browser tools, native turn context, approvals and cancellation are implemented and covered by offline targeted tests. Artifact and research-graph read queries are implemented with project/exploration isolation. Delegation and full-result reads use the native task service, including prompt cancellation, disconnect cleanup and explicit background batches; a native worker model is required, exploration delegation remains refused, and workflow ACP children keep their restricted bridge. `wisp_get_capabilities` now reports the actual offer, shared policy gates, missing configuration and unsupported features through shared DTOs, without running target tools or granting permission. `wisp_list_execution_contexts` returns saved probe metadata, selection and platform support without connection configuration or host probing; subtasks/explorations see only Local and selected remotes. Structured questions now resolve the current ACP call through native cards and composer answers; choice validation, request identity, cancellation, disconnect cleanup and restart expiry are covered offline. File/artifact references now arrive as deduplicated ACP resource links, and skills/workflows/environment/runtime references use shared text-context resolution. Conversation/project references retain Reader evidence and its model requirement. Offline process coverage verifies the actual protocol. ACP inside explorations is unsupported in both hosts. During a native exploration round, ACP conversations in that project are blocked before hooks/process launch (including queued messages and Full access); the composer explains why, and existing sessions can continue once the round ends. Prompt preparation holds the project activity lock so an exploration cannot race admission. Real-agent/window acceptance remains open. | tauri |
| Transcript | Click a bound file link to read its saved version. The native confirmation shows the website address before opening the browser. Copy table puts the header and rows on the clipboard as TSV. Native inline/display equations use Rust typesetting and GPUI SVG images, with source-copy, saved excerpts and horizontal scrolling; native-window acceptance remains pending. Unsupported LaTeX remains literal source. | ui |
| Transcript | Generated-artifact strip — **Yes**: a folded Generated · N under the last answer of each turn that recorded artifacts (files written by `write`/`edit` and by code the model ran), opening to the files under their folders with each folder's count, a file opening in the Files tab, one a later answer wrote again shown greyed and labelled Updated; not yet for turns that ended before the host kept which answer its artifacts belong to, for tables or equations inside the answer, uploads, or outputs a run harvested outside a turn (the row said there was no Open in center here: the WebView has none on these cards either, whose clicks open its preview and which `ui/src/context_menu.rs` gives no menu); image/video outputs now use this artifact strip, with native PNG preview and a system-player action for videos; live acceptance is pending | store |
| Transcript | Run cards: send to background, cancel, harvest outputs, details — Partial: each run a call started or waits on has one card under that call, as in the WebView: under the call that waits on it while it goes on (a `run_in_context` still waiting on its run included), and under the call that submitted it once it has ended, so an explicit `monitor_run` leaves no second card. It shows the run's state as an icon and a word in the theme's status colour, where and how long it ran (context, kind, time so far, and while it goes on its last heartbeat and time limit), a transfer's meter and a poll error, and, with the call opened, its remote folder, command and output tails. It offers Ask (aside); Move to background [转到后台] while a conversation's run goes on: the turn's wait ends with `wait_backgrounded`, the run keeps going, the card says it runs in the background, the conversation takes new messages and gets one message when the run ends (after a restart too); Cancel; for a finished run on an SSH host the Run review dialog (look through, bring files back, delete, clean up); and Show in Runs for the whole output, log and clean-up. The WebView's card has no harvest action of its own: bringing outputs back is that review dialog, for SSH runs only, and a run on this computer offers nothing more there. Yes: Force cancel of a run already stopping, on its card and in the Runs tab, through the shared `cancel_with_intent` with the button's intent; a card of its own for a run of the conversation that no loaded call names, going or ended within the last minute, placed as the WebView places its standalone cards (before the first message of yours sent after it was made, else at the end), showing its details and dismissible once ended; a system notification when a backgrounded run ends (Task completed / Task failed, the conversation and the run), through the Settings choice, not for the conversation on screen in the focused window. Not yet used in the running app. The captured environment snapshot can now be expanded and copied in the transcript card and Runs panel, using the shared metadata formatter; old empty snapshots stay hidden. Background completion also adds a status line in each window showing that project/conversation, independent of system-notification settings, with the terminal state and Show in Runs. Historical cards outside the recent 100-run snapshot fetch saved details on demand, with loading/retry, active-record refresh while open, selection/request guards and host-side project/exploration visibility checks. These additions have targeted coverage; native-window acceptance remains pending | shared |
| Transcript | Compaction markers, undo compaction, stream-recovery and reviewer banners — compaction markers and undo are **Yes**: a quiet line where each compaction happened, automatic or asked for, placed by the host after the last message saved before it on whichever page of history holds it (sent only to a client that asks, so the phone apps do not get them), saying whether older turns were summarised or old tool output trimmed and how many tokens it freed, the summary a click away, and Undo on the latest one until the conversation goes on; no Rewind to before the compaction and no "kept from turn N"; a compaction made during a turn shows once the turn has ended. Stream recovery is **Yes:** the WebView's live notice while a cut or refused model request is retried inside the turn (`chat.stream_recovery.*`, driven by `wisp-core`'s `Output::stream_recovery`) is a bar above the composer with its words: the cut stream or the refused request with the attempt and its budget, the wait before the next try and that completed tool results stay, Reconnecting while the request is rebuilt, and the last error; what the cut attempt had streamed is taken off the live answer so the retry is not added to it, and the bar goes with the model's next output or the turn's end (the host sends it as an optional `stream_recovery` field of the snapshot that older clients and the phones ignore). Recovery success is also shown as a quiet native bar, using the core's explicit recovered event and retry count. It survives a successful turn end so a fast retry is not missed between polls; a new turn, new retry, failure or stop clears/hides it. It is not restored from history. The reviewer banner is **Yes:** the ledger's "reviewer is checking" row is not a transcript row in the WebView: "Reviewer is checking the margins…" with its line under it is the top bar's status while a review the user asked for runs, and the transcript gets a live-only nudge line (`review.transition_*`: Wisp nudged the reviewer, the reviewer found problems or none) for every review, which is not saved and is gone on reload. GPUI says the top bar's words once, where it already said a review was running: the bar above the composer while the review of the latest turn runs, replaced by the result bar when it ends, and the Review dialog while a review asked for runs. The transcript now receives opt-in, live-only Reviewing, Correcting and Passed transition rows, anchored after the message the review read. Automatic correction emits its transition only when its turn starts; a manual correction draft does not claim to have run. The host retains a bounded in-memory log, and each window starts at its first observed cursor, so old notices do not replay on reload; reports remain durable. Targeted tests cover scope, paging, rewind, review/correction ordering and recovery cleanup. Manual review dialogs bind replies to both the opening and selection generation, so closed/reopened dialogs, repeated turn reviews and A → B → A cannot show old results or errors. Native-window acceptance remains pending | tauri |
| Transcript | Undo a turn (restore or remove the files it wrote) — **Done** for the latest turn's text files from the go-back question; no preview beforehand | store |
| Transcript | Quote a range of turns into another conversation; distill an experience [引用 / 复用 · 提炼经验] — Yes: as the WebView has it, one action and one dialog for both, not two features. Quote / reuse under a message of yours starts the range (finished turns only, read-only conversations included, not one an ACP agent runs) and a bar above the composer says where it starts, with Cancel; End quote here on the same or another message of yours reads the turns (the host renders them with the WebView's excerpt, `ContextManager::render_excerpt`) and opens Reuse selected turns. Original turns shows them; Distill experience has the conversation's model write an editable draft from them with the WebView's prompt (now shared from `wisp_core::session_experience`), with an optional focus and Regenerate, which can be kept as a memory of the project or as a habit (Save to memory's two buttons where the WebView has a scope select, with the WebView's "Source: … (session …)" line under it). Add to conversation puts the turns, or the draft, as a quote under the WebView's heading (shared from `wisp-dto`) in front of the draft of a new conversation or one of the project's, chosen by title from an independent paginated project list, and opens it there to be sent; nothing is sent or saved with it. The ledger had this as two features; the WebView has no separate "distill" entry point. Not yet used in the running app. The native picker now searches and pages beyond the sidebar’s loaded conversations. Archived, dispatched, merged and orphaned destinations are excluded, and ownership and writability are rechecked before changing the destination’s draft. Late search, generation and attach replies cannot populate a reopened dialog. These paths still need native-window acceptance. Difference: saving shows a notice line where the WebView uses a toast | served |
| Transcript | Explorations: start, diff, promote to mainline, discard, abandon | store |
| Transcript | Branch cards and merge a branch back with a summary | store |
| Transcript | Plan card: approve and run, or leave plan mode — **Done**. The execution plan — **Done**: each update the model makes is a checklist in the transcript, and a strip above the composer says how many steps are done and which is next. Plan review with feedback — **Done**: a plan the model asks to start on shows its steps with Approve, Turn down, and a box for what should change, which goes back to the model with the refusal | served |
| Transcript | Reviewer findings panel and the automatic correction pass — review on request, of one turn and after every turn are **Done**; the correction is put into the composer to send, not run by itself | tauri |
| Transcript | MCP App previews; Motif DNA selection | tauri |
| Context | Usage breakdown panel, compact dialog (regular / semantic), handoff note to a new conversation, too-long recovery — what the model is sent, message by message with token estimates, is **Done**; the compact dialog is **Yes**: from `/compact` and from What the model is sent, regular or semantic with the WebView's explanation of each, Cancel and Start compaction, with an optional summary instruction in semantic mode (also retained from `/compact --semantic …` or `/compact <instruction>`), passed through the shared Rust compactor without adding a chat turn; reopening a long-idle conversation offers semantic compaction in a native inline reminder, with Not now and a separate Start confirmation in the compact dialog; Settings → Conversation keeps the idle-hours threshold (24 by default, 0 disables it), also imported with the legacy compaction settings; reminders skip running, read-only and ACP conversations, use the latest saved message activity, and reject stale replies. Targeted checks cover these behaviors; native-window acceptance remains pending; the handoff note is **Yes**: Hand off… in What the model is sent (the WebView offers it in its usage panel's nearly-full nudge) and the command palette, written by the conversation's model with the WebView's prompt and optional instruction, read and changed in a dialog, Regenerate, and a new conversation in the project that starts with the note as its first message; too-long recovery is **Yes**: the WebView's modal is a bar above the composer with its three ways on, Compact and continue (semantic compact dialog, then the turn resumes from what was saved), Continue in a new conversation (the WebView's prompt with the conversation attached, read by the shared Reader) and Pause conversation; the usage breakdown is **Partial:** What the model is sent shows the WebView's context usage — the latest request's tokens by its seven kinds (system prompt, tool definitions, rules, skills, MCP & dynamic tools, sub-agent definitions, conversation) as `wisp-core` counted them for the request, each with its share of the context window and how full the request made it, and each kind opening to its text or to its tools one by one with what the model reads about each (built-in, MCP and dynamic, and sub-agent tools are the WebView's three sources); the embedded host keeps live category details at turn end and persists the seven counts and turn totals as a versioned native usage event, bound to the exact saved working-set digest and epoch after automatic compaction. Restart restores the categories and composer percentage only when those guards match; the panel identifies saved statistics, without fabricated tool or instruction details. Old events without categories and changed contexts fall back to the saved working set; undoing a compaction can restore the exact previous request when the digest matches. ACP contexts refuse native compaction and use their agent's advertised commands. Targeted checks cover restart, context changes, request totals and ACP refusal; native-window acceptance remains pending. The native panel also shows the context version, retained user-turn count, compaction health and latest freed percentage, and offers undo for the current regular or semantic compaction only while no new turn follows it; its nudge offers Compact…, New conversation and Hand off…. Both clients share the health classifier: only the active parent chain counts, recovery epochs are skipped and a new discussion resets the history. Open panels refresh with usage and after context changes, and reject responses from old openings or selections. Targeted checks cover lineage, undo, thresholds and stale replies; native-window acceptance remains pending. Docking, floating, title dragging, corner resizing and saved geometry are now implemented in GPUI. The inspector remains usable beside the conversation; Escape cancels an active gesture before closing the panel, and root dialogs remain above it. Offline geometry/persistence/Escape checks and a Windows native run cover dragging/resizing, double-click docking, outside typing/scrolling, immediate panel/Compact Escape and saved dimensions after restart. Gesture cancellation while held, window shrink, live-meter anchoring and macOS/Linux acceptance remain pending | tauri |
| Top bar | Find in conversation (⌘F) — **Done**; search the project's chat history (⌘⇧F) — **Done**: it opens the sidebar's search, which reads titles and messages | store |
| Top bar | Import Codex and Claude Code conversations — **Done** for this computer: the conversation list's import button lists what `~/.codex/sessions` and `~/.claude/projects` hold and brings one in, in a group named after the tool; importing again brings in only what was added. Choose Wisp session archive previews one exported conversation with its message and file counts. Import restores it into the selected project and fast-forwards matching histories. Verified in the shared service and native host. The native source selector now includes registered SSH contexts and WSL distributions on Windows, with refresh and protection against divergent history. Native-window and real-source acceptance remain open | tauri |
| Centre | Open a file as a centre tab, split chat beside a document, snapshot — and a snapshot's Open in editor [打开编辑器], which opens the snapshot's workspace source in the WebView's own code editor (the WebView has no external editor; this row named one before). A file opens with the system's own application from its preview (Files row below). What the WebView has (`center_files`, `center_file`, `center_split` and `center_tabs_by_session` in `ui/src/main.rs`): Open in center [在中间打开] from the right-click menus of a Files row, an Artifacts tile and a file link in an answer (not from the Generated cards or a file's preview); a tab per file after the one conversation tab, the file shown in the conversation's place; per conversation in memory, the shown one restored with it, nothing across restarts; a tab's × and its right-click menu (Close current, Close tabs to the right, Close all files [关闭当前 / 关闭右侧标签 / 关闭全部文件]); Chat beside the document [在文档旁边对话], the toolbar's panel button while a document is shown (the conversation's toolbar tools — views, outline, share, trajectory, archive, inbox, terminal — hide while the document is shown alone, and the right pane is reached from the conversation's tab), which closes the right pane and draws the conversation at 38% of the centre, at least 320 px, with a divider dragged until the document has 240 px; no keyboard shortcut for any of it, and Escape only ends a divider drag. Its Files-tab preview is a modal, and its code editor exists only in a centre tab. A snapshot is a chat-bound resource (`artifact-version:` of an answer's bound reference, from its menu) opened as an immutable tab with a Snapshot [对话快照] badge, whose Open in editor opens the workspace source as another centre tab. Partial: Open in centre on a Files row and an Artifacts row (GPUI has no right-click menus; it is a button on the row), only beside a conversation; the tabs, their ×, the right-click menu, the per-conversation restore and the split with the WebView's widths, its draggable divider and the side panel closing; renamed files and folders keep their tabs. The document is the Files tab's preview drawn in the centre: every preview there, its actions and the script editor with one draft per file (Previews row below). Escape never closes a document; it closes the tab menu. Differences: the window has one preview, so previewing a file in the Files tab while a document is shown puts the centre back on the conversation (its tab kept), where the WebView's modal shows over it; a run from the editor in the centre puts the conversation beside it, since the console is above the composer (the WebView opens a runtime panel in the centre). A saved answer's supported local file links now open as read-only snapshot tabs from the file buttons under the answer. The native and ACP hosts share the WebView capture service. Bound images show the captured bytes inline, and Open workspace file opens the current source separately when available. The Artifacts version list and the Journey source details can also open immutable versions. Old answers without saved bindings keep their existing previews. Escape now ends a divider drag at its current width through the window stack, without closing a document; release/cancellation removes the gesture. Native window acceptance remains open. MCP App tabs remain unsupported where they require a WebView. | ui + tauri |
| Files | Copy path, attach to chat, register as an artifact, reveal in the file manager, open with the default app — all **Done** from a file's preview, registering as an artifact of the open conversation included | tauri |
| Previews | PDF, images with zoom and region pins, CSV/TSV, DOCX/XLSX/PPTX, LaTeX, HTML, notebooks, structures, molecules, alignments, FASTA, trees — Partial: each has a preview (see the Files row in section 6 for how each is drawn), and LaTeX sources and trees (Newick) open as text, as they do in the WebView. Pictures (`ZoomableFilePreview` in `ui/src/app_support/previews.rs`) — Yes: as the WebView has them, in a bar under the preview's header: zoom out, the zoom (a click is back to 100%, the preview's width) and zoom in, 25% to 400% in steps of 25; the wheel zooms (a notch a step, a trackpad a step per 40 px, about the pointer), a drag moves a picture larger than the preview and never out of it, drawn from the picture's own pixels; each picture opens at 100%, as in the WebView, which keeps the zoom only for PDFs. With Select a region to ask about, a drag marks a region (8 px or more); its field takes a note, which becomes a numbered marker in the middle of the region that follows zoom and pan (fractions of the picture, from `wisp_dto::image_pins`, shared with the WebView), and Send for AI revision (N) puts the numbered notes with their x/y/w/h as a quote in front of the message, the WebView's words; the region can instead be cut out of the picture's pixels into `uploads/region_<time>.png` by the host and attached (Add to chat, or Add to chat and jump back to chat, which leaves the preview). In marking a click on a marker removes it; Escape gives up the region, then marking. Notes are kept per picture while the window is open, not saved, as in the WebView; only in a conversation that can be written to. SVG preview and crop now use shared native Rust rendering: local and fetched remote previews redraw from paths at zoom/device-pixel size, work is coalesced and stale renders rejected, and local SVG regions attach as intrinsic-resolution PNGs. Pending crops cannot close a newer preview or attach into another conversation. Limits: 32 MiB source, 16,384-pixel intrinsic sides and 16-megapixel rasters (oversized previews scale down; oversized crops fail). External image references, nested data-URI SVGs and browser-only SVG content remain explicit unsupported gaps. Windows native acceptance on 2026-12-04 covers repeated zoom to 400%, immediate region-popup Escape with marking preserved, and Add to chat producing a checked 308 x 97 PNG in an unsent local draft. The final build also verified the jump-back variant and the explicit external-image refusal, with 20 fixture messages unchanged. Service, upload with/without SVG, and picture/queue checks pass. macOS/Linux, DPI changes and real remote previews remain unverified. Pinch zoom remains missing because GPUI 0.2.2 delivers no magnify events | ui |
| Previews | Code editor: save, run the selection or the script in a runtime — Yes: in the Files tab's preview and, not yet used in the running app, in a centre tab, which draws that same preview, so a file has one editor and one draft wherever it is edited (the WebView's editor is in its centre tab only), for the files the WebView edits (R and Python scripts, `.R`/`.r`/`.py`/`.pyw`, loaded whole: read-only past 1 MB or 8,000 lines, or when not UTF-8), with line numbers; Save and Cmd/Ctrl+S, a Not saved mark, the file's line endings and final newline kept, unsaved drafts kept per file while the window is open as the WebView keeps them, and a question before the window closes over them. Where the WebView's save overwrites whatever is on disk, a save is refused when the file changed after the edit began, with Keep editing, Reload from disk or Overwrite. Run (Cmd/Ctrl+Return: the selection, or the whole statement under the caret and then the next, with the WebView's statement finder now shared from `wisp-dto`) and Run script (Cmd/Ctrl+Shift+Return: saved first, then the file whole from disk, named with its digest) in the open conversation's interpreter for the language, started on the first run, with the output in the console above the composer. Local R and Python scripts use native syntax colouring. The toolbar shows the selected source line or range. The editor and conversation console both show output. The editor's Plots tab supports previous, next and clear. Interactive console input remains above the composer | shared |
| Previews | A local DOCX opens Review tracked changes. Accept or reject individual revisions, or accept all deletions or rewrites. The host preserves the original bytes before each edit and refuses a stale decision. Unsupported revisions remain for Word. | shared |
| Runs | Review a remote run's workspace: download, delete, clean up; remote files pane — the Run review dialog does the review (section 6, Runs: harvest), opened from a finished SSH run's card in the Runs tab or the transcript; an SSH host's folders can be looked at from Files | shared |
| Environments | On Windows, Settings and the Environments side panel can find and register WSL distributions. Each WSL panel card has Check, Terminal, Runtimes and Interpreter paths, using the same host-independent services as the editor and Local/SSH cards. Paths are scoped to canonical context IDs; workers keep their interpreter until Restart, and clearing paths restores probe detection. Current-conversation controls and the other-project runtime inventory are available. Fake-worker/service and form-identity coverage is present; native-window and real WSL acceptance remain pending. | store + shared |
| Runtimes | Python and R can start locally, on an SSH host or in a registered WSL distribution. The script editor can select the execution target. Automated checks use fake spawners and runners. | shared |
| Terminal | Several terminals, choose the environment, collapse, close, type through the input method, select and copy — Partial: the host keeps PTY terminals (this computer, SSH hosts, WSL) that the window draws with `vt100` in a dock, as tabs, collapsed and shown again with their output, closed one by one; typed through the system's input method and selected and copied with the mouse as xterm.js does (section 5, Terminal), with a right-click menu, column selection, application mouse reporting and edge drag scrolling on the development branch | tauri |
| Agents | Swarm progress, agent workflow runs (draft, approve, run, cancel, retry), method-search runs — Reader and `map_items` progress is shown above the composer with details in Agents; an Agents tab lists a conversation's helpers, workflows run as one conversation (section 8), and the agent's delegated batches run with a plan card for approval and are listed there with Stop and Run again, in the turn or in the background; a failed task's token budget can be changed before Run again, and tasks can delegate one level down or work in a worktree of their own; a method search's contract is prepared (`prepare_method_search`), a batch's run-activity step drafts its Run, and its Search card in the Runs tab shows the contract, progress, outputs, candidates and strategies with Start, Pause, Resume and Cancel; a workflow run as agents is drafted, approved or discarded, run, stopped and run again there too | store |
| Library | Versions of saved code, edit code, insert into chat — Yes on the Favorites page (section 1); no question before an unsaved edit is given up | store |
| Publication | Revisions, manuscript items, evidence binding, readiness waivers, reproduction check, capsule — papers, items, evidence from results, runs and conversation passages, new revisions, the readiness check with waivers and finalizing are there (section 7); the reproduction check is Yes: the WebView's clean rerun of a frozen local run, which needs no confirmation there either; the capsule is Yes: the WebView's deterministic ZIP, saved where the person chooses (the WebView also writes it outside the project, through a save dialog). Both run on the WebView host's code, now in `wisp-runs` | store |
| Assistant | Assistant chat, saved plans, scheduled tasks, daily recap, weekly memory tidy, research mandates, WeChat binding — the assistant's conversation with its tools and plan, scheduled tasks, the daily recap with the progress memory, the weekly memory tidy, research mandates with their reports, the WeChat binding (Chat apps), and the assistant's own WeChat bot are there | store |
| App | Onboarding wizard, toolchain installer (uv, Python, R, Node, pixi), local tool detection — the toolchain installer is **Done** on Settings → Environments (Tools on this computer), and the onboarding wizard is **Done** as a first-run guide (welcome, features, DeepSeek key, install Python); local discovery now reuses the runtime’s filesystem-only search across PATH, common user installations and managed tools. Settings and the first-run Tools step show availability and Recheck, offer missing tools only, and allow uv without reinstalling an existing Python. Saved paths (including legacy aliases) take priority; a broken override stays missing. Detected paths fill only unset Local entries, and late UI replies cannot replace a newer check. Capability counts use the same effective paths. Windows native-window checks passed for external-tool discovery, missing-only choices, Recheck preserving a path draft and Escape closing only the guide. No tools were installed; actual installation refresh and macOS/Linux window acceptance remain pending, with offline regressions covering the request lifecycle | tauri |
| App | Action palette (⌘P), privacy mode (⌘⇧H), application and native menus — the palette's commands (⌘P) and privacy mode (⌘⇧H, the WebView's choice of projects kept in the store, hiding their cards, recent conversations and palette rows) are **Done**; the native application menu includes New Window and Quit. Other desktop commands are available through the palette | ui |
| App | Browser automation prompts (tab cleanup, needs a human), browser-extension update banner — Yes: Close tabs Wisp opened? when a turn ends with tabs it opened and the setting is off, Human verification needed when `web_scan` meets a page that asks for a human (Show this tab, Later, I completed verification, which rechecks and sends the WebView's message to go on), both dialogs in the Escape stack, and the update bar above the composer (Update extension, Copy extension path, Open extension page, Recheck, Dismiss) when the extension is older than the managed copy, all raised by the same host events as the WebView's; the questions are kept while the app runs, not across a restart. Not yet used in the running app | shared |
| App | SSH connectivity check — **Done** in Settings, Environments; generic confirmation dialogs | shared |

`src-tauri` also carries a second, already-split command contract: the
`native_*` families defined in `crates/wisp-dto/src/native_*.rs`
(conversation panels, projects, journey, calendar, library, memos,
publication, runtimes, settings). `wisp-server` serves eleven of those
commands today. Prefer adopting that contract over inventing new shapes when a
row above is ported.

## Order of work

Each step is one bounded change with tests, in this order. The order follows
how often a researcher touches a surface in a working day, and puts the frame
before the things that hang in it.

1. **Frame** — Wisp palette and icons, home page, workspace sidebar and top
   bar, folded tool calls. *(done)*
2. **Command palette** — ⌘K over projects, conversations, files and commands;
   project files without a conversation. *(done)*
3. **Conversation controls** — effort per conversation, permission mode,
   question card, approvals for the conversation, copy, context and token
   usage. *(done)* Three things planned here moved: the model per
   conversation goes with step 4, and plan first and thinking blocks are
   step 4a, because both need a contract the embedded host does not have yet
   (the plan-mode prompt and plan card live in `src-tauri`; reasoning text is
   not in the snapshot).
4. **Model profiles** — several saved models, presets, default, connection
   test, and the model per conversation. *(done)*
4a. **Plan first and thinking** — plan mode with its plan card; reasoning
   shown while it streams. *(done; thinking is not kept after the turn)*
4b. **Follow-up suggestions** — what could be asked next, after an answer.
   *(done)*
5. **Attachments and mentions** — files, images, `@`, `#`, `/`. *(done for
   files, conversations, skills, artifacts, environments, runtimes,
   workflows, memos and the Reader over the current project or explicitly chosen conversations)*
6. **Right panel as tabs** — artifacts, run control, environments, notebook.
   *(tabs, artifacts and run cancel done; 6a done in the composer: where a
   conversation's work runs; 6b done: the notebook; 6c done: questions
   asked aside)*
7. **Conversation organisation** — folders, batch actions, sort and group,
   move between projects. *(done; rewind and branch are step 7a)*
7a. **Rewind and branch** — edit and resend from an earlier message, branch a
   conversation, show branches under their parent. *(done; branch cards and
   merging a branch back remain)*
8. **Memory, memos, highlights, favorites.** *(done as 8a memos, 8b memory,
   8c highlights and favorites)*
9. **Settings** — conversation, permissions, hooks, skills, connections,
   credentials, network, environments, storage, usage, general. *(9a done:
   the pages frame, Conversation and Permissions; 9b done: Skills; 9c done: bundled connectors; 9d done: Usage and Storage; 9e done: Credentials; 9f done: General with appearance and launch; 9g done: your own MCP
   servers; 9h done: Environments, SSH hosts and the default; 9i done: Network, routes
   and package sources; 9j done: checking an SSH host)*
10. **Project pages** — research journey, calendar, paper evidence, research
    assistant, trajectory, archive. *(10a done: the research journey; 10b done: the
    research calendar; 10c done: the trajectory of a conversation; 10d done:
    archiving a conversation's research; 10e done: paper evidence, first
    phase; 10f done: scheduled tasks)*
11. **Project transfer and sync** — import, export, relay sync, remote access. *(11a done:
    export and import as an archive; 11b done: remote web access through a
    relay; relay sync and the messaging channels remain)*
12. **Experts, workflows, quick actions, ACP, accounts, plugins, browser.**
    *(done in a first phase: experts, quick actions, the decision model,
    plugins, workflows and the browser bridge; ACP agents and conversations
    run by them in a second; subscription accounts remain)*
13. **Finish** — localization, notifications, several windows, updates,
    data import from the WebView desktop, installers. *(done: the Chinese
    interface, notifications, several windows, the update check, the pet and
    a preview archive per platform on each release. The local branch adds
    a Windows MSI and the macOS native download/install/restart flow for writable
    bundles. Protected-folder authorization is implemented; native authorization/update acceptance remains open.)*


### Native notebook figure preview

Local and SSH `.ipynb` previews read the complete file up to 32 MiB, independently of the ordinary text/log preview's 1 MiB head. Saved cells and outputs keep their order. PNG and JPEG MIME outputs decode to validated pixels; SVG uses the shared inert native renderer. Multiple MIME alternatives produce one figure, with another static image tried if the preferred one is invalid. An unavailable figure retains its plain-text alternative and a visible notice. Parsing and image work run off the GPUI thread, once per preview; closing/reopening the same remote path uses a new request identity so a late reply cannot replace the current preview.

Limits are 64 images/animations, 256 frames per GIF, 16,777,216 total rendered pixels (every animation canvas counts), 16,384 pixels per edge, 4,096 preview parts (plus the stopping notice), and 4,000 characters per text output. Oversized source files are refused rather than presented as complete notebooks; malformed JSON, rejected figures and omitted outputs are visible. JSON remains available through Show as text. Notebook code is never executed. Markdown image attachments now resolve inline from their own cell, including reference syntax and percent-encoded names; repeated references reuse one decoded image and share the notebook image budget. Static HTML outputs use the existing native text/table reader with bounded embedded PNG/JPEG/SVG/GIF images and a switch to the saved plain-text alternative; Markdown and LaTeX MIME outputs use native text/math rendering. Rich text outputs have a 1 MiB source limit. JavaScript, widget-driven interaction, HTML styling, audio/video and network/absolute-file images remain unsupported; relative file images are covered by the follow-up below; no WebView is introduced. Office image/layout fidelity remains a separate gap. Native interactive molecular depth rendering and secondary-structure cartoon ribbons are implemented in the follow-ups below; native-window acceptance remains open.

Manual acceptance: open an `.ipynb` over 1 MiB containing Markdown, streams, PNG, JPEG, SVG and an error in both the side preview and centre; verify output order, resize the panel, scroll through figures, and switch to JSON/back. Repeat from an SSH file; close and immediately reopen the same path while a fetch is pending. Check a broken image, a widget-only output, and a file over 32 MiB for explicit notices. Add two Markdown cells with different images under the same attachment name; verify correct cell ownership, inline/reference syntax, percent-encoded Chinese names and repeated references. Image-like text in code must stay literal. Open a saved DataFrame HTML table and toggle its plain-text alternative; check Markdown and LaTeX outputs. External image URLs must not fetch files or network resources. Press Escape immediately after opening a side preview and verify only that preview closes. These native-window and real-SSH checks remain pending; automated coverage uses generated images, temporary files and fake remote runners. The 14 targeted checks (nine shared-service tests, two host reads, two GPUI state/translation tests and the translation inventory check), locked GPUI compilation, scoped formatting and diff checks pass.


Notebook attachment/static-output follow-up: the preview service uses the same Markdown parser version already locked for GPUI, only under the opt-in native preview feature. The GPUI preview owns an in-memory image resolver and releases decoded textures when closed; unknown URIs and file resources never reach the resource loader. HTML remains a native read-only text/table surface; the subsequent embedded-image extension is described below. Attachment/HTML/Markdown/LaTeX rendering and its native-window acceptance are tracked separately from interactive notebook execution, which is unsupported. All 22 targeted checks pass (18 shared-service cases, three GPUI state/cache/translation cases and the translation inventory), as do locked GPUI compilation, scoped formatting and diff checks. Dependency-tree checks confirm the default headless application excludes the native preview parser/renderer, and GPUI includes no Tauri, Wry, Tao, WebKitGTK or WebView2 host. Native-window and real-SSH acceptance remain pending.


Notebook GIF outputs and Markdown attachments use native composited PNG frames, decoded off the UI thread. A bounded GIF block scan checks dimensions and every frame before pixel allocation; partial-frame disposal and transparency are resolved by the existing Rust image decoder. Frames preserve their saved delays (zero delay uses 100 ms), and playback distinguishes no loop extension (one play), finite repetitions and infinite loops. Finite animations stop on their last frame; elapsed-time selection catches up after a delayed redraw. All frames are prepared before the clock starts so a slow initial decode cannot consume finite playback. Closing the preview releases frame caches, reopening starts fresh, and repeated references to one cell attachment reuse a single animation. Malformed, truncated, oversized or over-budget GIFs retain their plain-text/alternative-text fallback and an explicit notice. Static attachment DTOs continue to deserialize without animation fields.

GIF native acceptance remains pending: preview a local and an SSH notebook with one-play, finite and infinite two-colour GIFs; check frame order and delays, transparency, partial-frame updates and the final frame. Repeat as Markdown attachments, then close/reopen, switch to JSON and back, resize/scroll, and verify an over-limit animation gives the fallback. Native playback uses the same GPUI image resolver and does not add a browser or WebView.

GIF verification: all 32 targeted checks pass (27 shared notebook cases, four GPUI state/cache/playback/translation cases and the translation inventory), along with locked GPUI compilation, scoped formatting and diff checks. These checks cover timing, compositing, loop limits, malformed input, shared budgets and old static attachment DTO compatibility; they do not replace the native-window acceptance above.


Notebook HTML embedded-image follow-up: saved `text/html` outputs accept PNG, JPEG, SVG and GIF data URIs through the same bounded Rust decoders and native image cache as other notebook figures. The HTML5 parser is the version already used by GPUI, enabled only with the native-preview feature in `wisp-app`. HTML entities, quoted attributes, image titles, bounded integer/percentage dimensions and table placement are preserved. The native HTML parser also keeps images under nested inline formatting and link wrappers, preserving surrounding text and each image's own link. Repeated references in one output reuse a decoded image; the notebook-wide count and pixel budget apply in document order, including every GIF frame. The source limit remains 1 MiB per rich output, with an additional 32,768-node / 128-depth ceiling before image decoding. Oversized trees retain saved plain text and a notice.

External, relative, file, forged private, unsupported or corrupt image sources become escaped alternative text with a localized notice. Scripts, styles, templates and embedded interactive/media elements are omitted; images written as code or comments never consume the picture budget. The HTML text switch and older image-free DTO payloads remain compatible. This adds no WebView; browser-dependent interaction stays unsupported. Standalone HTML files are covered by the later file-preview follow-up; Office layout/images remain separate; Markdown cell HTML images are covered by the follow-up below.

HTML-image native acceptance remains pending: open local and SSH notebooks with images in paragraphs and DataFrame-style tables, nested spans/emphasis/links, escaped/Chinese alternative text, repeated figures and finite/infinite GIFs. Toggle saved text/formatted output, scroll and resize, then close/reopen or switch to JSON/back. Check external, corrupt, over-budget and deeply nested cases for readable fallbacks. Automated coverage uses generated image bytes and in-memory HTML only; it does not access a real remote host or fetch an image URL.

Final HTML-image verification: 50 targeted checks pass (36 shared notebook cases, five GPUI state/cache/playback/translation cases, one translation inventory and eight native HTML parser cases), with locked GPUI compilation, scoped formatting and diff checks. Dependency checks confirm the new HTML parser remains outside default headless application features and no Tauri, Wry, Tao, WebKitGTK or WebView2 host enters GPUI. No native-window or real-SSH acceptance is claimed.


Markdown/HTML image follow-up: notebook Markdown cells and Markdown MIME outputs now accept inline or block `<img>` references to their cell attachments or embedded PNG/JPEG/SVG/GIF data URIs. Ordinary Markdown image syntax also accepts those data URIs. One registry per cell/output resolves percent-encoded attachment names, reuses decoded images across HTML and Markdown syntax, and spends the shared notebook budget in source order. Native rendering preserves adjacent Markdown text, formatting, links and GFM table placement; inline HTML images keep supported dimensions. The same attachment name in another cell resolves independently.

Rejected HTML images keep an inert alternative-text node, so Markdown-looking alt text cannot create a link, formatting or another image during rendering. An HTML tokenizer carries raw-text state across split inline tags: scripts, textarea/title content and nested templates cannot spend the image budget, and normal image resolution resumes after they close. Code spans, fences and comments stay literal. Oversized/deep HTML fragments fall back to a bounded source excerpt with a localized notice. Scripts, widgets, browser layout and external/file image loading remain unsupported; this is native parsing and rendering only.

Additional native acceptance remains pending: mix `![plot](attachment:...)` and `<img src="attachment:...">` for one image, use percent-encoded Chinese attachment names, place images inline, in Markdown links and in GFM/HTML tables, and repeat with GIF/data-URI images. Check that missing/external images show literal alt text, code/comment/script lookalikes do not decode images, and closing raw-text tags allows subsequent figures. Resize/scroll and close/reopen in local and SSH notebook previews; this still requires native-window and real-SSH acceptance.

Markdown/HTML verification: all 63 targeted checks pass (43 shared notebook cases, five Markdown renderer cases, nine HTML renderer cases, five GPUI state/cache/playback/translation cases and the translation inventory), together with locked GPUI compilation, scoped formatting and diff checks. This follow-up adds no dependencies or WebView. Office layout/images remain separate native-preview gaps; standalone embedded HTML, relative file images, standalone HTML HTTP images and document-owned absolute images are covered below. Notebook outputs keep their relative-only/no-network policy.


### Native HTML file preview

Local and SSH `.html`, `.htm` and `.xhtml` files now use the same background-decoded native document reader as notebook HTML. PNG/JPEG/SVG/GIF data-URI images resolve through a preview-local cache; GIF timing and loop limits, repeated-image reuse and literal alt fallbacks are shared. Page/source switching uses the original file text. Closing the preview, switching projects or changing the centre document releases its reader; remote reopen requests retain their unique identity so a late fetch cannot replace the current page.

HTML sources are read whole up to 32 MiB, independently of ordinary text/log heads. Oversized or non-UTF-8 pages are refused explicitly. Before a DOM is allocated, token counting rejects excessive element/comment counts; the existing 32,768-node and 128-depth checks still run before image decoding. After embedded data is replaced by private image URIs, the native markup must fit 1 MiB. Pictures share the 64-image / 16,777,216-pixel budget, counting every GIF canvas, with 256 frames per GIF and 16,384 pixels per edge. A rejected layout can still be inspected through Show the source. JavaScript, interactive controls and CSS remain unsupported; no WebView is present. Relative project/remote images, standalone HTML HTTP images and document-owned absolute file images are implemented in the follow-ups below.

Manual acceptance remains pending: open local and SSH pages over 1 MiB with embedded PNG/JPEG/SVG and one-play/finite/infinite GIFs, headings and tables. Switch page/source both ways, resize/scroll, close/reopen the same remote path while loading, and switch project or centre document. Check an oversized file, invalid UTF-8, deep/large markup, a huge visible text body and broken/external images. Press Escape immediately after opening and confirm only the current preview closes. Automated acceptance uses temporary local files, generated images and a fake SSH runner; no real host is contacted.

HTML-file verification: all 59 targeted checks pass (47 shared document cases, four local/fake-SSH host reads, seven GPUI state/cache/playback/translation cases and the translation inventory), together with locked GPUI compilation. Native-window and real-SSH acceptance remain pending.

### Artifact provenance shortcut

Each artifact row offers Provenance beside the existing generating-call details. It opens the artifact owner's conversation and its native Provenance tab; records without a current local path work too. Clicking a row from a project that has since changed, or an artifact removed by refresh, has no effect. If that conversation is already selected, its loaded history and scroll position are preserved. Switching conversations clears the prior conversation's expanded tool records. The panel lists the loaded tool calls; older calls are available after loading earlier conversation history. No new overlay or WebView is introduced.

Manual acceptance remains pending: from both conversation and project-wide artifact lists, open Provenance for the current and another conversation, including an artifact without a current project file. Verify the owner, input/output expansion, Show in the conversation and preserved reading position for the current conversation. Press Escape immediately after opening and verify only the side panel closes. Check that re-opening a removed Provenance tab restores it in the tab strip.

Artifact provenance verification: all four targeted checks pass (two navigation boundary cases, the existing tool-call evidence case and the translation inventory), as do locked GPUI compilation, scoped formatting and diff checks. Native-window acceptance remains pending.

### Relative document image resources

Local and SSH HTML files and notebooks now resolve relative PNG/JPEG/GIF/SVG/WebP/BMP references through the native host. Notebook Markdown images, reference definitions, inline HTML and saved HTML outputs share the document's resource registry. Percent-encoded UTF-8 names, `../figures/plot.png`, query strings and fragments resolve against the opened document. Repeated references across cells and output formats read and decode once, and publish one pixel payload to the preview-local cache. Cell attachments still belong to their own cells. Original source text stays unchanged.

The host captures the opened document's project or SSH alias, never the later selected conversation. Local paths pass the existing canonical project confinement and metadata exclusions; remote reads recheck the saved/ready host and discarded-path rules for each image. Notebook absolute/file-URL and network images remain unsupported. Standalone HTML HTTP and document-owned absolute images are covered below; Windows streams, device paths and internal metadata are still excluded. HTML `base`, CSS and script-driven resources are not interpreted; embedded SVG resources retain the inert renderer's existing restrictions. Missing, malformed, refused and over-budget references retain literal alternative text and a translated notice.

Relative resources share the existing 64-image / 16,777,216-pixel budget, including GIF frames. At most 64 distinct file references are attempted, with a 32 MiB aggregate read budget (including failed remote replies), and a 30-second read window. Each SSH process is limited to the remaining window or 20 seconds, whichever is smaller; binary reads request one extra byte and refuse incomplete or growing files. Closing the reader cancels its pending SSH process and blocks subsequent resource reads. Reopening owns a new cancellation token and image cache. Parsing, IO and pixel conversion stay off the GPUI thread. The native service remains opt-in under the existing `svg` feature; no WebView or new package is added.

Manual acceptance remains pending: open a local and an SSH HTML file and notebook with `../figures/图.png`, a GIF, inline/reference Markdown and an HTML table. Repeat a picture across cells and formats, then switch source/formatted output, resize and scroll. Close/reopen while SSH images load, switch project, and verify the new preview keeps its own images. Check missing files, an image outside the local project, disallowed absolute/network references, a malformed/oversized image and exceeded document limits for readable fallback. Native Windows/macOS/Linux and real SSH acceptance are still open; automated checks use temporary projects, generated images and fake runners.

Relative-image verification: all 66 targeted checks pass (52 shared notebook/HTML cases, five local/fake-SSH host cases, eight GPUI state/cache/playback/translation cases and the translation inventory), along with locked GPUI compilation, scoped formatting and diff checks. Dependency-tree checks keep the native preview parser outside default headless features and confirm no embedded WebView host in GPUI. Native-window and real-SSH acceptance remain pending.

### Native HTML HTTP images

Standalone HTML previews now load visible HTTP/HTTPS image references through
the shared Rust image service. This restores the legacy standalone-page behavior;
saved notebook HTML outputs intentionally keep their no-network behavior.
`HtmlImageSource` accepts relative files and validated HTTP URLs; document-owned
absolute files are covered below. Markup cannot select another SSH host.
The opened source snapshot stays unchanged. Local and SSH HTML previews use the
desktop host's existing connector proxy route for HTTP images.

The reader reuses the share-export transport: no cookies, authorization headers
or referrer, at most five validated redirects, no HTTPS downgrade, complete
responses only, a 20-second request ceiling within the document's 30-second
window, and cancellation when the preview closes. HTTP and filesystem reads
share the 32 MiB aggregate byte limit, including failed responses. Successful and
failed URLs are cached after fragment removal; signed query strings are preserved.
Payload sniffing accepts PNG/JPEG/GIF/SVG/WebP/BMP without trusting the URL suffix.
All figures still share the existing count/pixel/frame budgets, and GPUI receives
only decoded private image attachments. Missing images retain literal alt text
and the localized notice. No dependency, DTO shape or WebView is added.

HTML `base`, CSS, scripts, interactive widgets, protocol-relative URLs and
authenticated image URLs remain unsupported; absolute file images are covered below. Native acceptance remains
pending: open local and SSH pages containing signed image URLs, repeated images,
an animated GIF, a redirect and unavailable/corrupt images; switch source/page,
close while loading, and reopen. Confirm notebook HTML still makes no image
requests. Automated verification uses generated images, temporary projects and
injected responses; it does not contact a server.

Verification on Windows (2026-12-05): 36 targeted checks passed: 12 shared
image/document cases, 18 host transport/resource cases and six GPUI image-lifetime,
animation, cache and translation checks. An older SSH-share regression still
expected the pre-HTTP unsupported notice; its assertion was updated to the
existing sharing behavior and rerun successfully. GPUI `cargo check --locked`,
scoped formatting and diff checks passed. No native window or live host was used.

### Native HTML absolute image files

Standalone HTML can now display absolute PNG/JPEG/GIF/SVG/WebP/BMP file references
and `file:///` URLs. The shared parser normalizes platform paths and decodes URL
escapes once; equivalent absolute and file-URL references share one read and
decoded attachment. This uses the same Rust parser/readers as native shares,
with no dependency or DTO change and no WebView.

Local images must resolve inside the opened document's captured project, including
after symlink resolution. A later project selection cannot redirect that scope.
Windows local paths require a drive; POSIX absolute paths work on macOS/Linux.
For SSH HTML, POSIX absolute paths and file URLs always name files on the captured
SSH host, even when the desktop runs on Windows. They pass the existing saved-host
and discarded-path checks. Windows paths in remote markup do not read the desktop,
and markup cannot choose a different host. UNC/device paths, alternate streams,
internal metadata and file-URL authorities remain unsupported.

All image kinds share the existing read/decode limits, deadline, cancellation and
cache. Missing/refused images retain literal alternatives; the source view stays
unchanged. Notebook Markdown and outputs retain their relative-only file policy.
Manual acceptance remains pending: open local and SSH HTML with absolute and
file-URL references to the same Chinese-named PNG/GIF, switch source/page, close
while loading, and try another project's image or an invalid/forbidden path.
Check Windows drive paths, POSIX paths and symlinks on their respective platforms.
Automated coverage uses temporary files and fake remote responses; it never opens
a real SSH connection.

Verification on Windows (2026-12-05): all 21 targeted checks passed: five shared
HTML image cases, ten host/resource regressions and six GPUI image-cache,
animation, cancellation and translation checks. GPUI `cargo check --locked`,
scoped formatting and diff checks passed. POSIX path parsing and fake remote
binary reads run on Windows; Unix symlink cases and native-window/macOS/Linux
acceptance remain pending.

### Office preview scope audit

The legacy `ui/vendor-src/office-preview-runtime.mjs` implements DOCX through `docx-preview.renderAsync` and PowerPoint through `PptxViewer.open`, both with browser DOM layout and lifecycle management. GPUI uses the shared Rust document model for native text/tables/embedded pictures and retains native DOCX revision review. Full browser-equivalent Word/PowerPoint page or slide layout remains an explicit unsupported gap under the no-WebView boundary, rather than a reason to embed those JavaScript viewers. Native rich-document pictures are covered below. Spreadsheet embedded figures are not part of the legacy spreadsheet viewer's exported data.

The same legacy module's spreadsheet viewer has individual worksheet tabs and a selected cell's formula bar. The native follow-ups below add these operations for XLSX/XLSM, XLS/XLSB and ODS. Saved number-format display is covered below for XLSX/XLSM and ODS, including ODS number styles when display text is absent. Cell styles, charts and figures are not exported by the legacy worker and are outside this migration baseline.


### Native workbook sheets and formulas

Local and SSH `.xlsx` / `.xlsm` previews now open a read-only GPUI workbook with worksheet tabs, a sparse grid with virtualized rows, cell coordinates and a selectable/copyable value or formula. Clicking any coordinate inside a merged region inspects its upper-left cell and reports the region; visual spans are covered by the later native merged-cell change below. HTTP(S) and mailto links are exposed only through an explicit Open link action. Other link schemes are omitted. Saved formula results are displayed; neither formulas nor macros execute, and no external workbook data is refreshed. Saved built-in and custom Excel number formats are retained by the later formatting change below. Cell styles, charts and embedded figures are not exported by the legacy viewer.

The host-independent Rust service streams worksheet cells into `wisp-dto` sparse records instead of allocating a rectangle from the declared dimensions. Preview limits are 32 MiB source, 128 worksheets, 10,000 rows / 256 columns per sheet, 20,000 scanned cells and 4 MiB total cell/metadata text. Individual strings are bounded to 4,096 UTF-8 bytes; merged regions and hyperlinks are capped at 4,096 each per sheet. ZIP preflight limits entries and expanded bytes and validates shared-string allocation hints (at most 1,000,000 strings); shared formulas use sparse indices, so a large declared index cannot allocate a large vector. A cut preview is explicitly labelled; a corrupt sheet displays an error without hiding other valid worksheets. Local reads retain project confinement, and remote reads retain the existing registered-host and bounded-file contract. Closing/reopening or switching files rejects stale replies using the existing preview request identity.

The spreadsheet and XML parsers already exist in both lockfiles through shared document extraction; this adds only direct opt-in service dependencies. GPUI uses no WebView. XLS/XLSB and ODS support are described in the follow-ups below. Full browser-equivalent DOCX/PPTX layout remains the explicit unsupported gap described above.

Native-window acceptance remains pending: open a multi-sheet local workbook and an SSH copy, switch sheets, scroll horizontally and vertically, inspect/copy ordinary and formula cells, inspect a merged region and manually open a safe hyperlink. Check Chinese strings, empty sheets, saved dates, a huge sparse sheet and a corrupt workbook. Close/reopen during loading and press Escape immediately after opening the side preview; one press must close the preview and leave its parent. Automated checks use generated ZIP/XML workbooks, temporary projects and fake SSH replies only.

Workbook verification: all 18 targeted checks pass (nine shared-service cases, two local/fake-SSH host cases, six GPUI state/selection/translation cases and the translation inventory), along with locked GPUI compilation, scoped formatting and diff checks. Fixtures cover compressed expansion limits, shared-string allocation hints, large sparse shared-formula indices, preserved later sheet names after text exhaustion, corrupt individual sheets, cached values/dates and project confinement. Both lockfiles retain their package/version sets, and dependency-tree checks confirm the default headless graph stays separate from GPUI and no embedded WebView host is added. Native-window and real-SSH acceptance remain pending.


### Native OpenDocument workbook preview

Local and SSH `.ods` files now use the same native sheet tabs, grid, selection/copy controls, merged-range inspection and manual safe links as XLSX/XLSM. The shared Rust service reads ODF `content.xml` with namespace-aware streaming XML events; namespace aliases are accepted and unrelated namespaces cannot supply workbook fields. It retains numeric and boolean saved values, ISO dates/durations, string-value attributes and rich text paragraphs, spans, spaces, tabs and line breaks. Annotations and drawing/nested-table content are excluded from cell text. OpenFormula source (such as `of:=SUM([.A1:.A2])`) is shown/copied as saved, including for repeated cells; formulas are not executed or recalculated. External data sources and file/JavaScript hyperlinks are never loaded.

Repeated rows/columns advance logical coordinates without allocating dense rectangles. Meaningful repeated cells are emitted only within the existing 10,000-row, 256-column and 20,000-cell bounds. Very large empty tails do not falsely mark a small sheet as incomplete; values beyond the preview limits do. Input cells are separately capped at 20,000, XML at 1,000,000 events and 128 nesting levels, and worksheets at 128. ZIP/source limits are shared with XLSX. Cell values/formulas and retained metadata share a 4 MiB text budget, with space reserved for later sheet names and a 4,096-byte per-string limit. Merges and links remain capped at 4,096 each per sheet. Invalid or unrepresentable counts, malformed XML and DTD declarations fail with a visible error; no XML entity resource is fetched. Saved ODS display paragraphs and number styles are retained by the later formatting changes; styles, charts and embedded figures are outside the legacy viewer's exported data. This ODS change adds no dependency or WebView.

ODS native acceptance remains pending: open a multi-sheet `.ods` locally and through SSH, inspect/copy a saved OpenFormula cell and a merged cell, then check date/boolean/duration values, multiline Chinese text and a manually opened HTTP link. Verify repeated rows/columns retain their positions, huge empty tails stay responsive, an out-of-range value produces the bounded-preview notice, and reopening the same path cannot accept the earlier reply. Press Escape immediately after opening the side preview and verify its parent remains. Automated fixtures are generated in memory, and host coverage uses temporary projects and fake SSH runners.

ODS verification: all 27 targeted checks pass (16 shared XLSX/ODS cases, four local/fake-SSH host cases, six GPUI state/formula/translation cases and the translation inventory), along with locked GPUI compilation, scoped formatting and diff checks. Coverage includes namespace aliases/rebinding, stored formula syntax, rich text and entities, merged/covered cells, safe links, billion-scale sparse offsets and repeat counts, empty tails, shared budgets and preserved later sheet names. No dependency manifests or lockfiles change in this follow-up. Native-window and real-SSH acceptance remain pending.


### Native binary Excel workbook previews

Local and SSH `.xls` / `.xlsb` files now share the GPUI worksheet tabs, sparse grid, cell/formula inspection, merged-anchor selection and manual safe-link action. The reader preserves cached values and formatted display text (including dates and percentages), normal formulas and XLSB shared formulas with relative references. CFB and raw BIFF XLS files are recognized by signature; XLSB ZIP containers are identified by their binary workbook part after the existing bounded archive preflight. Formula expressions are displayed without recalculation, macros are not executed, and workbook connections are not refreshed.

The binary decoder is the pinned, unmodified SheetJS CE 0.20.3 full asset in a fresh QuickJS runtime, behind the existing optional native-document feature in `wisp-app`. The legacy mini asset cannot parse XLS/XLSB. There is no WebView, DOM, browser engine, module loader, filesystem or network API in the interpreter. The UI still receives only `wisp-dto` workbook data. XLSX/XLSM and ODS retain their Rust readers. Four optional dependency packages are added (`rquickjs`, `rquickjs-core`, `rquickjs-sys`, `relative-path`), with the existing dependency versions and Windows choices preserved. SheetJS and QuickJS/rquickjs licenses ship with the GPUI packages.

A process-wide lock serializes binary decodes. Each decode has a 256 MiB engine heap cap, 512 KiB stack limit and 15-second cooperative deadline (after acquiring the lock); errors discard that runtime. The shared 32 MiB source cap applies before either CFB or ZIP parsing. The adapter retains at most 128 sheets, 10,000 rows and 256 columns per sheet, 20,000 scanned cells and 4 MiB of UTF-8 text across the workbook. Tab names reserve their budget first; every string is capped at 4,096 bytes. Merges and links are separately capped at 4,096 across a binary workbook. Returned JSON is capped at 32 MiB, validated again in Rust for dimensions, sorted unique cell coordinates, regions and text/cell totals, and links pass the shared HTTP(S)/mailto filter. Oversized link targets are omitted instead of becoming shortened actions. Decoder failures and resource-limit failures show a translated diagnostic. Password-protected files remain unsupported. These limits bound parsing; they do not imply that every file below 32 MiB fits the heap or deadline.

Deterministic synthetic fixtures in `contracts/workbook-preview/v1/` contain CFB XLS, raw BIFF XLS and XLSB with independently encoded normal and shared formula records. The offline Python/Node generator uses the vendored parser/writer; tests consume checked-in bytes and need neither Node nor network. Targeted cases exercise values/formulas, number formats, merges/links, sparse dimensions, global budgets, malformed files, fresh globals and missing host APIs, memory/stack/time exhaustion, local project confinement, fake SSH and stale-preview rejection. Native visual merged cells are covered below. Styles, charts and embedded figures are outside the legacy viewer's exported data. Full browser-equivalent Office layout remains an unsupported gap.

Native acceptance remains pending: open the fixtures locally and through SSH, switch sheets, inspect/copy `C1` and shared-formula cells `D3`/`D4`, check `B2` date and `B5` percentage, select merged `B6`, and open only the HTTP link. Close/reopen while loading and verify an old reply cannot repopulate the preview. Press Escape immediately after opening the side preview and confirm only the topmost surface closes. Windows compilation is checked here; macOS/Linux builds and native-window/real-SSH acceptance remain pending.

Binary workbook verification: all 39 targeted tests pass (25 shared workbook cases, six local/fake-SSH host cases, six GPUI state/formula/translation cases, the translation inventory and the three-platform license-packaging case). Locked Windows GPUI compilation, scoped formatting, dependency-boundary and diff checks also pass. The three binary fixtures reproduce byte-for-byte with the offline generator. No full test suite, real SSH/WSL connection or native-window launch was run.


### Native rich-document embedded pictures

The native file reader now consumes the existing `anydoc::model::Document`, preserving embedded images at their inline location in paragraphs, table cells and slide order. It returns the shared `wisp-dto::notebook_preview::Part` data used by the GPUI reader. `wisp-app::document_preview` owns conversion and the bounded inert markup; the existing notebook image service decodes PNG/JPEG/GIF/SVG/WebP/BMP, caches repeated references and normalizes still pictures to PNG. The native renderer receives no original archive, network image or filesystem path. Office pictures use no WebView, DOM runtime or JavaScript renderer.

Both project and SSH paths use whole bounded file bytes. Local reads enforce project confinement and reject a growing file past 32 MiB. Remote conversion consumes the one file response; no second SSH read is used for attachments. Native results use the existing local preview ticket and remote request identity. Closing/reopening the same path or switching projects cannot install an old reader, and release drops its image cache. RTF is deliberately classified as a rich document even when the file head is valid UTF-8; its size label no longer falsely says that the rich preview displays only the first megabyte. Existing notebook/HTML readers share the same prepared-parts installation code.

Pictures are decoded only from retained model assets, preserving alternative text for external, missing, unsupported or invalid/oversized images. Duplicate assets decode once. Text escaping prevents source markup from becoming executable/display markup, and only complete HTTP(S)/mailto targets become links. List markers, table headers, footnote/endnote bodies and basic emphasis remain readable. Internal anchor navigation, precise page/slide layout, visual merged cells, graphics/shapes and WMF/EMF/TIFF remain gaps. Legacy DOC/PPT asset retention still needs format-specific image acceptance; modern DOCX/PPTX, ODT/ODP, RTF and EPUB have synthetic image fixtures. Spreadsheet embedded pictures are outside the legacy spreadsheet viewer's exported data.

Archive limits are 4,096 entries, 32 MiB each and 128 MiB expanded total. Checks for XML/rels/xhtml/opf package parts are global across those parts: 100,000 events, depth 128, 20,000 expanded table slots and 512 KiB explicit repeated spaces, with checked repeat/span products and UTF-16 BOM handling. Internal entity subsets are rejected and external DTD identifiers are never fetched. Rendering retains at most 4,096 model items, depth 64 and 512 KiB escaped text, then applies the existing native HTML/image limits (64 images, 16 million total frame pixels and 32 MiB encoded resources). There is no new dependency version: `anydoc` becomes a direct optional native-service dependency using the versions already in each lockfile; default headless dependencies remain unchanged.

Manual Windows/macOS/Linux window and real-SSH acceptance is pending. Open inline/table images and a multi-slide presentation, check reading order and repeated-image reuse, exercise an animated GIF, then verify alternative text/notices for external and unsupported formats. Close/reopen during loading and switch projects. Press Escape immediately after opening and confirm its parent remains. Original browser-equivalent DOCX/PPTX layout remains unsupported under the no-WebView requirement.

Rich-document picture verification: all 22 targeted tests pass (nine shared conversion/limit cases, two local/fake-SSH cases, one existing remote-preview regression, three GPUI state/translation cases and seven cache/translation-inventory/reopen/classification regressions). Locked Windows GPUI compilation, scoped formatting, dependency-boundary checks and diff checks pass. Both lockfiles only add the already-locked `anydoc` dependency to `wisp-app`; no package version changes. No full suite, native-window launch or real SSH/WSL connection was run.


### Native workbook merged cells and migration scope

Source review of `ui/vendor-src/xlsx-worker.js` and `office-preview-runtime.mjs` confirms that the legacy spreadsheet viewer exports worksheet names, saved formatted cell text, formulas, hyperlinks and merged ranges. It draws merged rectangles. It does not export cell styles, charts or embedded pictures; adding those would extend the product rather than complete this migration. Saved number-format display is covered by the later XLSX/XLSM and ODS formatting changes below, including ODS cells without saved display text.

The native grid now draws horizontal and vertical merged regions in all five workbook formats. Only the upper-left cell supplies displayed text, formula and link; covered values are hidden. Each virtual row paints a slice of the same rectangle without internal borders. Lower slices remain selectable after the upper-left row scrolls out of view, and selecting any slice highlights the whole region and inspects/copies the anchor. Sheet changes reset selection, scroll and merge layout together.

Merge ownership stores rectangles rather than allocating a cell-sized map. Invalid ranges are omitted, out-of-preview ends are clipped, and later overlapping ranges are omitted with a translated notice. Painting and inspection use the same normalized ownership. Local and SSH previews share this reader; no service contract, parser, dependency or WebView is added.

Native-window acceptance remains pending: open horizontal/vertical merges, verify surrounding grid alignment and the absence of interior borders, select a lower slice after scrolling the anchor away, check formula/copy/link ownership and whole-region highlight, then switch sheets and reopen locally or through SSH. Source/directed-test coverage does not mark this row Done.

Merged-cell verification: 12 targeted checks pass (seven native workbook selection/layout cases, three asynchronous preview ownership regressions, the workbook notice translations and the translation inventory). Locked Windows GPUI compilation, scoped formatting and diff checks pass. This does not replace the pending native-window walkthrough.


### XLSX number formats and saved ODS display text

The sparse XLSX/XLSM reader now retains saved built-in and custom number formats: percentages, currency, grouped numbers, scientific notation, decimal precision, literal units, conditional sections, dates and elapsed time. The workbook's 1900/1904 epoch is passed to the existing SSF formatter. Formula cells format only their saved cached result; formula inspection/copy remains the original expression. ISO-date cells keep their date type; unzoned timestamps are interpreted as UTC wall-clock values, and explicit offsets are honored. Differential fixtures compare these displays with the pinned legacy formatter under both epochs. This does not recalculate formulas, run macros or open external workbook connections.

Calamine still reads sparse values/formulas. A separate bounded XML pass reads package relationships, number formats and style indexes only for retained cells. Metadata uses at most 1,000,000 XML events, 128 levels, 65,536 styles/relationships, 4 KiB per format and 4 MiB format text (including resolved style copies). No dense cell ownership map or second full spreadsheet parse is introduced. ZIP member lookups follow the reader's case/separator compatibility; relationships resolve only inside the existing ZIP. SSF runs as a data formatter on the worker in the existing serialized QuickJS runtime with its 256 MiB heap, 512 KiB stack and 15-second cooperative deadline. The original source/ZIP/cell limits still apply. Formatted text shares the 4 MiB workbook text budget and 4,096-byte per-cell limit with names, formulas and links; clipping is UTF-8 safe and visible. Unsupported format syntax keeps the raw saved value, matching the legacy fallback.

ODS previews now prefer saved display paragraphs over raw numeric/date/boolean attributes, preserving locale-specific decimal separators, percentage/currency strings, dates, durations and scientific notation. Explicit `office:string-value` retains precedence, matching the legacy reader. Repeated cells share the same bounded text budget; formulas remain unchanged. Cells without saved display text use the ODF number-style implementation below.

Local and fake-SSH fixtures cover the same typed host paths. Native-window/real-SSH acceptance remains pending: check percentages, currency, dates, elapsed hours, formula inspection/copy and ODS localized display. No WebView, dependency, lockfile or DTO change is introduced.

Number-format verification: 54 targeted checks pass (34 shared workbook cases, eight local/fake-SSH host cases, eleven GPUI workbook/state/notice cases and the translation inventory). The ISO-date differential case includes both epochs and explicit/unzoned timestamps; synthetic XLSX packages declare their styles and worksheets in content types and relationships. Final locked Windows GPUI compilation, scoped formatting and diff checks pass. Native-window and real-SSH acceptance remain pending.


### ODS number styles without saved display text

The native ODS reader now formats cells that contain a saved scalar and number-style reference without a display paragraph. It reads number-style definitions and table-cell bindings from `styles.xml` and `content.xml`; automatic definitions override common definitions. Named parent and default cell-style bindings resolve with a 64-hop cycle guard. The original sparse reader still owns coordinates, repeat counts, cached formula results, merges and links. The ODS archive is never reparsed as a spreadsheet in JavaScript.

Supported style tokens cover decimals, grouping, percentages, currency symbols, scientific notation, fractions, literal units, embedded text, dates, day/month names and elapsed hours/minutes/seconds. Numeric condition maps use parsed comparison operators and finite constants, never expression evaluation. The legacy nonnegative/negative mapping retains the magnitude semantics of the negative section. Saved display paragraphs and explicit string values still win. Dates use the saved 1900/1904 setting; ISO dates retain their absolute date, and bounded nonnegative ISO day/hour/minute/second durations can include fractions. Negative durations and calendar-relative year/month durations stay as saved text because SSF cannot represent them reliably. Formula text is unchanged and never executed.

Only the defined ODF namespaces and style containers supply metadata; styles embedded in cell contents or foreign namespace aliases cannot replace a style. Across both XML parts, metadata parsing allows 1,000,000 events, depth 128, 65,536 definitions and 4 MiB retained metadata. Names and individual format strings are limited to 4,096 bytes. Each style has at most 64 condition mappings. Repeated cells share interned format strings. Only bounded format codes and retained scalar values reach the existing worker-side SSF runtime; its heap/stack/deadline limits and the shared 4 MiB UTF-8 output budget remain in force. Invalid limit counts fail visibly. Missing/cyclic styles and tokens without an SSF equivalent keep the saved value readable; week-of-year, quarters and arbitrary calendar/locale rendering are not reproduced, consistent with the legacy converter's format boundary. Cell appearance styles, charts and figures remain outside the legacy viewer's exported data.

Synthetic packages include `styles.xml`, automatic bindings and an ODF manifest. Tests cover legacy display comparisons, overrides/inheritance, namespace rebinding, cyclic references, negative sections, sparse repeats, format/text expansion limits, UTF-8 and local/fake-SSH paths. Native-window/real-SSH acceptance remains pending: open the formatted ODS fixture, inspect percentages/currency/fractions/dates and elapsed hours, select a formula cell, copy its formula and verify that saved display text remains unchanged. No WebView, dependency, lockfile or DTO change is introduced.

ODS-style verification: 62 targeted checks pass (41 shared workbook cases, ten local/fake-SSH host cases and eleven GPUI state/selection/notice cases). The final ODS subset was rerun after adding the color-prefix length guard and negative-duration fallback: all 16 cases pass. Final locked Windows GPUI compilation, scoped formatting and diff checks pass. Native-window and real-SSH acceptance remain pending.


## Workflow descriptions: native metadata, import and discovery

The description gap is implemented in the existing native workflow model and
GPUI form, without a WebView or new dependencies. Descriptions persist separately
from execution goal/context, are searchable from slash and add-context pickers,
and appear in the library and picker rows. Old templates default to an empty
description and show their goal. Legacy import preserves descriptions while
refusing invalid or overlong data and preserving subsequent native edits.

Offline checks cover backward-compatible storage, Unicode bounds, prompt/batch
isolation, import/read-only source behavior, repeated imports, display fallback,
search and attachment identity. Native-window acceptance of editing, reopening,
searching and the existing Escape stack remains pending; see
[Workflow descriptions](gpui-desktop.md#workflow-descriptions).

Verification: 9 targeted checks passed (3 description service tests, 1 existing
legacy-import regression, 4 native presentation/search/translation tests and the
translation inventory). Locked Windows GPUI compilation, scoped formatting and
diff whitespace checks passed. No native window acceptance was performed.


## Contextual quick actions: transcript and native text files

The native selection bar and text-file preview menu now invoke the same saved
actions with a frozen passage. Prompt actions prepare a quote; workflow actions
use shared bounded selection validation and JSON-quoted evidence, preserving
task bindings, budgets and approval policy. A guarded single pending submission
prevents duplicate starts and avoids clearing drafts or navigating after a
conversation switch, newer editing or another foreground surface. The existing
window-level QuickMenu Escape layer is reused.

Rendered Markdown, HTML, notebook and Office selections are connected by the
follow-up below. Remaining audits include raster PDF pages, spreadsheet and
scientific viewers. Raw SSH text and the compiled literature action are covered below.
Quick-action metadata, enable state and order are covered by the follow-up below. This
change does not claim those features or native-window acceptance. See
[Quick actions on selected text](gpui-desktop.md#quick-actions-on-selected-text)
for limits and manual steps. No WebView or new dependency is introduced.

Verification: 12 targeted checks passed (2 shared selection/quoting tests,
1 native host workflow test, 6 selection/submission state tests, 1 Escape-stack
test, 1 notice translation test and the translation inventory). The host test
checks persisted batch approval, no child start, unchanged budgets, no added
write/execute permissions and exact quoted evidence. Locked Windows GPUI
compilation, scoped formatting and diff whitespace checks passed. Native-window
acceptance remains pending.


## Rendered document selection actions

Local native Markdown, HTML, notebook and Office text now supports quoting,
highlights, aside questions and saved quick actions through the existing preview
menu. Extracted PDF text uses the same path; raster pages do not. SSH rendered
previews offer quote, aside and quick actions with host/path provenance. The
shared rich reader reports rendered text directly without a browser host or a
second source read. Preview and conversation ownership, source/rendered changes,
and notebook output toggles prevent stale selections from crossing views.

Raw SSH text is covered by the follow-up below; raster PDFs and specialized scientific selections remain explicit audit items.
Workbook ranges are covered by the follow-up below. This does not claim complete selection parity or
native-window acceptance. See [Actions on rendered document selections](gpui-desktop.md#actions-on-rendered-document-selections)
for behavior, limits and manual steps.

Verification: 16 targeted checks passed (6 rendered-selection ownership/quoting
tests, 8 contextual quick-action regressions, 1 existing local-quote regression
and the translation inventory). Locked Windows GPUI compilation, scoped
formatting and diff whitespace checks passed. Native-window acceptance remains
pending.


## Quick-action metadata, enable state and order

Native Quick actions settings now edits descriptions, icons and enabled state,
and moves actions up/down. The menu shows enabled actions in the saved order,
with descriptions and native icons. Unknown imported icon names remain stored
and use the request/workflow fallback when this client lacks that asset. An old
native record defaults to enabled with empty metadata, retaining its prior behavior.

The shared `wisp-dto::native_quick_actions` shape is used by host and GPUI.
Description/icon metadata never enters prompts or workflow execution context.
The host refuses disabled workflow starts; stale menu callbacks recheck the
current action's enabled state and request/workflow binding. Library mutations
are serialized, and older read replies cannot replace a newer local write.

Legacy custom actions now retain valid descriptions, icons, enable state and
relative order, including switched-off actions. Metadata is validated before
import; malformed values are held with a reason. Import remains read-only toward
the source database and never replaces an existing native action library.
The shared built-in workflow catalog is implemented below; the legacy built-in
literature quick action is covered by the follow-up below.

See [Managing quick actions](gpui-desktop.md#managing-quick-actions) for manual
acceptance. No WebView, new dependency or overlay is introduced.

Verification: 20 targeted checks passed: 7 host metadata/import/execution checks,
3 GPUI metadata/state/notice checks, 8 contextual-action regressions, the
translation inventory and translation-table consistency check. Host coverage
includes concurrent enable/order changes, rejection before creating a workflow
conversation, presentation metadata excluded from execution, read-only legacy
source bytes and repeated import. Locked Windows GPUI compilation, scoped
formatting and diff whitespace checks passed. Native-window acceptance remains
pending.


## Shared built-in workflow catalog

The four compiled templates now come from `wisp-core::builtin_workflows` for both
GPUI's native host and the legacy desktop: Literature evidence review, Roundtable,
Data-driven research design and Develop computational method. The extraction
keeps the original graph definitions, task instructions, output schemas,
capabilities, model/budget inheritance and approval policies. The native host
uses its existing validated graph conversion, including the local method-search
activity and frozen-contract binding; no browser rendering is involved.

The catalog is available even when the personal library is empty. Compiled graphs
cannot be overwritten or removed through editable settings, and a stored record
with a reserved compiled id cannot replace its definition. GPUI offers Make an
editable copy. The earlier editable recipes remain available under their existing
ids (fresh defaults are labelled Simple …), preserving saved quick-action links
and existing user edits. Personal workflow limits exclude the compiled catalog.

Imported and compiled nodes retain their original identifiers, so dependency
results, source markers and method-search contract references survive title edits
and copies. Older native records without identifiers retain title-derived ids.
Custom legacy actions that bind a shared built-in workflow can now be imported
with their metadata and enable state; source databases remain read-only.
The legacy built-in literature quick action's current-conversation behavior
is covered by the follow-up below.

Native-window acceptance remains pending. See [Built-in workflows](gpui-desktop.md#built-in-workflows)
for expected graphs, copy behavior and manual checks. No new dependency or WebView
is introduced.


Verification for the shared catalog: 47 targeted checks passed (3 shared graph
checks, 19 host workflow checks, 2 conversion/import checks, 1 actual database
import regression, 13 GPUI workflow checks, 3 translation checks and 6 legacy
adapter/template checks). The moved
factory bodies were also compared with the original source after normalizing
only type paths and the always-empty legacy model-tier field. Locked Windows
GPUI compilation, scoped formatting and diff whitespace checks passed. Native-window acceptance remains pending.


## Built-in literature selection action

Research literature now prepares the current GPUI conversation with the full
selected passage, source provenance, the literature-review skill and the same
localized request as the legacy desktop. It preserves an unsent draft and
existing attachments, avoids duplicate prepared passages/skill chips, and waits
for the user to send. It is offered only on a frozen text selection owned by the
current conversation; disabled or stale actions cannot route into a workflow.
The host also rejects direct workflow-start calls for this reserved action before
creating a conversation.

The compiled action remains available after personal actions are removed. Its
label, enabled state and position are editable; its metadata and behavior are
pinned, and it can be disabled rather than deleted. Custom actions bound to the
literature workflow still use the existing reviewed workflow path. Legacy import
retains the built-in action's label, enabled state and relative order while
restoring its compiled binding. Existing native settings are never replaced.
No WebView, dependency or overlay is introduced. See [Research literature from a
selection](gpui-desktop.md#research-literature-from-a-selection) for manual checks.
Native-window acceptance remains pending.


Verification: 26 targeted checks passed (12 host persistence/import/execution
checks and 14 GPUI preparation/ownership/Escape/translation checks). The host
checks include actual read-only legacy database import, preserved native edits,
immutable compiled behavior and refusal before conversation creation. Locked
Windows GPUI compilation, scoped formatting and diff whitespace checks passed.
Native-window acceptance remains pending.


## Raw SSH text selection actions

The existing read-only SSH text input now supplies selections to the native
quote, aside and quick-action bar, including the compiled literature action.
This also covers HTML/notebook/CSV source mode. It copies only selected bytes
from the existing input; it does not re-read the remote file. The provenance
stays `ssh:host:path`, rather than becoming a local workspace file reference.

One input is reused across remote previews, so its selection is explicitly reset
without taking keyboard focus when the conversation generation, preview opening
or source/rendered mode changes. Hidden source selections cannot replace a
rendered selection, deselection removes the bar, and callbacks still verify
current preview/conversation ownership. Existing read-only restrictions and
QuickMenu/RemotePreview Escape layers remain in force. No dependency, overlay
or WebView is introduced; native-window acceptance remains pending. See
[Selecting raw SSH text](gpui-desktop.md#selecting-raw-ssh-text).

Verification: 19 targeted checks passed (6 document-selection state checks,
10 quick-action regressions, 1 Escape-stack check covering local and remote
previews, 1 SSH provenance/quote regression and the translation inventory).
Locked Windows GPUI compilation, scoped formatting and diff whitespace checks
passed. No native-window or real-SSH acceptance was performed.


## Workbook range selections

The legacy workbook grid/formula text participates in the general preview
selection popup (`ui/vendor-runtime/office-preview-runtime.mjs` and
`ui/src/api.js::preview_selection`). Native XLSX/XLSM/XLS/XLSB/ODS previews now
provide grid ranges by drag, Shift-click and Shift+arrows, select the bounded
preview with Ctrl/Cmd+A, and copy saved displayed values as TSV. Tabs/newlines
and quotes inside cells are escaped; blanks keep their column positions and
merged cells contribute their anchor once. The existing single-cell formula
copy remains available, and text selected within the formula inspector can be
quoted independently.

Local preview actions and the SSH selection bar receive the same frozen passage,
with worksheet and range labels plus the original local/SSH source. They offer
quote, aside and quick actions, including Research literature; local highlights
continue through the existing library path. Long ranges are assembled off the
window thread from shared immutable data. Selection revisions and preview/
conversation ownership reject late results and stale formula callbacks; changing
worksheet clears previous evidence. A later background range result cannot
replace a newer partial formula selection. Existing preview/import limits apply,
with an additional 16 MiB/3,000,000-cell output guard, and quick actions retain
their existing 6,000-character input limit.

Native-window acceptance remains pending; no WebView, dependency or new overlay
is introduced. PDF page text and scientific grid selections are covered below. See [Selecting workbook cells](gpui-desktop.md#selecting-workbook-cells).

Verification: 31 targeted checks passed (11 workbook range/merge/formula checks,
6 document ownership checks, 10 contextual quick-action regressions, 1 Escape
stack check and 3 translation checks). Locked Windows GPUI compilation, scoped
formatting and diff whitespace checks passed. Native-window and real-SSH
acceptance remain pending.


## PDF page text selections

The legacy PDF preview overlays pdf.js TextLayer on raster pages
(`ui/src/api.js`). The native reader now obtains glyph Unicode and transforms
from the same Rust `hayro` interpreter used to draw the pages. It supports
page-aligned drag/Shift-click selection across the loaded twelve-page batch,
Ctrl/Cmd+A and copy. Local and SSH selections reach the existing quote, aside
and quick-action paths; local Save highlight remains available. Evidence includes
page numbers and retains the original local or SSH source. The reader does not
re-read the file or add a browser dependency.

The text layer runs in the page-rendering background task, uses the same crop
and rotation transform, retains ToUnicode ligatures and existing invisible OCR
text, and avoids duplicating fill-and-stroke runs. Selection endpoints remain
whole glyphs. Each page is bounded at 100,000 glyphs / 1 MiB decoded text;
unsupported mappings become replacement characters with an incomplete-text
notice. Pages without a text layer explicitly report that OCR is unavailable.
Reading order follows PDF content order with geometric word/line separators;
complex multi-column/tagged reading order and precise non-rectangular clipping
are not guaranteed. This does not implement OCR or reconstruct missing text.

Changing preview identity, conversation, text/page mode or page batch clears
selection. Callback ownership still rejects stale local/SSH passages. No new
overlay is introduced; the existing QuickMenu Escape stack remains in force.
Native-window acceptance is pending. See
[Selecting text on PDF pages](gpui-desktop.md#selecting-text-on-pdf-pages).

Verification: 28 targeted checks passed (9 PDF rendering/selection/translation
checks, 6 document ownership checks, 10 contextual quick-action regressions,
1 Escape-stack check and 2 translation inventory/table checks). Locked Windows
GPUI compilation, scoped formatting and diff whitespace checks passed.
Native-window, macOS and real-SSH acceptance remain pending.


## Scientific source selection actions

A source-mode eligibility bug kept FASTA/alignment and molecular/structure files
out of the local selection menu even while their text input was visible. These
source views now offer Add to chat, Ask aside, Save highlight and Quick actions.
Returning to the scientific drawing/grid hides those actions and refuses reads
from the hidden source input, including an action opened before the mode switch.
A failed scientific parse that falls back to ordinary text remains selectable.
The shared file-preview decision is covered by a source/rendered regression
matrix, including notebooks, HTML, CSV, Markdown, PDF and script input.

The native colored sequence grid is covered by the implementation below. The
legacy FASTA table has ordinary DOM text selection; its MSA/3D iframe integrations
forward Escape but no passage-selection message. These browser components are
not embedded in GPUI. Molecular/structure rendering retains the limitations in
the main inventory; their source text remains selectable.

Verification: 8 targeted checks passed (1 source/rendered eligibility matrix and
7 aside quotation/thread regressions). Locked Windows GPUI compilation, scoped
formatting and diff whitespace checks passed. Native-window acceptance remains
pending; no live scientific service or SSH host was used.


## Native sequence grid selections

The same GPUI sequence reader now serves local and SSH FASTA/alignment previews.
Drag or Shift-click selects a rectangle of residues; arrows move the active cell
and Shift+arrows extends it, changing the column page when needed. Ctrl/Cmd+A
selects the bounded preview, clicking a record name selects its row, and copy
produces FASTA with original names, case, gap and stop/missing-value symbols.
Short unaligned records with no residues in the selected columns are omitted
rather than padded. Quote evidence adds one-based alignment columns and row
numbers; these columns include gaps and are not ungapped biological coordinates.

The existing quote/aside/quick-action paths retain project or SSH provenance;
local Save highlight is available. A selection can extend across column pages,
while changing conversation, preview opening or source/grid mode clears it.
The reader renders only visible rows and retains the existing 400-row / 5,000-
column preview bounds. No second file read, dependency or WebView is introduced.

The parser now validates ASCII residue symbols before byte-indexed selection,
retains question marks and skips FASTA comments, and accepts indented alignment
rows without treating consensus text as residues. Invalid symbols/empty records,
multiple Stockholm documents or a source truncated by the file reader use the
raw text preview. Interleaved row lookup uses a name index while preserving order.
This prevents silent sequence changes and invalid UTF-8 truncation. Native-window,
macOS and real-SSH acceptance remain pending. See
[Selecting sequence ranges](gpui-desktop.md#selecting-sequence-ranges).

Verification: 28 targeted checks passed (7 sequence parsing/range checks,
6 document ownership checks, 10 contextual quick-action regressions, 1 Escape-
stack check, 1 scientific source-mode check and 3 translation checks). Locked
Windows GPUI compilation, scoped formatting and diff whitespace checks passed.
Native-window, macOS and real-SSH acceptance remain pending.


## Delimited table selections

Local and SSH CSV/TSV/TAB previews now reuse the native workbook grid's range,
keyboard, copy and cell-inspection implementation. Parsed tables are cached for
the preview instead of reconstructed every frame. Their first record is visible
as row 1; evidence names the table and spreadsheet-style coordinates. The grid
supports drag/Shift-click, Shift+arrows, Ctrl/Cmd+A/C, TSV copying, full cell
inspection and partial cell-text selection. Quote, aside, quick actions and local
highlight use existing preview/conversation ownership and stale-result checks.
The source switch remains available and changing representations clears evidence.

Cell values retain whitespace, Unicode, long text, quoted line breaks, leading
zeros and formula-like literals. The grid's label may shorten the first line,
but its inspector, clipboard and evidence use the complete parsed value. Tabs,
newlines and quotes are escaped in copied TSV. The CSV reader handles a UTF-8
BOM, CR/LF/CRLF records and doubled quotes; malformed quoted input stays in the
raw view. If the host cut the source at its read limit, only newline-terminated
complete records are shown, with an explicit notice. The partial last record is
not quoted as though it were complete.

The existing 200-data-row / 30-column table preview limit remains, plus the first
header row. Counts describe the records read when the source is truncated; they
do not claim the full file's size. Empty/padded cells keep their positions and
no formulas are executed. No dependency, overlay, additional read or WebView is
introduced. Native-window, macOS and real-SSH acceptance remain pending. See
[Selecting delimited table cells](gpui-desktop.md#selecting-delimited-table-cells).

Verification: 38 targeted checks passed (5 delimited/source-mode checks,
12 workbook/table range and inspection checks, 6 document ownership checks,
10 contextual quick-action regressions, 1 Escape-stack check, 3 translation
checks and 1 journey-table regression). Locked Windows GPUI compilation,
scoped formatting and diff whitespace checks passed. Native-window, macOS
and real-SSH acceptance remain pending.


### Selection quick-actions preference

- Settings → General controls automatic selection bars for chat and local/SSH
  previews. Turning it off keeps selection and copying available; right-click
  opens the native action bar manually. Local previews also keep their More menu.
- Manual bars join the window Escape stack. Escape closes the topmost manual
  surface before its preview; no focus change is needed. Selection changes,
  conversation changes and successful actions invalidate manual bars.
- Local text/source views now feed the same owner-bound selection bridge as
  rendered readers. Switching files, conversations or source mode resets the
  reused input selection, while preserving its text.
- The switch defaults on and is stored as `desktop.ui.selection_popup`. Writes
  are serialized; failures restore the previous choice. Load generations reject
  stale startup/import reads. Bring over offers only a valid explicit boolean
  from `appearance_prefs.selection_popup_enabled`, uses an atomic insert to
  preserve native choices, and reloads the preference without restarting.
- No embedded browser or WebView dependency was added. Acceptance still needs a
  native window: select chat text and local/SSH source/rendered text; toggle off;
  check copying, right-click actions, immediate Escape, file/mode switches,
  restart persistence, import and re-import after a native edit.

Verification for this selection-preference slice: 31 targeted checks passed
(28 native preference/selection/quick-action/Escape/translation/import-label checks
and 3 host import checks), plus locked GPUI compilation, scoped formatting and
`git diff --check`. Tests used temporary databases and no live SSH or provider.
Native-window acceptance remains pending.


### Native appearance and send-key migration

Bring over now offers **Appearance, palettes and fonts** and **Send key** separately
from **Selection quick actions**. The appearance group maps explicit valid theme,
light/dark palette, both font sizes and both font families from `appearance_prefs`.
The send group maps `send_with_modifier` to native Enter or modifier+Enter.
Missing/invalid fields do not invent defaults; browser CSS is never copied.

A native choice in any key of a group protects that entire group, including keys
absent in the source. The store checks and inserts under one write transaction;
concurrent native saves and failed inserts cannot leave half an imported group.
Successful imports refresh only visual/input preferences, not startup/session
navigation. Read generations reject older replies and edits made while reading;
pending saves block reloads and unsaved font-field drafts remain in their fields.

The shared `wisp-dto::native_appearance::FontSize` preserves the old native `0`
reset while encoding an explicit zero as `px:0`. It accepts the legacy 0–30 range,
including the native stepper and command palette. Rendered controls keep an 8 px
minimum and native code glyphs a 1 px minimum; selected values remain unchanged.
The imported fonts must be installed locally. **Custom theme CSS remains an
explicit unsupported gap**, stated in the import dialog; no WebView is embedded.

Native acceptance remains pending: import each group independently, apply fonts
and both palettes, restart, edit a native font after previewing an import, repeat
the import, and check that selection settings and the current conversation remain
unchanged unless their own group was chosen. Check 0, 8, 24 and 30 px and reset in
both General and command-palette font controls, plus modifier+Enter behavior.

Verification for appearance/send-key migration: 34 targeted checks passed
(3 shared font-size contract checks, 5 host mapping/transaction/import checks,
3 existing import regressions, and 23 native theme/preference/send-key/selection/
translation/import-label checks). Locked GPUI compilation, scoped formatting
and `git diff --check` passed. Native-window acceptance is still pending.


### Native notification sounds and migration

- Windows now offers the old desktop's eight system sound events: default
  notification, instant message, mail, reminder, SMS, system asterisk,
  system exclamation and system notification. The default is
  `Notification.Default`. Existing explicitly saved GPUI choices (Asterisk,
  Beep, Exclamation, Hand and Question) remain available and retain their meaning.
- Windows uses `PlaySoundW` with alias/asynchronous/system-volume/no-default
  flags for system events, and `MessageBeep` for the retained message-box sounds.
  No PowerShell player is launched. Toasts stay silent so one event cannot play
  both the system banner sound and the selected cue. Missing or muted aliases
  stay silent. macOS/Linux retain their existing system players and catalogs.
- `wisp-dto::notification_sounds` is the shared identity/validation catalog;
  renderer-specific Windows dependencies remain in the GPUI workspace only.
- Bring over offers **Notifications and sounds**: independent banner and sound
  switches plus the selected sound. Only valid explicit values come; paths,
  commands and source-native-prefixed keys are ignored. Known sounds from another
  platform retain their stored identity and use the current platform's default.
- The group uses the existing atomic protected-group import. Any native value
  protects all three fields, including a save made after the offer was read.
  Successful imports refresh the current window without playback, restart or
  navigation. Stale reads and pending native writes cannot replace a newer choice.

Native/OS acceptance is pending: install the Windows MSI, choose each system
sound event, verify the current Windows sound scheme and muted events are
respected, and verify there is no extra sound from a banner. Check banner-only,
sound-only and both-off modes, preserved earlier GPUI choices, restart and
repeat imports after a native edit. On macOS/Linux verify their existing cues
and cross-platform sound fallback. Automated checks do not play sound or post
notifications; installed-MSI notification delivery remains a separate manual gate.

Sound preview failures are shown in Settings (for example an unavailable player
or sound event). Background notification failures remain nonfatal. External
macOS/Linux players are reaped off the UI thread. Preview/error-path tests use
fake native and process runners, with no actual sound or notification.

Verification: 30 targeted checks passed (2 shared catalog, 4 notification import,
8 existing import regressions and 16 native playback/preference/translation
checks). Locked GPUI compilation, scoped formatting and `git diff --check` passed.
Native-window and actual OS playback/delivery acceptance remain pending.


### Resuming a conversation when opening a project

- General now has an independent **Resume the last conversation when opening a
  project** switch, on by default. This is the legacy `resume_last_session`
  behavior; **When Wisp starts** still controls the app's launch destination.
- The native host reuses `Store::latest_used_session_id`: the most recently
  active root conversation with a user message wins. Pinned order, an unused
  draft's name, assistant-only content and archived conversations do not choose
  the destination. A project with no used conversation stays empty.
- Only entering a project requests this automatic navigation. Refreshing the
  list, searching, browsing the archive, toggling the switch or importing it
  does not select a conversation. A pending response is rejected after explicit
  navigation (including returning to the same project), a preference edit, a
  later import refresh, or while the user is composing/searching or busy.
- Bring over offers **Resuming a project conversation** only for an explicit
  legacy boolean. The atomic protected-group import keeps native edits, ignores
  source-native-prefixed keys and never modifies the independent launch choice.
  Import refreshes the switch without navigation. Failed saves restore the
  previous switch and report the error; the switch waits for its save before
  accepting another change.

Manual native-window acceptance remains pending: open a project with a newer
named draft and an older pinned conversation, confirm the latest used chat
opens, then turn the switch off and reopen. Check an empty project, search and
archive browsing, explicit navigation during a delayed restore, and importing
both legacy boolean choices without moving the current conversation. Verify
that the application's separate launch destination still works.

Verification: 12 targeted checks passed (3 host resume/import checks, 3 native
selection/preference/translation checks and 6 preference, launch, import-label
and translation regressions). Locked GPUI compilation, scoped formatting and
`git diff --check` passed. Native-window acceptance remains pending.


### Language migration and ordered preference saves

Bring over now offers **Language** for explicitly saved English or Chinese
choices in the legacy SQLite `locale` setting (`zh-CN`/`zh-TW` normalize to
Chinese). Absent, blank or unsupported values are not imported, and forged
native-prefixed source keys are ignored. A native language choice, including
**System**, protects the setting even if made after previewing the import.
Import refreshes interface text and input hints immediately, without navigating
or restarting. Pending saves and newer edits invalidate earlier language reads.

All GPUI UI preferences now use one ordered save queue shared by window backend
clones. Rapid changes commit in call order, a failed save does not stop later
ones, and closing a window's reply listener does not drop its pending save.
Graceful host shutdown waits for previously queued preference writes. The queue
only sequences native UI preferences; other host operations remain independent.

Manual native-window acceptance is pending: import English and Chinese settings,
verify translated labels and composer hints without changing the open chat,
choose System and repeat the import, and rapidly change a language, palette or
sound choice before restarting. Confirm that the final selection is retained.
Automated ordering tests use fake writers and explicit completion gates, not
sleep-based ordering or native windows.

Verification: 14 targeted checks passed (3 host language/import checks,
2 ordered-write checks, 1 language-read guard and 8 native preference,
project-resume, import-label and translation regressions). Locked GPUI compilation,
scoped formatting and `git diff --check` passed. No native windows, system sounds
or live services were used; native-window acceptance remains pending.


### Native desktop pet and idle interactions

- Windows now has one independent GPUI pet window shared by all workspace
  windows. It is transparent, topmost, absent from the taskbar, initially created
  hidden and shown without activation. Dragging moves it; an idle click waves.
  Turning the pet off closes it. Closing the last workspace still quits Wisp,
  so the companion does not accidentally keep the app alive.
- The desktop companion reads a renderer-independent `wisp-dto::native_pet`
  snapshot from the Rust host every two seconds. It follows conversations across
  projects, tool approvals, ACP questions, review work and persisted background
  runs. A completed task plays a single celebration/failure animation and then
  returns to remaining work. The initial snapshot does not replay old failures.
- Clicking a waiting pet rechecks that the target is still waiting and visible,
  then activates its existing project window or opens one. Privacy-hidden
  projects still contribute a generic busy/needs-attention mood, but expose no
  navigation target or background-run title. No provider or remote-host call is
  needed to construct this snapshot.
- The in-conversation companion now walks while idle and uses the v2 atlas's
  sixteen directional pointer poses. Movement is bounded and stops for work,
  review, approvals and one-shot animations. Pointer poses expire when the
  pointer stops moving. Windows' system animation preference disables walking
  and pointer animation and holds each mood's first frame.
- macOS/Linux retain the in-conversation companion, matching the legacy scope
  of the independent window. macOS reads AppKit's Reduce Motion preference;
  Linux reads the Settings Portal's `org.freedesktop.appearance/reduced-motion`,
  falling back to GNOME's `enable-animations` when that key is unavailable.
  Linux refreshes in the background with a bounded timeout and retains the last
  known preference across portal failures. A desktop exposing neither key has
  no detected preference; it uses ordinary animation. Actual macOS/Linux native
  build and window acceptance remain pending on this Windows checkout.
- Pet settings use an application-wide configuration epoch: concurrent window
  reads can finish together, while one admitted save invalidates older reads in
  every window. Completion outlives the initiating window and refreshes every
  corner companion. Delayed responses preserve a newer typed folder. Pet import
  uses the atomic protected-group path and refreshes both views immediately.
  Invalid folders do not replace the current configuration, and an independent-
  window creation error is reported.
- One application-wide background poll rechecks configuration and the selected
  package every two seconds, also while the pet is off or its package is broken.
  Name/frame-count changes, same-path image replacements, removal and repair
  update every companion without reopening Settings. Sprite content identity
  invalidates each view's own image cache; labels/frame-count changes keep it.
  File validation/hash work runs off the UI thread and caps each sheet at 16 MiB.
  The switch/folder pair is saved atomically and read in one database snapshot.
  Store failures preserve the last good visible configuration; unusable packages
  display the existing Settings error and disappear until repaired.

Native-window acceptance remains pending. On Windows enable a valid pet, verify
transparency/topmost/no focus theft/no taskbar entry, drag it and click it idle.
Open two project windows and confirm only one independent pet; start background
work, request approval in another project and click the pet to activate that
conversation. Answer before the click lookup returns and verify it does not
navigate. Check privacy mode, disabling/importing, rapid toggles and an edited
folder during a save. Close the last workspace and verify no companion remains.
With Windows animations disabled, check static moods and no idle walking. On
macOS/Linux check the in-conversation walk and directional pointer poses, then
change the system animation preference while Wisp is open. On Linux also check
portal restart/unavailability and the older GNOME fallback. Replace the selected
sprite in place, edit its name/frame counts, remove/repair the manifest, and verify
both project corners plus the Windows desktop companion refresh. Keep a newer
folder typed in Settings during these updates; it must remain untouched.

Automated verification is limited to host snapshots, pure animation/activity/
movement/setting state and window-option construction. It does not create a
native window, move the real pointer, show notifications or connect live hosts.

Verification: 25 targeted checks passed (2 native host activity/import checks,
3 pet-package regressions, 13 activity/motion/configuration/atlas checks,
1 window-options check and 6 settings/translation/import-label/window-cascade
regressions). The final locked GPUI compilation, scoped formatting and
`git diff --check` passed. Actual native-window acceptance remains pending.

Native motion references: [AppKit Reduce Motion](https://developer.apple.com/documentation/appkit/nsworkspace/accessibilitydisplayshouldreducemotion)
and [XDG Settings Portal](https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.impl.portal.Settings.html).
The portal and AppKit bindings are target-specific dependencies of `apps/gpui`
using versions already present in its lockfile; headless crates acquire no GPUI
or platform-renderer dependency.

Hot-reload/accessibility verification: 26 targeted checks passed (6 package/
atomic-setting checks, 1 fake desk-display regression, 2 host activity/import
regressions and 17 native animation/configuration/cache/preference/window-option
checks). `cargo check --locked --manifest-path apps/gpui/Cargo.toml`, scoped
formatting and `git diff --check` passed on Windows. No real native window,
OS preference change, hardware device or provider was used. macOS/Linux native
compilation and real-window acceptance remain pending.

### Native application language and menus

The native application's New Window/Quit menu entries now follow the chosen
language at startup, after a change and after a supported history import. Menu
actions and keyboard shortcuts remain the same. The menu model is shared across
platforms; visible system-menu integration depends on GPUI's platform backend.

System reads the first preferred **display language** through Windows'
[GetUserPreferredUILanguages](https://learn.microsoft.com/en-us/windows/win32/api/winnls/nf-winnls-getuserpreferreduilanguages)
or macOS' [NSLocale.preferredLanguages](https://developer.apple.com/documentation/foundation/nslocale/preferredlanguages).
Chinese tags select Chinese; other languages use English, matching the existing
product rule. If no native result is available, `LC_ALL`, `LC_MESSAGES`, then
`LANG` are checked. Linux uses that environment order. Explicit English/Chinese
choices skip the system query. macOS no longer launches `defaults` or uses the
regional `AppleLocale`. Windows bounds and validates the UTF-16 list and retries
once if its size changes between calls.

Language is one application-wide preference. A choice or import invalidates old
reads in every project window. Queued writes retain their completion handlers
when the originating window closes. A failed latest save keeps the displayed
choice, reports the save failure on General in every window, and allows clicking
the choice again to retry. Older failed responses cannot replace the latest
choice's status. Storage writes still use the existing shared ordered queue.

Every open workspace refreshes its language selector and persistent input hints,
including model/credential forms, files, search, projects, handoff, pet and workflow
fields. The command/attachment/memo picker retains its current mode's hint, and
saved-key/password and discovered-interpreter hints retain their meaning. Updates
only change placeholder text: entered drafts, keys, selection, focus, conversation
and navigation stay in place. Deferred broadcasts recheck the current revision.

Native-window acceptance remains pending: start without a saved language on
Chinese-display Windows/macOS (including an English regional-format setting),
then try explicit English/Chinese/System. Open two project windows; keep unsaved
text and a model-key draft in one while changing language in the other. Check
menu text/shortcuts, settings selection, picker hints, and a new window opened
during a save. Import a supported legacy language and verify the same refresh.
Rapidly change languages and close the initiating window before storage finishes;
restart and check the final persisted choice. The platform readers are compiled
conditionally; actual macOS/Linux builds still need those platform runners.

Native-language verification: 17 targeted checks passed (7 native system-query/
shared-preference/menu checks, 3 host language-import checks, 4 locale/translation
regressions, 2 ordered-write regressions and 1 saved-credential hint regression).
The Windows locked GPUI check, scoped formatting and `git diff --check` passed.
A source audit matched all 49 distinct translated placeholders created by the
workspace to its refresh path, with the palette using its mode-specific helper.
Native-window behavior, actual OS language changes and macOS/Linux compilation
remain unverified; tests inject language data and do not access OS preferences.

Remaining-share audit: the width input is live in `ui/src/overlays.rs` and feeds
`share_png_width`/`share_png_payload`; assistant rows include rendered chat HTML
plus a typed Markdown-block fallback in `ui/src/app_support/share.rs`. Native
`apps/gpui/src/share/image_export.rs` now accepts a checked image width from the
native dialog (320–2400 pixels, default 840), and enforces both height and pixel
limits before allocation. The value is captured before the save picker so later
input/dialog changes cannot affect an in-flight export. Assistant content now
uses a bounded native Markdown layout with outlined math, and paged export uses
3:4 pages with repeated titles and numbered footers. Source audit also confirms
that the legacy renderer draws loaded IMG nodes (`ui/src/share-renderer.js`) and
uses rendered chat HTML; native PNG currently retains image alternatives and
literal raw HTML. These are remaining native content-export work. Social-copy/card
helpers exist in the legacy sources, but the live
`ShareOverlay` explicitly hides social copy; their mere existence is not evidence
of a missing user-facing baseline feature. The share row remains Partial.

Native share-width acceptance: open Share conversation, choose Long PNG or
Paged PNGs (ZIP), enter 320 and 2400, and inspect saved pixel widths and wrapping.
Blank/invalid input should export at 840; 1 and 9999 should clamp to 320 and 2400.
HTML hides the width field. Reopening sharing resets it; switching format retains
it. Start a save, dismiss the share layer with Escape, and reopen it: the older
save must use its captured width and must not close the new dialog. A 2400-pixel
single image that exceeds 14.4 megapixels should fail with a size error, retaining
the selection for retry or paged export. Native-window acceptance remains pending.

Native share-width verification: all 13 targeted share tests passed, including
5 new checks for width parsing/clamping, pixel dimensions and reflow, wide-image
allocation limits, HTML/redaction independence and widths across every ZIP page.
The Windows GPUI `cargo check --locked` passed, along with scoped formatting and
`git diff --check`. No native window or external service was launched. Native
window acceptance and macOS/Linux verification remain pending.

Native share-layout acceptance: export a conversation containing a heading,
bold/italic/deleted text, links, nested/task lists, a quote, fenced code, aligned
tables and inline/display LaTeX in both themes. Check PNG at 320, 840 and 2400
pixels; long words and table cells must wrap without losing their final text.
Paged exports must be portrait 3:4, including their last page, with the same title
and branding on every page and consecutive footer numbers. Formula boxes must
remain whole; long table rows may split only between complete lines. Compare the
last line against the selection and verify oversize input reports an error rather
than exporting a truncated image. Image/HTML-content parity and native-window
acceptance remain pending; this phase adds no browser or network image loading.

Native share-layout verification: 27 targeted share tests plus the existing native
math/excerpt regression passed. Tests cover formatting, formulas/code delimiters,
tables and tall-row fragments, theme colors, fixed 3:4 pages, repeated headers,
numbered footers, last-page content, width/input/page/memory bounds, and literal
user/thinking messages. Fallback-font ink fits inside page atoms; deep indentation
fails before content can be cropped. A mixed CJK/RTL fixture exposed a cosmic-text
word-wrapper overrun; overflowing paragraphs now reflow at glyph boundaries while
keeping bidi shaping, and every resulting line is checked against the width.
The Windows GPUI `cargo check --locked`, scoped formatting and `git diff --check`
passed. Generated light/dark 840-pixel long images and all eight 320-by-427 pages
were visually inspected without starting a native window or browser. Native-window
and macOS/Linux verification remain pending.

Further share-source audit found that the legacy HTML branch calls `md_to_html`
for assistant messages (`ui/src/app_support/share.rs`), whereas native HTML had
used plain GFM options. This math gap is now implemented in `share/html_export.rs`:
parsed math becomes self-contained SVG images from the native formula renderer.
A shared `share/markup.rs` parser supplies the same bounded tree and delimiter
rules to PNG and HTML; raw HTML/code source remains literal. Ordinary Markdown
still passes through the safe HTML compiler. Image embedding and rendered
HTML-content parity remain open. No dormant social copy/card feature has been
added to this scope.

Native HTML-math acceptance: export formulas in headings, emphasis, links, lists,
quotes and tables, plus display math, in both themes. Open the saved HTML offline;
equations should remain visible without scripts or math fonts. Verify TeX colours,
inline baselines, unsupported-expression source, and the final line. User and
thinking rows, fenced/inline code, image alternatives, URLs and raw HTML must not
be interpreted as formulas. Keyword masking must also apply to formula source
and alternatives, without changing the conversation. Large documents or more
than 512 parsed equations across selected messages should report a size error.
Browser/native-window visual acceptance remains pending; tests inspect saved
HTML and decode/rasterize its embedded SVGs without opening a browser.

Native HTML-math verification: all 39 targeted share tests passed (12 HTML-math
checks plus the 27 PNG/selection/redaction regressions). Coverage includes math
inside Markdown containers, Unicode offsets, literal code/raw HTML, unsupported
expressions, theme and explicit TeX colors, raised/lowered baselines, redaction,
shared cross-message equation limits, encoded-document/title bounds and unchanged
source messages. Embedded SVGs were decoded and rendered through the native SVG
service. Standalone light/dark HTML fixtures were generated without launching a
browser. The Windows GPUI `cargo check --locked`, scoped formatting and
`git diff --check` passed. Browser/native-window and macOS/Linux acceptance remain
pending; image embedding and rendered HTML-content parity remain open.

Native share-image preparation foundation: `PreparedShare` in `wisp-dto` carries
selected/redacted rows plus bounded PNG attachments, GIF frames/timing and notices.
`wisp-app::notebook::prepare_share_content` reuses the existing Markdown/HTML image
resolver and figure budgets across all selected assistant messages. User/thinking
rows remain literal. `Server::prepare_share_content` resolves relative files
against the captured local project and never rereads conversation history. Preview
and export preparation now share the same scoped reader, canonical-path checks,
32 MiB read cap, deadline and cancellation handling. Unknown/missing/unsupported
resources retain alternatives and notices. The later file-image extension below
adds project-owned absolute/file URLs and explicit saved-host SSH references;
the HTTP-image follow-up below adds bounded, unauthenticated HTTP(S) retrieval.
The legacy Codex `<image path=...>` preprocessing is a file link, not an embedded
picture. The share renderer's actual image path is loaded IMG nodes.

Foundation verification: 15 targeted checks passed (5 preparation, 2 host-owner,
1 DTO, 5 scoped-reader and 2 file-image regressions), plus the Windows locked
GPUI check. No real hosts or network resources were used.

The save flow now consumes `PreparedShare` after the file picker accepts a path.
Its project, selected messages, masking, title, theme and width are captured
before the picker. PNG/ZIP draw prepared RGBA images with alpha-aware scaling;
GIFs contribute the first composited frame. Images fit whole within page/cell
bounds. HTML embeds PNGs and re-encoded GIFs, preserving frame order, timing and
finite/infinite repeats, with a bounded output writer. Missing figures keep
literal alternatives and the preparation notices are included in every format.

Static HTML is serialized through a separate tag/attribute whitelist. Scripts,
iframes, executable links, user CSS and automatic external resources are omitted.
The intermediate Markdown compilation is never saved directly. PNG uses that
same static preparation followed by the GPUI HTML reader's neutral AST projection;
inline Markdown/math survive HTML wrappers through opaque tokens. Raw HTML
blocks keep TeX-looking text literal, and user/thinking/code rows keep their
existing literal behavior. Internal resource URIs are lookup keys, not rendered
text. The native HTML reader handles text, marks, headings, lists, quotes, tables
and images; this is not a browser/CSS layout engine. List metadata beyond
unsigned starting ordinals and broader CSS layout remain PNG gaps; starting
ordinals, explicit image dimensions and table alignment/spans are covered by
follow-ups below.
No hidden WebView, window automation or online renderer is involved.


Share-picture verification: 48 targeted GPUI share tests passed (9 prepared
content/image/static-HTML checks and 39 existing share regressions), plus 4 shared
HTML/GIF checks and the 15 preparation/ownership/DTO/reader checks recorded above.
The final Windows `cargo check --manifest-path apps/gpui/Cargo.toml --locked`,
scoped Rust formatting checks and `git diff --check` passed. Three generated PNGs
(320/840-pixel figures and a native HTML figure) were visually inspected without
opening a window. Tests cover page limits, transparency, first-frame PNG export,
GIF timing/repeats, missing-image alternatives, redacted resource lookup, mixed
HTML/Markdown/formulas, escaped code, script/resource removal, per-message
footnote anchors and empty HTML table cells. No whole-suite, real-host, browser or
native-window test was run. Native-window and macOS/Linux acceptance remain open.


### Native molecular depth rendering

The legacy structure path was audited directly in
`ui/vendor-src/structure-preview.mjs`: PDB/CIF/MOL2 use 3Dmol with cartoon,
stick and sphere styles, drag rotation and wheel zoom. Its separate molecule
path produces a 2D SVG; SMILES does not supply three-dimensional coordinates.
The old GPUI reader only retained Cα/P atoms for polymers and did not connect
SSH molecular text to the drawing. Those are native functional gaps, not a
reason to embed the legacy browser renderer.

Parsing is now a host-independent `wisp-app::molecules` service, including its
CIF and SMILES readers. It retains full first-model polymer coordinates alongside
the backbone view. Spatial-grid bond inference removes the old 2,000-atom cutoff;
explicit PDB CONECT records resolve against the selected model, including records
after ENDMDL. TER boundaries and backwards/gapped residue numbering do not create
backbone links. Blank/A alternate conformers are used. Limits are 32 MiB source,
50,000 atoms, 500,000 bonds and five million distance candidates. Non-finite or out-of-range
coordinates, oversized models and pathologically dense inputs are refused.
Distance-inferred bonds retain the existing geometric heuristic; they are not a
chemical bond-order assignment engine. MOL/SDF V2000/V3000 and MOL2 keep explicit ordinary orders;
SMILES retains the native parser's 300-atom, planar-layout limit.

Multi-record MOL2 files keep the first molecule's name, coordinates and
record-local bonds, and display the record count. Later molecules cannot replace
earlier atom IDs or overlap the selected model. Duplicate atom IDs, missing
bond endpoints and malformed atom/bond rows in that model are refused.

The shared CPU renderer uses analytic spheres/capsules and a per-pixel depth
buffer, including atom/bond occlusion, fixed-scale orthographic rotation, shaded
element colours, double/triple bonds and dashed aromatic bonds. Polymer backbone
is an explicit alternative view; the initial polymer view overlays native ribbons
on all atoms, retaining side chains, ligands and ions. GPUI owns image upload and input only. Workers coalesce camera,
mode and viewport requests; older pixels cannot overwrite a newer request, and
closing/reopening a preview gives it a new reader. Cached native images are
released with the reader. Output is bounded to 2,048-pixel edges, two megapixels
and 32 million fragment attempts. SMILES remains planar; no 3D conformer is
invented from notation.

Project and SSH previews use the same reader. Drag rotates freely, wheel and
+/− buttons zoom from 10% to 2,000%, Shift-drag pans, and clicking the percentage
resets camera/fit. Source switching preserves its existing copy/quote/aside
selection behavior and never draws a truncated file as a complete model. SSH
continues to use its bounded text fetch; larger/incomplete inputs show source and
an explicit refusal. No actual SSH host, provider, window or browser is required
by the automated checks.

Native secondary-structure cartoons are implemented in the follow-up below.
Still open: full chemistry-format fidelity
(including extended V3000 topology and stereochemical 2D depiction), large-model performance on
real hardware, and native-window/macOS/Linux/real-SSH acceptance. These native
work items remain tracked rather than being labeled WebView-only. Pinch input
remains a separate platform-input audit. Manual acceptance should open local and
SSH PDB/mmCIF and MOL2, rotate crossing atoms/bonds, zoom about the pointer, pan,
fit, switch backbone/all-atoms and source, then close/reopen during a pending
render. Escape should close only the current preview; source selections must not
remain active behind the drawing.

Verification on Windows (2026-12-05): 30 targeted tests passed — 23 shared
molecular parser/depth-renderer tests, four native reader/label tests, one
scientific source-selection regression and two translation-table checks.
`cargo check --manifest-path apps/gpui/Cargo.toml --locked` passed after the
MOL2 record-boundary fix. Scoped Rust formatting and `git diff --check` passed.
Two pure-render PNG fixtures (full model and backbone) were visually inspected;
no native-window, real SSH or cross-platform acceptance is claimed. No new
dependency, WebView, JavaScript renderer or browser host was added.

### Native V3000 molecular input

MOL/SDF V3000 no longer fails solely because of its version marker. The shared
`wisp-app::molecules` reader feeds the same native depth renderer as V2000,
including local and fetched SSH previews. It reads the first complete connection
table, its name, non-contiguous record-local IDs, explicit coordinates and
single/double/triple/aromatic bonds. Later SD records and data fields cannot
supply missing terminators or alter its geometry. Record counts include a final
nonempty record without a trailing separator. V2000 retains its existing path.

The grammar was checked against [BIOVIA CTfile Formats 2020, chapters 2, 3 and
10](https://discover.3ds.com/sites/default/files/2020-08/biovia_ctfileformats_2020.pdf).
The reader handles quoted values, doubled quotes, continuation inside tokens,
CRLF, optional empty bond blocks and enhanced-stereo atom collections inside or
after CTAB. It verifies declared counts, unique atom/bond identifiers, endpoints,
finite coordinates, complete blocks and the final terminator. Existing limits
remain 32 MiB source, 50,000 atoms and 500,000 bonds; V3000 additionally bounds
physical lines to one million, a joined logical line to 64 KiB, tokens to 4,096
per line and bracket nesting to eight.

Spatial geometry does not encode every chemical label. Files with charge,
isotope, radical, mapping, valence/query or stereo annotations show native
translated notices and retain Show as text. No 3D conformer or stereochemistry
is invented from a 2D file. The chemical/stereo notices are separate so ordinary
unannotated structures do not acquire a warning. Source-selection behavior is
unchanged and truncated SSH/local text remains refused before parsing.

Later follow-ups below cover element-list queries, R-group usage labels,
directed coordinate bonds, alternative-order query bonds, ring/chain
constraints, V3000 hydrogen bonds and multiple bond endpoints. Still native work:
Sgroups, R-group definitions and templates, general multi-atom link groups and
3D constraints. Single-atom link nodes are covered by the follow-up below.
Those forms are refused, not silently converted into ordinary atoms or single
bonds. Complete chemical labels and stereochemical 2D depiction also remain
open; this change is coordinate/bond preview support, not full RDKit parity.
None of these is labeled as inherently requiring a WebView. No new dependency,
embedded browser, WebView, WebAssembly interpreter or JavaScript renderer was
introduced. Native-window/macOS/Linux/real-SSH acceptance remains pending.

Manual acceptance: open the authored `acetate-v3000.mol` fixture locally and
through an SSH preview, check the four atoms/three bonds and chemical-label
notice, rotate/zoom, switch to source and copy/quote a selection, then close and
reopen. Also check a stereo collection notice, a refused incomplete or extended
topology input, and an SD file with a different second record.

Verification on Windows (2026-12-05): 42 targeted tests passed — 33 shared
molecular parser/renderer tests (including ten V3000 cases), six native
reader/label tests, one scientific source-selection regression and two
translation checks. The final GPUI `cargo check --locked` passed, as did scoped
Rust formatting and `git diff --check`. The authored fixture is at
`crates/wisp-app/tests/fixtures/molecules/acetate-v3000.mol`. The checks use pure
models and the native CPU renderer; they do not claim actual-window, live SSH
or macOS/Linux acceptance.

### Native secondary-structure cartoons

The GPUI molecular reader now offers All atoms, Cartoon + atoms and Backbone.
Connected polymers open in Cartoon + atoms, matching the legacy viewer's
combination of cartoon, sticks and spheres. Small molecules continue to open as
atoms/bonds. Each mode shares the same immutable full model, camera, worker
queue, source switching and local/SSH reader. The separate backbone remains
available for dense views. Source mode keeps its selection and Escape behavior.

The shared polymer model retains residue identities, insertion codes, chains,
TER segments, protein/nucleic kind and carbonyl/base orientation guides. PDB
HELIX/SHEET ranges and mmCIF struct_conf/struct_sheet_range records assign
secondary structure. Complete label identifiers take priority in mmCIF; author
ranges are a fallback, and fields from the two namespaces are never combined.
Only the first coordinate model contributes. Chain changes, TER, missing
sequence positions, incompatible polymer kinds and implausible anchor distances
break ribbons. Consecutive insertion codes remain connected. Nucleic residues
prefer P and use C4'/C4* when no phosphate is present; calcium is not a C-alpha.

Parsing follows [wwPDB PDB 3.3 secondary-structure records](https://www.wwpdb.org/documentation/file-format-content/format33/sect5.html)
and the [mmCIF sheet-range dictionary](https://mmcif.wwpdb.org/dictionaries/mmcif_pdbx_v50.dic/Categories/struct_sheet_range.html).
If explicit ranges are absent and backbone N/O coordinates are available, a
bounded 3.2-A nearest-contact heuristic estimates helices/sheets, corresponding
to the display approach in [3Dmol's secondary-structure helper](https://github.com/3dmol/3Dmol.js/blob/master/src/parsers/utils/computeSecondaryStructure.ts).
It excludes nearby residues on the same continuous run, confines gap filling to
real links and removes isolated assignments. The UI distinguishes file-based,
estimated and unassigned structures. Estimates are a display approximation,
not DSSP or a hydrogen-bond energy analysis. Without usable information, protein
regions use smooth coils while nucleic strands retain their ribbon geometry.
File annotations always take priority. Contradictory helix/sheet assignments
are refused rather than silently picked.

The native CPU renderer draws smooth protein ribbons, sheet arrowheads,
backbone coils and nucleic ribbons with spectrum colouring. Carbonyl/base
frames are stabilized in molecular coordinates; camera rotation does not
regenerate a different ribbon orientation. Elliptical strips, end caps, atoms
and bond capsules share one depth buffer. Sampling adapts to model size, with a
one-million-triangle cap and the existing 32-million-fragment/2-megapixel limits.
Range assignment and contact inference each stop after five million candidate
visits. Workers keep camera requests coalesced. No WebView, WebGL, JavaScript
renderer or new dependency is introduced.

Remaining acceptance: physical pointer/DPI behavior, large real structures and
macOS/Linux/real-SSH use. Manual steps: open `cartoon.pdb` from the authored
fixtures locally and via SSH; rotate front/back to check ribbons behind and in
front of atoms, switch all three modes without losing the camera, and confirm
source selection and close/reopen behavior. Also compare annotated PDB/mmCIF,
a file without assignments, and a source containing insertion codes/chain
breaks. The chemical-diagram follow-up below adds source labels and explicit CTfile
bond marks; full implicit-valence, query and stereochemical inference remains
native work, independently of this polymer view.

Verification on Windows (2026-12-05): 54 targeted tests passed — 43 shared
molecular parser/renderer tests, eight native reader/label tests, one scientific
source-selection regression and two translation checks. The final GPUI
`cargo check --locked` passed. Scoped Rust formatting and `git diff --check`
passed. Two CPU-rendered PNG views of the authored cartoon fixture were
visually inspected for ribbons, sheet arrowheads, nucleic strands and depth
ordering. These checks do not claim actual-window or cross-platform acceptance.

### Native chemical diagrams and source labels

Planar MOL/SDF and SMILES previews now open a native Chemical diagram, with an
All atoms alternative. Shared `wisp-app::molecules::chemistry` retains labels
separately from coordinates; `diagram` generates inert SVG paths/text and the
existing Rust SVG renderer produces the GPUI image. No WebView, JavaScript,
WebAssembly interpreter, browser host or new dependency is used. MOL2 and
non-planar CTfiles keep their spatial preview; connected polymers keep cartoons.

The diagram shows element symbols, absolute isotope masses, charges, explicit
SMILES bracket hydrogens, CTfile radical multiplicity and atom mapping numbers.
V2000 up/down/either single bonds and either double bonds, and equivalent V3000
bond CFG values, draw solid wedges, hashed wedges, wavy or crossed bonds. The
first endpoint remains the narrow end. Drag pans, wheel/buttons zoom, and Fit
resets the shared camera. Spatial yaw/pitch never invert a diagram's wedge.
Local and fetched SSH input, worker coalescing, source selection and reader
cleanup use the existing native reader.

Parsing follows [BIOVIA CTfile Formats 2020](https://discover.3ds.com/sites/default/files/2020-08/biovia_ctfileformats_2020.pdf)
and the [OpenSMILES specification](https://github.com/opensmiles/OpenSMILES/blob/master/opensmiles.asciidoc).
V2000 M CHG/M RAD override all old atom-line charge/radical fields, and M ISO
overrides old isotope fields. D/T are retained as hydrogen isotopes. Query
hydrogen counts are never mistaken for explicit attached hydrogens. SMILES
bracket suffixes are fully parsed; unknown fields, broken branches, conflicting
ring bond orders and unsupported quadruple bonds are refused. Only an explicit
SMILES header is skipped, so a malformed first molecule cannot silently select
a later one. Record counting streams over remaining lines without storing them.

This is still a bounded coordinate/label depiction, not full RDKit parity.
The follow-ups below implement ordinary implicit hydrogen/valence labels,
generated CTfile coordinates, SMILES tetrahedral/alkene depiction, relative
isotope resolution, enhanced stereo groups and verified square-planar
configurations. Full query/extended topology and other unrepresented
stereochemistry remain native work.
The diagram retains notices for every unrendered
annotation category; All atoms restores label/stereo notices even for fields
the diagram can draw. Hydrogen labels now follow source-format rules, with
unresolved counts expressly identified as described below.

The diagram accepts at most 2,000 atoms/6,000 bonds and complete planar
coordinates; larger/non-planar inputs keep All atoms. Existing 32 MiB source,
2,048-pixel edge and two-megapixel image bounds remain. V2000 now validates
record boundaries, properties, endpoints and ordinary bond orders, refusing
unrepresented queries/Sgroups rather than silently changing their meaning.
Unsupported input retains Show as text. The SMILES layout keeps its 300-atom
limit and now enforces it during graph reading, before layout allocation.

Manual acceptance: open `labels-v2000.mol` and `acetate-v3000.mol` locally and
via SSH, check isotope/charge/mapping labels and directed bond marks, pan/zoom,
switch Diagram/All atoms and compare notices. Also open a bracket-labelled
SMILES salt, a SMILES stereo example, a non-planar CTfile, and an incomplete SD
record. Check source copy/quote, immediate Escape, close/reopen and display
scaling. Actual-window/macOS/Linux/real-SSH acceptance remains pending.

Verification on Windows (2026-12-05): 67 targeted tests passed — 54 shared
molecular parser/renderer tests, ten native reader/label tests, one scientific
source-selection regression and two translation checks. Final GPUI
`cargo check --locked` and shared `wisp-app` compilation without the `svg`
feature passed. Scoped Rust formatting and `git diff --check` passed. Two
CPU-rendered PNGs were visually inspected for labels, disconnected salts and
directed/uncertain bond marks. These checks do not run a native window, live SSH,
provider or the full test suite.

### Native implicit hydrogen labels

Chemical diagrams now display the source format's implied hydrogens: ordinary
SMILES `CCO` renders the same labels as `[CH3][CH2][OH]`. Counts are derived in
the host-independent molecular model, separately from explicit bracket counts.
They never add atom coordinates, change bond orders, invent a conformer or
affect the spatial atom count. Local/SSH previews use the same model and keep
the Diagram/All atoms, source, selection and camera behavior.

SMILES uses the [OpenSMILES organic-subset rules](https://github.com/opensmiles/OpenSMILES/blob/master/opensmiles.asciidoc).
Bracket counts, including an explicit zero, always win. Already drawn hydrogen
atoms consume bond valence and are not added again. Ordinary aromatic and fused
rings retain their carbon hydrogenation; aromatic `n` and `[nH]` remain distinct.
Non-ring aromatic markings and aromatic links between separate rings leave
affected counts unresolved. An iterative ring/bridge pass bounds this work to
the existing atom/bond limits without recursion or repeated path searches.

CTfile defaults use the legacy viewer's documented
[RDKit allowed valences](https://www.rdkit.org/docs/RDKit_Book.html#valence-calculation-and-allowed-valences),
including charge-adjusted valences, radical occupancy, closed-shell cations and
elements without default hydrogen addition. Explicit V2000/V3000 total valence
takes priority; the respective zero-valence sentinels suppress implicit H.
Hydrogen-count and related query constraints remain queries, not actual H
labels. A conflicting specified valence, unsupported charged state or ambiguous
aromatic CTfile heteroatom keeps an unresolved count. No query, aromaticity
sanitizer or tautomer normalization is inferred from incomplete information.
The optional native-chemistry follow-up below now refines valid aromatic CTfile
counts after sanitization and an identity check; the default headless rules
retain this conservative behavior.

The native caption distinguishes fully resolved counts from a counted omission.
Diagram retains notices when counts or other annotations are unresolved;
All atoms still discloses omitted labels. Default and explicit counts share the
same native SVG/PNG label renderer. No WebView, browser, library dependency or
external chemistry process was introduced.

Manual acceptance: compare ethanol in SMILES and MOL, acetate versus acetic
acid, pyridine versus `[nH]` pyrrole, explicit hydrogen atoms/isotopes, and a
query or ambiguous aromatic CTfile. Confirm H subscripts, source notices,
mode switching, pan/zoom and source selection locally and through fetched SSH
input. Native-window/macOS/Linux/real-SSH acceptance and full chemical-query/
stereochemistry parity remain open.

Verification on Windows (2026-12-05): 77 targeted tests passed — 62 shared
molecular parser/renderer tests, twelve native reader/label tests, one scientific
source-selection regression and two translation checks. Seven pure hydrogen
tests also passed without the `svg` feature. Final GPUI `cargo check --locked`,
shared compilation without `svg`, scoped Rust formatting and `git diff --check`
passed. Two CPU-rendered PNGs (ethanol and pyrrole) were visually inspected.
The checks use no actual window, live SSH, provider or full test suite.

### Native SMILES stereochemical layout

The GPUI build now opts into `wisp-app/native-chemistry`. This uses the pinned
[COSMolKit 0.6.5 Rust API](https://docs.rs/cosmolkit/0.6.5/cosmolkit/)
for in-memory SMILES sanitization, 2D coordinates and directed tetrahedral bond
marks. Enantiomers use opposite solid/hashed wedges; alkene substituents are
placed according to `/` and `\` cis/trans specifications. Fused rings use native
chemical layout. The existing native diagram renderer, pan/zoom, All atoms
mode and Show as text/source selection remain the presentation path.

The boundary accepts only the already bounded first SMILES record (32 KiB
token, 300 atoms, 900 bonds), retains explicit hydrogen atom rows and disallows
name parsing inside the engine. Only validated CX coordinates and coordinate-bond fields are
forwarded; all other supported CX metadata stays in the shared model. Its generated MOL representation is
capped at 512 KiB, parsed through the shared CTfile reader, and checked against
source atom order, elements, charges, isotopes, atom maps and connectivity
before any model mutation. Original bond orders, explicit H labels, name and
record count survive; the generated wedge direction and radical labels are
retained. Three or more radical electrons cannot pass through the intermediate
MOL multiplicity field without loss and therefore keep the explicit fallback.
Coordinates must be finite, planar and within the existing bound; bonded atoms
must remain distinct, and bond orders must agree except for aromatic Kekule
projection (the original aromatic order is retained).

Failure keeps the original complete graph with an explicit approximate-layout
notice, including chemically invalid valence or aromatic inputs that the
structural reader alone can accept. Unrepresented classes and stereo removed
by cleanup retain the omitted-stereo notice. All atoms always keeps source
stereo notices. The follow-ups below cover CX stereo-group fields and verified
square-planar configurations; other CX extensions, incomplete non-tetrahedral
depiction, richer MOL queries/topology and broader chemical-format parity
remain open.

This dependency is optional and absent from ordinary headless builds. No GPUI
crate is introduced into the root workspace. Root and independent GPUI
lockfiles include the native library. There is no WebView, JS, WASM,
Python/C++ runtime or chemistry-process download. Upstream license/provenance
is packaged under `apps/gpui/third-party/cosmolkit/`.

Manual acceptance: open `N[C@@H](C)C(=O)O` and its `@` counterpart, then
`F/C=C/F` and `F/C=C\F`, locally and from fetched SSH files. Compare wedge
direction and cis/trans geometry; pan/zoom without mirroring stereo; switch
to All atoms and confirm the omitted-stereo notice. Invalid chemistry must
show the approximate-layout notice and preserve Show as text. Actual-window,
macOS/Linux and real-SSH acceptance remains open.

Verification on Windows (2026-12-05): 85 targeted tests passed — 69 shared
molecular tests, thirteen native reader/label tests, one scientific source
selection check and two translation checks. Six SMILES tests also passed in
the default headless configuration. Final GPUI `cargo check --locked`, default
shared compilation, scoped formatting and diff checks passed. A resolved
dependency-tree check confirmed that the default shared graph contains neither
the optional chemistry engine nor GPUI/WebView engines. Four CPU-rendered PNGs
(opposite alanine wedges, cis/trans difluoroethene) were visually inspected.
No actual window, live SSH, external chemistry process or full suite was run.

### Native CTfile isotopes and generated diagrams

MOL/SDF previews now resolve V2000 relative isotope fields with the same native
Rust chemistry library used for SMILES. The reference mass follows the
[legacy reader's most-common-isotope convention](https://github.com/rdkit/rdkit/blob/master/Code/GraphMol/FileParsers/MolFileParser.cpp),
not rounded average atomic weight (for example, Cu +1 becomes 64Cu and Br +2
becomes 81Br). An explicit M ISO block retains precedence over old atom fields.
D/T offsets are interpreted relative to hydrogen's reference mass; an invalid
negative/zero result retains the omitted-label notice. Source coordinates,
bond orders and the raw offset remain unchanged by isotope interpretation.
The existing pinned core package supplies the isotope table directly, so this
linear lookup also works beside query annotations without interpreting them.

An ordinary MOL/SDF whose coordinates are three-dimensional or collapsed now
gets a separately generated native 2D chemical diagram. The unchanged source
atoms, coordinates, bonds and bond orders are retained in `Geometry`; All atoms
uses these original values, including double/triple/aromatic bond orders.
Existing usable 2D diagrams keep their supplied layout and directed marks.
Completely unconnected atoms use a linear display-grid placement, avoiding
expensive general graph layout for large ion lists; their labels and notices
remain the parsed source values. This is display spacing, not simulated geometry.
The diagram caption distinguishes generated coordinates from the original
ones. Native 3D stereochemistry is projected to directed wedges, while existing
omission notices for unrepresented stereochemistry remain visible. Enhanced
group labels and their notice handling are covered in the follow-up below.

The shared native projection boundary now serves both SMILES and CTfile input
(`molecules/native_chemistry.rs`). The complete first CTAB is isolated before
native parsing, capped at 512 KiB, 2,000 atoms and 6,000 bonds; later SD data and
records cannot change that diagram. The format switches to V3000 for generated
bonded models beyond the V2000 atom/bond count range. Explicit H rows are retained;
no graph normalization is accepted if it changes atom identity, charge,
isotope, mapping, connectivity or non-aromatic bond order. Geometry is installed
only after all checks. Failed/oversized/unsupported generation keeps original
coordinates with a visible 2D-unavailable notice. Query formats still need their
own native representation; they are not reduced to concrete molecules here.

The [CTfile specification](https://discover.3ds.com/sites/default/files/2020-08/biovia_ctfileformats_2020.pdf)
marks the old V2000 atom parity field as ignored on reading. This change does
not invent wedges from that field. Native layout uses the library's source
stereochemistry interpretation; raw source remains available throughout.

Manual acceptance: compare a tetrahedral 3D MOL and its mirror in Chemical
diagram and All atoms; verify original Z coordinates and double bonds survive
mode changes. Repeat with zero coordinates, an ordinary V3000 file, relative
Cu/Br isotopes, M ISO overrides and an invalid-valence input. Check both local
and fetched SSH files, source selection, pan/zoom and mode captions. No WebView
or additional runtime/package was introduced. Actual-window and cross-platform
acceptance remains open.

Verification on Windows (2026-12-05): 94 targeted tests passed (77 shared
molecular tests, fourteen native reader/label tests, one scientific source
selection check and two translation checks), plus 60 default-headless molecular
regressions. Final shared and GPUI `cargo check --locked`, default dependency
isolation, scoped formatting and diff checks passed. Two CPU-rendered PNGs
(generated tetrahedral diagram and original 3D coordinates) were visually
inspected. No actual window, live SSH or full suite was run.

### Native aromatic CTfile hydrogen counts

The legacy worker calls RDKit `get_mol` and `get_svg` on the molecular input
(`ui/vendor-src/rdkit-worker.mjs`). RDKit's
[sanitization rules](https://www.rdkit.org/docs/RDKit_Book.html#molecular-sanitization)
include valence calculation and aromatic heteroatom hydrogen adjustment. The
native reader now uses the already optional, pinned COSMolKit engine to resolve
missing hydrogen counts in valid aromatic MOL/SDF graphs. This applies both to
supplied 2D diagrams and generated diagrams; no new chemistry runtime or
WebView is introduced.

The first complete CTAB remains bounded to 512 KiB, 2,000 atoms and 6,000 bonds.
Before accepting counts, the reader verifies atom order, elements, charge,
isotope, mapping, radical electrons, endpoints and bond identity. Only aromatic
versus Kekule bond representations may differ in the checked engine model;
source bond orders and geometry never change. Counts combine atom-stored and
implicit hydrogens, excluding separate H vertices. Existing explicit/resolved
counts take priority. All pending counts install together after validation.

Query/unknown annotations, dummy atoms, invalid valences, unsanitizable aromatic
rings, changed identities and oversized input retain the unresolved-count
notice. A generic aromatic five-membered N ring with insufficient hydrogenation
information is not guessed. All atoms keeps its label-omission notice. Later
SD records cannot supply chemistry to the first molecule. Default headless
builds keep the previous structural rules and do not gain the optional engine.

Manual acceptance: open the authored
`crates/wisp-app/tests/fixtures/molecules/aromatic-pyridinium-v3000.mol` locally
and from an SSH preview. Confirm the 15N, H and positive-charge label, original
coordinates, pan/zoom, source selection and Diagram/All atoms notices. Compare
a pyridine, furan, thiophene, an explicit H vertex and a query/invalid aromatic
ring. Native-window, real-SSH and macOS/Linux acceptance remain open. Enhanced
stereo and verified square-planar configurations are addressed below; other
incomplete non-tetrahedral depiction and richer query/topology remain open.

Verification on Windows (2026-12-05): 83 shared molecular parser/renderer tests
and 15 GPUI reader/notice tests passed, plus seven structural hydrogen tests in
the default headless configuration. The new cases cover V2000/V3000 aromatic
heteroatoms, isotope/charge/valence labels, explicit H vertices, identity changes,
queries, invalid rings, input bounds, generated layouts and first-record isolation.
The 320/640-pixel native PNG fixtures were visually inspected. GPUI
`cargo check --locked`, scoped formatting and `git diff --check` passed.
No app window, real SSH/WSL host, external chemistry process or full suite ran.

### Native enhanced stereochemistry

An offline comparison used the checked-in legacy RDKit 2025.03.4 assets with
the worker's actual default `get_mol` / `get_svg(400, 300)` calls. Plain,
AND-group and OR-group versions of `C[C@H](O)[C@@H](C)F` produced distinct
drawings. Group semantics therefore belong to product parity; treating a CX
suffix as a molecule name discarded meaningful information.

The shared native model now retains V3000 `STEABS`, `STERACn` and `STERELn`
collections, and CXSMILES `a:`, `&n:` and `on:` fields. Atom IDs map to source
atom indices; repeated records may extend the same group. Group numbers and
membership survive native 2D layout generation. Each member receives an ABS,
ANDn or ORn label alongside its directed bond marks. The bilingual GPUI legend
explains the [enhanced-stereo meanings](https://www.rdkit.org/docs/RDKit_Book.html#support-for-enhanced-stereochemistry):
ABS specifies a configuration, AND represents a mixture and OR one unknown
configuration; numbers distinguish independent groups. Local and SSH readers
use the same model and renderer. This adds no WebView or runtime dependency.

The pinned native chemistry reader incorrectly treats V3000 collection members
as consecutive indices when source atom IDs are sparse. Layout input therefore
keeps the validated physical graph/mark lines but omits the collection blocks;
the shared source model remains authoritative for every group and member.
Continuation records are handled by the same V3000 reader. The layout engine
cannot renumber or replace these groups, and missing member configurations
remain disclosed after generation.

CX group fields are bounded to 32 KiB and 300 atoms/groups, within the existing
SMILES limits. Zero-numbered CX groups and empty CX blocks are accepted.
V3000 enhanced groups have at most 2,000 total members, matching the native
diagram atom limit; larger group annotations fall back to source text.
Out-of-range/duplicate members, overlapping groups, malformed fields and
unrepresented CX extensions fall back to source text. V3000 group numbers
remain positive. Unsupported CX query/polymer labels and other unrepresented extensions are
an explicit gap. The diagram keeps a stereochemistry omission notice when a
group member lacks a directed configuration; All atoms always retains the
notice because the spatial view does not draw chemical labels. Native layout
recomputes this notice after installing validated marks.

Manual acceptance: open
`crates/wisp-app/tests/fixtures/molecules/enhanced-stereo-v3000.mol` locally
and through SSH, then compare `STERAC1`, `STEREL1` and `STEABS` variants.
Check both member labels, wedges, pan/zoom, the translated legend and the
Diagram/All atoms/source switches. Repeat with the corresponding CXSMILES,
multiple independent groups and a member with no specified configuration.
Actual-window, real-SSH and macOS/Linux acceptance remains pending.
Square-planar stereochemistry is covered below. Other incompletely expressed
non-tetrahedral configurations and full query/extended-topology depiction
remain gaps; embedded browser rendering is not a fallback.

Verification on Windows (2026-12-05): 93 shared molecular tests, 16 GPUI
reader/notice tests, three translation checks and seven enhanced-stereo tests
in the default headless configuration passed. Cases cover source atom IDs,
independent/repeated groups, malformed/unsupported CX fields, missing stereo,
group bounds, continuation records, generated 3D-to-2D layouts and invalid
renderer inputs. Native 320/640-pixel PNGs were visually inspected. GPUI
`cargo check --locked`, scoped formatting and `git diff --check` passed.
No actual window, real SSH/WSL host or full suite ran. The only legacy-engine
execution was the offline reference comparison, not a product dependency.

### Native square-planar stereochemistry

The existing native layout already positioned the four explicit ligands of
SMILES `@SP1`, `@SP2` and `@SP3` correctly, but the preview indiscriminately
reported that non-tetrahedral stereochemistry was missing. The shared reader
now retains each source atom's stereochemical class and permutation. After
validating generated atom/bond identity, it checks every square-planar ligand
pair against the perceived source permutation: trans pairs must be opposite,
and cis pairs perpendicular (cosine tolerance 0.035). Only complete centres
with four explicit single- or coordinate-bonded ligands and no implicit H are counted as
depicted. GPUI explains the verified centres in English/Chinese and clears
their inappropriate omission notice. All atoms still carries that notice.
Explicit H vertices, duplicate ligands and multiple/mixed tetrahedral centres
are supported. Tilted 3D MOL/SDF input can also produce a verified separate 2D
diagram while All atoms preserves the exact source coordinates and bonds.

The three SP reference cases match the checked-in legacy RDKit 2025.03.4
worker's default drawings. The offline comparison also showed that
`S[As@TB1](F)(Cl)(Br)N` / `@TB2` have identical default SVGs, as do
`O[Co@OH1](Cl)(C)(N)(F)P` / `@OH2`; the native engine produces the same
respective layouts. Thus those drawings alone do not establish complete
three-dimensional chirality. This agrees with RDKit's documented
[non-tetrahedral depiction limitations](https://www.rdkit.org/docs/RDKit_Book.html#support-for-non-tetrahedral-atomic-stereochemistry).
The native preview retains omission notices for TB/OH/allene classes, missing
or implicit square-planar ligands, over-coordination, failed validation and
distorted geometry. Dative/coordinate-bond input is covered below.
No new dependency, WebView, runtime script or external chemistry process
is used by the preview.

Manual acceptance: open `crates/wisp-app/tests/fixtures/molecules/square-planar.smi`
locally and through SSH, replace `SP1` with `SP2`/`SP3`, and confirm the three
trans-pair arrangements plus isotope/mapping labels. Open `square-planar-3d.mol`
from the same directory and compare Diagram/All atoms/source views. Check the
bilingual caption, pan/zoom, incomplete-ligand notices and source selection.
Actual-window, real-SSH and macOS/Linux acceptance remains pending.

Verification of the square-planar follow-up on Windows (2026-12-05): 99 shared
molecular tests, 17 GPUI reader/notice tests, two translation checks and ten
SMILES parser tests in the default headless configuration passed. Native
SP1/SP2/SP3 PNGs were visually inspected at 320/640-pixel preview sizes.
GPUI `cargo check --locked`, scoped formatting and `git diff --check` passed.
No actual window, real SSH/WSL host or full suite ran; the legacy-engine
reference comparison used only the already checked-in assets offline.

### Native coordinate bonds

The legacy worker accepts SMILES `->`/`<-` and MOL/SDF type-9 bonds, including
the widely used nonstandard V2000 encoding. An offline comparison with its
checked-in RDKit 2025.03.4 assets confirmed direction-sensitive drawings and
different default SVGs for cisplatin and transplatin. RDKit documents the
[directed valence rule](https://www.rdkit.org/docs/RDKit_Book.html#dative-bonds):
the donor does not gain covalent valence, while the acceptor gains one.

The shared native model now stores type 9 with endpoints ordered donor to
acceptor. SMILES atoms, branches and ring closures normalize arrow direction
without reordering atoms. Closing-ring arrows are interpreted from the closing
endpoint; contradictory declarations fall back to source text instead of
silently selecting one. V2000/V3000 accept type 9 only without incompatible
stereo marks; sparse atom IDs, first-record isolation and existing bounds are
preserved. Unsupported query, hydrogen and zero-order bond kinds remain gaps.
CX coordinate-bond annotations are supported as described below.

Hydrogen inference applies the donor/acceptor contribution separately and
excludes coordinate edges from covalent aromatic-ring detection. NH3 ligands
therefore stay NH3 when they donate to a metal. Native layout and aromatic-H
refinement validate coordinate-edge direction as well as identity/order before
installing anything. Incoming coordinate ligands can participate in verified
square-planar arrangements, so cisplatin/transplatin retain their distinct
chloride relationships. Ordinary source bonds are never silently normalized
into coordinate bonds by the projection boundary.

Both the 2D diagram and spatial renderer draw arrows towards the acceptor. The
diagram clips them outside chemical labels; spatial arrowheads share the
existing depth buffer and use the original spatial bonds after 2D generation.
A bilingual diagram caption explains the arrow direction. Local and SSH
previews use the same Rust path. No WebView, new dependency or runtime chemistry
process is introduced.

Manual acceptance: open `cisplatin-dative.smi`,
`cisplatin-dative-v3000.mol` and `dative-v2000.mol` in
`crates/wisp-app/tests/fixtures/molecules/`, locally and via SSH. Compare SP1
and SP2, reverse a simple N/Cu arrow, and inspect NH3/NH2 labels, Diagram/All
atoms, pan/zoom and source selection. Try incomplete/conflicting arrows and
truncated source input. Actual-window, real-SSH and macOS/Linux acceptance
remains pending.

Verification of the coordinate-bond follow-up on Windows (2026-12-05): 109
shared molecular tests, 18 GPUI reader/notice tests and two translation checks
passed. The dative cases also passed in the default headless configuration
(seven tests) and the SVG-only configuration without the native chemistry
engine (eight tests). Coverage includes arrow/ring direction, malformed and
conflicting syntax, sparse IDs, both CTfile versions, donor/acceptor hydrogen
counts, cis/trans arrangements, rejected reversed projections and original
spatial geometry. Narrow/wide diagram PNGs and the spatial arrow image were
visually inspected. GPUI `cargo check --locked`, scoped formatting and
`git diff --check` passed. No app window, real SSH/WSL host or full suite ran.

### Native CXSMILES coordinate bonds

The native SMILES reader now accepts `C:donor.bond` entries alongside enhanced
stereo fields. Both indices are zero based; bond indices follow SMILES encounter
order, including a ring bond when its closing number is read. They are not the
chemistry engine's final bond-array offsets. This follows the
[CXSMILES coordinate-bond format](https://docs.chemaxon.com/latest/formats_chemaxon-extended-smiles-and-smarts-cxsmiles-and-cxsmarts.html).
An offline comparison with the legacy worker's checked-in RDKit assets verified
ordinary bonds, ring closures and a subsequent bond with a different source
index. No legacy runtime is added to GPUI.

The shared parser verifies every index, endpoint and original bond type before
hydrogen inference or layout. A coordinate entry replaces a single bond, or
repeats an already matching arrow. Identical repeats are accepted; conflicting
donors, incompatible multiple bonds, malformed/out-of-range pairs and unsupported
fields keep source-text fallback. This is intentionally stricter than the
legacy reader's last-entry-wins handling of conflicts. The existing token,
atom and bond limits still apply; CX fields are limited to 32 KiB and at most
900 coordinate entries. Only normalized, validated `C:` pairs reach native
layout. Original names, first-record identity, atom order, explicit hydrogens
and enhanced-stereo membership stay authoritative.

Local and SSH previews use the same parser, diagram/spatial arrows and translated
direction caption. CX coordinate syntax and equivalent explicit-arrow SMILES
produce identical native geometry and PNGs, including the distinct SP1/SP2
platinum arrangements. Default headless builds also retain the directed graph
and valence-aware H labels without enabling the optional chemistry dependency.
CX query/polymer labels, hydrogen/zero-order bonds and other
unrepresented extensions remain explicit native gaps.

Manual acceptance: open `cisplatin-cx.smi` from
`crates/wisp-app/tests/fixtures/molecules/`, locally and through SSH. Compare
`cisplatin-dative.smi`, switch Diagram/All atoms/source, and inspect arrows, NH3
labels, square-planar status and the record name. Compare
`N1CC1[Cu] |C:0.2|` with `N1CC1[Cu] |C:2.3|`; malformed
`N1CC1[Cu] |C:0.3|` must remain source text. Actual-window, real-SSH and
macOS/Linux acceptance remains pending.

Verification on Windows (2026-12-05): 114 shared molecular tests with native
chemistry/SVG, 19 GPUI reader/notice tests and 15 default-headless SMILES tests
passed. Tests cover source-index order, reused/percent ring numbers, multiple
closures, duplicate/conflicting declarations, malformed/bounded pairs, mixed
stereo groups, both arrow directions and cis/trans platinum complexes. Native
CX and explicit-arrow PNGs match at 320/640 pixels in both views; narrow/wide
diagrams and the spatial image were inspected. GPUI `cargo check --locked`,
scoped formatting and `git diff --check` passed. No app window, real SSH/WSL
host or full suite ran.

### Native CXSMILES atomic coordinates

The native reader now accepts CX `(x,y,z;...)` coordinates together with
coordinate-bond and enhanced-stereo fields. The
[CX coordinate format](https://docs.chemaxon.com/latest/formats_chemaxon-extended-smiles-and-smarts-cxsmiles-and-cxsmarts.html)
uses source atom order and treats omitted values as zero. The checked-in legacy
worker was compared offline: it retains supplied 2D geometry, fills missing
rows with zeros and uses the first conformer when several blocks occur. The
shared Rust parser follows those rules and validates later blocks without
letting them replace the first geometry or molecule identity.

Usable planar coordinates retain their original values at the shared model's
floating-point precision. Native chemistry supplies tetrahedral wedges and
checks square-planar ligand arrangements without replacing the supplied layout.
For 3D or collapsed input, a separate generated Chemical diagram is available;
All atoms retains the exact shared source coordinates, bond order and dative
direction. The existing bilingual generated-layout caption explains the two
views. Native generation failure preserves the original geometry and shows the
existing diagnostic. Default headless builds retain source coordinates without
enabling the chemistry engine; unavailable diagrams remain disclosed.

Source coordinates take precedence for display. A double-bond stereo omission
notice clears only when explicit stereo references agree with the drawn
geometry. Conflicting and collinear arrangements retain the notice, including
conjugated chains where simply counting slash markers could hide a conflict.
The generated MOL projection uses explicit geometry selection, so the presence
of a source 3D conformer cannot accidentally replace its new 2D diagram.

Coordinates remain within the existing 32 KiB CX-field limit and 300-atom
SMILES limit, with at most one row per source atom in each conformer and finite
components no larger than one million in magnitude. Extra dimensions/rows,
unbalanced/nested blocks, non-finite values and unknown fields fall back to
source text; later conformers do not exempt malformed input. Native layout
receives only normalized supported fields, capped at 64 KiB with the base token.
No new package, process or WebView is introduced. CX query/polymer labels and other
unrepresented extensions remain native gaps.

Manual acceptance: open `cx-coordinates-planar.smi` and
`cx-coordinates-spatial.smi` in `crates/wisp-app/tests/fixtures/molecules/`,
locally and through SSH. Check the supplied orientation, NH3 arrows and verified
square-planar status; switch Diagram/All atoms/source and confirm the tilted
input keeps its depth. Compare `F/C=C/F |(0,1,;0,0,;1,0,;1,1,)|` with
`F/C=C\\F` using the same coordinates: only the consistent configuration clears
the omitted-stereo notice. Try a missing row, multiple conformers, NaN and an
unclosed block. Native-window, real-SSH and macOS/Linux acceptance remains open.

Verification on Windows (2026-12-05): 121 shared molecular tests with native
chemistry/SVG, 20 GPUI reader/notice tests and 18 default-headless SMILES tests
passed. Coverage includes first-conformer isolation, omitted values/rows,
floating-point precision, malformed and oversized input, mixed CX fields,
source-layout wedges, double-bond conflicts/collinearity/conjugation, separate
3D/collapsed diagrams and exact original-space rendering. Narrow/wide native
diagram PNGs and the spatial image were inspected. GPUI `cargo check --locked`,
scoped formatting and `git diff --check` passed. No app window, real SSH/WSL
host or full suite ran.

### Native CXSMILES atom labels

CX `$label;...$` fields now supply native display aliases without changing
source element identity, isotope, charge, hydrogen count, atom maps or bonds.
An offline audit of the checked-in RDKit 2025.03.4 worker confirmed that aliases
replace the complete chemical label. `$_AV:value;...$` fields are separate
metadata and do not affect the legacy default drawing. GPUI retains these
values with an annotation-omission notice and Show as text; it does not invent
a new numeric annotation in the diagram.

The shared reader uses source atom order, preserves empty slots, and applies
repeated fields only at nonempty slots. Decimal numeric character references
follow the [CX escaping rules](https://docs.chemaxon.com/latest/formats_chemaxon-extended-smiles-and-smarts-cxsmiles-and-cxsmarts.html).
Decoded dollar signs, semicolons and pipes are literal text; commas, parentheses
and colons inside dollar blocks cannot become geometry or group delimiters.
Aliases/values coexist with coordinates, coordinate bonds and enhanced stereo.
Only structural fields reach the native chemistry engine, so layout and source
chemical data remain identical to the unlabelled molecule.

The native diagram renders aliases, including bounded `sub`/`sup` runs, with
its existing text pipeline. Unknown/unbalanced markup stays escaped literal
text. Fit reserves space for wider labels, and bounded label scaling keeps long
text within the preview. A bilingual caption explains that custom labels replace
chemical symbols. All atoms keeps the underlying elemental geometry and its
chemical-information omission notice. This adds no WebView or dependency.

Each decoded alias/value is limited to 256 UTF-8 bytes, without control
characters. CX retains its 32 KiB block limit and at most one slot per source
atom; externally constructed renderer inputs also enforce a 32 KiB total text
limit. Invalid entities, missing delimiters and extra atom slots fall back to
source text. Reserved query/polymer and attachment labels (`star_e`, `Q_e`,
`QH_p`, `AH_p`, `X_p`, `XH_p`, `M_p`, `MH_p`, `Pol_p`, `Mod_p`, `_AP1`, `_AP2`)
remain unsupported because they carry semantics beyond a display alias.
Other unrepresented CX extensions remain native gaps. V2000 alias/value
metadata is handled separately, as described below.

Manual acceptance: open `cx-atom-labels.smi` in
`crates/wisp-app/tests/fixtures/molecules/`, locally and through SSH. Check
`N` with the `donor` subscript, the centre superscript, its wedge/AND1 label and
the translated explanation. Use Show as text to inspect the underlying isotope,
charge, H count, map and value; All atoms must remain the same elemental model.
Try a Unicode alias, an escaped semicolon, a repeated nonempty field, a long
label and a reserved query label. Native-window, real-SSH and macOS/Linux
acceptance remains pending.

Verification of the CX atom-label follow-up on Windows (2026-12-05): 128 shared
molecular tests, 21 GPUI reader/notice tests and two translation-table checks
passed. The default headless SMILES tests (21) and SVG-only label tests without
the chemistry engine (six) also passed. Coverage includes numeric escapes,
Unicode, mixed/repeated fields, invalid/bounded text, source chemical identity,
literal markup, superscripts/subscripts, hidden atom values, unchanged spatial
geometry and long-label pixel bounds. Native label PNGs at 320/640 pixels were
visually inspected. GPUI `cargo check --locked`, scoped formatting and
`git diff --check` passed. No app window, real SSH/WSL host or full suite ran.

### Native V2000 atom metadata

MOL/SDF files containing V2000 `A` (alias) and `V` (value) records now open in
the native preview instead of falling back to text. The shared reader retains
these records separately from CX display aliases and the chemical element,
charge, isotope, map and hydrogen fields. An offline audit against the checked-in
RDKit 2025.03.4 worker confirmed that the legacy default drawing does not render
these properties. The native drawing therefore keeps its chemical labels,
with the existing annotation-omission notice and Show as text for the metadata.
This adds no WebView or dependency.

Alias payloads occupy the next physical line; values occupy the rest of their
record. Literal Unicode, spaces and markup are preserved, without CX entity
decoding or markup execution. Repeated records use the last value, including
an empty record clearing an earlier one. Each text value is bounded to 256
UTF-8 bytes without control characters; all alias/value source records together
are bounded to 32 KiB. Invalid atom indices, malformed headers, oversized text,
missing payloads and record separators in alias payloads keep source fallback.
`M  END` is valid alias text: both the shared parser and the native layout input
scan consume it as payload and require a later real terminator. An incomplete
first SDF molecule cannot borrow an alias from the next record.

Metadata alone no longer sets the unsupported-query flag. Valid aromatic
hydrogen refinement remains available, while the omission notice remains in
both diagram and spatial views. Usable source coordinates and generated 2D
layouts retain their previous behavior; All atoms preserves original 3D data.
Other query atom types, S-groups and unsupported CTfile topology remain gaps;
basic query symbols are covered by the following native follow-up.

Manual acceptance: open `atom-metadata-v2000.mol` under
`crates/wisp-app/tests/fixtures/molecules/` locally and through SSH. Compare its
diagram and All atoms view with `tetrahedral-3d.mol`; the geometry and chemical
labels should match. Check the omission notice and Show as text, including the
alias named `M  END`. Repeat with LF/CRLF, repeated/empty records and a malformed
first record. Native-window, real-SSH and macOS/Linux acceptance remains pending.

Verification on Windows (2026-12-05): 134 shared molecular tests and 22 GPUI
reader/notice tests passed. Eight default-headless V2000 tests and four SVG-only
metadata tests also passed. Coverage includes literal/empty/repeated records,
invalid indices and text budgets, first-record boundaries, native aromatic H
refinement, original geometry and byte-identical diagram/spatial PNGs at 320/640
pixels. GPUI `cargo check --locked`, scoped formatting and `git diff --check`
passed. No app window, real remote host or full suite ran.

### Native wildcard and query atoms

V2000/V3000 MOL/SDF previews now retain `*`, `A`, `Q` and unnumbered `R` as
typed query atoms. Their chemical labels remain distinct: unspecified atom,
non-hydrogen atom, heteroatom (excluding carbon/hydrogen), and the unspecified
`R` label. They never become carbon or another element. The native V3000
writer's exact quoted equivalents `NOT [H]`, `NOT [C,H]` and `NOT [H,C]` are
also accepted and shown as `A`/`Q`. Numbered R-group usages and element-list
queries, alternative-order bonds and ring/chain constraints are covered below.
R-group definitions/logic, templates and S-groups remain source-text gaps.

This follows the [CTfile atom vocabulary](https://discover.3ds.com/sites/default/files/2020-08/biovia_ctfileformats_2020.pdf).
An offline comparison with the checked-in RDKit 2025.03.4 worker confirmed the
four distinct labels and their predicates. Query hydrogen counts stay unknown,
even with an ordinary valence field; isotope, charge, atom-map and alias/value
metadata remain independent. Annotation notices and Show as text remain
available, especially in the spatial view where spheres cannot encode queries.

The existing optional Rust chemistry dependency now enables query IO. Its
query graph remains separate from a concrete molecule. A detached copy with
the same atom/bond predicates generates 2D coordinates, and projection checks
the source query identity before installing any result. Only `*`/unnumbered
`R` may substitute for one another in generated output; source symbols remain
unchanged. Original 3D/collapsed coordinates remain in All atoms. Query layouts
from 3D input retain a stereochemistry-omission notice instead of claiming full
stereochemical validation. Existing size/work limits and first-record isolation
still apply. The optional feature remains outside default headless builds;
both workspace lockfiles retain the same chemistry-library versions.

This also fixes native layout for ordinary SMILES wildcard atoms, already
accepted by the shared parser: the layout writer's dummy symbol no longer
causes fallback to approximate geometry. Explicit isotope/map fields and
tetrahedral marks around the wildcard survive projection. The wildcard's
explicit/default hydrogen counts follow
[OpenSMILES](https://opensmiles.org/opensmiles.html), separately from CTfile
query hydrogen constraints. No WebView is introduced.

Manual acceptance: open `query-atoms-v2000.mol` and `query-atoms-v3000.mol`
under `crates/wisp-app/tests/fixtures/molecules/`, locally and through SSH.
Check all four labels, pan/zoom, omission notices, original All atoms geometry
and Show as text. Open `*[C@H](F)Cl` and its opposite stereoisomer as SMILES;
the diagrams should have directed stereo marks without an approximate-layout
notice. Native-window, real-SSH and macOS/Linux acceptance remains pending.

Verification on Windows (2026-12-05): 141 shared molecular tests, 23 GPUI
reader/notice tests, three default-headless query tests and four SVG-only query
tests passed. Coverage includes sparse IDs, literal symbols and their exact
equivalents, ordinary valence refusal on queries, source isotope/maps, unknown
H counts, native wildcard stereo, query predicate changes, 3D/collapsed layouts,
original-space preservation and distinct native pixels at 320/640 widths. Both
PNG sizes were visually inspected. GPUI `cargo check --locked`, scoped
formatting and `git diff --check` passed. Dependency-tree checks confirm that
default `wisp-app` includes neither GPUI nor chemistry, and GPUI includes no
Tauri/Wry/WebView2/WebKit2GTK host. No app window, real remote host or full suite
ran.

### Native R-group usage labels

MOL/SDF previews now retain `R#` usage atoms and positive `R7`-style labels.
V2000 `M  RGP` records supply usage numbers from 1 to 32; V3000 `RGROUPS`
lists retain every positive member and sparse source atom IDs. The interpretation
follows the [CTfile R-group usage fields](https://discover.3ds.com/sites/default/files/2020-08/biovia_ctfileformats_2020.pdf).
Numbers are stored separately from isotope masses and drawn as subscripts;
multiple memberships appear as separate comma-delimited labels. Unknown `R#`
sites retain that label and do not acquire an elemental identity or hydrogen count.

The existing native chemistry library generates missing/3D diagrams while the
original geometry remains available in All atoms. Its writer can keep only the
last usage number, and bare `R7` input can encode 7 in a dummy isotope field.
The projection checks the matching usage number before accepting coordinates,
retains the complete source membership list and never copies that synthetic mass.
Explicit source masses, graph identity and directed bonds keep their existing
validation; failures leave the original geometry and a notice. An offline audit
of the bundled legacy worker confirmed its last-member display and dummy-isotope
encoding; the native display exposes all saved memberships without inventing mass.

V3000 lists are bounded to 64 members and 256 display-text bytes per atom.
Malformed counts/IDs, nonpositive numbers, conflicting duplicate fields and
R-group properties on elemental atoms are refused. V2000 RGP metadata does not
reset an atom-block charge. These are usage labels only: RGfile substituent
definitions, attachment/occurrence logic, query matching and template expansion
remain unsupported. No new package, WebView or external chemistry runtime is used.

Manual acceptance remains pending: open `rgroup-v2000.mol` and
`rgroup-v3000.mol` locally and over SSH; verify single/multiple usage labels,
switch Chemical diagram/All atoms/source, pan/zoom, resize and reopen. Check
truncated input and an R-group definition block for the explicit source fallback.
Native Windows/macOS/Linux and real-SSH acceptance remain open; automated tests
use authored fixtures and CPU rendering only.

Verification on Windows (2026-12-05): 178 targeted checks passed: 147 shared
molecular regressions, 24 GPUI reader/notice checks, three default-headless
R-group cases and four SVG-only cases. GPUI `cargo check --locked`, scoped
formatting and diff checks passed. CPU PNGs at 320 and 640 pixels were visually
inspected; the spatial pixels are unchanged by usage-label metadata. No native
window, real host, provider or full workspace suite was run.

### Native element-list queries

MOL/SDF previews now display allowed-element lists such as `[C,N]` and excluded
lists such as `NOT [N,O]` using native chemical labels. V2000 `L` atoms accept
the old atom-list block and `M  ALS`; the latter supersedes the old list for
that atom. V3000 accepts bracket lists, including quoted negated lists, sparse
atom IDs and continued physical lines. Parsing follows the
[CTfile atom-list fields](https://discover.3ds.com/sites/default/files/2020-08/biovia_ctfileformats_2020.pdf).

Typed lists retain source member order and exclusion separately from elemental
identity. Hydrogen counts stay unknown, including single-member queries; charge,
isotope and atom-map fields retain their independent meanings. Generated native
2D layouts must preserve the member set and exclusion. Reordering and the exact
`A`/`Q` predicates are accepted, while changed/missing members or reversed exclusion
reject the entire projection without partially changing coordinates. All atoms
continues to use original spatial geometry. The labels do not implement query
matching, R-group definitions or template expansion. Alternative-order query
bonds are covered by the next follow-up.

The old V2000 block allows at most five members, `M  ALS` at most sixteen, and
V3000 at most 64 members/256 text bytes per atom. Empty, unknown-element, truncated,
out-of-range, conflicting duplicate and cross-record inputs fail closed to source.
The renderer also validates externally constructed labels and reserves width for
list text. No dependency, WebView or external chemistry runtime was added.

Manual acceptance remains pending: open `atom-list-v2000.mol` and
`atom-list-v3000.mol` locally and over SSH, verify allow/exclude/single-member
labels, switch Chemical diagram/All atoms/source, pan/zoom and resize. Remove an
ALS record or truncate the read and verify source fallback. Native-window,
real-SSH and macOS/Linux acceptance remain open; automated checks use authored
fixtures and CPU rendering only.

Verification on Windows (2026-12-05): 192 targeted checks passed across 156 shared
molecular cases, 25 GPUI reader/notice cases, five default-headless list cases and
six SVG-only list cases. A PNG boundary assertion initially counted the opaque
white background; after correcting it to detect drawn pixels, all nine targeted
native-list cases passed. GPUI `cargo check --locked`, scoped formatting and diff
checks passed. Native PNGs at 320 and 640 pixels were visually inspected, and
query metadata leaves spatial pixels unchanged. No app window, real host,
external chemistry runtime or full workspace suite was run.

### Native query-bond alternatives

V2000/V3000 MOL/SDF previews now retain query bond types 5 (single or double),
6 (single or aromatic), 7 (double or aromatic) and 8 (any order), following the
[CTfile bond-type fields](https://discover.3ds.com/sites/default/files/2020-08/biovia_ctfileformats_2020.pdf).
The shared `BondQuery` interpretation supplies the same strokes to the native
chemical diagram and spatial depth renderer: grey split single/double/aromatic
lines for alternatives, and a grey dashed line for any order. An offline audit
of the checked-in legacy worker confirmed these distinct conventions. Both GPUI
views include an English/Chinese legend.

Query endpoints keep unknown inferred hydrogen counts, even with an ordinary
explicit valence. Unaffected atoms still resolve normally and explicit hydrogen
counts remain authoritative. The native query graph can generate missing/3D
diagrams without lowering queries to concrete molecules; projection checks every
bond's endpoints and exact predicate before accepting any coordinates. Source
coordinates and query types remain available in All atoms. Incompatible stereo
marks and malformed IDs/types are refused instead of inventing a definite bond.
Supplied 2D layouts retain their source geometry.

This adds depiction, not query matching. Ring/chain constraints and V3000
hydrogen bonds and multiple bond endpoints are covered by the following sections.
Extended topology remains native work. Other unsupported combined query properties may still
prevent a generated diagram; existing geometry and source remain available with notices.
No package, WebView, JavaScript renderer or external chemistry process was added.

Manual acceptance remains pending: open `query-bonds-v2000.mol` and
`query-bonds-v3000.mol` locally and over SSH; compare all four query strokes with
the ordinary control bond, inspect the legend in both languages, switch between
Chemical diagram/All atoms/source, pan/rotate/zoom and resize. Confirm query-site
H counts are omitted while the ordinary control retains its counts. Native
Windows/macOS/Linux and real-SSH acceptance remain open; automated checks use
authored fixtures, in-memory geometry and CPU rendering.

Verification on Windows (2026-12-05): 203 targeted checks passed: 164 shared
molecular regressions, 27 GPUI reader/notice checks, one Chinese-legend check,
five default-headless cases and six SVG-only cases. GPUI `cargo check --locked`,
scoped formatting and diff checks passed. Native diagram/spatial PNGs at 320 and
640 pixels were visually inspected. No app window, real remote host, provider
or full workspace suite was run.

### Native ring and chain bond constraints

V2000 bond topology fields and V3000 `TOPO` now retain typed ring/chain query
constraints separately from bond order. The interpretation follows the
[CTfile topology fields](https://discover.3ds.com/sites/default/files/2020-08/biovia_ctfileformats_2020.pdf).
Both native views draw a small hexagon for a ring constraint and linked circles
for a chain constraint, beside the bond. The source edges, order and coordinates
are unchanged. A translated legend identifies these as constraints; they do not
claim that Wisp inferred a cycle or add geometry to close an incomplete query.
An offline audit of the bundled legacy worker confirmed the two visual symbols.

The native chemistry writer loses the order alternative when it is combined
with an `IsInRing` predicate. The bounded layout adapter verifies that predicate
against the parsed source, removes only it from a detached query-graph copy,
and validates the generated atom identities, endpoints and exact orders before
accepting coordinates. It then retains the complete source topology vector.
Mismatched, missing or unsupported compound constraints reject the projection;
the general projection also compares topology by endpoint rather than output
row order. Both pure topology queries and combined order/topology queries can
generate 2D diagrams while All atoms retains original 3D coordinates.

Zero/absent topology stays unconstrained; invalid numeric values, duplicate
V3000 properties and atom-level `TOPO` fields are refused. Renderers validate
metadata length, and marker outlines are bounded. Ordinary valence/H labels
remain independent; uncertain order endpoints still omit inferred hydrogens.
This implements depiction, not query matching. V3000 hydrogen bonds and multiple
bond endpoints are covered below; R-group definitions and extended topology remain native work. No dependency,
WebView or external chemistry runtime was added.

Manual acceptance remains pending: open `bond-topology-v2000.mol` and
`bond-topology-v3000.mol` locally and over SSH, compare ring/chain markers and
candidate-order strokes, switch Chemical diagram/All atoms/source, resize and
pan/rotate/zoom. Inspect the English/Chinese legend and confirm the acyclic
source still has five edges. Native-window, real-SSH and macOS/Linux acceptance
remain open; automated checks use authored fixtures and CPU rendering.

Verification on Windows (2026-12-05): 211 targeted checks passed: 172 shared
molecular regressions, 29 GPUI reader/notice cases, one Chinese-legend case,
four default-headless cases and five SVG-only cases. GPUI `cargo check --locked`,
scoped formatting and diff checks passed. Native diagram/spatial PNGs were
visually inspected at 320 and 640 pixels. No app window, real host, provider
or full workspace suite was run.

### Native hydrogen bonds

V3000 MOL/SDF hydrogen bonds (type 10) now retain their non-covalent identity
through parsing, native 2D layout and both GPUI views. The chemical diagram
and spatial renderer draw blue dots with an English/Chinese legend. `DISP=HBOND1`
and `DISP=HBOND2` retain their source options separately from bond order and use
the same dotted depiction as the default option, matching an offline audit of
the bundled legacy worker. The accepted fields follow the
[CTfile bond type and display options](https://discover.3ds.com/sites/default/files/2020-08/biovia_ctfileformats_2020.pdf).

Hydrogen bonds contribute neither covalent valence nor ring closure to hydrogen
inference. Explicit hydrogen counts still take priority. A generated diagram
uses V3000 output even for small molecules, avoiding the native writer's V2000
loss of this type. Projection checks exact bond types and conflicting display
options before accepting coordinates; omitted writer options leave the source
metadata intact. Original spatial coordinates and hydrogen-bond edges remain
available in All atoms, including combined ring/chain constraints.

This displays recorded hydrogen bonds; it does not infer new bonds from spatial
proximity. Invalid or duplicated display options, hydrogen displays on covalent
bonds and incompatible stereo marks are refused. V2000 type 10, V2000 zero-bond
extensions, coordinate-bond `DISP` variants and extended topology remain gaps.
Multiple bond endpoints are covered below. There is no new dependency, WebView or external chemistry
runtime.

Manual acceptance remains pending: open `hydrogen-bonds-v3000.mol` locally and
over SSH, inspect the blue-dot legend in both languages, switch Chemical
diagram/All atoms/source, and pan/rotate/zoom at narrow and wide sizes. Confirm
each N/O pair retains NH3/OH2 counts and the original spatial arrangement.
Native-window, real-SSH and macOS/Linux acceptance remain open; automated checks
use authored fixtures, in-memory parsing and CPU rendering.

Verification on Windows (2026-12-05): 220 targeted checks passed: 179 shared
molecular regressions, 31 GPUI reader/notice cases, one Chinese-legend case,
four default-headless cases and five SVG-only cases. Two earlier refusal tests
still used newly supported type 10 as invalid input; they now use unsupported
type 11, and the shared regressions passed again. GPUI `cargo check --locked`,
scoped formatting/diff checks and the no-WebView dependency check passed.
Native diagram/spatial PNGs were visually inspected at 320 and 640 pixels.
No app window, real host, provider or full workspace suite was run.

### Native multiple bond endpoints

V3000 `ENDPTS` lists and `ATTACH=ALL`/`ANY` now have a shared typed representation
and native previews. The distinction follows the
[CTfile multiple-endpoint fields](https://discover.3ds.com/sites/default/files/2020-08/biovia_ctfileformats_2020.pdf):
ALL connects the full set; ANY represents a candidate endpoint. Both native
views mark the listed atoms and show thin guides from the source bond's midpoint.
Solid teal guides identify ALL, while dashed amber guides identify ANY; the
chemical diagram also prints the mode beside the carrier bond. The English/
Chinese legend explains that these guides annotate the bond without adding
chemical edges. Source bond types, dative direction and placeholder atoms remain
intact. This is an annotation view, not query enumeration or haptic-bond expansion.

The pinned native engine retains endpoint lists as raw text while exporting
consecutive atom IDs. The layout adapter verifies each source list against the
typed metadata and normalizes only its endpoint references in the detached
engine input. Quoted atom lists, continued atom records and source IDs remain
unchanged there. The generated output must preserve endpoint membership and
ALL/ANY mode by carrier edge, independently of output bond order or endpoint-list
ordering. Missing, invented or changed groups reject the projection atomically.
Both concrete and query layouts, including ring/chain constraints, retain the
groups; All atoms always uses the original spatial geometry. Supplied valid
2D coordinates retain their original arrangement.

Multi-endpoint carriers do not close definite aromatic rings or contribute
ordinary covalent valence. Their carrier atoms and listed endpoints keep
unresolved inferred hydrogen counts, with the existing omission notice;
explicit counts remain authoritative and ordinary unaffected atoms still infer
normally. Native aromatic refinement does not override these unresolved counts.
Groups are sparse, sorted by source bond row and bounded to 128 per preview,
64 endpoints each and 4096 endpoints in total. Missing paired fields, empty or
duplicate members, unknown IDs/modes, duplicate keys and stereo-marked carrier
bonds are refused. These limits also apply to externally constructed renderer
models. Sgroups, R-group definitions and 3D constraint blocks remain native
gaps; single-atom link nodes are covered below. No package or WebView dependency
was added.

Manual acceptance remains pending: open `multi-attachment-v3000.mol` locally and
over SSH; inspect ALL/ANY labels, endpoint markers and the translated legend;
switch Chemical diagram/All atoms/source, resize, pan, rotate and zoom. Confirm
the source still has 11 atom rows and six bond rows, the ordinary methane
control retains CH4 and the original three-dimensional positions are restored
in All atoms. Native-window, real-SSH and macOS/Linux acceptance remain open;
automated checks use authored text, in-memory models and CPU PNGs.

Verification on Windows (2026-12-05): 233 targeted checks passed: 188 shared
molecular regressions, 33 GPUI reader/notice cases, one Chinese-legend case,
five default-headless cases and six SVG-only cases. GPUI `cargo check --locked`,
scoped formatting/diff checks and the no-WebView dependency check passed.
Source and generated diagram/spatial PNGs were visually inspected at 320 and
640 pixels; mode-label positioning was corrected after the first inspection.
No app window, real remote host, provider or full workspace suite was run.

### Native link-node repeat annotations

MOL/SDF previews now retain V2000 `M  LIN` and V3000 `LINKNODE` annotations
in a shared typed model. Purple brackets mark the boundary bonds and numeric
ranges identify the permitted repeat count in both Chemical diagram and All
atoms. A translated legend explains that the drawing shows one source copy,
including its substituents; it does not enumerate structures or synthesize
repeat units. Source atoms, edges, bond orders and three-dimensional coordinates
remain unchanged. Hydrogen counts still describe that source copy.

The fields follow the [CTfile link-atom specification](https://discover.3ds.com/sites/default/files/2020-08/biovia_ctfileformats_2020.pdf).
V2000 supports up to four entries per record, including multiple records, with
range 1 through the supplied maximum (at least 2). V3000 retains positive ordered
32-bit ranges and resolves sparse IDs and continued records. This preview
supports one repeated atom with one or two distinct, existing outside bond
endpoints, up to 128 link atoms. Zero V2000 endpoint slots remain unspecified;
they never create atoms or bonds. Repeated atoms, invalid ranges, missing or
duplicate endpoints, non-bonded boundaries and excess records are refused.
Attachment-point properties (`M  APO`/`ATTCHPT`) are covered below. General
multi-atom repeat groups, Sgroups, R-group definitions/templates and 3D constraints remain gaps;
files using those unsupported properties still fall back to source.

The pinned layout engine overwrites earlier V2000 LIN records. The adapter
therefore removes only link-node records from its detached input and restores
the complete validated source metadata after the unchanged base graph passes
atomic projection checks. Alias payloads, continued V3000 records, query bonds,
ring/chain constraints and multiple endpoint groups survive this path. Unexpected
engine annotations or graph changes reject the projection. Long numeric labels
have separate backgrounds below atom labels, so they cannot erase bonds at the
atom baseline. Spatial fitting reserves annotation space per atom without
shrinking ordinary structures. No dependency or WebView runtime was added.

Manual acceptance remains pending: open `link-nodes-v2000.mol` and
`link-nodes-v3000.mol` locally and over SSH. Check both link atoms, all boundary
brackets and the English/Chinese legend; switch diagram/All atoms/source,
resize, pan, zoom and rotate. Confirm the two V2000 rows survive generated
layout, the V3000 nitrogen retains its 2–3 range, all five atoms and four bonds
remain present, and All atoms restores the original z coordinates. Repeat with
a long range and a combined query/endpoint fixture. Native-window, real-SSH and
macOS/Linux acceptance remain open; automated checks use authored input and
CPU rendering only.

Verification on Windows (2026-12-05): 244 targeted checks passed: 197 shared
molecular regressions, 35 GPUI reader/notice cases, one Chinese-legend case,
five default-headless cases and six SVG-only cases. Source/generated and long-
range diagram/spatial PNGs were inspected at 320 and 640 pixels. The pixel
regression verifies that long annotations leave every source bond visible.
GPUI `cargo check --locked`, scoped formatting/diff checks and native/headless
dependency-boundary checks passed. No app window, real remote host, provider
or full suite was run.

### Native R-group attachment points

Native MOL/SDF previews now retain R-group member attachment sites from V2000
`M  APO` records and V3000 `ATTCHPT` atom properties. The shared typed model
distinguishes the first site, second site and both sites; the
[CTfile format](https://discover.3ds.com/sites/default/files/2020-08/biovia_ctfileformats_2020.pdf)
uses value 3 for both in V2000 and -1 in V3000. Zero means absent. The chemical
diagram shows rose AP1/AP2/AP1,2 labels; All atoms uses rose numbered circles.
Both views include an English/Chinese legend. These are attachment annotations,
not new chemical bonds, generated dummy atoms or expanded R-group members.

Multiple APO records, sparse V3000 atom IDs, continued records and the first
SDF record preserve all site markers. V2000 accepts at most two pairs per APO
row. Duplicate assignments/keys, out-of-range atom IDs, unsupported values,
attachment properties on bond rows and malformed records are refused. A preview
accepts at most 128 atoms with attachment sites, with the same bound enforced
for externally constructed renderer models. A V2000 link atom with both
attachment sites can omit both outside endpoint slots; its range remains
visible, and no explicit boundary bond is invented.

Generated diagrams use the native V3000 writer when attachment sites are
present, because that writer retains the site metadata. Projection verifies
every site's identity and refuses dropped, changed or invented markers before
committing coordinates. Both concrete and query paths retain the markers,
including combined link-node and ring/chain/order-query annotations. All atoms
restores the original spatial coordinates; supplied valid 2D layouts remain
unchanged. Unspecified attachment bonds leave inferred hydrogen counts
unresolved at those atoms, with the existing omission notice. Explicit counts
take priority, unaffected atoms still infer normally, and native aromatic
refinement cannot overwrite unresolved site counts.

Numeric attachment ordering (`M  AAL`/`ATTCHORD`) is covered below. Full R-group
definitions and templates, Sgroups, general repeat groups and 3D constraint
blocks remain native gaps.
No WebView or new dependency was introduced. Manual acceptance: open both
`attachment-points-v2000.mol` and `attachment-points-v3000.mol` locally and over
SSH; compare AP1/AP2/AP1,2 with the numbered spatial badges and translated
legend, switch source/diagram/All atoms, resize, pan, zoom and rotate. Check
five atoms/four source bonds and the original z coordinates remain intact.
Repeat with a linked two-site atom and a query atom. Native-window, real-SSH
and macOS/Linux acceptance remain pending; automation uses authored text and
CPU rendering only.

Verification on Windows (2026-12-05): 258 targeted checks passed: 207 shared
molecular regressions, 37 GPUI reader/notice cases, one Chinese-legend case,
six default-headless cases and seven SVG-only cases. Source/generated diagram
and spatial PNGs were inspected at 320 and 640 pixels. GPUI `cargo check --locked`,
scoped Rust formatting, diff/UTF-8/whitespace review and native/headless dependency-
boundary checks passed. No app window, real remote host, provider or full suite
was run.

### Native R-group attachment ordering

MOL/SDF previews now retain the explicit mapping from each R-group usage
neighbour to its member attachment site. V2000 `M  AAL` rows and numeric V3000
`ATTCHORD` lists feed the same shared model. These are site numbers, not bond
orders: the diagram places rose AP labels beside the relevant bonds, while
All atoms uses boxed numbers and both views include a translated legend.
The source graph, R-group labels, chemical bond types and spatial coordinates
remain intact. No substituent or dummy-atom expansion is performed.

The [CTfile attachment-order fields](https://discover.3ds.com/sites/default/files/2020-08/biovia_ctfileformats_2020.pdf)
use pair counts in V2000 and value counts in V3000. V2000 accepts one or two
pairs with site numbers 1/2. V3000 resolves sparse neighbour IDs, continued
lists and positive 32-bit numeric site identifiers. Every mapped neighbour
must be distinct and connected to the R-group usage atom; site numbers must
also be unique within a mapping. Duplicate records/keys, zero/negative values,
wrong counts, self-references, non-neighbours and mappings on ordinary element
atoms are refused. Explicit groups are bounded to 128, with 64 neighbours per
group and 4096 pairs in total. Renderer inputs enforce the same bounds.

The native layout reader ignores V2000 AAL records, and its template-order
representation cannot safely transport this source mapping across formats.
The detached layout input therefore omits AAL/ATTCHORD annotations, while Wisp
restores the complete validated mappings only after atomic graph projection.
Unrelated quoted atom lists, continuation records and alias payloads survive
the adapter. Query bonds, ring/chain constraints and link-node annotations
remain compatible. Projection compares neighbour/site pairs independently of
list ordering and rejects changed, dropped or invented mappings. Valid source
2D arrangements remain as supplied; All atoms retains the original 3D geometry.

The spatial number labels are screen annotations placed away from their bonds
and drawn in front of geometry, so long numbers remain readable. The frame
strokes cover subpixel positions during panning. Full R-group definitions,
template/text attachment identifiers, Sgroups, general repeat groups and
3D constraints remain gaps. No dependency or WebView was added.

Manual acceptance remains pending: open `attachment-orders-v2000.mol` and
`attachment-orders-v3000.mol` locally and over SSH. Check the first R-group's
neighbour mapping is reversed (left = site 2, right = site 1), independently
of the second R-group; compare AP labels and boxed numbers, switch source/
diagram/All atoms, resize, pan, zoom and rotate. Repeat with a long site number
and combined query/link-node annotations. Confirm the original five atoms,
four single bonds and z coordinates remain intact. Native-window, real-SSH and
macOS/Linux acceptance remain open; automation uses authored input and CPU PNGs.

### Native ordered-list numbering

The native Markdown/HTML reader now retains ordered-list starting numbers,
including zero and separate starts in nested lists. Previously the GPUI tree
dropped this field: a procedure starting at step 7 appeared as step 1, and raw
HTML lists exported to PNG also restarted. Native list markers now stay decimal
at every depth, matching `ui/src/styles/chat.css` and `share-export.css`, rather
than changing to repeating alphabetic labels in nested lists.

Static HTML projection retains the same starting value for CPU PNG layout.
Long and paged exports therefore preserve the sequence already retained by
Markdown exports and HTML files. Counters widen before incrementing, so a
maximum unsigned HTML start continues without wrapping. This change affects
native text surfaces using the shared reader, including transcript and document
previews; it adds no runtime or browser dependency.

The initial AST/sanitizer contract accepted unsigned starts. The signed-counter
follow-up below adds negative starts, `reversed` and per-item `value`; CSS counter
styles remain outside the native list contract. This does not claim full HTML
layout parity. Table spans and image dimensions are covered by the subsequent
native-layout changes below.

Manual acceptance: read and share a procedure beginning at 7 with a nested
list beginning at 0. Compare transcript, local/SSH document preview, HTML,
long PNG and paged PNG; repeat with a large counter, unordered bullets,
checkboxes and code that resembles a list. Actual-window and cross-platform
acceptance remains open.

Verification on Windows (2026-12-05): three pure native-reader/prefix tests and
49 GPUI share regressions passed. The new CPU export test compares both text
and decoded pixels for equivalent HTML/Markdown lists in long and paged PNGs,
including continuation across pages and a counter beyond `u32::MAX`. Final
GPUI `cargo check --locked`, scoped Rust formatting and `git diff --check`
passed. The generated long image and both numbered pages were visually
inspected. No app window, full suite or external service was launched.

### Native HTML image dimensions in shared PNGs

Long and paged PNG exports now retain each static HTML image's declared width
and height. The native HTML projection retains dimensions in its typed export
tree, alongside the table metadata added below, without changing resource keys,
saved source or prepared image pixels. The same URI can appear
at different sizes, including inside links, inline formatting, lists and tables.
Metadata is discarded after each message, including a failed layout.

The existing sanitizer admits positive integer pixel dimensions up to 16,384
and percentages from 1 to 100. Pixel width/height are retained; a percentage
width uses the current paragraph/list/table-cell content width. One specified
axis derives the other from the prepared image's aspect ratio; two specified
pixel axes describe the requested rectangle. Explicit dimensions may enlarge
the source. Unspecified dimensions retain intrinsic size. The entire rectangle
then fits inside the existing page/cell bounds without cropping, including in
the paged export. GIF pictures use the same first-frame rule as before; the
HTML export still embeds the animation and dimensions.

Percentage heights remain auto because these flow containers have no explicit
height, following the [CSS height rule](https://www.w3.org/TR/CSS2/visudet.html#the-height-property).
This is a bounded native layout rule, not a CSS engine. User CSS, external
resource loading and browser-only elements remain unsupported. Invalid sizes
fall back to intrinsic sizing; missing resources retain their alternative text.
Prepared-resource, total-pixel and output limits remain in force, and no WebView,
window or headless-browser service is introduced.

Manual acceptance: share the same image several times with pixel width only,
height only, both dimensions and percentage widths. Repeat in a narrow export,
a list, a table, multiple messages and paged PNGs; compare the retained HTML
attributes. Include GIFs, invalid sizes and missing images. Native-window and
cross-platform acceptance remains open.

Verification on Windows (2026-12-05): three pure native projection regressions
and 54 GPUI share tests passed. Coverage includes independent repeated sizes,
links, inline wrappers, percentage sizing in lists/tables, intrinsic ratios,
explicit rectangles/upscaling, invalid attributes, metadata cleanup after
failure, missing-resource alternatives and actual PNG pixel areas. Long PNG
and all three exported pages were visually inspected; decoded pixels prove
that every sized figure is retained across pages, including the GIF's first
frame. Final GPUI `cargo check --locked`, scoped formatting and diff checks
passed. No app window, full suite, remote host or external renderer was run.

### Native HTML table alignment and merged cells

Native HTML readers and share PNGs now preserve per-cell left/center/right
alignment, header cells, row/column spans, captions and row-group boundaries.
Alignment may come from the cell, its row or its `thead`/`tbody`/`tfoot`; a cell's
own value takes precedence, and unqualified `th` cells use centered header text.
Merged regions retain their anchor content once, with covered slots left blank
in the shared table-to-TSV representation. Empty rows retain their coordinates.
Captions remain readable before the table, including retained inline images.

`text/table_grid.rs` is a pure placement boundary reused by the GPUI view and
the CPU export. It advances past occupied slots, keeps a cell inside its row
group, and treats `rowspan="0"` as extending through the remaining explicit
rows of that group. Positive row spans are likewise bounded by the explicit
group rows; no anonymous rows are synthesized. This respects the
[HTML table row-group boundary](https://html.spec.whatwg.org/multipage/tables.html#table-processing-model)
without introducing a browser layout engine. Overlapping rectangles are refused
instead of relocating data. Limits are 4,096 rows, 256 columns, 20,000 grid slots
and span attributes up to 1,000. A well-formed numeric span beyond the limit
fails static share serialization instead of being silently stripped.

The native view uses GPUI grid tracks for merged cells and keeps ordinary
tables on their existing view path with cell alignment applied. The export
uses `ExportNode`: Markdown kinds/positions plus typed native image and table
metadata. Plain Markdown AST cannot represent cell spans, so the new boundary
keeps them without encoded fake source offsets, HTML execution or temporary
resource-key side tables. The existing AST-only adapter remains available for
callers that do not need HTML metadata. Markdown layout and image preparation
continue to use the existing shared services.

PNG cells use the width of their entire column span, including percentage-sized
pictures and wrapped text. Complete content lines share vertical bands across
neighbouring cells. Connected merged-row groups stay together when they fit;
larger groups split only between those bands. Glyphs, formulas and pictures
are not cut, and rowspan content is emitted once. Borders follow merged edges,
without false internal lines through a merged region. Header fill applies to
actual HTML header cells, including headers outside the first row. Existing
source/pixel/glyph/page/output limits and missing-image alternatives still apply.

Malformed/over-budget HTML tables produce a native parse/export error; Markdown
readers retain their literal HTML fallback. Full CSS layout, column-group widths,
nested table layout, vertical-align attributes and browser interactivity remain
outside this change. No WebView, extra runtime or new dependency is introduced.

Manual acceptance: open a local and fetched SSH notebook/HTML document with a
two-row merged header, rowspans, adjacent body groups and a footer. Compare left,
center and right-aligned numbers, caption images, selection and source switching.
Share the same content at 320/840 pixels as a long PNG and numbered pages; inspect
merged borders, wrapped cell contents, complete figures and the final footer row.
Actual-window and macOS/Linux acceptance remains pending.

Verification on Windows (2026-12-05): 85 targeted tests passed: 22 pure native
parser/projection/grid tests, four shared HTML sanitizer tests and 59 GPUI share
regressions. These cover overlapping/oversized spans, sparse grids, group ends,
captions, per-cell alignment, retained image dimensions and complete cross-page
content. A regression also fixes explicit `<br>` line breaks lost inside native
HTML paragraphs and table cells. Final GPUI `cargo check --locked` passed.
The regenerated 320/840-pixel long PNGs and narrow continuation/footer pages
were visually inspected; pixel counts verify both figures across all pages.
No app window, full suite, remote host or external renderer was run.

### Native reader image dimensions

The GPUI reader now applies both HTML image dimensions. Previously only width
reached the image element, and GPUI could resolve an automatic height before
a percentage width or a narrow cell's maximum width was known. This left a
wrong-sized picture or an oversized vertical placeholder. `text/image.rs`
measures the existing native image and computes its final height after the
containing layout resolves width. Paragraphs, lists, captions and table cells
all use this path, including Markdown's embedded static HTML.

`ImageSizing` supplies the same bounded rules to the reader and PNG exporter:
one pixel axis retains intrinsic aspect ratio; two pixel axes use the declared
rectangle; percentage widths use the containing content width. A width limit
shrinks the entire pixel rectangle, while a percentage width and pixel height
retain the requested height. Percentage heights remain auto in these
content-height containers. Invalid/nonfinite/over-limit lengths retain the
intrinsic fallback; zero-sized loading state does not invent an aspect ratio.
The existing 16,384-pixel and 100-percent declaration limits remain in force.

The wrapper delegates loading, frame timing, painting, tooltip and click
handling to the same GPUI `Img`. Its intrinsic measurement uses the active
ancestor image cache, including the notebook's attachment-only resolver; it
does not fetch or decode a second copy or enable external HTML resources.
CPU export adds its existing whole-page height fit. No WebView, extra runtime
or new dependency is introduced. Browser CSS remains outside this contract.

Manual acceptance: view height-only, width-only, both-axis and percentage-width
figures in a notebook/HTML document and a transcript, then narrow the window.
Repeat inside a list and merged table cell, including linked pictures and an
animated attachment. Compare the complete picture and the following line's
position with the PNG export. Actual-window and cross-platform acceptance
remains pending.

Verification on Windows (2026-12-05): six pure sizing/measurement regressions
and 59 GPUI share tests passed. The existing end-to-end PNG tests now use this
same sizing boundary, including exact colored-pixel areas, merged table cells
and figures retained across numbered pages. Final GPUI `cargo check --locked`
passed; scoped Rust formatting and `git diff --check` passed. Regenerated long
and paged sizing PNGs were visually inspected. No native window, full suite,
remote host or external service was run.

### Native share file-image references

The share preparation service now accepts explicitly named file pictures in
addition to embedded data and project-relative images. `ShareImageSource` is a
typed Rust service boundary: relative project file, absolute local file, or
saved SSH alias plus POSIX path. `prepare_share_with_resources` opts into this
resolver; the existing relative-only preparation API and notebook/document
preview policies retain their previous contract. The prepared DTO remains
unchanged: export renderers receive inert attachment IDs and pixels only.

Local absolute paths and `file:///` URLs must canonicalize inside the captured
project, including Windows extended-path and symlink handling. They then use
the existing project resolver, including its metadata exclusion. SSH references
are explicit `ssh://alias/absolute/path` or `ssh://alias/~/home-relative/path`;
the alias comes from the saved registry, not URI credentials or connection
options. The host reuses readiness/circuit/discarded-path checks and the existing
quoted, binary, size-declared read protocol. No remote image is staged or synced
into the project. Ordinary relative paths remain local to the original project
and are not redirected by a later conversation or execution-context selection.

Path percent escapes are decoded once after query/fragment metadata is removed.
Windows separators/drive spelling and equivalent file URLs normalize to one
key; SSH aliases and paths retain their own namespace. Both successful and
failed references are cached for this export. Only selected, already redacted
assistant text can request resources; literal user/thinking rows, code and
hidden HTML cannot. PNG/JPEG/GIF/SVG/WebP/BMP use the existing bounded decoder.
All source kinds share the existing 64-attempt/image, 32 MiB source/read,
16-million-frame-pixel and 30-second request budgets; individual SSH operations
remain bounded to 20 seconds. UNC, outside-project local files, new SSH
connection specifications and implicit remote-context path resolution are not
enabled. HTTP(S) retrieval was added by the follow-up below. No dependency or
renderer runtime is added.

HTML embeds the prepared bytes, PNG uses complete raster figures, and GIFs
retain HTML animation/PNG first-frame behavior. Refused, missing, cancelled,
over-budget or incomplete resources retain alternatives and a notice. Source
messages and files are never modified. Native-window acceptance should compare
local absolute paths/file URLs, explicit saved-host references, repeated images
and missing resources in both HTML and long/paged PNG. Switch projects while
the save picker is open and verify ownership, redaction and complete final
figures. Actual-window, real-SSH and macOS/Linux acceptance remains pending.

Export diagnostics now have their own “Export notes” attribution in HTML and
long/paged PNG; they are no longer labelled as model thinking. Actual selected
thinking rows keep their original attribution. Notices remain literal text,
cannot load their own image/HTML/TeX-looking content, and the existing preparation
messages have Chinese translations. This corrects provenance in the saved
artifact without changing message content or the shared DTO.

Verification on Windows (2026-12-05): 93 relevant checks passed: 21 shared
content/image regressions, four captured-project/cancellation host tests, four
path/binary-IO tests, 62 GPUI share regressions and two translation checks.
The final resource-parser cases were rerun after Windows root-relative path
hardening. Reference parsing covers Unicode and platform path spellings. Fake
SSH responses exercise quoted space/shell-looking paths, binary PNG bytes,
declared-size mismatch and cached failures without connecting to a host.
End-to-end native exports retain the exact red/green figure pixel
areas at 320/840 widths across long and paged PNGs; self-contained HTML contains
embedded data rather than local paths or SSH references. Regenerated long images
and narrow continuation/final pages were visually inspected, including the
corrected export-note attribution. Final GPUI `cargo check --locked`, scoped
Rust formatting and `git diff --check` passed. No native window, real SSH/WSL,
external provider or full test suite was run.

### Native signed HTML list counters

The shared HTML reader now resolves negative/zero starts, reversed lists and
per-item `value` resets into each item's ordinal. Native rendering and copied
list text use those values. The typed export tree carries them to CPU PNG layout,
while the shared HTML sanitizer preserves canonical `start`, `reversed` and
`value` attributes for saved HTML. Markdown numbering and task lists keep their
existing behavior.

The behavior follows the [HTML ordered-list and list-item rules](https://html.spec.whatwg.org/multipage/grouping-content.html#the-ol-element):
a reversed list without a valid explicit start begins at its item count;
`reversed` is a boolean attribute even when its text says `false`; an item value
resets that item and subsequent progression. Nested lists own their counters,
unordered lists ignore them, and empty items still count and retain a marker.
HTML integer-prefix parsing accepts signs, ASCII leading whitespace and a digit
prefix. Attributes are bounded to signed 64-bit integers; out-of-range/invalid
values use the normal missing-value behavior. Advancement widens to 128 bits to
avoid wrapping. Arbitrary CSS counters and non-decimal marker styles remain
separate layout work. No browser, dependency or source-message mutation is added.

Manual acceptance: read a static HTML document and a conversation containing
`ol start="-2"`, `ol reversed`, a nested descending list, an empty item and
`li value="-3"`. Compare native markers and copied text with HTML, long PNG and
all numbered PNG pages at 320/840-pixel widths. Verify continuation after resets,
independent nesting and unchanged Markdown/task lists. Actual-window and
macOS/Linux acceptance remains pending.

Signed-counter verification on Windows (2026-12-05): 92 distinct targeted checks
passed: six shared HTML/sanitizer tests, 22 pure native parser/projection/prefix
regressions and 64 GPUI share tests. End-to-end tests use the actual preparation
and export path, retain every body atom across page ranges, and render every
page at 320/840-pixel widths. Generated narrow/wide long images and narrow
continuation pages were visually inspected for reset, descending, nested and
empty-item markers. Final GPUI `cargo check --locked`, scoped Rust formatting
and `git diff --check` passed. No app window, full suite or live service was run.

### Share source-scope audit

The legacy share flow in `ui/src/app_support/share.rs` passes selected text to
`text::md_to_html` for both assistant PNG rows and HTML exports. That converter
has no session, execution-context or remote-root argument. The canvas renderer
in `ui/src/share-renderer.js` draws already loaded IMG elements. The separate
live-transcript resource-binding/workspace-image path in `app_support/messages.rs`
is not called by these share functions. Implicit SSH/WSL routing by the current
conversation context is therefore not an evidenced legacy-share requirement.
Explicit saved-host image references are supported natively; automatic routing
is a separate product follow-up and must not guess a current host for old paths.
This corrects the earlier ledger classification without excluding an existing
legacy feature from migration scope.


### Native share HTTP-image references

Share exports now resolve HTTP(S) image references through a host-side Rust
transport, then pass only inert prepared attachments to the existing native
HTML/PNG renderers. No WebView, browser session, provider client or new dependency
is introduced. The existing connector network route (system, direct or configured
proxy) applies; a client is created only when an HTTP picture is actually needed.
The ordinary notebook/document preview and relative-only share APIs keep their
existing network-free contracts.

Signed query parameters and escaped paths are preserved, fragments are excluded
from cache keys, and different queries remain distinct. Both successful and
failed sources are cached within the selected/redacted assistant snapshot;
user/thinking rows and code do not initiate requests. Download endpoints need no
file extension: PNG/JPEG/GIF/WebP/BMP are detected from bytes, while SVG uses the
bounded native parser and refuses external image references. HTML/login/error
pages cannot become executable content or pictures. GIFs retain the existing
animated HTML and first-frame PNG behavior.

The dedicated client sends GET requests without browser cookies, provider keys,
Authorization or Referer. At most five redirects are followed, validating every
target; credentials, non-HTTP(S) destinations and HTTPS-to-HTTP downgrades are
refused. Declared and streamed sizes are checked, partial responses and truncated
bodies are refused, and bytes received before failure still consume the shared
32 MiB read budget. The 64-resource and decoded-frame limits remain shared with
file/data pictures. One image has at most 20 seconds including redirects and
streaming, bounded by the export's 30-second resource-read deadline; cancellation
also interrupts stalled headers/bodies. There are no retries.

Manual acceptance: export a selected assistant row containing a normal URL, a
signed redirect URL, an extensionless endpoint, a GIF and an unavailable image.
Compare self-contained HTML, long PNG and every numbered PNG page, at narrow and
default widths. Confirm alternative text/export notes for failed downloads and
that switching selection/project during saving does not redirect the captured
sources. Repeat with the configured connector proxy. Downloads requiring a
browser login, browser-only blob URLs, external-resource SVGs and broader browser
CSS remain unsupported; implicit remote-context file paths and actual-window /
macOS / Linux acceptance remain follow-up work. This implementation does not
make native-capable gaps exempt from migration.


Verification on Windows (2026-12-05): 95 targeted checks passed: 17 shared
preparation/HTML/GIF regressions, seven mock HTTP-reader tests, six captured-share
host tests, 63 native share-export tests and two translation checks. All HTTP
responses were injected; no website, SSH/WSL host or provider was contacted.
Tests cover signed queries, extensionless raster/SVG images, redirect rules,
partial/truncated/oversized/failed streams, cancellation before/during/at EOF,
cache ownership and shared-budget exhaustion after failure. HTML contains embedded
image data; 320/840-pixel long and paged PNG exports retain exact figure areas.
Generated narrow/wide long images and the narrow final page were visually
inspected. Final Windows GPUI `cargo check --locked` and scoped Rust formatting /
`git diff --check` passed. Actual-window and cross-platform acceptance remain
pending; no full suite was run.
