# GPUI desktop migration

The desktop direction is one Rust/GPUI frontend for macOS, Windows and Linux.
The SwiftUI/WinUI desktops and their dedicated packaging, release, design-sync
and parity-ledger jobs are retired. iOS and Android remain. Shared `native_*`
Rust services, DTOs and fixtures remain because mobile, Tauri and server hosts
still consume them.

`apps/gpui` implements the first slices, not full replacement parity. The
[parity ledger](gpui-parity.md) lists every WebView feature, what GPUI has, and
the order the rest is ported in. How it should look, and where each rule lives
in code, is in the [design language](gpui-design-language.md). WebView
installers remain the release channel until the migration is accepted. Each
release also carries a preview build of this desktop for every platform; see
[Preview downloads](#preview-downloads). No new SwiftUI/WinUI installers are
built or offered in the download picker. Existing immutable download links
continue to work.

## Preview downloads

Releases since v1.26.0 include GPUI archives alongside the WebView installers.
The Windows MSI is available from local builds of this branch and is included
in the release workflow for future tags. See the
[release page](https://github.com/xuzhougeng/wisp-science/releases).

| Platform | File | Inside |
| --- | --- | --- |
| macOS, Apple Silicon | `wisp-science-gpui_<version>_aarch64.app.zip` | `wisp-science-gpui.app` |
| macOS, Intel | `wisp-science-gpui_<version>_x64.app.zip` | `wisp-science-gpui.app` |
| Windows, x64 | `wisp-science-gpui_<version>_x64.zip` | a `wisp-science-gpui` folder with `wisp-gpui.exe` and `resources` |
| Windows, x64, starting with the next release | `wisp-science-gpui_<version>_x64_en-US.msi` | a per-user installer with a Start menu entry and Windows notification identity |
| Linux, x64 | `wisp-science-gpui_<version>_amd64.tar.gz` | a `wisp-science-gpui` folder with `wisp-gpui` and `resources` |

The names follow the WebView installers' `wisp-science_<version>_<suffix>`
(`aarch64`/`x64` on macOS and Windows, `amd64` on Linux) with `gpui` added to
the product name.

Unpack the archive and start the program; nothing is installed. On macOS move
the app to Applications or run it where it is. On Windows and Linux keep the
`resources` folder beside the program: it holds the bundled skills, the Python
and R workers, the browser extension and the example conversations. The macOS
app carries the same folders in `Contents/Resources`. Linux needs a working
Vulkan driver and an X11 or Wayland session; the binary is built on Ubuntu
22.04.

On Windows, open the MSI and choose **Install**. Start **Wisp Science GPUI**
from the Start menu. A newer MSI upgrades that installation and removes
retired bundled resources. Windows Settings → Apps → Installed apps removes
the program and its shortcut. Projects and the GPUI data directory are kept.
The program lives in `%LOCALAPPDATA%\Wisp Science GPUI`. The portable ZIP
is also available. It does not register a notification identity.

What to expect:

- It is a preview. The [parity ledger](gpui-parity.md) says what it does not do
  yet. The WebView installers (`wisp-science_<version>_*`) remain the supported
  desktop, and the website's download picker offers only those.
- It can be installed beside the WebView desktop: it has its own name, its own
  macOS bundle identifier (`science.wisp-science.gpui`) and its own
  data folder (`wisp-science-gpui`, see below). Bring over on its home page
  copies projects from the WebView desktop.
- The update check opens the release page for a manual download. Windows
  users can run a newer GPUI MSI over their current installation. The signed
  updater manifest (`latest.json`) lists WebView builds only. GPUI has an
  independent signed feed and shared download service; the native dialog and
  installation flow are still being connected (see Native signed updates below).
- The macOS app is signed with the same Developer ID as the WebView desktop
  and notarized. Windows releases sign the executable before packaging, then
  sign the MSI and verify both Authenticode signatures. The Linux archive is unsigned.
- There is no Linux arm64 archive, no `.dmg` and no
  `.deb` or AppImage yet.

The archives are built by `.github/workflows/release-gpui.yml` (GPUI
Release) with `scripts/package_gpui.py`. On Windows the job also runs
`python scripts/gpui_windows_msi.py --repo . --out dist` on the staged files.
This requires WiX 3.14. Pass `--wix-bin` to use a local WiX installation.
Like the other platform workflows it
runs on the release tag, waits for the GitHub release and only attaches files.
To rebuild one tag, dispatch it from `main`; `publish=false` is a dry run that
still signs and keeps the archives as workflow artifacts:

```bash
gh workflow run "GPUI Release" --ref main -f tag=vX.Y.Z -f publish=true
```

A tag older than the first preview release builds, but its executable does
not look for packaged resources and would find no skills. Pull requests that
change the workflow, the packaging script, the GPUI manifest or build script,
the resource lookup (`apps/gpui/src/resources.rs`) or `crates/wisp-paths` run
the same release build and packaging without signing or publishing.

To pack a local build the same way:

```sh
cargo run build-gpui --release
python3 scripts/package_gpui.py stage --os macos --arch aarch64 \
  --binary apps/gpui/target/release/wisp-gpui --out dist
python3 scripts/package_gpui.py archive --os macos --arch aarch64 --out dist
```

`--os` is `macos`, `windows` or `linux` and `--arch` is `aarch64` or `x64`;
they name the layout and the file, the executable is whatever `--binary`
points at. A local package is unsigned.

## Windows long-conversation measurements

On 2026-12-04 the same Windows release executable loaded two temporary
projects in succession, first 2,000 messages and then 200. Each conversation
was fully loaded and visible before timing began. The questions contain Chinese
text and the answers contain Markdown tables. Each measurement starts when
the benchmark dispatches the action and ends at a canvas paint callback in
the GPUI window. Physical keyboard input, monitor presentation and live model
latency are outside that interval.

| Operation | 200 messages, median | 200 messages, p95 | 2,000 messages, median | 2,000 messages, p95 |
| --- | ---: | ---: | ---: | ---: |
| IME composition and commit | 9.86 ms | 18.72 ms | 9.48 ms | 19.87 ms |
| Scroll to a message | 11.75 ms | 20.28 ms | 12.60 ms | 21.94 ms |
| Simulated streaming answer plus IME | 11.29 ms | 19.02 ms | 10.75 ms | 19.49 ms |
| Win32 mouse wheel | 10.05 ms | 18.61 ms | 10.19 ms | 18.05 ms |

Every row has 80 samples per project, all with the window active. Both
scroll operations moved the list on all 80 attempts at each size. The IME
events enter through the native text input interface. Wheel events are posted
as `WM_MOUSEWHEEL` to the window at the transcript. Applying a simulated
streaming update took 0.06 ms at p95 for 200 messages and 0.09 ms for 2,000
(20 updates each). The JSON also reports dispatch-to-root-render and
root-render-to-marker times. Each percentile is calculated independently.
Adding the two stage percentiles does not give the end-to-end p95.

The machine ran Windows 11 Pro build 26200 on an Intel Core i9-13900K
(32 logical processors). The window measured 1180 × 780 logical pixels at
150% scale. Windows enumerated an RTX 4090 and several DisplayLink or virtual
adapters. The benchmark did not identify the active display adapter. The
largest p95 increase across the two sizes was 1.66 ms for scrolling to a
message. This was one run per size, with synthetic input and no WebView run
on the same machine.

The initial debug fixture left Settings covering the chat, with a 0 × 0
transcript viewport and 0/80 wheel events moving the list. Its results were
discarded. The corrected fixture dismisses first-run screens, checks the
viewport and excludes stationary scroll samples. A separate corrected debug
run at 2,000 messages gave 237–242 ms p95 across the four operations.

To reproduce in PowerShell from the repository root, build once and run both
sizes with separate, new data and workspace paths.

```powershell
cargo build --release --locked --manifest-path apps/gpui/Cargo.toml --features window-benchmark
if ($LASTEXITCODE -ne 0) { throw 'Build failed' }
$exe = (Resolve-Path 'apps/gpui/target/release/wisp-gpui.exe').Path
foreach ($size in @('long', 'short')) {
    $fixture = Join-Path ([IO.Path]::GetTempPath()) ("wisp-$size-" + [guid]::NewGuid())
    $env:WISP_GPUI_DATA = Join-Path $fixture 'data'
    $env:WISP_GPUI_WORKSPACE = Join-Path $fixture 'workspace'
    $options = @('--measure-long-chat')
    if ($size -eq 'short') { $options += '--short-control' }
    & $exe @options | Out-Host
    if ($LASTEXITCODE -ne 0) { throw 'Benchmark failed' }
    Get-Content (Join-Path $env:WISP_GPUI_DATA 'window-benchmark.json')
}
```

## Project history and document review

The conversation agent can register decisions, data assets and papers and link
them to runs or artifacts through the shared research graph tool. Its writes
use the current mainline or exploration scope. Use **Set as paper evidence**
on a Run card, a run in the Runs tab, or a file under Artifacts. Choose
**Use here** on a paper item or **Keep with this version** for evidence
that applies to the whole draft. The form can independently record the
claim it supports. A bound result with newer content shows both version IDs.

With a Magpie connection, the conversation's effort menu offers the levels
advertised for the connected model. **Default** uses the gateway's default.

In **Settings → Conversation → Reader model**, choose the profile that reads
`#project` and `#conversation` sources. The selection uses the same specialist
record as the WebView desktop. With no saved Reader profile, GPUI uses the
conversation model. A connected Magpie gateway still handles the requests.
A progress card above the composer shows Reader and parallel task counts. Choose **Agents** on the card to see individual tasks. A finished card can be hidden for this window. Its details remain in Agents.
After reopening the app, the tab restores the most recent saved state. An interrupted
read appears paused. Choose **Retry failed parts** above the composer or in
Agents to reread the failed chunks. Each failed task also has its own **Retry**
button. Its successful excerpts join the next message in that conversation,
including after a restart. **Stop Reader** cancels a manual retry. For old
records without chunk numbers, or when the number of chunks has changed, the
Reader rereads the selected source conversation.

A Windows acceptance run on 2026-12-04 reopened a saved partial batch in a
temporary project. After the source conversation became available, **Retry
failed parts** completed the one failed item. A local model fixture recorded
the source text in the Reader request and the recovered excerpt in the next
chat request. The reply appeared in the native transcript.

Use **Copy table** above a Markdown table to paste its header and cells into
a spreadsheet as tab-separated text.

**Quote / reuse** has its own destination search and **Load more conversations**
button. It lists writable conversations from the current project, excluding the
source, archived research, shelved conversations, subagents and merged or
orphaned branches. **Add to conversation** checks the target again before
prepending the quote to its existing draft. It does not send a message.
Changing the search, closing the dialog or switching conversations prevents
old replies from replacing a newer dialog's results or draft.

Native-window acceptance is pending: with over 100 saved conversations, quote
into one beyond the sidebar's first page, then find it directly by title.
Confirm its existing draft survives below the quote. Archive a selected target
from a second window before adding; the source dialog should retain the quote
and explain that a different destination is needed. Open the dialog and press
Escape immediately: only the dialog closes and the range bar remains. Reopen
while a search or experience request is pending and verify that an old reply
cannot populate the new dialog.

Saved chat excerpts are marked in the rendered transcript when a conversation
reopens. In **Highlights**, use **Show in conversation** to reveal the first
message containing the selected words. It includes earlier pages and handles
text spanning Markdown formatting and table cells. A long question expands.
The transcript scrolls to the excerpt's first rendered line within that
message, using its current wrapping and font layout. Saving a whole message
still jumps to its beginning. If the words cannot be positioned, the message
stays open with a notice. Native-window acceptance of this precise jump is
pending: save words near the end of a multi-screen answer, reveal them from
Highlights, resize the window and reveal them again; also check a folded long
question and a passage spanning a code block or table.
New excerpts from a local file have **Open source file**. The library keeps
their text if the original file changes or is removed. Older file excerpts
saved without a source path still appear as text.

In **Files**, choose a checked SSH host and enter a folder path. Press Enter or the arrow to open it. An empty path or `~` opens the remote home directory. The host expands the path after listing it.

Local R and Python scripts use native syntax highlighting in the Files panel and centre editor. Selecting text shows its source line or line range in the toolbar. A selection ending immediately after a newline includes the line that owns the newline.

The Files panel and the centre reader show a local or SSH PDF in groups of
twelve pages. A PDF opened from a saved answer uses the same reader on the
recorded bytes. Remote XLSX/XLSM/XLS/XLSB/ODS previews show native workbook sheets and formulas; other rich-document previews show native text, tables and retained embedded pictures. The
remote host enforces a 32 MB limit for PDF, image and document previews.
For a local DOCX, choose **Review tracked changes**. Each decision checks the
source fingerprint and saves a copy under `.wisp/docx-review`. Use **Refresh**
after another application edits the file. SSH previews and saved versions are
read-only.

Opening a project with a recovered database shows the recovery outcome, its
date, the path of the damaged copy and the backup location when available.
Acknowledge each notice after reading it. Wisp keeps it across restarts.

In the research assistant, **New discussion** starts a fresh model context in
the same conversation. Earlier messages stay visible above the divider. Finish
any active or queued turn first.

In a chat answer, click a saved file link to open the captured version. A
website link shows its address for confirmation. Drag across the rendered
text of a question or answer and use the bar above the composer to quote the
passage, ask a side question, or save it to Highlights.
The menu of a selectable local text preview offers the same actions. A
passage added to chat carries the file path and keeps the existing draft.

Use **Share conversation** or `/share` to pick individual messages. Saved thinking rows start unchecked. Optional
keywords separated by commas are masked in the preview, exported text, title
and suggested filename. PNG exports have a width field: 320–2400 image pixels,
840 by default. Blank or invalid input uses 840; valid integers outside the range
are clamped. The field is hidden for HTML, resets when sharing is reopened, and
is captured with the selected/redacted messages before choosing the save path.
The PNG lays out selected text with system fonts in the current light or dark
theme. A single image is bounded to 16,000 pixels in height and 14.4 megapixels
(43.2 MB of RGB pixels); wider images reach the pixel limit earlier. Select fewer
messages if it exceeds these bounds, or choose **Paged PNGs (ZIP)** for numbered
images of the selected width. Pages have a fixed portrait 3:4 ratio, repeat the
title and branding, and number their footers. They break between complete text
lines, formula boxes or table-row fragments; no overflowing tail is discarded.
Assistant PNG content now includes Markdown headings, emphasis, strikethrough,
links, nested/task lists, quotes, code, tables and native inline/display formulas.
User and thinking messages remain literal text. Ordinary paragraphs use system
font fallback and bidi shaping; paragraphs containing formulas use Unicode line
breaks around native formula boxes. Unsupported formulas retain their source.
Wide tables that cannot fit legibly require a wider PNG or HTML; long table rows
split between complete lines in all columns. Single images accept up to 256 KiB
of selected text/title, paged exports up to 1 MiB, 128 pages and 64 MiB of encoded
PNGs. Layout also bounds Markdown depth/nodes, glyphs and formula pixels. HTML
can accommodate longer conversations. Embedded Markdown images currently keep
their alternative text, and raw HTML remains literal in PNG exports; matching
the legacy share renderer's image and HTML-content behavior remains native
migration work, not a reason to add a WebView. HTML export now embeds native
formula SVG images with their font outlines and saved theme colors; it needs no
formula scripts, network requests or installed math fonts. Inline/display math
uses the same bounded parser as PNG export, including TeX delimiter compatibility
and literal code/HTML preservation. Unsupported formulas retain their source.
HTML limits are 16 MiB of selected text/title and of the encoded document, up to
512 parsed equations per export and 8 MiB of distinct generated math fragments.
The selected/redacted messages are the only formula input; source messages are
unchanged. Pictures and rendered raw HTML remain the separate content-export gap.

## Lessons from quiet-md

Reviewed [quiet-md](https://github.com/s1dashu/quiet-md) at
[`7ead2356`](https://github.com/s1dashu/quiet-md/tree/7ead2356ef2c82609bdae9ad084b26dbd877e65d),
including `Cargo.toml`, `src/main.rs`, `src/app.rs`,
[`docs/ARCHITECTURE.md`](https://github.com/s1dashu/quiet-md/blob/7ead2356ef2c82609bdae9ad084b26dbd877e65d/docs/ARCHITECTURE.md)
and `vendor/PATCHES.md`.

- Keep business logic independent of GPUI. Wisp reuses its Rust host, store,
  agent, tools and DTOs. The host runs in-process with no listener or hidden WebView.
- Own view state in GPUI entities; run storage/model/tool IO on Tokio. A persistent
  `ListState` virtualizes transcript rows and preserves unchanged measurements.
- Treat text input as an editor, including IME, selection and clipboard.
  `gpui-component` supplies native multiline input and Markdown rendering.
- Keep platform behavior explicit: native file pickers, windows and graphics;
  Cmd shortcuts on macOS and Ctrl shortcuts on Windows/Linux.

Dependencies are pinned to GPUI 0.2.2 and gpui-component 0.5.1 with its optional
`webview` feature disabled. No quiet-md source, fonts, icons or vendor patches
were copied. Its Nucleo icons and branding are outside its MIT license. Its
font/layout/platform patches are references for future targeted fixes.

## Build and launch

The renderer uses an independent Cargo workspace and lockfile, like `ui/`, so
its graphics dependencies do not change headless builds. Use current stable
Rust. macOS needs Xcode Command Line Tools; Windows needs MSVC Rust, Visual Studio
C++ Build Tools and Windows SDK. Linux dependencies are listed in
`.github/workflows/gpui.yml`; a working graphics driver is needed at runtime.
This binary requires no Trunk, Node, .NET, Swift, Tauri or WebView.
The preview enables GPUI's `runtime_shaders`: macOS compiles its Metal shaders
at launch instead of requiring Xcode's separate Metal Toolchain at build time.
The preview archives are built the same way; precompiled shaders remain a
choice to measure before GPUI becomes the release channel.

```sh
cargo run build-gpui
cargo run build-gpui --release
```

Output: `apps/gpui/target/debug/wisp-gpui` (`.exe` on Windows), or `release/` for
optimized builds. Cargo target-directory overrides still apply.

Skills, the Python and R workers, the browser extension and the example
conversations are folders on disk. An executable built in a checkout reads
the repository's. A packaged one reads the copy beside it: `Contents/Resources`
in the macOS app, `resources` next to the executable on Windows and Linux. The
packaged folder is used only when it holds `skills`; otherwise the checkout is.

On Windows, the desktop executable reserves 8 MiB for its main thread's stack
(MSVC and GNU targets). GPUI renders on that thread; the default 1 MiB can be
exhausted by unoptimized element builders when a conversation opens. This is
an address-space reservation, not an 8 MiB initial memory commit. The composer
builds its toolbar sections in separate functions to reduce debug stack usage.
The Windows regression test inspects the linked executable's PE header without
starting the application or opening project data.

The Windows title bar draws minimize, maximize/restore and close using the
component library's native window-control hit areas. Its `window-*` asset paths
resolve to Wisp's embedded shared SVGs, including the restore icon shown when
maximized, so the controls remain visible without external icon files.

Opening a project shows “Loading conversations…” until its first list response,
without a zero count or the empty-project welcome screen. A failed request says
that conversations could not be loaded; only a successful empty response shows
“No conversations yet.” Refreshes keep the previous successful list visible.

No configuration is needed to launch:

```sh
cargo run gpui
```

On first launch Settings opens by itself on Models. Add a model: choose the
provider (`openai`, `openai_responses` or `anthropic`), the endpoint, the model
ID and the API key, or start from one of the provider presets and add the key.
"Test connection" sends one short request with the form as typed and saves
nothing. The host validates the form with the same rules as the server: limits
come from the checked-in exact-ID catalog, and a model outside it needs an
explicit context window and output limit. A rejected form changes nothing.
Saving takes effect for the next message without a restart; a turn already
running keeps its model.

Any number of models can be saved. One is the default: new conversations, and
conversations that chose nothing, run on it. The model button in the composer
picks a different one for that conversation. Removing a model sends the
conversations that used it back to the default. The single model saved by an
earlier build of this preview shows up as a profile with its key intact.

The non-secret fields are saved in the preview database. Each model's API key
goes to the existing Wisp keyring path, per data directory, and is never
written to SQLite or shown again. As elsewhere in Wisp, debug builds keep
secrets in a plaintext development file in the home directory instead of the OS
keyring; release builds use the keyring. If the key is missing at launch, the
window says so and asks for it again.

Environment variables still work and take precedence, for scripted or
development launches. While `WISP_MODEL` is set, Settings shows that model
read-only:

```sh
export WISP_PROVIDER=openai
export WISP_MODEL=gpt-4o
# WISP_API_KEY must be set in the environment.
export WISP_GPUI_WORKSPACE=/absolute/path/to/research
cargo run gpui
```

PowerShell:

```powershell
$env:WISP_PROVIDER = 'openai'
$env:WISP_MODEL = 'gpt-4o'
$env:WISP_GPUI_WORKSPACE = 'C:\Research'
cargo run gpui
```

`WISP_API_URL`, `WISP_REASONING_EFFORT`, `WISP_MAX_CONTEXT` and
`WISP_MAX_TOKENS` follow the server's existing semantics. `WISP_SKILLS_PATH`
and `WISP_MAX_ITER` are read from the environment only. No remote-access URL or
pairing code is needed.

The preview database lives in `wisp-science-gpui` under the OS local-data directory.
`WISP_GPUI_DATA` overrides it. The default workspace is its sibling
`wisp-science-gpui-workspace`; `WISP_GPUI_WORKSPACE` overrides that root.
**Do not point the preview at a production desktop/server database.** Opening a
folder registers its research root; it does not import existing desktop chats.
Bring over on the home page copies the WebView desktop's projects, their
conversations and the settings that mean the same here from its database,
which it only reads, and, while this desktop has none of its own, its MCP
servers, decision model, workflows, quick actions and favorites as far as this
desktop can hold them as they are.

### Bringing over 1.x data: always into a new folder

Wisp 1.x (the WebView desktop) and this desktop are installed side by side, and
a later 2.0 release changes the database schema. So that 1.x can always go on
opening its own projects, Bring over never writes to anything of 1.x:

- **What happens to the 1.x data.** Nothing. The 1.x application database and
  the favorites library beside it are copied, with their write-ahead logs,
  into a scratch folder in this desktop's data folder before anything opens
  them, and are read only from there; the scratch copy is removed afterwards.
  No `-wal`, `-shm` or journal file appears beside the originals. Project
  folders are only read. A database 1.x writes while it is being copied is
  copied again, up to three times; close 1.x first for a quiet copy.
- **Why a new folder is required.** Every project, whether 1.x kept it in its
  application database or in its own `.wisp/project.sqlite`, is copied into a
  new folder: by default one named after it under the default workspace
  (`wisp-science-gpui-workspace`), numbered when that name is taken. **Change…**
  picks another parent folder for all of them and **Folder…** one project's own
  folder. A destination is refused, with the reason shown under the project,
  when it is the 1.x folder, inside it or holds it; inside or around another 1.x
  project or the 1.x data folder; inside this desktop's data folder; the folder
  of another project of the same import; a folder that already holds a project;
  a folder that is not empty (system litter such as `.DS_Store` aside); or a
  file. Paths are compared after resolving links, by component, ignoring case
  on macOS and Windows, with `\\?\C:` and `\\?\UNC\server\share` compared as
  `C:` and `\\server\share`; on Unix the folders' device and inode are compared
  too. Opening, importing and exporting this desktop's own projects is
  unchanged.
- **Disk space.** Before anything is copied the dialog shows each project's
  size and, for each disk the copies go to, what they need and what is free.
  A project that would leave less than 64 MiB free is refused. The copy uses
  the standard library, which clones files on APFS, Btrfs and XFS where it
  can, but the check assumes a full copy, and on file systems that cannot
  clone a project takes its full size twice.
- **Progress and cancelling.** While copying, the dialog shows the files and
  bytes done and the file at hand, and **Cancel** stops after that file. A
  project that is cancelled or fails is removed again, folder and
  registration; projects finished earlier in the same run stay, and nothing
  after a cancel (projects, settings, models, lists) comes. Links are copied
  as links (one pointing inside the 1.x folder is pointed at the same place in
  the copy); special files and links the system will not make are listed as
  left behind.
- **Repeating.** A project already brought over is shown as already here and
  is not copied again.
- **First launch.** When this desktop starts with no projects of its own and a
  1.x profile is where 1.x keeps it, the dialog opens by itself once the
  first-run guide is done. Nothing is copied until **Bring over** is pressed.
  Closing it (or Escape) is remembered, so it does not open by itself again;
  Bring over on the home page and the palette still open it.

## Implemented slice

| Surface | Behavior |
| --- | --- |
| Home | Opens first: every project and the newest conversations across them, with status |
| Projects | The built-in project is called Workspace (工作区 in Chinese), as in the WebView, until renamed; a desktop that opened before this took back the headless host's automatic "Server" name, never a name the person gave. Persisted list, New project (a name, a description and the standard research layout, then where its folder goes: a folder named after it is made there), native folder picker, reopen registered roots, running and waiting counts, star to keep first, remove from Wisp (files stay); Project settings for the name, a description, and the rules the model follows in the project |
| Look | Wisp's light and dark palettes, following the system or fixed to one in Settings; the shared icon set |
| Conversations | Create, select, restore messages, running / needs-you status |
| Conversation management | Rename, copy the title, pin (shown first), archive and restore, delete with confirmation, and save what it sends the model as a JSON debug request |
| Groups | Named groups per project: create, rename, reorder, delete (conversations stay); put a conversation in one from its bar; fold a section |
| Sort and group | The list by groups, by last activity or flat, newest first or by name; remembered across launches |
| Select mode | Pick conversations by click, Shift-click for a range, or all; move them to a group, archive or restore them, or delete them after one confirmation; a line reports what changed and why anything was left |
| Copy or move | Copy or move the open conversation's transcript to another project; a move can take its artifacts along (with their files), after a preview of what goes and what stays because another conversation uses it or it was changed since |
| Edit and send again | Under a message of yours: after one confirmation the conversation goes back to just before it and its text returns to the composer |
| Branch | Under a reply: a new conversation holding everything through that turn, opened at once and listed under the one it came from |
| Search | Titles and message text across the project, archived conversations included |
| Command palette | One box over everything: projects, files by name in every project, conversations by title or message text, and the window's commands, the WebView's among them (appearance, text and code size, the side panel's tabs, import and export, skills, updates, the first-run guide); arrow keys, Return, Escape |
| Large pictures | When the model asks to look at a picture larger than it takes, a question of its own asks whether to send a smaller temporary copy (the file is not changed): Resize and continue, or Cancel, for that once only |
| Privacy mode | ⌘⇧H (or the palette's Privacy mode) chooses projects to hide while the screen is recorded or shared: their cards, their conversations in the recent list and their rows in the palette are left out until Restore all. The choice is the WebView's, kept in the store, so both desktops honour it |
| Pictures in answers | When an answer shows a picture of the project with Markdown image syntax, the picture is drawn under the answer, and so are the pictures its turn wrote with `write` or `edit` or recorded as artifacts (code the model ran included) that it does not show, under the turn's last answer, each once (an answer that links a figure and also shows it draws it once); clicking one opens it in the Files tab |
| Generated files | Under the last answer of a turn that recorded artifacts, a folded Generated · N (已生成 · N) line opens to the files the turn recorded under their folders, each folder folded with its file count; a file opens in the Files tab, and one a later answer wrote again is greyed and labelled Updated. The list scrolls past a set height. Tab reaches the line, each folder and each file, and Enter or Space opens it; what is open stays open while the conversation does |
| WebView projects | Bring over on the home page (or the palette's command) lists the WebView desktop's projects from its database, found where the WebView keeps it or chosen, and read without being changed: each with its folder and its conversations, the ones already here or whose folder is gone held back. Each ticked one is copied into a new folder (named after it under the default workspace, or chosen), never its 1.x folder or inside it, after the dialog has shown any refused folder with why, the size to copy and the free space on each disk; copying shows progress and can be cancelled, and a cancelled or failed project leaves nothing. A line says how many came and why any did not: one kept in the WebView's database brings its conversations, one that keeps its own database brings it in its folder; a starred one stays starred, and a copied one keeps its own settings and its conversations'. It opens by itself once on a first launch with 1.x data and no projects here (see Bringing over 1.x data above). Under Settings the WebView's own settings that mean the same here are offered by group (network routes, skills switched off and tags, experts, ACP agents, command hooks, your credentials' names and more), each only while none of it is set here, so nothing made here is replaced. Under Saved models the WebView's models are listed with their model ids and whether their key comes: one brought over keeps its endpoint, limits and route, its key goes from the keychain to the keychain under this desktop's name, and the WebView's everyday model becomes the default while there is none (not while `WISP_*` variables set the model). Under More from the WebView its lists are offered, each only while this desktop has none of its own, with how many come, which need a key or value entered again, and what is left behind and why: its MCP servers (their header and variable values from the keychain to the keychain; one whose value the keychain does not give comes without it, and Settings, Connections names it to enter again; OAuth settings and usable sign-ins come from the keyring too, with missing credentials reported for sign-in; a program's own working folder comes along), the decision model with each service's key, its own workflows whose tasks need nothing agents here lack (no unsupported run activities, retired Skill bindings, missing model profiles or ACP agents, unsupported outside executors, or experts not here; local method searches, all three agent budgets and library descriptions come along), the quick actions that start those workflows (including their descriptions, icons, enabled state and relative order), available from the composer or on a passage selected in the transcript or a native text-file preview, and its favorites from the library beside its database, with their versions and pictures, a link to a conversation that is not here dropped (bring its project in the same go to keep it). The WebView's database and library are only read |
| Project archives | Export on a project's card writes the project, its records and its files, as one zip; its folder-package button writes them as a folder another computer opens in place, in a new folder named after the project. Import on the home page takes either: a zip is put in a folder you choose, a folder package is opened where it is. While either runs, a line on the home page says the step, the files and bytes done of all, and the file it is at |
| Project sync | Project settings, Sync: Sync now publishes the project through a relay or a shared folder (set in Settings, Remote access) or brings in another device's changes, Copy device code, and after a conflict Use the other device's copy or Keep this device's copy, each asked first; a project in a cloud-drive folder can save itself there instead. Join a project from another device on the home page takes a device code and a folder |
| Capabilities | A dialog for the open project: how many skills, connectors, MCP servers and SSH hosts are on or usable, the state of memory, and which command-line tools were found on this computer |
| Follow-up questions | After an answer, up to three questions you could ask next show above the composer; picking one puts it in the composer to send or change, and the list can be put away |
| Sample project | The home page's flask button makes a small sample project in a folder you choose and opens it: made-up counts for twelve samples, a script, and a README of things to ask. Its play-file button opens Example conversations: the research recorded with Wisp that ships with it, read only, and Copy to a project, which adds one to a project as a conversation to go on with |
| Host folders | With an SSH host saved, the Files tab offers it beside the project: its folders are listed, to walk through; a file opens in place of the listing as the WebView's preview reads it (text as its first megabyte, laid out as Markdown or a table where a project file would be; a picture whole up to 32 MB, with zoom; anything else says to copy it here), and Escape or the back button returns to the folder; a file's download button copies it to a place on this computer you choose, and the upload button in the folder's header copies files of this computer into the folder shown, each as a run of the open conversation whose progress the transfer tray shows; nothing there is replaced, renamed or deleted from the Files tab |
| File origin | A file's preview has a trail button in its header: which tool call last wrote it, with the code it ran, the project files it read and the conversation, which it can open |
| Terminal | Terminals drawn in the window, in a dock at the foot of the conversation (Terminals in the top bar shows or hides it; hidden, they keep running): the Files tab's terminal button (or the command palette) opens one in the folder being browsed, + one in the project's folder, the host button one on a saved SSH host, and Terminal on a host's row in Environments or over a host's folder in Files one there; several at once as tabs, each closed with its ×; the dock's last button opens the system's terminal instead |
| Updates | Wisp looks for a newer release when it starts (unless turned off) and shows a note only when there is one; Settings, General, has Check for updates and the At start switch, says whether a newer release has been published and opens the release page |
| Tabs | The conversations you open in a window line up as tabs above the conversation, across projects; click one to go back to it, close one to drop it from the strip |
| Documents in the centre | Open in centre on a file's row in the Files tab or an artifact's row in the Artifacts tab opens the file as a tab after its conversation's own, shown in the conversation's place under its header (a file already open goes to its tab). The document is the Files tab's preview drawn on the page, with the same header, actions, bars and previews, and the same script editor. A click on the conversation's tab brings it back; a tab's × closes it, and a right click offers Close current, Close tabs to the right and Close all files. Each conversation keeps its documents, and the one it showed, while the window is open; renamed files and folders keep their tabs. Chat beside the document, in the document's header, puts the conversation in a column of its own on the right (38% of the centre, at least 320 px) with a divider that drags, leaving the document at least 240 px, and closes the side panel |
| Sidebar | The project's sidebar hides for more room and comes back with the button left of the conversation's title or Cmd/Ctrl+B; it stays as it was left, across restarts. Cmd/Ctrl+Shift+F brings it back if hidden and puts you in its search, which finds conversations by their title or by any word in their messages |
| Notifications | When a turn ends or a tool waits for approval while Wisp is in the background, a system notification is posted and, if chosen, a sound is played (Settings, General); a recent conversation that is not open is announced too when it stops working |
| Language | Settings, General, chooses the interface language: System (Chinese on a Chinese system, English otherwise), English or 中文 |
| Delete a project's folder | Removing a project offers Delete folder too: after you type the project's name, the project is removed and its folder is deleted with every file in it |
| What the model is sent | Clicking the context percentage by the composer (or the command palette) lists the conversation's working set: the instructions, the summary that stands in for compacted turns, and each message with about how many tokens it takes; above them, the WebView's context usage: once a turn has run, the latest request by its seven kinds (system prompt, tool definitions, rules, skills, MCP & dynamic tools, sub-agent definitions, conversation) as the core counted it for the request, each with its share of the context window, and each opening to its text or to its tools one by one with what the model reads about each; before that, and after a compaction or an undone turn, the saved set by kind with the core's estimate, tool definitions excepted; Compact… there asks how to compact the conversation, and Hand off… opens the handoff note over it |
| Compaction | `/compact` (or Compact… in What the model is sent) opens a dialog that offers regular compaction (old tool output becomes short archived stubs, every question and answer stays) or semantic compaction (older turns are folded into a summary with a short recent tail), with Cancel and Start compaction. Wherever the conversation was compacted, automatically or on request, the transcript shows a quiet line: who compacted it, whether older turns were summarised or old tool output trimmed, how many tokens before and after and how much smaller; a summary opens under the line with a click, and the latest compaction offers Undo the compaction until the conversation goes on |
| Handoff | Hand off… in What the model is sent (or Hand off to a new conversation in the command palette) has the conversation's model write a handoff note from what it is sent now, in the WebView's headings (goal and stage, completed work, pending work, state to keep outside the conversation); an optional instruction steers it and Regenerate writes it again. The note is read and changed in the dialog, and Start new conversation opens a new conversation in the same project whose first message is the note; the conversation handed off is left as it was |
| Too-long recovery | When the model refuses a turn because the conversation no longer fits its context window, even after the turn compacted it by itself, a bar above the composer says so, with the provider's words, and offers the WebView's three ways on: Compact and continue (the compact dialog, set to semantic; once it is done the unfinished turn goes on from what was saved, without a new message and without running finished tools again), Continue in a new conversation (a new conversation in the project is asked to go on with the unfinished request, with this one attached as context) and Pause conversation (the bar goes and the error stays) |
| Interpreters | The Python and R interpreters a conversation keeps between tool calls show above the composer with their version and state; Stop ends one, Dismiss takes a stopped one off the list; Console opens one with its variables, code of your own to run (printed output and plots) and Restart, and the command palette starts the conversation's Python or R console |
| Experts | Settings, Experts, keeps personas (a name and instructions); the composer's Expert menu starts a new conversation as one, and its instructions hold for the whole conversation |
| Quick actions | Settings, Quick actions, keeps requests you make often under a name, with descriptions, native icons, an enabled switch and up/down ordering; the composer's quick actions menu puts one into the message box, after whatever is already typed, to finish and send. An action can instead start a workflow of the library: from the menu it is drafted as agents on what is typed (its request, if any, told to every task first) in a new conversation that opens on its Agents tab. The transcript selection bar and text-file preview More menu also offer Quick actions on a frozen passage; request actions prepare a quote, while workflow actions preserve the original draft and use the saved approval policy |
| Undo a turn | Going back to the latest message can also undo its files: a file the turn edited gets its earlier content, a file it created goes to the project's trash, and a file changed again since is left and named |
| Table preview | A `.csv` or `.tsv` file is previewed as a grid of its first 200 rows and 30 columns, with a switch to its text |
| File actions | A previewed file's path can be copied, the file attached to the message, shown in the file manager or opened with the system's own application |
| Script editor | An R (`.R`, `.r`) or Python (`.py`, `.pyw`) script previewed in the Files tab, or shown in the centre, is edited where it is shown (one editor and one draft per file, wherever it is drawn; a run from the centre puts the conversation beside it, so its console shows), with line numbers, as in the WebView's source editor: Save (or Cmd/Ctrl+S in the editor) writes it over the file, keeping the file's line endings and final newline, and appears with "Not saved" under the name while there is something to save; Run (Cmd/Ctrl+Return) runs the selection, or the whole statement under the caret and then moves to the next one, and Run script (Cmd/Ctrl+Shift+Return) saves and runs the saved file whole, both in the open conversation's interpreter for the script's language (started on the first run), with the output and plots in the console above the composer. Below the editor, **Script output** shows the most recent runs first. **Plots** shows one figure at a time with previous, next and clear controls. The window keeps up to 20 runs and 20 plots per script, conversation and execution target for the 20 most recently used combinations. A save is refused when the file changed on disk after the edit began, and a dialog offers Keep editing, Reload from disk or Overwrite. Unsaved edits stay per file while the window is open, through switching files, closing the preview and changing conversation; closing the window over them asks first |
| Slash commands | A message that is only a command does something instead of being sent: `/review`, `/trajectory`, `/context`, `/btw <question>`, `/plan`, `/save-as-skill`, `/skills`, `/files`, `/upload`, `/memo`, `/remember`, `/archive`, `/compact`, `/timer 30m <prompt>`, `/fork`, `/rewind`, `/permission`, `/share`, `/help`; typing "/" where a word starts, or the composer's "/" button, lists them with the project's skills, narrowing as you type |
| Browser | Settings, Browser, switches on a bridge to the Wisp extension in your own Chrome or Chromium; conversations can then open a tab, read it, run a script in it and look at it (a screenshot), in tabs they opened or the user explicitly shared after confirmation, and hosts can be blocked or preferred. Page assets can be downloaded through the extension into the project. Open browser automatically starts your browser when a tool finds the extension away; Automatically close browser tabs closes a turn's tabs when it ends, and otherwise a dialog asks which to close. A page that asks for a human shows a dialog to complete the challenge in the browser, and the conversation goes on when you confirm; an extension older than the app's own gets a bar above the composer that updates it |
| Workflows | Settings, Workflows, keeps templates with an optional library description and a goal broken into tasks, each saying which earlier tasks it needs and what it may do as an agent, with an approval policy; Run starts a conversation in the open project and gives the model the tasks stage by stage, and Run as agents drafts them as a batch of agents in a new conversation, approved or discarded in its Agents tab |
| Chat apps | Settings, Chat apps, binds a WeChat bot by scanning a QR code (and a second one for the research assistant), and a Feishu (or Lark) bot by scanning to make its app or by entering an App ID and App Secret, with its owner confirmed here; the owner's messages then run in the project chats go to and the answer comes back (on Feishu as a card that shows the turn's progress), with `/project`, `/session`, `/new`, `/status`, `/stop` and, in WeChat, approvals answered by code (`/approve`, `/reject`); and Wisp Lab: found a lab on a wisp-relay or ask to join one with an invite code, see the members (the leader approves, refuses or removes them and makes invite codes), choose the project that answers other members' agents, replace the relay token, leave |
| Remote web access | Settings, Remote access, opens this desktop's projects in a phone or a browser through a wisp-relay of your own: it dials out (no inbound port), shows whether the tunnel is up and how many browsers are connected, and gives a link and a code that can be copied or replaced; the same page turns on the StickS3 desk display's listener (one IPv4 address and port of this computer, a token to show, copy or replace), which shows the device what the agent is doing and the pet, and opens the conversation the device asks for |
| Plugins | Settings, Plugins, installs a plugin from a folder in the Claude plugin layout (`.claude-plugin/plugin.json`, `skills/*/SKILL.md`) into the app's data without running anything in it, lists what each brings, switches one on for the open project, whose conversations then have its skills, and removes it |
| Decision model | Settings, Decision model, sets up one fast endpoint (TypeSafe Jev, StartLux-Decision hosted or self-hosted, or a custom System One server) with its key, thinking mode and timeout, and tests it; while one is in use the model's `map_items` tool, which runs one step over many items, also offers its `decide` step, and an MCP server whose tools are Cua Driver's also gives `desktop_autopilot`, which drives the computer step by step with the decision model (asking before it runs) |
| Pet | Settings, Pet, turns on an animated companion drawn from a folder you choose (pet.json and a sprite sheet, Codex-compatible version 2); it stands in the transcript's corner and shows whether the conversation is working, being reviewed, waiting for you, done or failed |
| Research archive | A conversation's Research archive button (or the command palette) has the model draft a report of its findings with the scripts behind them and a choice for each local file the conversation recorded (Keep snapshot, Keep in place, Permanently delete); the draft is kept, so the dialog reopens on it. You change the title, the report, each script's name and text in the code editor and each file's choice, the dialog names every file that will be deleted, and once you say you reviewed the materials Freeze writes the report, scripts and snapshots into the project, makes the conversation read-only and then deletes the chosen files for good, the rules and code the WebView uses; Continue research then opens a new conversation, linked to the archive, that starts from its report |
| Review turns | The composer's Review turns switch has each turn that used a tool, or said a good deal, reviewed when it ends; the result shows above the composer, and See opens the findings |
| Review | A conversation's Review button (or the command palette) has the model read the conversation as a reviewer and lists claims its own tool output does not support, each with the evidence and a fix; Ask Wisp to correct puts the corrections in the composer |
| Save as skill | Save as skill in a conversation's More menu (or the command palette) puts a request in the composer that asks Wisp to distill the conversation into a reusable skill; you send it, changed or not |
| Trajectory | A conversation's Trajectory button (or the command palette) shows every turn's steps in the order they happened: what you asked, what the model said, each tool with how it went and how long it took, and each model call with its tokens; the totals are at the top |
| Windows | New Window (File in the menu bar, Cmd/Ctrl+Shift+N, or the command palette) opens another window on the same projects, each with its own page and conversation; a project's card or palette row opens it in a window of its own, which opens again at the next start until it is closed |
| Export | **Export Markdown** saves a readable transcript. **Export Wisp session archive** saves the current model context, tool calls, terminal events, registered artifacts and their available provenance in a ZIP. Missing files are listed after export. **Share conversation** or `/share` lets you pick user and assistant messages, mask keywords, and save HTML, a long PNG, or a ZIP of paged PNGs. |
| Notebook | A tab of the side panel: the conversation's code as cells, with what each run returned; copy, save to favorites, or show it in the conversation |
| Research calendar | A page across every project: a month as a grid with how many records each day holds, and the chosen day's records; projects can be left out |
| Scheduled tasks | A page across projects (the clock on the home page, or the command palette): a prompt is sent into a new conversation of its project every few hours, daily or weekly at a time, while the app is open; each task can be run now, switched off or deleted, and its latest firing opens the conversation it made |
| Paper evidence | A page for the open project (Papers in the sidebar, or the command palette): the papers it is writing, each with its versions and, in a draft version, sections, claims, figures, tables, methods and supplements, each at the top level or under a parent item, with the project results, runs, conversation passages and exact anchors they rest on and why each was chosen. Each piece of evidence says whether it is a candidate, selected or rejected and who may see it (changed on a draft), notes when the project has a newer version of its result, and opens to where it came from (the run's inputs, the run and its code, and the source and environment details). Evidence is never looked up on this page. It is set in a conversation: ask the assistant to set a file as evidence of the paper (the `paper_evidence` tool registers the project file at the content it has now, binds it to the figure, table or section named, and adds the paper or the item when the title is new; setting the same file again after it changed replaces the older content). Or press Set as paper evidence on a file under Artifacts: the page opens with that file waiting, Use here on an item asks why it was chosen, and Set as evidence binds it at the version it has now. Finalize… checks a draft for whom the evidence is for (private, restricted or public, with the reviews public needs) and lists what stands in the way, warnings and what the record leaves out; a finding that may stand is kept with a reason; when nothing is left in the way the version is locked under a SHA-256 fingerprint. A finalized version shows its evidence level; evidence a run made offers Verify in a clean folder, which reruns that run with only its frozen inputs and code and lists each output as matching or not (Reproduction reports); Build capsule… saves the version's evidence capsule as a `.zip` where you choose (Capsule builds). New version starts a draft from any version with its items and evidence |
| Research mandates | A page of standing goals (the gauge on the home page, or the command palette): each project's agent works on its mandate in rounds on a cadence in one conversation, asks you through the research assistant when it needs something only you can give, and writes reports; answer, run now, pause, report, edit, close or delete from its card |
| Research assistant | One conversation of its own (the robot on the home page, or the command palette) that reads what was recorded across projects and each project's progress, keeps your dated plan, and hands work to a project conversation, whose outcome it reports back; a bar over it shows today's plan to tick off or drop |
| Research journey | A page for the open project: one month of what happened, by day (what you asked, runs, files, decisions, your own records), a filter, and a form to add a record of your own. A file's source details (the run that made it, what that run read, the run's record) show beside the days, and Relationships shows the project's research graph as a list or drawn. Each day can have a recap the model drafts from its records, with what was done, found, went wrong and comes next, which you change, confirm or dismiss; Scheduled tasks drafts the last days' recaps each morning |
| Outline | A button in the conversation's header lists what you asked, in order; choosing one scrolls to it |
| Find in conversation | Cmd/Ctrl+F, or the command palette: a bar over the transcript marks every message, and every tool call, that contains the words; Return and the arrows move between them |
| Help | Documentation (home page, Settings, palette) opens the tutorials and Known problems (Settings) the issue tracker in the system's browser; Report a problem (Settings, palette) starts a conversation, in the open project or the built-in one, with the app's version, system and model in the composer, for the model to draft the report and a prefilled GitHub link |
| Settings | A search field narrows the pages to those about what you type. Pages: General (language; appearance: system, light or dark; a light and a dark palette from the WebView's; the size and font of the interface's text and of code; the send key; the workspace folder, used from the next start; whether each new project keeps its own database; notifications, sound and which of the system's sounds; update check; what the app opens on), Network (a route for model requests, for connectors and MCP servers, and for the code the model runs; a conda mirror, a Python package index and a CA bundle the model is told to use), Models (saved models with provider, endpoint, key and limits; presets, a default, a connection test; and subscriptions: sign in to ChatGPT, ChatGPT through Codex or SuperGrok to use their models without a key), ACP agents (programs on this computer that speak the Agent Client Protocol: add, change, remove, and Test, which starts one and shows its name, version and how it signs in, with a button for each way: signed in by the agent itself, or in the system's terminal), Conversation (steps per turn, continuing cut-off answers, automatic compaction and its threshold, suggesting what to ask next, reviewing turns, the reviewer model, the sub-agent model and the picture model for a model that cannot see), Skills (every skill with where it comes from and its tags, search, on or off, and Tags to give it your own tags in place of the ones it came with, kept under the WebView's `skill_tags`), Connections (your own MCP servers: add over HTTP or as a local program, test, switch off, remove; and the bundled literature and biology connectors with their tools and links, search, on or off, and, for the open project, each tool's Allow, Ask first or Deny and a connector's Skip approvals), Credentials (the service keys the connectors use, and keys of your own under an environment variable you name, all kept in the system keychain and given to the interpreters a conversation starts), Environments (Python, R and Node.js installed into Wisp's own data folder with progress, a log and Stop; the SSH hosts work can run on: add, change, remove, add from `~/.ssh/config`, check the connection and see what the host is, and which one new work goes to), Permissions, Hooks (your shell commands run at points of a turn: add, change, switch off, remove; and the open project's `.wisp/hooks.json` to review and trust), Usage (tokens in total, per day over the last thirty, by model and by project, and the skills and MCP tools the model called most, counted from its messages, the first nine and the rest as Other) and Storage (where the data is and how much room it takes) (how new conversations start, the open project's tool approval mode and the tools with a rule, tools that are always allowed); applied without restart |
| Inbox | Conversations in any project that are waiting for you; opens across projects |
| Read state | A finished answer is marked read once it is on screen in the active window |
| Transcript | Virtualized Markdown, selectable text, paginated history. Stop keeps the part of the answer already shown, in the transcript and in what the model sees next, and says quietly that the turn was stopped; messages waiting in the queue are held as after a stop, not a failure |
| Tool calls | One folded line each with outcome and the time the call ran (the wait for its approval is not counted); click for the verbatim input and output; interrupted calls stop claiming to run |
| Agent cards | A call that hands work to other agents is a card in its place: `explore` with its question, status and folded findings; `dispatch_subagent` with the subagent conversation's title, status and task, and a button that opens it; `delegate_tasks` with the batch's goal, status, task counts and a line per task (status, instruction, its conversation), Show in Agents and Stop while it runs. `subagent_status`, `stop_subagent`, `get_delegated_result` and a background batch's result coming back are one folded line naming the subagent or batch. Until the batches or the conversation list are read the call stays a tool row |
| Runs | A Runs tab: runs started by the conversation with kind, status, exit code, command and output tails; a run that has not ended can be cancelled, and one already stopping whose stop never came back can be force-cancelled (marked cancelled, as the WebView's Force cancel), and is followed until it ends. One that has ended and kept a workspace where it ran can have it deleted after a question (its logs are saved into the project first, and outputs never brought back are not lost without a second question); a cleaned run, or one whose cleanup failed, says so. A run that moves files between machines shows its phase, file, bytes, rate and time left on its card, and while it moves (and a few seconds after) in a Transfers tray above the composer that folds to one line. A finished run on an SSH host has a folder button: a dialog lists what it left there a folder at a time, with a name filter and More… for long folders, and the files and folders chosen (across folders) are brought into the project as the conversation's results, a folder as one archive, or deleted there after a question; the whole workspace can be deleted from it too. In the transcript each run has one card, under the call that waits on it while it goes on (a `run_in_context` still waiting on its run included) and under the call that submitted it once it has ended, so an explicit `monitor_run` leaves no second card: its state as an icon and a word, where and how long it ran, a transfer's meter, and, with the call opened, its remote folder, command and output tails; Ask, Move to background (a turn waiting on the run stops waiting with `wait_backgrounded` and finishes its reply while the run goes on; the conversation gets one message when the run ends, even after a restart), Cancel (Force cancel once it is stopping), the review dialog for a finished run on an SSH host, and Show in Runs for its whole output, log and clean-up. A run of the conversation that no loaded call names, going or ended within the last minute, has a card of its own placed as the WebView places its standalone cards (above the first message of yours sent after the run was made, else below the last row) that shows its folder, command and output and, once ended, can be dismissed while the window is open |
| Artifacts | Files a turn wrote are recorded when it ends; an Artifacts tab lists them for the conversation or the project and opens them, and lists each one's versions, any of which can be saved as a copy from its snapshot (checked against its checksum, up to 512 MB); By folder puts them under their folders, and each one's trail button says which tool call wrote it, with the code and Open the conversation |
| Side panel | Tabs: Files, Runs, Environments (this computer and the saved SSH hosts: attach one to the conversation so its runs may go there, take it away, check it, open a terminal or its folders, see the Python and R its last check found, see, start, stop and open the console of the conversation's Python and R there, keep the Python and Rscript paths its interpreters start with, list the project's runs there, list the files the project placed there and delete one no run needs after a question, and set where the project keeps things there: uploaded data, run folders and the results folder), Artifacts, Notebook, Provenance (the loaded part's tool calls with how each went, opening to what each was given and returned, with Show in the conversation), Agents, Highlights, Memos, Memory, Aside, each named in words, the open one in ink with a short teal line under it. − beside the open tab takes it away and + adds one back; the tabs kept are remembered, and opening a tab from elsewhere brings it back |
| Agents | The Agents tab lists the helpers the conversation sent off to explore: what each was asked, how it went, and what it found; the transcript draws those calls, and the subagents and batches the agent started, as cards |
| Aside | The Aside tab (or the command palette) asks the conversation's model a question about the open conversation; the answer shows beside it and nothing is added to the conversation. As in the WebView's side chat, the model first says what kind of question it is (about the conversation as a whole, a comparison of earlier and later, or a lookup of something said in it) and which phrases to look for; the answer is then told that scope. Only up to eight ranked excerpts go to the answering model, labelled [S1]… and listed under Evidence with who said them and why they were selected. The selector and evidence DTOs are shared with the legacy desktop. A lookup without a matching source displays an explicit insufficient-evidence message without calling the answering model. Ask aside under a message opens it with that message quoted in the question; with text selected in a file's text in the preview (plain text, a script, a table shown as text), the preview's Ask aside about the selected text quotes that passage under the file's name into the next question, as a chip with its × until it is asked |
| Quoting | Quote under a message puts it in the message box as a quotation after what you were writing, ready to answer; a selected passage is copied with Cmd/Ctrl+C |
| Quote / reuse | Under a message of yours, Quote / reuse starts a range of turns and End quote here on the same or a later (or earlier) one of yours ends it; a bar above the composer says where it starts until then, and Escape or Cancel gives it up. The dialog shows the turns (Original turns) or has the conversation's model distill them into an experience draft to edit (Distill experience, with an optional focus and Regenerate) and keep for this project or as a habit. Add to conversation puts the turns or the draft, as a quote naming the conversation and its turns, in front of the draft of a new conversation or another one of the project, and opens it to be sent from there. The destination list searches project titles independently of the sidebar; Load more conversations includes older writable conversations. Read-only destinations are excluded and checked again before adding the quote. Not offered on a turn still running or in a conversation an ACP agent runs |
| Favorites | A star under any message saves it as it reads now; an image in Artifacts can be saved as a figure. Highlights lists what this conversation saved; the Favorites page lists everything from every project, with search, a kind filter, the item in full, its source conversation and removal after a confirmation; saved code has versions, is edited into a new one, and is inserted into the open conversation as a request to run it again |
| Memory | One global switch; habits the model is shown in every project; a project picker for that project's daily notes, independent of the open conversation; add, edit and delete either, and save any message to one or the other, or press Suggest for the reviewer model's draft of what is worth keeping from its turn (the WebView's `turn_memory` prompt), with where it suggests keeping it; a weekly tidy that proposes merging or retiring habits for you to apply or dismiss; Clear all under the notes deletes every note of this project's memory after a question that names them (habits and other projects' notes stay) |
| Memos | Your own notes per project: add, edit, pin, copy, delete after a confirmation, and put one into the message box; a search field narrows the list to the memos whose title or text holds what is typed. `/memo`, typed or picked from the "/" menu, opens a picker of the project's memos, filtered by any words after it, that puts the one picked into the message after what is written there (one row opens the Memos tab when the project has none). The model is never shown them |
| Files | Project file browser, available before the first conversation, with a field that finds the project's files by name and Upload, which copies files you pick into the folder shown (never over a file that is there: a taken name gets `_1`, `_2`…); read-only text and Markdown preview, pictures (PNG, JPEG, GIF, WebP, SVG, BMP) with the WebView's zoom (a bar under the preview's header: zoom out, the zoom, which a click puts back to the preview's width, and zoom in, 25% to 400% in steps of 25; the wheel zooms about the pointer, and a drag moves a picture larger than the preview; each picture opens as wide as the preview) and its notes on regions (Select a region to ask about, drag over the picture, write a note: a numbered marker that follows the zoom; Send for AI revision puts the numbered notes with their regions in fractions of the picture as a quote in front of the message; Add to chat cuts the region out into `uploads/region_<time>.png` and attaches it, including a native-rendered SVG region; in marking a click on a marker removes it; notes last while the window is open; only in a conversation that can be written to), and Jupyter notebooks from local or SSH files as their cells with what each printed or returned (native PNG/JPEG/SVG figures and GIF animation with saved frame timing and loop counts, decoded on a worker, up to 32 MiB per notebook, 64 figures/animations, 256 frames per GIF and 16,777,216 total pixels across all frames; invalid or oversized figures retain their plain-text alternative and an explicit notice; Markdown and HTML image references resolve attachments within their own cell, accept embedded data URIs, and share decoded images and the native image budget; HTML tables have native static rendering, embedded PNG/JPEG/SVG/GIF data-URI images sharing the figure budget, and a saved plain-text switch (1 MiB HTML source, at most 32,768 nodes and 128 nesting levels); while Markdown and LaTeX outputs use the native text/math renderer; JavaScript/widget interaction, HTML styling, audio/video and external images remain unsupported; Show as text gives the file itself); a PDF as batches of up to twelve pages, drawn on the CPU by `hayro` (pure Rust, the same on macOS and Windows; a protected PDF is opened with the system's application), with Show the text for its text and tables; an alignment (Clustal, Stockholm, aligned FASTA) or a FASTA file as its sequences, one per row, residues coloured by kind (amino acids by property, nucleotides by base), a hundred columns at a time, with Show as text; a molecule (MOL, SDF, MOL2, a crystal's CIF with its asymmetric unit placed in its cell, or SMILES laid out flat from the notation, implicit hydrogens left out) as its bonds, double, triple and aromatic ones drawn as such, with its heteroatoms coloured, its name, and which of the file's molecules it is, and a structure (PDB or mmCIF) as its complete first-model atom/bond geometry in a native depth renderer, with an optional chain-coloured backbone view, drag rotation, wheel/button zoom, Shift-drag pan, fit reset and Show as text (the same reader is available for SSH molecular files); XLSX/XLSM/XLS/XLSB/ODS spreadsheets as native worksheet tabs and sparse grids with cell/formula inspection; Word, PowerPoint, OpenDocument text/presentations, RTF and EPUB documents as native text, tables and retained embedded pictures, without original page layout; local and SSH HTML/HTM/XHTML pages laid out natively with text, headings, lists, tables, links and embedded PNG/JPEG/SVG/GIF images, plus Show the source (whole UTF-8 files up to 32 MiB; native markup up to 1 MiB after image extraction, 32,768 nodes and 128 nesting levels; the same image/frame budgets as notebooks; no scripts, interactive controls, CSS or external/file image loading); new folder, new file, rename, and move to the project's trash; listed by name, newest first or largest first, folders first, in the order last chosen; as rows or as tiles, a picture of at most 16 MB as itself, the first 400 entries of a folder, remembered across launches |
| Composer | Native multiline input. Return sends and Shift+Return starts a new line, or, with the other choice in Settings, General, Return starts a new line and Cmd/Ctrl+Return sends; Cmd/Ctrl+Return always sends. While an input method is composing, Return goes to it. While a turn runs the same key queues the message: it is sent when the turn ends, or given to the running turn at once with the queue's lightning button |
| Plan first | The model investigates and submits a plan as a card; nothing is changed until you approve it, which leaves plan mode and starts the work |
| First-run guide | On a first run a dialog walks through four steps: welcome, what Wisp can do, a model (choose DeepSeek, Kimi or GLM and paste its key: DeepSeek's sets up deepseek-v4-flash as the default and deepseek-v4-pro beside it, Kimi's and GLM's their preset model as the default; or a link to Settings, Models for another provider), and the tools on this computer (install Python with uv). Get started or Escape puts it away for good, in this desktop and the WebView one |
| Import conversations | The import button in the conversation list's header lists the conversations Codex CLI (`~/.codex/sessions`) and Claude Code (`~/.claude/projects`) keep on this computer, newest first, with the first thing asked and the folder it was had in. Import brings one into the project in a group named `codex` or `claude`, with its messages and tool calls; importing it again brings in only what was added since, and leaves a conversation continued here alone. Choose This computer, a registered SSH host, or a registered WSL distribution (Windows only) in the same native dialog, then Refresh to scan again. SSH uses the saved connection and requires a successful environment probe. Remote scans list up to 200 files per provider and read at most 256 KiB per title; importing reads at most 32 MiB. Files outside the provider history directories, symlinks escaping those directories, and incomplete reads are refused. Tool session IDs deduplicate histories copied between machines; a longer source with a different history is refused and local messages are retained. Remote files are only read, never modified. Native-window and real SSH / WSL acceptance remain pending. **Choose Wisp session archive** opens a saved session ZIP for review. **Import this archive** brings its messages and available files into the selected project. **Open it** opens the imported conversation. |
| Delegated tasks | The model can hand a batch of dependent tasks to temporary agents and wait for their results; a plan card asks first when a task can change files, run code or use a remote model. Each task works in a watch-only conversation under the one that started it. The Agents tab lists the batches with each task's status, summary and conversation, and stops a running one |
| Subagents | The model can start a subagent: a conversation of its own for one focused task, listed under the conversation that started it; in its composer's place a card says it is watched and offers Open the parent. When it ends, a report is added to the parent, whose agent goes on to handle it |
| Read-only conversations | A conversation that cannot be written to shows, in place of the message box, one card in the composer's column that says why and offers the way on: a subagent's (Open the parent), one whose research is archived (View the archive / Continue research, which opens the research archive), the source of an exploration round that is not settled, an exploration that no longer runs (the bar over the conversation keeps the round's own actions), and a branch frozen as read-only history because it was brought back or its source lost the turn it split from ("This branch is frozen as read-only history", with Open the source conversation while the project's list names it). Send, the send key, Queue, typed and menu commands that write, attaching, dropping and pasting files and the add-context box all do nothing there. Its messages offer no Edit and send again; a branch, frozen or not, offers no Branch from here; a frozen branch offers no Review (this turn or from the menu) and only Copy to another project, never Move |
| Conversation timer | `/timer 30m <prompt>` gives the open conversation its timer (setting it again changes it: one per conversation). While it has one, a strip above the composer shows the prompt, how often it repeats and when it fires next (or that it is paused, and why its last firing failed), with Pause or Resume and Cancel timer; it is kept by the host, so it is there after a restart |
| Explorations | On an answer, Start an exploration from here names one and continues the conversation in its own copy of the project; more candidates of the same round start from the same answer. The source shows a bar with each candidate and Abandon the round; a candidate shows its status, View changes and keep (what it changed, what the mainline changed meanwhile, why it cannot be kept), Discard, Back to the mainline and Abandon the round; when it cannot be kept, Show both folders and Finish by hand |
| Bringing a branch back | In a branch, Bring back in the conversation's toolbar has the model summarise what the branch did since it split off; you read and change the summary, and Bring it back adds it to the conversation the branch came from, which reads it from then on, and opens that conversation, where it shows as a Merged branch result card naming the branch: press it for the summary and Open the branch. A branch is brought back once |
| Approving a plan | When the model sets out a new plan it waits for you: the plan's steps show above the composer with Approve, Turn down, and a box to say what should change; Send feedback (or Return in the box) turns the plan down with your words, which the model reads to revise it |
| Working plan | When the model sets out or updates its plan for a long piece of work, the update is a checklist in the transcript (done, in progress, to do, dropped), and while steps remain a line above the composer says how many are done and which is next |
| Thinking | What the model is thinking, above the composer, while it thinks; afterwards it stays in the transcript as a folded Thought ahead of the answer, to open when wanted |
| Conversation options | Model, reasoning effort and execution target persist and apply from the next message. Full access is a separate live, per-conversation grant: applies to eligible pending/future operations, revokes immediately for later operations and clears when the host exits |
| Usage | How full the context is, and the tokens the running or latest turn used |
| Questions | When the model asks, a card with its options: one click answers, or type the answer |
| Messages | Copy any message as Markdown |
| Attachments | Attach files with the system dialog or by dropping them onto the conversation, or add a project file, an artifact, an environment (this computer or a saved SSH host), a runtime, another conversation, a skill or a workflow from the add-context box; shown as chips until sent. A memo picked there is put into the message as text |
| Drafts | Survive navigation; preserved on send failure, cleared on durable acceptance |
| Execution | Shared agent/tools, streamed snapshots while running, stop and errors; while a cut or refused model request is retried inside the turn, a bar above the composer says so in the WebView's words (which attempt of how many, the wait before the next try or Reconnecting, the last error), and what the cut attempt had streamed is taken off the answer |
| Approvals | Exact pending request, its input as a person reads it (a lone code or command argument as it is, other arguments a line each, multi-line ones such as a file's text under their name); allow once, allow that tool for the rest of the conversation, always allow it in this project, or deny |
| Escape | One window-level stack: Escape closes only the topmost of command palette, file preview, Files panel, Settings, title editor, delete confirmation, remove-project confirmation, the Full access question, the model and effort menus, the remove-model question, the sort menu, select mode and its group menu and delete question, a group's name field, actions and delete question, the conversation's group and move menus, the go-back question, the memo editor and its delete question, the memory project picker, the memory editor and its delete question, the question before Clear all of the memory, the share dialog, the Favorites page, its remove question and an edit of saved code there, the journey's relation details and run record, the menu of a document's tab in the centre (a document itself is never closed by Escape), the question about a script changed on disk and the one before closing over unsaved edits, and, after all of them, the newest card for another project's conversation |
| Shortcuts | Cmd/Ctrl+K opens the command palette; Cmd/Ctrl+P opens it with only its commands, as the WebView's action palette; Cmd/Ctrl+N starts a conversation in the open project; Cmd/Ctrl+, opens Settings |
| Lifecycle | Background IO, stale-result rejection, cancel/clean workers on exit |

The host lists 100 conversations of a project at a time, newest first, and
says when it left older ones out; the sidebar then offers Load earlier
conversations (Load more matches for a search), which lists the next 100
under them. Every refresh reads all the pages loaded, so selection, scroll
position, open groups, pins and picks stay as they were. A pinned
conversation older than the pages is listed anyway. The phone and web
clients' `remote_sessions` list is unchanged: the newest 100. Drafts do
not yet survive app restarts. Messages are
text-only. The initial project keeps the embedded host's `Server` name; opened
folders use their own names.

Runs, status and the inbox use commands the embedded host already serves.
Conversation management and organisation, Settings, the home page, search and
project file access are host operations in `crates/wisp-server/src/desktop.rs`. They are
typed methods the desktop calls in-process, not dispatch commands, so the
remote allowlist is unchanged and a paired mobile client cannot rename,
delete, reconfigure or read a project's files without a conversation.

Conversation search no longer matches the instructions every conversation
starts with. That clause lives in the shared store
(`search_sessions_with_options`), so the WebView's search changes the same
way: a word that occurs only in the system prompt used to match every
conversation and now matches none.

Limits of this slice:

- Models are API models, subscription models, or an ACP agent for a
  whole conversation (see ACP agents). Image or video models are not
  ported.
- Subscriptions follow the WebView (`codex_login.rs`): Sign in with
  ChatGPT opens the browser and listens on `127.0.0.1:1455` for the
  answer, or takes the address the browser ended on when it cannot reach
  this computer; ChatGPT through Codex also offers a code to enter on
  another device, and SuperGrok only that. The OAuth exchanges are
  `wisp-llm`'s and go by the Network page's subscription route. The
  credentials are kept in the system keychain under the WebView's names
  (`chatgpt_subscription`, `codex_subscription`, `xai_subscription`), so
  either desktop's sign-in serves both, and one sign-in serves every
  model of its subscription. Keeping a sign-in adds a model of the
  subscription when there is none (its default model, made the default
  when nothing else is); the model can be changed in the form without a
  key. Before each turn the access token is refreshed when it is within
  minutes of expiring, and the rotated token is written back. Signing out
  keeps the models, marked as waiting for a sign-in. ChatGPT through
  Codex keeps a pool of accounts as the WebView's `codex_accounts.rs`
  does (each under `codex_account:<id>`, their order under
  `codex_accounts`): every sign-in joins it, one account is in use for all
  Codex models, Use switches, Remove asks first and hands over to the next
  account (or signs out when none is left), Check usage asks ChatGPT for
  each account's short and weekly windows, and Import from Codex CLI
  brings in `$CODEX_HOME/auth.json` (else `~/.codex/auth.json`) and
  CLIProxyAPI's `~/.cli-proxy-api/codex-*.json`, the newest copy of each
  account. Usage is asked for on request rather than whenever the page
  opens. Nothing is offered while models come from `WISP_*`
  variables. A broken model chosen for a
  conversation is reported when a message is sent, not replaced silently.
- Deleting removes the conversation and its messages; files it wrote stay in the
  project. A running conversation must be stopped before it can be archived,
  deleted, copied, moved, rewound or branched. There is no export, import or
  share yet.
- Going back to a message removes it and everything after it from the
  conversation for good. Files those turns wrote, their runs and their
  artifacts are not undone, and files that were attached to the message are
  not re-attached. The desktop names the message by how many of your messages
  follow it and what it says; if that does not match the saved conversation
  the host changes nothing and says so. This replaced counting rows, which is
  how a past release cut a conversation in the wrong place.
- A branch is a copy: the model's context through the chosen turn, in the same
  project and group, with the source's model, effort, Plan first and Full
  access. It is linked to its source for display only, so it can be rewound
  and branched like any conversation. The WebView's branch cards and merging a
  branch back with a summary are not ported, and a branch made here does not
  take part in them. A conversation cannot be deleted or moved while it has
  branches; delete those first.
- Subagents follow the WebView's `subagent_tool.rs` and `dispatch.rs`. A
  conversation's agent gets `dispatch_subagent` (a new subagent, or a
  follow-up to an idle one it started), `subagent_status` and
  `stop_subagent`; only the conversation that started a subagent may use
  them on it. Each dispatch gives the child the parent's execution
  contexts and default compute target, and the configured subagent model
  (or the parent's with `model_tier: inherit`); the instruction arrives
  with a brief saying the researcher only watches. A subagent's own turns
  get none of those tools, nor `ask_user` or `map_items`, and a send from
  the desktop or a chat to its conversation is refused. When its turn
  ends, the parent's model reviews the outcome into a report (a plain one
  if it does not answer within a minute), which is added to the parent
  once that conversation is at rest; the parent then resumes without a
  new message, told what came back and the request it originally
  answered. A child that stopped at its step limit holds
  `dispatch_subagent` in that resumed turn, so the researcher is asked
  first. Dispatching asks first, like other tools that set work going,
  unless the conversation has full access. A child's turns keep asking
  unless the researcher explicitly enables that child's own live grant;
  the parent's grant and new-conversation default never authorize it. Not ported: the side
  model's automatic answer to a subagent's approvals (its own approval
  card is answered in its conversation).
- Delegated task batches follow the WebView's `delegation_tool.rs`,
  `dynamic_workflow.rs` and the native path of `delegation_runtime.rs`.
  A top-level conversation's agent gets `delegate_tasks`: a goal, shared
  context and up to eight tasks, each with an id, an instruction, the
  tasks it depends on and the capabilities it needs (reasoning, reading
  the project, also writing it, running code in an execution context,
  an independent review; looking at images when a vision model is set
  up, and making figures with Python or R when the runtime is
  installed). The batch is resolved by the same capability policy as the
  WebView's and kept in the same agent-workflow tables. Independent
  tasks run two at a time and a task runs once what it depends on has
  succeeded, with their results passed in; one whose prerequisite failed
  is blocked. Each task works in a conversation of its own under the
  one that started the batch, named after its id and instruction,
  watched and not written to, on the subagent model (or the
  conversation's own with `inherit`). It has only the tools its
  capabilities grant and uses them without asking; before anything runs
  the researcher approves the batch on a plan card listing each task
  and why it needs approval (changing files, running code, a remote
  model), unless the conversation has full access, and `delegate_tasks`
  is not asked about a second time. A refused batch is not kept. The
  agent gets back each task's status, summary, small data, evidence and
  usage in the same turn, and reads a full result with
  `get_delegated_result`. Stopping the turn stops the batch and its
  tasks. With `background` the agent gets a handle at once and the turn
  ends; the batch runs on (its card's Stop ends it), and when it is over
  its result is added to the conversation once nothing runs there, shown
  as what came back rather than as a message of the researcher's, and
  the agent is resumed to sum it up. A batch the app closed on is marked
  failed at the next start; the desktop then delivers what its tasks
  left, and every half minute delivers any result not yet delivered.
  The window follows a turn the host started in the open conversation by
  itself.
  Batches are not offered inside an exploration, and a frozen project
  lets only read-only tasks run. A task can be done as one of the
  researcher's experts (`specialist_id`), which gives it the expert's name
  and instructions, as the WebView's specialists do; it runs on the
  task's own model rather than the expert's, and
  its card says which expert it was. A batch that failed or was stopped can
  be run again from its card: it is checked against the models and tools
  there are now (and refused if they changed), tasks that succeeded keep
  their results, the others run again in the background, and the result
  is delivered like a background batch's. Before that, each task that did
  not finish shows its token budget with Change: the number typed there
  (0 for no limit) is the task's budget for the rerun, resolved again as
  if the task had asked for it, as the WebView's retry budget is; nothing
  else of the plan changes. A task granted the `delegation` capability
  (approved on the plan card like other grants) may start one batch of
  its own from its conversation, as the WebView's nested delegation does:
  that batch is resolved within what the task was granted (its other
  capabilities, model, permissions, context and budget, never delegation
  again), counts against the root batch's limits, runs while the task
  waits (never in the background, and asking no one), and its tasks are
  named `task/subtask`, work in conversations under the task's, and are
  listed, marked Nested, in the task conversation's Agents tab; it runs
  again only with the task that started it. In a clean Git project a task
  can be `isolated`, as in the WebView: it works in a temporary Git
  worktree of its own (its card says Own worktree); what it leaves running
  there is stopped, the artifacts it recorded are kept with the project,
  and when it succeeds its changes are cherry-picked into the project
  after a conflict preflight, otherwise (or on a conflict) they are kept
  as a patch artifact of its conversation and the project is left as it
  was; the worktree is removed either way. Named task models, all three budget
  dimensions and enabled research connectors are now supported through the
  workflow editor (section 8); an expert's own model remains separate from
  the task's explicit model selection.
- Method search follows the WebView's `method_search.rs`. Its first half
  is here: `prepare_method_search`, offered to a conversation's agent and
  to delegated tasks that may run code, freezes a Python target symbol,
  its evaluator and inputs (and an optional final-verification file) as
  artifact versions, runs the baseline the asked number of times with the
  local Python and its `wisp_evaluate:` protocol, proves a candidate is
  reachable with a failing sentinel, and returns the frozen spec and audit
  report ids. The search coordinator follows `method_search_coordinator.rs`
  too: a durable `method_search` Run that proposes candidates with the
  model (the host supplies the provider), evaluates each in a fresh
  workspace, keeps its budgets of candidates, cost and wall time, pauses,
  resumes and cancels at candidate boundaries, runs the final
  verification and promotes the top candidates as artifacts. The host
  answers for its Run as the WebView's commands do: its details (the
  frozen contract and audit, candidates, strategies, outputs), Start once
  the contract was read (refused without the model the starting batch
  step approved, and inside an exploration), Pause at the next candidate
  boundary, Resume from the checkpoint, and Cancel (also the Runs tab's
  Cancel); candidates are proposed by the conversation's sub-agent model,
  or its own, capped at 8192 output tokens. A search the app closed on is
  paused at the next start, and one running at shutdown pauses. A
  delegated batch starts a search as the WebView's run activity: a task of
  `task_kind: "run_activity"` names a local `method_search`, the task that
  prepares the contract (a direct dependency whose `output_schema`
  requires `method_search_spec_artifact_version_id`) and bounded budgets
  (1–50 candidates, at most a week of wall time, an evaluator of at most
  300 s, a cost ceiling). The step is sealed to this computer's execution
  context and the batch's default model, so such a batch is always
  approved first; when the step is reached its Run waits in Draft until it
  is started, and when the search ends the batch carries on from it and
  its result reaches the conversation. In the Runs tab a method search
  has a Search card, as the WebView's: its frozen contract (objective,
  target, evaluator, metric and direction, the audited baseline and noise
  floor, whether a candidate is reachable, budgets, protected files,
  guardrails, constraints and whether a held-out check follows), Start
  for a draft, Pause while it runs and Resume once paused (Cancel is the
  run's own), its progress (phase, best score, candidates scored and
  failed, cost, strategy, last checkpoint), the files it promoted (the
  selected method, the top candidates, the candidate history and the
  verification report, each readable in place from its checksummed
  snapshot), every candidate with its rationale or error, the strategies
  it leans on, and the durable record's state. The card reads the host
  through the shared `wisp-dto` details and follows its run as the
  conversation's snapshot moves on.
- Explorations follow the WebView's `exploration_commands.rs`,
  `exploration_promotion.rs` and `exploration_workspace.rs`, whose
  services and tests are carried over. The first candidate of a round
  freezes one checkpoint: the conversation up to the chosen answer, the
  project's records, and a snapshot of its files as they are (small
  regular files copied into a content-addressed store under the data
  folder, the rest referenced and listed in the copy's
  `.wisp/exploration-references.json`; symlinks are not followed). Each
  candidate gets its own copy of the files under the data folder's
  `explorations/` and its own conversation, whose turns work in the copy,
  read only inside it, may not name the mainline's folder and are told so.
  The source conversation is frozen, and the project's other
  conversations keep to tools that change nothing until the round ends;
  rewinding, branching, moving, archiving or deleting the source or a
  candidate is refused meanwhile, as are project sync and removal.
  Keeping one is fast-forward only: it is refused when the mainline
  changed what the candidate changed, its records moved on, or a
  referenced file changed, and the preview's guard must still match;
  otherwise its files are applied through a journal that is rolled back
  (never over an outside edit) or finished at the next start, its
  conversation continues the source conversation, and the other
  candidates go. Discarding the last candidate or abandoning the round
  leaves the mainline as it was. Candidates are not listed in the sidebar
  (the session lists leave them out, as the WebView's do): they are opened
  from the bar over the source. A conversation run by an ACP agent, a
  branch, or a candidate cannot start an exploration. The Files tab shows
  the mainline's files, not a candidate's copy.
  ACP conversations in the same project wait until the round ends: an
  external agent owns tools outside Wisp's bridge, so Wisp cannot enforce
  the project's read-only lock on them. The composer explains this, and
  admission refuses direct and queued prompts before prompt hooks or ACP
  launch, including Full access and plan-first conversations. Rejected
  queue entries stay queued; an existing ACP session can resume after the
  round ends. The project's activity lock covers prompt preparation as well
  as execution, so an exploration cannot start between the freeze check and
  a prompt hook completing. ACP inside exploration candidates is unsupported
  in both the legacy WebView and GPUI; it is a shared product limitation,
  not a missing GPUI migration. Offline process tests cover these boundaries.
- A group holds a conversation together with its branches. Group names are
  unique in a project, ignoring case, and at most 60 characters. Groups are
  reordered one place at a time; conversations are not dragged. Sections show
  only while browsing: search results keep the host's order and the archive is
  a flat list. Date sections are spans of elapsed time (24 hours, 7 days, 30
  days), not calendar days. Which sections are folded is forgotten on restart.
- Copying or moving takes the transcript only: files, runs and artifacts stay
  in the project they were made in, and a moved conversation gets a new id.
  The conversation keeps its model, effort and Plan first choices and goes
  back to Ask first, since Full access was given for other files. It arrives
  read. The WebView's option to move artifacts along is not ported.
- A batch applies the single-conversation rules one by one and carries on
  past a refusal, so a running conversation is left while the rest change.

- Files shows the local project root only, one directory at a time (at most
  2000 entries), hides `.wisp`, `.git`, links and special files, and previews
  the first 1 MB of a text file. Markdown up to 256 KB is rendered; larger or
  other text is shown verbatim and read-only, except R and Python scripts.
- A script is edited only when it was loaded whole: one over 1 MB, one
  with more than 8,000 lines, or one that is not UTF-8 text is shown
  read-only with a line that says why, as the WebView does. Other text
  files (Markdown, shell, JSON, …) are not edited, as in the WebView. The
  editor numbers lines but does not colour the code: the component's
  language grammars are a build feature the app does not take. There is
  no "Selected lines" label as the selection changes. Saving goes through
  the host's project-file confinement (inside the project after links are
  followed, never `.wisp` or `.git`, an existing UTF-8 file, at most 8 MB),
  is refused while the project is frozen for an exploration, and records
  no artifact version, as in the WebView. A file of mixed line endings is
  saved with the more common one. Drafts live in the window: quitting the
  app (Cmd/Ctrl+Q) does not ask and they are lost, as they are in the
  WebView. Running needs an open conversation. The editor offers this
  computer and registered SSH or WSL targets. Run script reads the file from the project
  folder, so it is refused in an exploration's conversation, whose
  interpreter works in the exploration's copy; Run still sends the code.
  Both Run and Run script use the target selected in the editor.
- The window has one file preview, drawn in the Files tab or in the centre.
  Previewing a file in the Files tab while a document is shown in the
  centre puts the centre back on the conversation, the document's tab kept;
  choosing the tab again takes the preview back and the Files tab returns
  to its list. The WebView previews a Files-tab file in a modal over its
  centre document instead. A conversation that comes back while the Files
  tab is previewing shows itself rather than the document it showed.
  A supported local file linked in a new answer is captured when the host
  saves the message. Click the file below the answer to open its read-only
  snapshot in the centre. Bound pictures use that version inline as well.
  **Open workspace file** opens the current project file in another tab.
  The Artifacts version list and a captured Journey output or input open
  the stored version even after the working file changes. Earlier messages
  imported with bindings keep them. Messages without bindings retain the
  older path-based behaviour.
  Escape ends a divider drag at its current width, leaving both the document
  and conversation open. The gesture joins the window Escape stack as soon
  as dragging starts, so it works without moving keyboard focus, including
  when the terminal had focus. An overlay opened above it consumes the first
  Escape. Mouse release and cancellation remove the gesture's stack entry.
- The palette finds files by name, not content. Each project is walked
  breadth-first for at most 20,000 entries, skipping links, dot-folders,
  `node_modules` and `__pycache__`, so a file deep in a very large tree can be
  missed. A project found there has a button that opens it in a new
  window; while a project is open, a file of that project or another
  conversation has one that adds it to the message being written.
- The desktop now loads the skills that ship with Wisp (`skills/` in a
  checkout; an installed build has to name its resource directory) after any
  directory in `WISP_SKILLS_PATH` and your own skills in `~/.wisp/skills`
  (the WebView's personal folder, which wins over the bundled ones), then
  the project's own `skills/` and `.wisp/skills/`. A headless host reads
  no personal folder. Before, only the last two and the variable were read, so a
  desktop without the variable had no bundled skills. A headless host is
  unchanged. Turning a skill off uses the WebView's list (`disabled_skills`)
  and applies to every project from the next turn: the model's skill tools
  and the add-context box no longer offer it. Per-project enabling is
  not ported.
- The host now gives every turn the bundled literature and biology
  connectors (`wisp-bio`: PubMed, bioRxiv, UniProt and the rest), which the
  WebView has always had. They only read, so they never ask for approval, and
  their schemas are deferred, so they do not fill the prompt. Turning one off
  uses the WebView's list (`disabled_connectors`). They follow the Network
  page's route for connectors. Per-conversation connector grants are not
  ported.
- Your own MCP servers are kept in this database (`desktop.mcp_servers`), not
  in the WebView's list, so each desktop has its own. A server is reached
  over HTTP, with an optional bearer token and headers of your own (a
  header named Authorization is sent in place of the token), or started as a
  program on this computer with environment variables of your own. The
  names are saved with the server; their values are kept together in the
  keychain (`desktop.mcp.<key>.<server>.extra`) and are never shown again: a
  name written with no value keeps the saved one, and a name left out is
  forgotten. An HTTP server's **Route** can inherit the connector route,
  use a proxy URL or use `none` for a direct connection. OAuth sign-in uses
  the system browser and the shared Rust service, with credentials in the
  keyring; see [MCP OAuth](#mcp-oauth-in-the-native-desktop). Connections are
  kept between turns and closed when a server is changed, switched off or
  removed, and when the app quits. The model calls a tool as
  `<server>__<tool>`; every such tool asks before it runs, and that question
  cannot be answered "for this conversation" or "always". A server that
  cannot be reached gives a turn no tools and says why in Settings; it never
  stops the turn. MCP Apps are not ported.
- Credentials holds the keys the connectors read (the NCBI key and contact
  email, and the OpenAlex key) and the WebView's two for command-line
  tools: InfiniSynapse (`INFINISYNAPSE_API_KEY`) and SCIMaster
  (`SCIMASTER_API_KEY`). They go to the keychain under this data directory's
  own names (`desktop.service.<id>.<name>`), never into SQLite, are read at
  the start of each turn, given to the interpreters under those names, and
  are not handed back to the window once saved. As in the WebView, saving
  the InfiniSynapse key runs `agent_infini init` with it (refused, with how
  to install it, when the CLI is not found on the PATH or in
  `~/.infini/bin`), and the SCIMaster key is also written into
  `~/.scimaster/config.json` (readable by you alone), where `sci` reads it,
  and taken out of it when cleared. The WebView's keys are a separate set and
  are not read.
- Network keeps the WebView's value under its key (`network_settings`). A
  route is empty (follow the system and the environment), `none` (connect
  directly) or an `http`, `https` or `socks5` proxy address; an address with
  a user name or password in it is refused, because it would be kept in the
  database in the clear. Model requests and the bundled connectors take
  their route from the next turn, MCP servers reached over HTTP reconnect
  when the page is saved, and the code route is handed to the commands the
  tools start as the usual proxy variables. That last one is one value for
  the whole app, as in the WebView. A model request that cannot connect says
  which route it took. The mirror, the index and the CA bundle are advice in
  the prompt of every turn, not a rule; nothing checks that they exist. The
  subscription sign-in route is used for signing in to ChatGPT, Codex or
  SuperGrok and for renewing that sign-in. A saved model can have a route of
  its own (its Route field: empty follows the page, `none` connects
  directly), which wins over the page's model route for every request made
  with it; so can an MCP server over HTTP, over the connector route.
  Bring over applies imported Network settings through the same validation and
  live-update path as this page: existing MCP connections close and reconnect
  on the imported route, and the code proxy changes without restarting the app.
  Blank routes still follow the system; `none` still means direct. A legacy
  `proxy_url` imports as the model route only. Malformed structured settings and
  URLs containing credentials are refused before any Network fields are saved.
  Existing native settings continue to win on repeat imports. A changed
  connector route also invalidates previously drafted research-task authority.
  Offline tests cover a cached MCP connection moving between two loopback peers,
  legacy import, invalid input and preservation of native edits. Native-window
  acceptance: bring over Network routes into a fresh native data directory,
  check Connections immediately, then edit a route and repeat the import to
  confirm the native choice remains in effect.
- Environments keeps SSH hosts in the WebView's list (`ssh_hosts`) and
  registers each as the execution context `ssh:<name>`, which is what the
  model passes to `run_in_context`. Every turn's prompt names them and the
  one new work goes to, in a conversation that was started earlier too. A
  host is a name plus either an address or nothing at all, in which case
  OpenSSH resolves the name from `~/.ssh/config`. Wisp keeps the path of a
  key file, never the key, and signs in with your keys, agent and config,
  or with a password: Sign in with, A password keeps it in the system's
  keyring under the WebView's name (`ssh_password:<name>`), never in the
  database, and the WebView's one-shot askpass answers the host's prompt
  with it for runs, checks and terminals; the list says whether one is
  saved, the form never shows it, a password left empty keeps the saved
  one, and going back to a key or removing the host drops it. Work is
  refused on a host until a check of it has passed: Check
  connects once, without prompting, and records the system, processors,
  GPUs, scheduler and the Python and R it found, which is also what the
  model is told about the host; a check that fails records why, and the
  model is told not to try the host. The check is the WebView's probe
  (`wisp_runs::context_probe`). On Windows use **Find installed distributions**
  to register WSL distributions, then probe the distribution to discover
  its tools. The Windows Environments side panel also offers discovery and
  shows each registered distribution with Check, Terminal, Runtimes and
  Interpreter paths. Its runtime detail has the same current-conversation
  Python/R controls and other-project inventory as Local and SSH. Path forms
  use canonical context IDs: saving WSL paths cannot change a similarly named
  SSH host or Local settings, and replies from another or reopened form are
  ignored. Saving leaves running workers alone; Restart reads the new paths,
  while empty fields restore the last probe's detected interpreters.
  WSL cards and starts are Windows-only. Offline tests use fake runners and
  workers; they never start a distribution. Native-window and real WSL
  acceptance remain pending: discover a distribution, check it, open its
  terminal, start Python and R, inspect variables, edit paths and restart,
  then clear the paths and verify detected paths return. Check the same-named
  SSH host remains unchanged, and press Escape immediately after opening
  either detail to close only that detail while Environments stays open.
  A remote host's interpreter
  paths and its storage locations are in the side panel's Environments tab. Removing a host keeps the
  records of runs made on it and puts new work back on this computer if it
  was the default.
- The first-run guide follows the WebView's: it is shown while the
  shared `onboarding_done` setting is unset. Its model step offers
  DeepSeek (chosen at the start, as in the WebView), Kimi and GLM, from
  the same presets as Settings, Models: DeepSeek's key sets up its two
  models in the host, Kimi's and GLM's save the preset's address and model
  (limits from the catalog) and make it the default. The key goes to the
  system keychain through the same path as Settings, Models; the step is
  skipped when models come from `WISP_*` variables, and Open the …
  console opens the chosen provider's key page in the system browser. Its
  tools step starts the same install as Settings, Environments. Unlike
  Settings, it offers Wisp's own Python also when only a Python Wisp did
  not install was found (such as the one from Apple's developer tools):
  that one often lacks the analysis packages and installing into it can
  need administrator rights, so the step says so and offers Install
  Wisp's Python; once Wisp's Python is installed the offer goes. With no
  model at all Settings, Models opens by itself at launch, but not while
  the guide shows: the guide's model step asks for the model, and the page
  behind it had its fields covered. The WebView's
  local environment panel (tools detected on the system) is not ported.
- Tools on this computer is the WebView's managed toolchain, ported into
  the host (`src-tauri/src/toolchain.rs`): a checksum-pinned pixi installs
  uv, Python 3.12, R (with jsonlite) and Node.js 24 from conda-forge under
  `<data>/toolchain`, and uv makes Wisp's Python environment at
  `<data>/python/.venv` with the bundled analysis packages. Nothing is
  installed until Install is pressed, it needs no administrator rights,
  and the user's own pixi, shell profile and `PATH` are left alone.
  Downloads take the Code requests route, the conda mirror, the Python
  index and the CA bundle from Network. When it ends the paths are saved
  on the Local environment the WebView reads, the managed folders lead
  `PATH` for shell commands and runs. Conversations read the interpreter
  saved on Local first; without a saved or detected path, Python uses the
  managed environment before discovery, and R uses the R installed here
  before one on `PATH`, checked each time it
  starts, so an install takes effect without a restart. There is no
  first-run wizard and no detection of tools installed elsewhere; one
  install runs at a time and the page follows it while it is open.
- A conversation may run its work somewhere other than the default: the
  composer shows where once a host is saved. The choice is kept the way the
  WebView keeps it (`frame_default_execution_context:<conversation>`), is
  carried into a branch and a copy, and is dropped when the host is removed.
  It decides which host the prompt names as the one work goes to, and so
  where the model starts runs; it is not a restriction, and the model may
  still name another saved host. The model's `python` and `r` start there
  too when a call names no `context_id`, as in the WebView: the choice is
  attached to the conversation on its first use, and a call naming a host
  the conversation has not attached is refused. On a host the interpreter
  starts only after a passed check, with the path kept on the host (its
  interpreter form in the side panel's Environments tab) or the one the
  check found; its worker is copied once per checksum to
  `~/.wisp-science/runtime/` there and run over `ssh` with the host's own
  settings, in its working folder. The shell and the file tools stay on
  this computer, as in the WebView. Registered WSL distributions are also available. The model
  can keep a host's Python or Rscript path with the WebView's
  `set_runtime_interpreter` (`wisp_runs::runtime_config_tool`), which
  restarts the conversation's interpreter there if one is kept, including
  `local`. The native launcher re-reads saved paths on every launch/restart;
  a missing configured file fails rather than silently choosing another
  interpreter. Local Python retains its service environment and local
  Python/R use their own conda prefix paths when applicable. On Windows,
  R starts the direct binary behind its architecture shim.
  The Environments tab's **This computer** card now has **Runtimes** and
  **Interpreter paths**, using the same Local settings as Settings. A form
  edit does not restart an existing interpreter; its console's Restart uses
  the new path. Clearing a field restores saved detection or automatic
  discovery without changing other tool paths. Local and SSH runtime cards
  read availability before enabling Start, with Refresh to re-read it; this
  never contacts a remote or starts an interpreter. Remote connection checks
  still apply at launch. The runtime detail also lists other projects'
  mainline interpreters in the same environment, with project and conversation
  names, variables, Stop, Restart, Dismiss after stopping, and Open conversation.
  The current project shows only the selected conversation; exploration
  conversations see only their own workers. Ownership comes from the stored
  conversation scope, even when the worker key uses a working folder and its
  default scope. Actions revalidate that owner, context, runtime ID and generation;
  a stale card cannot stop or restart a replacement. Restart also respects frozen
  and archived conversations. Reading the list creates no managers or workers.
  Targeted fake-worker coverage checks visibility, owner routing, stale/forged
  handles, frozen restarts and stopping only the selected instance, including
  interrupting a variable inspection that is still waiting for its worker.
  Native-window acceptance remains pending: open interpreters in two projects
  and multiple conversations on the same environment; check the owner labels,
  Inspect/Stop/Restart/Dismiss and Open conversation, then confirm an exploration
  shows only itself. Refresh after a restart and verify an old card cannot act
  on the replacement. Press Escape immediately after opening the runtime detail:
  it closes while Environments stays open.
  Targeted fake-launcher tests cover path selection, restart, clearing,
  missing paths and environment boundaries; native-window acceptance remains
  pending. Manually verify both card forms and Settings show the same paths,
  a running interpreter keeps its path until Restart, an unknown interpreter
  disables Start, Refresh follows configuration changes, and Escape closes
  the open detail while leaving Environments open.
- Conversation settings apply to every turn this host runs from the next one
  on, a paired phone's included. Steps per turn replaces the `WISP_MAX_ITER`
  the host was started with once it is saved; at the limit the model is asked
  for a last word without tools. Compaction uses the WebView's keys
  (`auto_compact`, `auto_compact_percent`), and so does Continue cut-off
  answers (`auto_continue`, `auto_continue_limit`, 1 to 100 and ten by
  default): an answer stopped at the model's output limit is carried on by
  the agent itself, at most that many times a turn. Compaction on a model
  switch and after idle hours are not ported.
- The sample project is four small text files with made-up numbers,
  written into a new folder ("Wisp sample project", numbered if that
  exists) under the folder you choose, never over anything. It is an
  ordinary project, and asking about it uses your model. Removing it is
  removing a project.
- Example conversations are the WebView's example project: the
  recordings in the bundled `seed/` folder (`manifest_*.json`, and the
  figures and tables of two of them in `assets_*.tar.gz`), found where the
  bundled skills are. Reading one asks no model and writes nothing.
  Copying one into a project writes its notes and files into the project
  folder (the archives' files at its top, by name), skips any path that is
  already there, and only takes plain files from the archives; the conversation keeps the recorded
  answers and tool results (the plans are left out, as the WebView leaves
  them) and is named after the example. The title is the first sentence
  of the recorded request.
- A host's file is read for a preview with the WebView's own scripts
  (`wisp_runs::remote_file`, which `src-tauri` now calls too), each the
  remote command of one `ssh`, the path single-quoted as data: text as its
  first megabyte with the file's whole size (the header says when it was
  cut), a picture whole up to 32 MB (one larger by the listing is not
  fetched, and the host refuses one that grew past it); a PDF, an Office
  document or another kind that is never text is not fetched and says to
  copy it here, and a notebook, an HTML page, an alignment or a structure
  shows as its text. The bytes stay in the window: nothing is written into
  the project. Files cannot be renamed or removed from the Files tab (the
  WebView cannot either), and there is no field to type a folder's path,
  which the WebView has. The host has to have passed a check in Settings,
  as for runs. Each folder is one SSH request over
  the run manager's connection with a twenty-second limit; at most 2,000
  entries are listed, fewer when names are very long, and the folder
  says when there was more. Hidden files are not listed. WSL is not
  offered.
- Origin is known only for files written by tool calls since this was
  added: each call that reports what it ran is kept in the store's
  execution log (the table the WebView fills) when its turn ends, with
  up to 64 KB of its code. A file you put in the folder yourself, one a
  shell command wrote without saying so, or one written earlier has no
  origin. The open conversation is looked in first, then the project's
  others; the latest call in the conversation it is found in is shown,
  not necessarily the latest overall. Deleting a conversation deletes
  what it knew.
- Terminals follow the WebView's `terminal_sessions.rs`: the host keeps
  each as a PTY (ConPTY on Windows) running this computer's login shell
  in the project's folder (`$SHELL -l`, PowerShell on Windows), or the
  interactive `ssh` of a saved host (a stored password answered through
  the one-shot askpass), or `wsl.exe -d` for a WSL distribution, with
  `TERM=xterm-256color`. The window draws its screen with `vt100` (the
  xterm colours, bold, italic, underline and inverse, the cursor, 5,000
  lines to scroll back with the wheel) at the size that fits the dock,
  and types into it while it has focus: Return, Backspace, Tab, arrows
  (application mode included), Home, End, Page Up and Down, Delete, F1–F4,
  Ctrl chords, and Alt as Escape off macOS. Text goes through the system's
  input method, as through xterm.js's hidden text field: the terminal
  registers itself as the input method's client (a GPUI `InputHandler`),
  leaves keys that type text to it, shows what it is composing underlined
  at the cursor, and sends only what it commits; what it lets go of is
  dropped. Option composes characters on macOS and AltGr on Windows, as in
  xterm.js. On macOS a held key repeats instead of offering accents. The
  mouse selects as xterm.js does: drag between cell edges, double-click a
  word (its separators are xterm.js's), triple-click a line over the rows
  it wraps onto, Shift+click to extend, and Cmd+A everything kept on
  macOS. The selection is kept by line so it stays on its text while
  output scrolls it, and goes when the user types, the screen is resized,
  the program switches screens or its lines leave the scrollback. Cmd+C
  (Ctrl+Shift+C elsewhere, where Ctrl+C stays the shell's) copies it as
  xterm.js does (cells never written at a line's end left out, wrapped
  rows joined, `\r\n` between lines on Windows), and nothing when nothing
  is selected; Cmd+V (Ctrl+Shift+V) pastes, bracketed when the program
  asks. While a terminal has focus it keeps Escape, and off macOS every
  Ctrl chord, for its shell rather than the window. The host keeps the
  last 4 MB each wrote, so a terminal shown again is redrawn; closing a tab
  stops its terminal, and all stop when the app quits. What is typed there
  is yours: the model does not see it. Right-click for Copy, Paste and Select all. Alt+drag selects a rectangle;
  Alt+click sends cursor keys. Hold a drag past the top or bottom edge to scroll.
  Programs that request mouse events receive presses, releases, wheel or motion
  according to the mode they enable. Hold Shift to select text or open the
  menu while a program uses the mouse. On Linux, selecting text sets the
  primary selection, and middle-click pastes it.
- Whole log reads `stdout.log` and `stderr.log` from the run's own
  folder (`~/.wisp-science/runs/<id>`), the last 512 KB of each, when it
  is asked for; it does not follow a run that is still writing, so press
  it again to see more. A run on an SSH host keeps its log on that host,
  and its last lines are what the Output shows, until its workspace is
  cleaned up: the log is then saved into the project's `runs/<id>`
  folder first, and Whole log reads it from there. Once a local run's
  folder is gone, so is its whole log, unless it was saved the same way.
- The update check runs once when the app starts, unless At start is
  turned off in Settings, General, or Don't check at start is pressed on
  the note it shows (the WebView's `update_check_enabled`, so either
  desktop honours it), and whenever its button is pressed; nothing is
  checked in the background. It says something outside Settings only
  when a newer release exists: a card at the foot of the sidebar (on the
  home page, which has none, under its column) names the version, with
  Open releases, Don't check at start and Not now, which puts the card
  away until the next start. It asks GitHub for the latest
  release of the project (the WebView's request, with a generic client
  name and nothing about you or your work), over the system's proxy
  settings, and gives up after eight seconds. Nothing is downloaded or
  installed: Open releases opens the project's release page in your
  browser. That release lists the GPUI packages alongside the WebView packages.
- Tabs belong to the window and are not saved: a new window, or the app
  after a restart, starts with none, and the strip shows from the second
  conversation on. A window keeps twelve; one more closes the tab that
  has gone unvisited the longest. Closing a tab closes nothing else: the
  conversation and a turn running in it are untouched. Tabs cannot be
  reordered or moved between windows.
- Notifications are posted only while the window is not the active one:
  for the conversation open in it when its turn ends or a tool waits, and
  for a conversation among the twelve most recent that is not open when
  it stops working, as answered or as needing you (an answer to read or a
  question to answer; the host does not say which). They are posted with
  what the system already has: on macOS
  through `osascript` (so the banner is filed under Script Editor, and
  the first one may ask for permission) and `afplay`; on Linux through
  `notify-send` and `canberra-gtk-play`, silently doing nothing when
  those are missing. The Windows MSI registers **Wisp Science GPUI** for
  native notifications. The banner follows Windows notification settings.
  The separate sound switch plays the selected system sound. Windows offers
  notification, instant-message, mail, reminder and SMS events as well as system
  and earlier GPUI message-box sounds, using native Windows APIs and the current
  sound scheme. Its default is Notification.Default; saved GPUI choices remain
  available. The toast itself is silent.
- When a run moved to the background ends and its conversation has had
  its message, the host tells the desktop
  (`Server::background_run_endings`), and one notification is posted for
  the whole app, as the WebView's: Task completed or Task failed, naming
  the conversation and "Background run finished: …" (or "ended"). It is
  posted even while Wisp is the active app, unless that conversation is on
  screen in the focused window, and only as chosen in Settings
  (notification, sound). A run that ended while Wisp was closed is told
  about after the next start, once its message is added. The in-window
  status line the WebView also sets is not shown; the message in the
  conversation is.
- In the window, a conversation of another project (any project, on the
  home page) whose turn ends gets a card in the lower right corner, as in
  the WebView: the project, the conversation, Task completed or Task
  failed, Open conversation and Close. At most three show, newest first. A
  finished one goes fifteen seconds after the pointer last left it; a
  failed one stays until it is opened or closed; either goes once the
  Needs-you list has had it and dropped it. Escape closes the newest card
  after everything else open has been closed. Open conversation goes to
  another window that shows the project, brought forward, or opens a new
  one for it; a window on the home page opens it itself. The cards come
  from the same reading of the twelve most recent conversations as the
  notifications, so a conversation outside them is not announced; one
  that waits for an approval gets no card. The conversation on screen
  never gets one.
- The Chinese interface is not complete. Translated: the fixed text of
  the pages, panels and dialogs, the names of panel tabs, palette commands
  and settings sections, the placeholders of text fields, statuses,
  counts, ages, durations, token figures, run statuses and the sentences
  with a value set into them (the trajectory, usage, storage, review,
  /context and Settings summaries among them). Dates read the Chinese
  way (2026年11月, 11月14日 星期六). The host's refusals are translated
  when they are fixed sentences; the ones that carry a value (a path, an
  address), tool questions and the model's own words stay as written.
  Short units (ms, s, KB, MB) are the same in both. A text without a
  translation shows in English rather than not at all. In Chinese the
  command palette matches the Chinese names of commands, not the English
  ones. System follows the preferred Windows/macOS display language, with
  `LC_ALL`, `LC_MESSAGES` or `LANG` as the fallback and the Linux source;
  where none says, System is English. It does not infer language from regional
  date/number formatting settings.
  The model's replies are not affected by this setting.
- Delete folder too deletes for good: nothing goes to the Trash and there
  is no undo. It deletes only the folder registered for the project, and
  refuses one that is a whole disk or volume, sits at the top of a disk,
  holds your home folder, holds Wisp's own data or holds another project.
  A registered path that is a link loses the link and keeps the folder it
  points at. It is refused while a turn or a run of the project is going,
  and for the built-in workspace. If the folder cannot be deleted the
  project stays listed. The question counts up to 200,000 entries before
  it says "at least". A paired phone cannot ask for it.
- What the model is sent is read from what is saved, so it is the
  working set of the last turn: parts of the instructions that are
  refreshed when a turn starts (compute contexts, project rules, package
  sources) show as they were then, and a turn that is running shows only
  what it has saved. Token figures on the rows are the length in
  characters divided by four, not the model's own count. The kinds above
  them are the latest request's, as the core counted it while the turn
  ran (calibrated to the provider, tool definitions at the fixed estimate
  compaction uses), and what each kind holds is read from the turn's agent
  when the turn ends; the embedded host keeps them in memory only, so after
  a restart, a compaction, its undo or an undone turn the kinds are the
  saved set's again, without tools, until the next turn. A row's or a
  kind's opened text stops at 16,000 characters. When
  the working set is compacted, Undo the compaction puts back what the
  compaction replaced, as the WebView's undo does: only the compaction
  shown, only while nothing has been said after it, and not while a turn
  runs; the model is sent everything again from the next turn.
- The interpreter line is read when a conversation opens, about once a
  second while a turn runs, when a turn ends and after Stop; an
  interpreter that dies while nothing is running shows as stopped only at
  the next of those. Stop loses what the interpreter had in memory and
  keeps the files it wrote; a turn that is using it gets an error from
  that tool call. A stopped interpreter stays listed until dismissed, and
  the model's next call says it was stopped rather than quietly starting
  a new one. The console follows the WebView's runtime cards: it lists
  the variables the interpreter holds (name, type, a summary, size),
  runs code you type in it as your own (outside the approval of the
  model's tools, but refused while the project is frozen for an
  exploration and kept to an exploration's copy), shows what it printed
  and the plots it drew, and Restart starts it afresh. Starting one from
  the palette starts the same interpreter the model's `python` or `r`
  tool uses in that conversation, on this computer only. There is no
  memory limit; interpreters are also stopped when the conversation or
  its project is removed and when the app quits.
- The Agents tab shows first the latest work over many items
  (`map_items`) the conversation ran, as the host follows it from the
  tool's progress (the WebView's swarm progress, merged the same way):
  its phase, how many items are done and failed, each part's status and,
  once done, its summary. It is kept while the app runs, until the next
  such work, and is not saved.
- The Agents tab then lists the open conversation's delegated batches,
  newest first, from the host's records: each with its status, how many
  tasks are done, its goal, and per task its status, instruction, what
  it waits for, its summary or error, what it used, and a button that
  opens the conversation it worked in. A running batch has Stop, which
  stops it and its tasks, and one that failed or was stopped has Run
  again; the list refreshes while the conversation's turn or any of its
  batches runs, and when the turn ends. Below them come the helpers, a reading of
  the loaded transcript like the Notebook: the `explore` calls from the
  messages that are loaded, with a helper's findings once it has
  reported back, not its steps along the way.
- The transcript draws each call that hands work to other agents as a
  card in place of its tool row (`agents::cards`). An `explore` card is
  read from its own row. A `dispatch_subagent` card names the subagent
  its result returned (or, for a further instruction, its `session_id`)
  and is drawn only when the conversation list says that conversation
  was started by this one; its title and status are the list's, and the
  list refreshes every few seconds. A `delegate_tasks` card is the batch
  whose `workflow_id` its result names; while the call is still out
  (waiting on its plan card or running in the turn) it is the newest
  batch of this conversation with the same goal not already claimed by
  another call. The batches are read for the open conversation whenever
  its transcript has such a call, not only while the Agents tab shows,
  and again while one runs, so a card follows its batch in the turn and
  in the background. A call whose work cannot be found yet, or is gone
  (a denied batch), stays an ordinary tool row. `map_items` work keeps
  its place in the Agents tab and has no card.
- The sub-agent model is the model the `explore` helper works on, the
  only sub-agent this host has. The order is the WebView's: a
  conversation's own choice for its sub-agents (its `frames` column, set
  at the end of the composer's model menu: as in Settings, this
  conversation's model, or a saved model), then the choice in Settings
  (`subagent_model_id`), then the conversation's model. Choosing this
  conversation's model outranks Settings. A choice naming
  a profile that is gone or unusable falls through to the next. It
  applies from a conversation's next turn. Subagents and delegated tasks
  use the choice in Settings, or the conversation's model when there is
  none or they ask to inherit it.
- ACP agents keeps the WebView's list (`acp_agent_profiles`, same
  shape), so an agent added in either desktop is in both. A program is
  shown as not found when it is neither a path to a file nor a name on
  `PATH`. Test starts the program with its arguments through `wisp-acp`,
  waits up to 30 seconds for it to introduce itself, and stops it.
  Signing in starts the agent once more: one it signs in to by itself
  is asked to (it may open the browser; up to five minutes), and one it
  signs in to in a terminal opens the system's terminal running the
  agent's program with its own arguments and the method's, in the open
  project's folder or the home folder (on macOS through a `.command` file
  in the temporary folder, every word quoted). A key read from an
  environment variable is only named; it is set outside Wisp.
- Once the agent has answered, the modes and options it reports (such as
  a plan mode or a choice of model) are buttons in the composer: a list
  for one of several values, a switch for one that is on or off. They are
  set through the agent and kept as it reports them while its process
  runs; before the first answer and after a restart until the next one
  they are not shown, as nothing is cached between runs. In such a
  conversation every message goes to the agent as typed, a leading `/`
  included, so Wisp's own slash commands are not run there; the "/"
  button lists the commands the agent reported instead, and picking one
  writes it into the message box.
- A conversation is given to an ACP agent from the composer's agent
  button before its first message, for good (the store refuses another
  choice; Wisp needs a new conversation). Its first message starts the
  program in the project folder and opens a session with it; the binding
  (`acp_sessions`) is the WebView's, and after a restart the session is
  resumed, or loaded when the agent cannot resume. Each message is one
  prompt: the agent's text and thoughts stream in, its tool calls are
  saved as `acp:<title>` rows and its last plan as a `wisp:plan` row (the
  WebView's shapes), and its permission questions are the usual approval
  card, answered with its allow-once or reject-once option; with Full
  access they are allowed without asking. Stop cancels the prompt and the
  conversation goes on with the same process. Wisp's model, effort, plan
  first, expert, where work runs and turn review do not apply and are not
  shown; follow-up questions and reviews are not asked for. The agent
  is also given Wisp's own science tools over MCP, under the name
  `wisp-science`: the skill catalog and skills, memory search while
  memory is on, execution contexts (`wisp_list_execution_contexts`),
  runs (`run_in_context` and the tools that follow a run),
  artifact lookup (`wisp_list_artifacts`) and the research graph
  (`wisp_get_research_graph`), task batches (`delegate_tasks` and
  `get_delegated_result`),
  the switched-on literature and biology connectors and the user's MCP
  servers, configured media generation and the external-browser tools while
  the bridge is enabled; not files or the shell, which the agent has itself. The
  skills, memory and run tools are listed; the many connector and MCP
  tools are kept behind `wisp_search_tools` and `wisp_use_tool` (the
  WebView's names, arguments and scoring), so the agent is not handed
  hundreds of tools at once. The host
  serves them on a loopback address with an unguessable path per
  conversation (offered again each turn, so switching a connector applies
  from the next message); an agent that speaks MCP over HTTP is given the
  address, and one that only starts programs is given the desktop's own
  executable in relay mode (`--wisp-mcp-relay <address>`), which carries
  stdio to it. Wisp-owned calls receive the native project, conversation and
  turn identities and use the shared Rust tool policy, resource and event
  path. Native approval cards can approve or reject them; explicit user-tab
  sharing still asks under Full access. Project Deny, planning, freeze and
  unattended-turn restrictions also apply. Each call pins its own approval
  identity even if the ACP agent reports another tool at the same time.
  Stop, replacement and turn completion revoke queued and in-flight bridge
  calls and remove their pending approvals. Tool discovery remains available
  between prompts, but execution requires an active turn. The ACP process can
  remain alive for the next prompt, whose calls receive fresh turn context.
  External browser ownership, cleanup, verification and project workspace
  routing therefore work for ACP conversations too. The agent's own tools
  remain subject to that agent's ACP permission boundary, not a Wisp sandbox.
  Artifact and graph queries reuse `wisp-app` services bound to the native
  conversation. They resolve its project and exploration scope on every call;
  query arguments cannot select another project. Artifact lookup supports a
  filename filter and a limit of 1–50. A missing or moved conversation fails
  instead of falling back to project mainline. These read-only queries work
  in plan mode and under a write lock, while explicit tool Deny and turn
  cancellation still apply. Workflow ACP children keep their approved Run-only
  bridge allowlist. Offline tests cover project isolation, sibling explorations,
  baseline artifact versions, unknown arguments and inactive/denied calls.
  Task batches use the native worker/conversation model and the shared Rust
  delegation service; an ACP process does not itself become a worker model.
  Configure a native model before delegating. Foreground batches wait for their
  results, respect task dependencies and stop their children when the ACP turn
  stops or ends. Cancellation finishes saving terminal attempts even if the
  agent disconnects during the call. An unanswered batch approval is withdrawn
  and its draft removed. Explicit background batches survive the parent prompt
  and retain their existing batch-card Stop and completion delivery. Full
  results can only be read by the conversation that started the batch. Sustained
  subagents are not offered these tools, and workflow ACP tasks retain their
  restricted Run-only bridge. Delegation inside an exploration remains refused.
  Offline tests cover these lifecycle and result-ownership paths. For manual
  acceptance, ask an ACP conversation to delegate two dependent reasoning tasks,
  inspect their batch card and full result, then stop a running foreground batch
  and a pending approval. Repeat with an explicit background batch and confirm
  it survives the prompt and can be stopped from its card. Real ACP/window
  acceptance remains open.
  `wisp_get_capabilities` now describes the actual tool offer with the native
  project, conversation and turn identity. Its shared DTO retains the existing
  capability envelope and adds per-tool `available`, `approval_required`,
  `blocked` or `unavailable` status, reasons and hidden-tool counts. It uses the
  same policy gate as tool dispatch, including explicit Deny, plan mode, project
  freeze, Full access and unattended turns. It checks the native worker model
  for delegation and identifies an exploration's scope. It neither runs target
  tools nor asks to approve them; the report itself still follows its own
  approval rule. Individual tools still enforce arguments,
  resource limits and explicit consent when called. Configuration changes
  rebuild the offer on the next prompt. Hidden tools retain search-based
  discovery; the report does not copy their schemas, credentials or settings.
  Unsupported WebView surfaces, unported bridge features and missing configured
  services are identified separately from permission refusals. The report is
  read-only but still requires an active matching turn and respects its own
  Deny rule. Workflow ACP children keep their approved Run-only list. Offline
  tests cover the real offer, shared dispatch policy, configuration refresh,
  missing models, restricted children, exploration scope and context rejection.
  For manual acceptance, ask an ACP agent for its Wisp capabilities, disable
  memory or a media profile, then start another prompt and compare its report;
  deny a tool and confirm it is reported as blocked and cannot execute.
  Real-agent/window acceptance remains open.
  Execution-context listing reuses the shared Rust registry and a shared DTO.
  It returns the context ID, kind, label, saved probe capabilities, last probe
  time/status/error, live conversation selection and host support. It never
  returns the stored connection configuration (including host/user/key paths),
  connects, probes or selects a context. Ordinary conversations can discover
  registered locations; subtasks and explorations see only Local and their own
  selected remotes, with revocation reflected on the next query. Local is always
  selected, and stored WSL contexts explicitly report unsupported on non-Windows
  hosts. A selected context and a successful saved probe are not permission or
  proof of current connectivity: Run submission retains its existing checks.
  Invalid saved probe JSON is reported as an error rather than treated as known
  capabilities. The query works during planning/project freeze and still
  respects explicit Deny, context identity and turn cancellation. Workflow ACP
  tasks keep their approved Run-only bridge; listing is not added to that grant.
  Offline tests cover fields, omitted connection configuration, live selection,
  child/exploration isolation, invalid metadata and policy gates without using
  real SSH or WSL. For manual acceptance, select a saved context in an ACP
  conversation, ask for its execution contexts, then deselect it and query again;
  verify the saved probe state and that no new connection/probe was triggered.
  Structured `ask_user` questions now wait inside the current ACP tool call.
  Native GPUI cards offer choices and, when allowed, a freeform answer from the
  composer. Sending an answer resumes that exact request rather than queuing a
  new conversation turn. Shared DTO validation rejects empty answers and answers
  outside a closed choice list. Full access never answers a question or grants
  another tool permission. Stop, turn completion or replacement revokes the live
  request immediately; persisted pending rows without a live owner render expired
  after restart. Cleanup also survives a disconnected bridge caller. Restricted
  child agents and workflow ACP tasks do not receive this interactive tool.
  Offline tests cover the answer lifecycle, policy, cross-conversation rejection,
  stale answers, cancellation and native card state. Manual acceptance: ask for
  a choice, then a freeform answer; confirm the same ACP turn continues and the
  composer draft survives a card click. Stop while waiting and confirm the old
  card cannot be answered. Real-agent/window acceptance remains open.
  Composer attachments and explicitly selected artifacts now reach the ACP
  agent as native protocol `resource_link` blocks. Duplicate resolved file URIs
  are sent once; file bytes are not copied into the prompt. Paths retain the
  existing workspace confinement and artifact visibility rules, including a
  deliberately selected artifact from another project. Existence/confinement
  are checked again after Reader retrieval, before starting the ACP process.
  Skills, workflows, environments and runtime references use the same Rust
  resolver as Wisp turns and arrive as text context. Environment references
  select the saved context without connecting or probing it. This does not
  add persistent REPL tools to the ACP bridge: the reported tool capabilities
  still determine which Wisp operations the agent can perform.
  Conversation and project references use the cancellable Reader and its
  evidence text, as in the WebView; they are not fabricated file links. A
  Reader model is required for nonempty referenced conversations. Invalid,
  disabled or unavailable references fail admission instead of being ignored;
  privacy-mode restrictions on Reader sources still apply. References are
  injected into the selected prompt only, while ACP retains its own history.
  Offline process tests inspect actual prompt blocks across a persistent ACP
  session, URI escaping, deduplication, cross-project artifact selection,
  reference validation and Stop during Reader retrieval. Manual acceptance:
  attach a project file (including a name with spaces/Chinese), the same file
  as an artifact, and a skill; verify the agent receives one resource link and
  follows the skill. Send a plain next prompt and verify no attachments are
  newly sent. Reference an earlier conversation with a Reader model configured,
  inspect the Reader evidence, then repeat and Stop while reading. Real-agent
  and native-window acceptance remains open. A conversation run by an ACP agent
  inside an exploration remains a separate gap.
- An expert is chosen before a conversation's first message and cannot
  be changed afterwards: its instructions are written into the system
  prompt with the first turn and stay as they were then, also if the
  expert is later changed or removed. The list and each conversation's
  choice are kept under the WebView's keys (`specialists`,
  `frame_specialist:<id>`). An expert can have a model of its own (the
  WebView's `model_id`), chosen in its form: a conversation started as it
  runs on that model, and its header says so, as long as the model is
  still saved; otherwise it runs on the conversation's model. Its skill and
  connector lists are the WebView's (`skills`, `connectors`; absent is
  every one, empty is none), set in its form with Every skill or Only
  these, and the same for connectors: a conversation started as it can use
  only those skills, and only those bundled connectors (by domain) and MCP
  servers (by id), from every turn, as the WebView's specialists do. The
  catalog the model browses still names every skill; one it was not given
  cannot be used. The
  WebView's one-shot built-ins (reviewer, reader, archivist, recap) are
  not offered. The built-in Scientific Illustrator draws SVG; this host
  has no image-generation tool.
- Quick actions prepare a named request in the composer or draft their saved
  workflow in a new conversation using its approval policy. They accept composer
  text or a frozen passage, with source provenance. The native library lives at
  `desktop.quick_actions`; supported custom legacy actions can be imported without
  modifying their source. Descriptions, icons, enable state and order are retained.
  It starts with four editable requests; at most 40 actions are kept, a name is at
  most 60 characters, a request 8,000 and a description 4,000.
- The table preview reads the usual quoting (a quoted field may hold the
  delimiter, a line break or a doubled quote) and takes the first row as
  the header. It shows what the host sent, so of a file over 1 MB only
  the rows in the first 1 MB; cells are cut at 80 characters and show
  their first line. There is no sorting, filtering or column resizing.
- Only the latest turn's files can be undone, and only text files the
  write and edit tools changed, up to 10 MiB each: what a shell command
  or a script wrote or deleted is not known and stays. The earlier
  content is kept under the project's `.wisp/undo/` from the end of the
  turn, so a turn made before this was added, or one that was stopped
  before it ended, has nothing to put back. There is no preview of
  what will be undone before it is done; the note afterwards says what
  was. Files the turn created are moved to `.wisp/trash/`, not erased.
- `/timer` gives the open conversation its timer, a scheduled task
  bound to it: the prompt is sent into it every so many minutes, hours
  or days while the app is open, as `[Timer: …]`, and each firing
  replaces the timer's previous turn, as the WebView's does: its
  messages, tool calls and saved events go (files it wrote stay), and so
  does any compaction made after it (the conversation returns to the
  context it had before that turn); what you said in between stays. A
  review's correction or a Stop hook's continuation of the timer's turn
  is part of it and goes with it. While the timer's turn runs it takes
  no guidance: a message written then waits for a turn of its own. A
  conversation has one; `/timer` again changes its prompt and interval,
  keeps whether it was paused, and fires one interval from then. While
  a turn runs there or messages wait for one it stays due and fires at
  the first look after (every half minute), as the WebView's does,
  instead of being refused. Pause keeps the prompt and the interval;
  Resume keeps the cadence's place on the clock, so a time missed while
  paused fires once at the next look, as in the WebView. Edit timer on
  the strip opens a native dialog with the current interval and multiline
  prompt. Save retains the timer ID, run history and pause state, and
  starts the next interval from now. Invalid fields stay open with an
  error; a cancelled timer is never recreated by a late save. Closing
  the dialog or switching conversations ignores its late UI reply; an
  already submitted save still finishes. Escape immediately closes only
  the topmost layer. Native update installation waits until the editor
  is closed and its save finishes. Intervals use `m`, `h` or `d`; existing
  second-precision API timers round-trip as `s` without rounding.
  `/timer` alone does not open an editor. `/timer off` or Cancel timer
  removes it; it is also listed, marked, on the Scheduled tasks page.
  A conversation an ACP agent runs, or a subagent's, cannot have one.
  Windows native acceptance (2026-12-04, isolated paused fixture): open
  Edit timer and press Escape before focusing a field; reopen it, open
  the command palette and press Escape to leave the editor underneath;
  save `0m` to see the validation error without losing the draft; then
  save `2h` and a changed prompt. The strip and database retained the
  timer ID, paused state and previous failure, with the next firing
  exactly one interval from the save. No model call or timer firing was
  involved. Actual firing/replacement and macOS/Linux UI acceptance are
  still pending; cancellation races and stale replies have offline tests.
- Which desktop fires a scheduled task is the row's (`schedules.host`,
  migration `0069_schedule_host`): a timer or task made here is marked
  as the embedded host's and fires only here; the WebView desktop fires
  only the rows it made (its scheduler skips marked rows, and its Run
  now refuses them). A legacy desktop conversation timer is visible in
  the composer and Scheduled tasks with Move to GPUI. Merely opening or
  listing it never adopts or fires it; editing, resuming and Run now stay
  unavailable here until it is moved. Close the legacy desktop first:
  an older process may already have claimed a turn. Moving keeps the
  same timer ID, prompt, interval, enabled/paused state, previous failures
  and run history, and the saved range of its previous timer turn. The
  next firing starts about one interval from the move (one extra second
  if needed to invalidate an old cached firing slot). A paused timer
  stays paused. Changed, claimed, deleted, foreign-owned or conflicting
  rows are refused without partial migration; a busy, archived, frozen,
  subagent or ACP conversation cannot accept a transfer. Cancel timer
  and Delete remain available for a visible legacy timer. Updated hosts
  recheck both the owner and firing slot when claiming a task. Project
  exports/imports still omit machine-local schedules in both desktops.
  Eight store checks, eight host checks and nineteen GPUI checks cover
  transfer races, single firing, replacement of the legacy timer turn,
  history/pause preservation, restart, input and Escape state. The locked
  GPUI and legacy scheduler compile checks pass. Windows native acceptance (2026-12-04, isolated
  fixture without a model) verified the legacy strip, explicit move,
  preserved ID/pause/error and twenty messages, opening the editor and
  immediate Escape, and the migrated paused state after restart. Actual
  firing/replacement in a native window and macOS/Linux acceptance remain
  open; the host firing/replacement checks use offline fixtures.
  Rows from before the mark keep what they
  did: a timer made here then adds a turn each time (until `/timer`
  sets it again or Edit timer saves it, which makes it one that replaces
  its turn), and a task
  that adds a turn is fired by whichever desktop is open (a time is
  claimed once, so it fires once). A `/timer` typed in the WebView in a
  conversation whose timer was set here changes that timer, which keeps
  firing only here.
- When a timer's firing takes rows away, the conversation reads them
  again: the host's snapshot says where its latest page starts
  (`next_before_seq`) and how many of the user's messages come before
  it (`user_offset`), and earlier pages loaded behind it are dropped
  once either moves, as the web client drops them when the page's start
  moves; scrolling up loads them again. The phone clients keep only the
  latest page (Android) or drop their earlier pages when its start moves
  (iOS), so an older page there can show a replaced turn until the
  timer's own turn ends and the page moves on.
- The host's snapshot says why a conversation is read-only
  (`read_only_reason`: archived, subagent or frozen_branch; an optional
  field older clients ignore, and one they do not know reads as other). A subagent's conversation opened before the project's
  list of conversations has named its parent says it is watched but
  offers Open the parent only once the list arrives; a host that does not
  say why gets "This conversation is read-only." with nothing offered.
  The card's View the archive only shows an archive that is there: with
  none the dialog closes again, says so, and nothing is drafted.
- A branch that was brought back (merged) or whose source lost the turn
  it split from (orphaned) is read-only history, by the store's rule
  that both desktops share (`Store::session_branch_frozen`). The host
  refuses, in the WebView's words, every way a turn starts there (a
  message, a queued one, a resumed turn, a timer or scheduled task, a
  review correction, a subagent's or a background batch's report
  resuming it) and also queueing, guiding a running turn, compacting,
  undoing a compaction and rewinding; it is still read and quoted. As in
  the WebView, a subagent's report is still added to it as a reply; only
  the turn that would follow is refused. A branch, frozen or not, is not
  branched again ("Conversation branches cannot be branched again.", the
  WebView's `require_branchable`, now `Store::session_is_branch` and
  `BRANCH_AGAIN_REFUSAL` in `wisp-store`), and a frozen one is not handed
  off, reviewed (a turn or the whole) or moved to another project ("Frozen
  conversation branches cannot be changed", the Tauri desktop's
  `require_mutable_session` for its native clients, now
  `FROZEN_BRANCH_CHANGE_REFUSAL`); a copy of it can still be taken to
  another project. GPUI does not offer what the host refuses: no Edit and
  send again on a read-only conversation's messages, no Branch from here
  on a branch's, no Review on a frozen branch, and only Copy in its Move
  menu. The WebView itself offers Review on a frozen branch and its own
  `review_session` allows it; only the Tauri native layer refuses it.
- `/compact` asks which kind of compaction to run, then archives the
  conversation's whole history under the project's `.wisp/history/` and
  shortens what the model is sent: regular prunes old tool output and
  keeps every turn even when the context stays nearly full; semantic
  always writes a summary with the model, which takes a model call and
  fails if the summary cannot bring the context under the warning
  threshold. A turn that fills the context does the same by itself,
  pruning first and summarising only when that is not enough. It is
  refused while a turn runs and in an archived conversation. There is no
  instruction for the summary and no offer to compact a conversation that
  has been idle for hours. The transcript on screen keeps every message;
  a compaction line marks where it happened. The line is placed by the
  host after the last message saved before the compaction, so a
  compaction made during a turn sits after that turn's messages and
  shows once the turn has ended; a line whose place is in history not yet
  loaded appears when Load earlier messages brings that page. The host
  sends these lines only to a client that asks for them in its snapshot
  request (`compaction_rows`), as this desktop does; the phone apps and
  the web client get the transcript without them. Undo, from
  the line or from What the model is sent (there only when it shows a
  summary), goes through the same host call, only for the latest
  compaction and only while nothing has been said after it. The line has
  no Rewind to before the compaction and does not say from which turn the
  recent tail was kept.
- The handoff note is written by the conversation's own model from what it
  is sent now (the summary of compacted turns and the turns after it,
  each bounded, tool output and pictures left out), with the WebView's
  prompt, which `wisp-core` keeps for both. Nothing is saved until Start
  new conversation, and the new conversation keeps no link to the old one.
  It is offered whatever the context's size; the WebView offers it from
  its usage panel once the window is nearly full. It is refused while a
  turn runs, in a read-only conversation and in one an ACP agent runs.
- The host tells a turn refused as too long from the text it keeps of the
  failure (`error_kind` in the conversation's snapshot, which the phone
  and web clients ignore), so the bar also shows after a restart, until
  the next turn. Continue in a new conversation attaches the old
  conversation through the same Reader used by # mentions.
  Pause conversation lasts while the window is open.
- A slash command is read only when it is the first word of the message
  and one of the known ones, so a message that starts with a path is
  sent as a message. The "/" menu narrows as you type.
  `/fork` branches the conversation as it stands, `/rewind` asks about
  going back to the latest message, `/permission` switches full access
  (asking first when it turns it on), `/memo [words]` opens the memo
  picker filtered by the words, and `/share` opens the share dialog, as
  **Share conversation** does. Choose HTML, a long PNG or a ZIP of paged PNGs and a local destination.
- The browser bridge is off until it is switched on, and then listens
  on this computer only, on the port the extension dials
  (127.0.0.1:18765), so it and the WebView desktop cannot both hold it.
  Only the Wisp extension's origin is let in. It is a smaller bridge
  than the WebView's: nine tools (`browser_setup`, `web_open_tab`,
  `web_scan`, `web_execute_js`, `web_screenshot`, `web_save_assets`,
  `web_agent_send`, `web_agent_wait`, `web_agent_read`), one session, and a
  conversation may read, drive and photograph the tabs it opened
  (and tabs those open) or a tab the user explicitly shared. `web_scan`
  with `tabs_only` lists in-scope tabs and unclaimed HTTP(S) tabs; naming
  an unclaimed tab with `switch_tab_id` asks through the existing native
  approval card before any page is read. Granting tool access does not
  bypass this question. Other conversations' tabs are neither listed nor
  claimable. A navigation, closed tab, replaced connection or competing
  claim while the question is pending invalidates the approval. Shared
  tabs remain open when the turn ends. A script may be
  page JavaScript or the command that closes the conversation's own
  tabs; the extension's other commands (DevTools protocol, switching or
  creating tabs by command, downloads, chat-site turns) are refused, and
  the screenshot's own capture command is sent by the bridge, never by
  the model. A viewport screenshot goes to the model as a picture, as
  `view_image`'s does; a whole-page or element capture, or one given
  `save_path`, is written into the project as a PNG instead
  (`browser-assets/screenshots/` unless a project-relative path is
  given). `web_save_assets` sends the bridge's download command for up to
  32 HTTP(S) URLs through the existing browser login, validates the extension's
  completed staging file and copies it into `browser-assets/` or another
  project-relative destination. Existing files are preserved, each result
  includes a SHA-256 digest, and changed files enter the normal artifact path.
  Source and reported redirect URLs obey the browser URL filters; a blocked
  redirect is refused before import, although the browser may already have
  fetched it. Stop cancels waiting/copying; an already-started browser download
  may finish in Downloads. The extension reports incomplete/interrupted state,
  and only the fresh per-request staging filename is accepted. Every tool asks
  first unless it was allowed.
- The three `web_agent_*` tools use ChatGPT, Gemini and Google AI Mode in
  the external browser's shared profile. They select only a supported tab
  already granted to the conversation; naming an unclaimed user tab requests
  native sharing approval. Official HTTPS host recognition and the chat
  protocol live in `wisp_runs::browser::chat`, re-exported by the legacy host.
  Send checks the composer before filling and submitting. Each step checks
  the tab, connection, pause/stop state and human-verification hold; the
  extension checks the expected site and URL again inside the page. The
  extension must advertise `chat_page_guard`; update/reload the managed copy
  if a previously installed version lacks it. Login is completed by the user
  in the external browser, and CAPTCHA uses the existing native handoff.
  Wait polls actual answer text and generation state within its timeout
  (45 seconds by default, at most 60), and requires 1.2–1.5 seconds of stable,
  nonempty text after generation stops. A previous answer is not returned for
  a newly sent prompt: the host remembers its text/count until a new answer
  appears or generation is observed. Read returns text and citation URLs;
  timeout/empty/previous answers report waiting, and partial answers report
  streaming. Stop abandons pending host requests; a prompt already submitted
  may keep generating on the website. The adapters depend on the websites'
  DOM and still need manual acceptance against each live site.
- The external extension's side panel starts an ordinary saved conversation
  in the most recently focused GPUI project window for the shared browser;
  an isolated project's browser always uses its owning project. Focusing Home/the research
  assistant or closing that target window removes the target for new chats;
  following up stays in the original project. The user-selected page/tab is
  shared with that conversation without an additional sharing question and
  stays out of automatic cleanup. New chat can reuse a tab from this browser's
  earlier idle side-panel conversation; a running or regular desktop
  conversation's tabs remain private. Page URL/title/text/selection use the
  shared `wisp_runs::browser::side_panel` prompt framing and size limits, and
  page content is explicitly untrusted. A changed or blocked page is refused.
  Answers stream back with tool names and approval requests; reasoning,
  tool arguments and tool results are not broadcast. Approval previews are
  included only for the turn asking for that approval. Allow once, Allow for
  this chat (ordinary tool questions only), Deny and Stop use the existing
  native host paths. Desktop full access does not bypass a side-panel turn's
  ordinary mutation approvals. Streaming retries replace discarded text.
  Only side-panel conversations of the same browser instance can be continued
  or controlled; a browser restart invalidates old tab grants. Disconnecting
  removes the side-panel observer while the turn and approvals remain in the
  desktop, and the panel reports the interruption even if its extension port
  remains open. Native side-panel turns require `side_panel_updates`; an older
  installed copy is refreshed even when its package version is unchanged.
  Bindings are in memory: after restarting Wisp, choose New chat.
- The Browser page's two switches are the WebView's and are kept under
  its keys: Open browser automatically (`browser_auto_launch`, on by
  default) starts the user's own browser with its normal profile when a
  browser tool finds the extension away and waits up to fifteen seconds
  for it; Automatically close browser tabs (`browser_auto_close_tabs`,
  off by default) closes the tabs a turn opened when the turn ends.
  Otherwise the window shows Close tabs Wisp opened?, every tab ticked;
  Keep all (or Escape) leaves them, Close selected closes the ticked
  ones. A tab whose page asks the visitor to prove they are human is
  held: it is not driven, closed by the model or closed at the turn's
  end, and Human verification needed shows it, with Show this tab,
  Later (or Escape, until the waiting tabs change) and I completed
  verification, which looks at the tab again and, with the challenge
  gone, sends the conversation the WebView's message to go on, as a
  new turn that can be stopped like any; nothing waits on the user in
  the meantime. When the extension is away at a turn's end its tabs wait
  for it to come back. The window asks the host every two seconds.
  Unlike the WebView, these questions are kept while the app runs, not
  across a restart, since tab ids may name other tabs after one.
- The extension folder the page names is a managed copy in the data
  folder (`browser-extension`), refreshed from the one the app ships and
  checked against it, as the WebView keeps one. An extension older than
  that copy (or speaking an older protocol, naming no capabilities, or
  offering chat control without the page guard or a side panel without stream updates)
  gets a bar above the composer: Update extension refreshes the folder
  and has an extension that can reload itself do so, then waits for its
  new hello; an older one needs Reload on the browser's extension page,
  which the bar then explains step by step, with the folder copied. Copy
  extension path, Open extension page, Recheck and Dismiss (or Escape
  once nothing else is open; until the app ships another version) are
  there too. The host lists are kept under the WebView's key
  (`browser_url_filters`); the switch is this desktop's own
  (`desktop.browser.enabled`). The bridge was tested against a stand-in
  for the extension, not against a real browser.
  A loading tab or browser-internal page keeps its conversation grant and any
  pending human-verification/cleanup state while the extension's complete
  `tab_ids` inventory still lists it. Closing it removes those claims; a new
  browser process cannot inherit them by reusing a tab id. Older extensions
  without that inventory retain the previous visible-tab fallback.
- When explicitly requested, `browser_setup action=start_workspace` starts
  the project's external Chromium/Chrome for Testing with a separate persistent
  profile; `stop_workspace` closes it and keeps its profile. Discovery, launch
  and extension-copy helpers are shared with the legacy host in
  `wisp_runs::browser::workspace`. `WISP_WORKSPACE_BROWSER` can select an
  executable. Browser tools accept `session=workspace`; omission keeps the
  shared browser. At most three project browsers run at once, repeated starts
  reuse a running one, and exited processes release capacity. Each start has
  an ephemeral loopback listener and fresh connection token, accepted only
  from the Wisp extension. Project ids are hashed into profile paths. Startup
  requires a compatible extension hello; failure, timeout, cancellation,
  stopping or disabling the bridge closes the owned process and listener.
  Profiles are retained, while tab grants and queued cleanup/verification
  prompts do not carry over to a new generation. The external side panel binds
  to its owning project even when Home or another project has focus. Cleanup
  and verification prompts identify both the browser environment and tab id;
  equal ids in different profiles remain independent. Live platform acceptance
  is still open. ACP conversations also supply the native project/conversation
  context to browser tools; both kinds of conversation use the same scoped
  bridge without embedding a WebView.
- A workflow runs in one of two ways. Run makes it one conversation: the
  host lays the tasks out in the stages their dependencies allow and the
  conversation's model carries them out in that order, with the usual
  approvals. Run as agents follows the WebView's Workflow Studio: each
  task is its own agent, given only the capabilities the template grants
  it (think only, read the project, change it, run code, review work,
  inspect images, create figures, delegate further;
  none given is reading the project) and, under Agent settings, the
  expert it works as, the fast model, the conversation's model or a saved model profile, a
  Git worktree of its own, token/tool-call/cost budgets, a time limit and the JSON
  Schema its result must match; and the tasks are drafted as a
  delegated batch in a new conversation named after the workflow. The
  batch waits in that conversation's Agents tab, with what each task may
  do, for Approve and run or Discard; under the approval policy "Start at
  once when it only reads" (the WebView's auto-safe) a batch that changes
  nothing and runs no code starts at once. It then runs in the background
  like a delegated batch (Stop and Run again included) and its result is
  delivered to the conversation, whose model sums it up. Run as agents
  takes at most 8 tasks, the delegation limit. A named profile is bound by ID. Renaming it preserves the binding.
  Changing its endpoint, model or other non-secret settings requires a fresh
  draft. Removing it prevents the task from starting. Bring over can import
  the profile and its workflow together. Magpie takes over native model
  routing while connected, so a workflow bound to a saved profile requires
  disconnecting Magpie. The editor picker still needs native window acceptance.
  Tasks can also choose a saved ACP agent instead of a native model; see
  [ACP workflow tasks](#acp-workflow-tasks). ACP-bound templates import with their selected or already saved agent.
  Token, tool-call and cost budgets are saved, reopened, imported and passed
  through to the shared execution plan; cost uses integer microunits, as in
  the WebView. Empty follows delegation defaults; zero explicitly means no
  limit for that dimension. Skill conversion retains all three budget fields
  when a proposal includes them. The Agents card shows tool-call and cost
  limits alongside tokens, including when only the retry's token limit changes.
  Offline tests cover typed limits/overflow, storage, resolved plans, import
  and the shared limit checks. Native-window acceptance remains pending:
  save and reopen a template with each limit, run as agents and inspect the
  draft card, then try zero and empty fields. Press Escape immediately after
  opening the workflow editor; only the editor should close, leaving Settings.
  These task limits apply to Run as agents; Run as one conversation still uses
  that conversation's settings. Inspect images, Create figures and Delegate
  further are also available in the task capability choices, retained by
  save/reopen, Bring over and From skills, and displayed on the Agents cards.
  Drafting still checks the shared host policy: images need an eligible vision
  model, figures need the runtime support advertised by the host, and nested
  delegation cannot exceed the approved task authority or batch depth. An ACP
  executor still has to advertise the required features; selecting a capability
  in a template does not grant them to it. Conversion rejects unsupported
  capabilities instead of silently omitting them. Offline tests cover these
  choices through storage, import and plan resolution, including missing
  model/runtime refusal and nested limits. Manual acceptance: toggle each of
  these three choices, save/reopen, import a matching template, and inspect the
  draft's Agents cards. These controls still need a native-window walkthrough.
  Search literature and Use research connectors now preserve the corresponding
  capabilities through editing, storage, Bring over and From skills. Literature
  grants use the enabled literature, PubMed and bioRxiv domains. External
  research grants use other enabled native domains, saved MCP connections and
  the current project's enabled plugin servers. Both obey the chosen expert's
  exact connector allowlist. Drafting reads configuration without starting
  programs, refreshing OAuth or contacting sources. Network tasks still require
  approval under auto-safe. Each task seals its connector configuration; changing
  an endpoint, static MCP credential, route or installed plugin invalidates the old
  plan. Native and ACP tasks load only their granted connectors, and nested
  tasks cannot regain connectors excluded from their parent. ACP uses the
  filtered Rust tool bridge, with no embedded WebView. A granted MCP server
  that cannot supply tools fails explicitly instead of silently running without
  the requested capability. Local MCP fixtures and fake model turns cover this
  behavior; native-window and real connector acceptance remain pending.
  Manual acceptance: save/reopen each research choice, select an expert limited
  to PubMed, draft and approve, check that only its tools are offered, then edit
  the connector configuration and verify that rerunning requires a new draft.
  Newly seeded literature-review templates give their two search tasks the
  literature capability; existing saved templates keep the user's choices.
  From skills displays the host's actual preparation, source selection, reading,
  generation, validation and repair stages through the shared conversion DTO.
  Conversion model defaults to the sub-agent model, or can name a usable saved
  profile. The choice applies to source selection, generation and repair only;
  it does not change the template's task models. A missing/broken explicit
  profile is refused instead of falling back. Saved-profile choices are hidden
  while environment configuration or Magpie overrides model routing.
  Cancel, immediate Escape, closing the
  Settings page, changing project and closing the window cancel the local
  conversion request. A reopened panel accepts neither the old result/error nor
  its progress or skill catalog. No template is saved until the generated form
  is reviewed and saved. Offline tests cover stage ordering, cancellation of an
  in-flight fake model request, stale updates and the Escape stack; native-window
  acceptance remains pending. Manually start conversion, press Escape without
  moving focus, confirm Settings stays open, reopen and start again, and verify
  that only the new request reaches the form.
  Conversion sources in the template editor retain the actual converter
  provider/model, source selection rationale, skill names, full method documents
  and conversion request, with the shared SHA-256 checksum. Expand a document
  to read it or Copy its complete text. The snapshot is saved atomically with
  the reviewed template and preserved through later task edits; it is never
  included as a runtime Skill binding or reloaded from the original package.
  Saving validates the checksum and source bounds. Bring over also retains a
  WebView template's saved source snapshot; a corrupt snapshot holds that
  template with an explanation. Legacy snapshots that did not record the
  converter model say so. Re-import preserves native edits. Offline tests cover
  exact model selection/refusal, source round trips, corruption, import and
  drafting after source removal. Native-window acceptance: choose a different
  conversion model, generate, read/copy a source, save and reopen, then remove
  or change the original skill and confirm the saved snapshot stays intact.
  Packaged
  scripts/runtimes/assets and non-Markdown references are a shared converter
  limitation in both desktops (`wisp_core::workflow_conversion::WorkflowSource`),
  not a missing GPUI implementation. Runtime Skill bindings are retired in both
  desktops; independent node instructions and contracts replace them.
  A task can now be a Method search instead of an Agent. It runs on this
  computer through the existing host Run activity driver. Select a preparing
  task from its direct dependencies; that task's result schema must require
  `method_search_spec_artifact_version_id`, returned by `prepare_method_search`.
  Set the same four budgets as the frozen contract: 1–50 candidates, positive
  wall seconds up to one week, positive evaluator seconds up to 300, and a
  positive integer cost in microunits. Saving uses the execution path's validator
  for the dependency, output contract and budget rules. These templates have
  the Run-as-agents limit of eight tasks and cannot run as a single ordinary
  conversation. Attaching a workflow now uses `run_selected_workflow`: the host
  resolves the saved graph instead of asking the parent model to reproduce it.
  This applies to ordinary agent templates as well as activities, preserving
  model/ACP bindings, expert, capabilities, dependencies, output contracts,
  activity inputs and budgets. The reference includes an exact template
  revision. A removed/edited template, an earlier-turn reference or a template
  not selected in the current message is refused before a batch is created.
  The parent may specialize the goal and summarize the current request as
  additional context, but cannot replace task definitions through tool arguments.
  Referenced workflows use the eight-task agent-batch limit and run in the
  background; their result is delivered back to the same conversation.
  Review-all still asks even in Full access. Native and ACP parents receive the
  same tool; child conversations cannot use it to escape nested delegation limits.
  Its transcript row uses the existing batch card, with progress, task links and
  Stop. ACP capability queries report this entry separately from ordinary native
  delegation because a saved ACP-only workflow needs no native worker model.
  Cancelling an ACP prompt while approval is pending clears both the prompt and
  the unstarted draft; the plan is the only approval question.
  Offline tests cover selection/revision gates, review policy, saved-model child
  execution and ACP-only execution. Native-window acceptance: attach a template
  with a saved model or ACP agent, approve its plan, open the child's card and
  check the chosen executor; edit the template while an old reference is pending
  and verify that it asks for a fresh selection. Method-search templates wait
  for batch approval even under auto-safe; after preparation,
  the method search waits in its Run for review and Start. The Agents card
  displays its input and all four budgets, links to the latest attempt's Run,
  and does not offer an agent token-budget edit for an activity.
  Bring over preserves supported local activity templates, including a source
  listed after the activity in the old file. Unsupported activities, contexts,
  output pointers, mixed agent settings and invalid contracts remain held with
  an explanation. Input bindings follow their preparing task through renaming
  and map reordering. Removing the task or its dependency clears the input;
  choose another explicitly before saving. Native-window acceptance is pending:
  create Prepare → Search, set the required result schema and matching budgets,
  save/reopen, drag and rename Prepare, remove/reselect the dependency, import
  the equivalent old template, then draft and inspect the activity card and
  its Run link. Escape immediately after opening still closes only the workflow
  editor through the existing window stack. Automated execution uses a fake
  model and evaluator, with no real compute host or paid service.
  A task can only need tasks listed before it; besides the numbered
  After task buttons, the form shows the workflow as a map, each task in
  the column of its stage with an edge to each task that needs it. As on
  the WebView's graph editor, dragging a task onto another makes that one
  need it, with a line from the task to the pointer while it is dragged;
  when the task dropped on is listed first, it moves after the dragged
  one with whatever needs it, the others keeping their order, and a drop
  that would make the tasks need each other in a circle joins nothing and
  says so. The map is laid out from the dependencies, as the WebView's is,
  so nothing else is kept: the template holds only which tasks each needs.
  Clicking a task and then another makes the later one need the earlier
  one (or no longer need it). A workflow can also carry a context
  (scope, conventions, how results are reported) that every task is
  told. From skills follows the WebView's `plan_skill_portfolio`: the
  sub-agent model reads the picked skills' method documents in full
  (or first picks at most three for the request) and writes a workflow
  of agents from them through the shared `workflow_conversion` checks,
  repaired once if the host rejects it; it opens in the form to review,
  and nothing is kept until it is saved. The two libraries are
  separate: this desktop keeps its own under `desktop.workflows` and
  neither reads nor changes the WebView's `workflow_templates`. It starts
  with two that can be changed or removed; a workflow has at most 20
  tasks and there are at most 40.
- Chat apps follow the WebView (`src-tauri/src/channels/`): a text from
  a chat drives an ordinary conversation through the same turn path as a
  send from the desktop, and its answer (the turn's `attempt_completion`
  result or last assistant text) goes back to the chat, cut at 8000
  characters. Every channel shares one target under the WebView's
  setting `channel_last_message_route`: `/project` picks the project,
  `/session` one of its conversations, `/new` starts one with the next
  message; a send from the desktop only records its project's latest
  conversation. A turn from a chat asks before tools that change
  something unless the researcher enabled that conversation's live Full
  access; mandatory review still asks. The approval is sent to the chat
  with an eight-character code, and `/approve <code>`
  or `/reject <code> [reason]` answers it (once; WeChat only). Replies to
  the chat are in Chinese, as the WebView's are. WeChat binds through
  Tencent's iLink service (`ilinkai.weixin.qq.com`): only the person who
  scanned is answered, one to one; the bot token is kept in the keychain
  as `weixin_bot_token`, the binding, the poll cursor and whether it is
  on under `weixin_binding`, `weixin_sync_buf` and `weixin_enabled`, so
  either desktop's binding serves both (run one at a time: both would
  poll the same bot). The bot runs while the app is open. The research
  assistant has a WeChat bot of its own, as in the WebView's
  `channels/assistant.rs`: a second card binds a different bot, kept
  under `assistant_weixin_bot_token`, `assistant_weixin_binding`,
  `assistant_weixin_sync_buf` and `assistant_weixin_enabled` (one bot
  cannot serve both). Every message there is a turn of the assistant's
  conversation, never the shared route; `yes` and `no` answer what it
  waits on, `full` approves it and turns on the assistant conversation's
  full access (process-local; `full off` or host exit clears it),
  and `/approval`, `/approve`, `/reject`, `/status`, `/model [number or
  name]`, `/resume` (the last request whose turn failed), `/mandates`
  and `/stop` work as there; other commands are refused. A mandate's
  notice to the assistant is also queued for that WeChat and goes out
  with the owner's next message, the window iLink replies in. Feishu follows
  `feishu.rs`: a self-built app's bot over Feishu's long connection
  (endpoint discovery, then pbbp2 frames over a WebSocket, each
  acknowledged at once and repeated deliveries dropped), replies over
  REST. Scanning makes the app through Feishu's device flow
  (`feishu_registration.rs`) and makes the one who scanned its owner;
  an App ID and App Secret made in the developer console can be entered
  instead. Only the owner is answered; with none, the first to write is
  kept as pending until Settings makes them owner or refuses them. An
  ordinary message gets a CardKit card that shows the answer so far and
  the latest tools (names and how they went, never their output or the
  model's reasoning), redrawn about once a second from the turn as the
  host polls it, and ending as the answer. Approvals are not answered
  from Feishu; the turn waits for the desktop. The App Secret is kept in
  the keychain as `feishu_app_secret`, the rest under `feishu_app_id`,
  `feishu_international`, `feishu_enabled`, `feishu_owner_binding` and
  `feishu_pending_owner`. Not ported yet: the research assistant's own
  WeChat, and `/mandates` with the notices research mandates send the
  owner (mandates themselves are not ported). Feishu answers approvals
  nowhere but the desktop, as in the WebView.
- Wisp Lab follows `lab.rs` and `lab_mail.rs` (docs/wisp-lab.md): the
  identity (relay, member key, lab key, name) is one keychain secret,
  `lab_identity`, and the relay token `lab_relay_token`, both under the
  WebView's names. A member computer's agents get `lab_members` and
  `lab_send` and are told about the lab every turn; a question is sealed
  with the lab key, waits in the recipient's mailbox on the relay, and
  the mailbox is looked at every 15 seconds while the app is open. A
  received question runs one turn in a conversation kept per sender
  (`Lab: <name>`) in the project chosen for lab mail and is answered by
  mail; the answer arrives in the asking conversation as a new message
  and runs a turn there. With no project chosen a question is answered
  at once that this computer does not take lab mail. A turn a mail
  started asks before every tool but reading this project's files,
  skills, the plan, `lab_members` and finishing; it reads only inside its
  project and leaves the user's memory out. At most four mails follow
  one another without a person writing. Up to four project files of 32
  MiB each travel along, encrypted, and arrive under `uploads/lab/`. The
  leader publishes a project synchronized through the lab's relay as the
  knowledge base (its device code, sealed with the lab key); a member
  downloads it like a synced project, and from then on member agents are
  told its folder every turn but a mail's.
- The StickS3 desk display follows `device_bridge.rs` and `device_hub.rs`:
  an opt-in HTTP listener on one concrete IPv4 address (never 0.0.0.0),
  port 18766 unless another is given, whose routes but `/health` want
  the token in the `x-wisp-device-token` header; the token is kept in
  the keychain as `sticks3_device_bridge_token` and the address under
  `device_bridge_enabled`, `device_bridge_bind_ipv4` and
  `device_bridge_port`, the WebView's names. `/state` says what the
  agent is doing (idle, working, review, needs you, done, failed, the
  conversation that most needs attention first); the WebView folds live
  events into it, this host reads each conversation's live state when the
  device asks, and a turn that ended since it last asked shows done or
  failed until the device acknowledges it. `/pet/manifest` and
  `/pet/frame` draw the chosen pet's frames at 120×130 as PNG. The
  actions are `ping`, `focus_session` (the window comes forward on that
  conversation) and `acknowledge`; the last 50 are listed at `/actions`.
  Turning the listener off forgets the token. The relay transport the
  WebView reserves is not offered there either.
- Project sync follows `project_sync.rs`, whose core is carried over
  unchanged: the project's records (its database, exported whole) and its
  workspace files are encrypted with a per-project key and published as
  revisions signed with it, through a wisp-relay (`sync_relay_url`, the
  token in the keychain as `sync_relay_token`) or a shared folder
  (`sync_folder`, revisions under `Wisp Sync`), chosen by `sync_backend`.
  The key is kept in the keychain as `sync_project_key:<project>`; the
  device code carries it, with the project's id, name and relay. A sync
  pushes when only this device changed, pulls when only the other did,
  and when both did says so and changes nothing until a side is chosen.
  Files over 64 MiB, or with names Windows or macOS cannot hold, stay on
  the device and are listed. A sync waits while anything in the project
  runs, waits on an approval or is reviewed; there is no lock that holds
  new turns back meanwhile. A pull drops the conversations' live state.
  Cloud-drive folder projects keep their own snapshots in their folder
  (the store's folder snapshots): this device's edits are published every
  20 seconds once nothing runs, and opening the project takes in a newer
  version when this device has nothing unpublished. Its card on the home
  page says where its latest changes stand: saved to the folder, not yet
  saved, a newer version in the folder, a version conflict, or waiting for
  the drive. Sync keeps the WebView's names, so a project synchronized on
  either desktop syncs on the other.
- Remote web access is the only tunnel ported. A browser
  gets the commands a headless `wisp-server` offers (projects,
  conversations, messages, stopping a turn, answering an approval
  once), which is fewer than the WebView desktop's tunnel: no research
  calendar or journey, checklist, queue, file browser or picture
  upload. There is no QR code; the link and the code are copied
  instead. The tunnel dials the relay directly and does not use the
  proxy set under Network. Whether it is on and the relay's address are
  kept under the WebView's keys (`remote_access_enabled`,
  `remote_relay_url`); the relay token and the code are kept in the
  keyring under this data directory's own names
  (`desktop.remote.<id>.token`, `.code`), so they are typed here once
  and the code differs from the WebView's. The page looks at the
  tunnel for a few seconds after a change, not continuously: open it
  again to see the present state.
- A plugin is installed from a folder, from a `.zip` (at most 256 MB,
  unpacked under the same limits; an entry that leaves the package or is
  a symbolic link refuses it), or from an HTTPS address with the SHA-256
  its publisher gives: downloaded on the connector route, following only
  HTTPS redirects, and installed only when the archive has that checksum,
  when it is recorded as checksum-verified; otherwise it is unverified.
  One version of a plugin is kept; a newer
  one replaces its files, and a project that had the older one on has
  to switch the new one on. A package with a symbolic link, more than
  10,000 files or 512 MB is refused. The MCP servers a plugin declares
  are started for the turns of the projects that switch it on, as the
  WebView starts them: a program inside the plugin's folder or on the PATH,
  with `${CLAUDE_PLUGIN_ROOT}` standing for that folder, run in it with a
  cleared environment that keeps only the system's plumbing, the plugin's
  own variables and the connector route; their tools are named after the
  plugin and the server and ask before they run. One that cannot be started
  is listed with why among the plugin's problems. A plugin's skills do not
  show on the Skills page and cannot be turned off one by
  one there. The records are the store's own (`plugin_installations`,
  `project_plugins`), shared with the WebView desktop; removing a
  plugin that desktop installed removes the record and leaves its
  files where that desktop put them.
- The decision model is used by `map_items` only; this host has no
  `desktop_autopilot`. `map_items` works on the sub-agent model. The
  form is kept under the WebView's `decision_model` key, but each
  service's key is kept in the keyring under this data directory's own
  name (`desktop.decision.<id>.<service>`), so a key saved in the
  WebView, including an older TypeSafe key, is not picked up and has to
  be typed here once. A change applies from a conversation's next turn.
- The pet follows the conversation on screen only, inside the window:
  there is no separate desktop pet window, it does not walk about or
  look at the pointer, and it does not follow runs or other
  conversations. The choice is kept under the WebView's keys
  (`pet_enabled`, `pet_directory`), so both desktops show the same pet.
  The folder is checked each time it is read (a 1536x2288 PNG or WebP
  sheet of at most 16 MB inside the folder); a folder that stops being
  a pet is reported in Settings and nothing is drawn.
- A research archive is written once and cannot be undone from here.
  Freezing is the WebView's own code (`wisp_store::research_archive_files`):
  the report, the scripts, the notebook and the snapshots go to
  `.wisp/research-archives/<id>/` in the project, the record goes to the
  store's `research_archives` table, and the conversation is read-only
  from then on, for this desktop, the WebView and a paired phone. Files
  chosen for deletion are deleted for good after the record is frozen,
  as in the WebView: there is no trash to restore them from (the Files
  tab's Delete, by contrast, moves to `.wisp/trash`). Only files the
  conversation recorded are listed; only one it created, that no other
  conversation, run, evidence or archive uses, outside `.wisp/` and
  `uploads/`, can be chosen for deletion; links, paths out of the project
  and files changed since the draft are refused, and a failed snapshot
  freezes nothing and deletes nothing. A deletion that fails after the
  freeze is kept as the file's receipt, with Retry incomplete cleanup. The
  draft uses `Store::research_archive_source`: the complete stored messages,
  executed cells and notebook UI records, including records from before
  context compaction. Sources above 4 MiB fail explicitly. Above 48,000
  Unicode characters, every fragment is read in order into archival notes,
  then all notes and file candidates go into one synthesis request (at
  most 600,000 serialized bytes). Each request has a five-minute timeout;
  empty or truncated fragment notes fail the draft instead of silently
  omitting history. No source or notes are tail-truncated. A failed draft
  never replaces the saved draft or changes files. Settings → Conversation →
  Archivist model chooses a saved profile, using the WebView's
  `specialists` row `archivist.model_id`. Empty or deleted bindings follow
  the conversation's model, including its expert's model. A configured but
  unusable profile reports its error. Magpie keeps its normal precedence;
  subscription credentials are refreshed through the existing host path.
  The setting does not change the model of a conversation or a draft already
  running. Reasoning is disabled. For an exact catalog match the initial
  output budget is at least 32,768 tokens, capped by that model's catalog
  limit; a higher configured budget is retained within that cap. If notes
  are truncated, final JSON is incomplete, or the provider reports output
  exhaustion, that request gets at most one retry with the catalog ceiling
  when it is larger. Valid final JSON with a length terminal reason is used
  without retrying; empty notes and unrelated errors do not trigger retries.
  Unknown models keep their explicitly configured output budget, and Magpie
  stays within its advertised/configured limit. Each attempt has the same
  five-minute timeout; exhausting the retry leaves the saved draft unchanged.
  Minimize leaves a native status pill while work continues. Restore
  keeps title/report/script edits, file choices and review consent; it
  never starts another draft. Changing conversations or projects also
  minimizes the review, which remains bound to its original notebook.
  One review stays active per window; another archive entry restores it
  instead of discarding it. Close or Escape on an edited review asks before
  giving up edits. Escape during work minimizes the modal; the busy pill
  cannot be dismissed. The status pill and discard confirmation follow
  the window Escape stack. Opening a retained material minimizes the
  archive and opens its original project. Update installation waits for
  background drafting and unsaved archive edits. The model draft remains
  saved; manual edits are held in this window until frozen or discarded.
  Windows native acceptance with an isolated saved draft confirmed edited
  title preservation across Minimize, a conversation switch and Restore,
  with the original conversation named on the review. When Settings opened
  behind the restored review, immediate Escape opened the discard question;
  the next Escape closed only that question and retained the review and
  edits. The saved model draft and all twenty fixture messages were unchanged
  after exit. Live model responses, freezing/cleanup in the native window,
  and macOS/Linux acceptance remain open; the offline host workflow covers
  drafting, review and freezing. To accept the model setting in a native
  window, search Settings for Archivist or 归档, select a saved model under
  Conversation, reopen Settings and confirm it remains selected, then
  choose The conversation's and confirm the override is cleared. Model
  binding, deleted-profile fallback, expert-model fallback and larger-output
  recovery are covered by offline providers. Windows native acceptance with
  credential-free fixture profiles confirmed searching for Archivist, choosing
  a profile, retaining the selection after restart, and clearing it with The
  conversation's. SQLite checks confirmed that the binding alone changed and
  unrelated specialist fields remained. No model request was sent.
- Review turns is off until switched on, per conversation; Settings,
  Conversation, sets what conversations start with (the WebView's keys,
  `frame_auto_review:<id>` and `auto_review_default_enabled`). A
  conversation that was never switched follows the default; one that was
  keeps its choice. A review that finds problems has them corrected once,
  as the WebView does: the conversation is resumed with the findings, told
  to that turn only (nothing is added as said by you), and what it then
  says is reviewed again without a second correction. Unlike the WebView,
  the first turn has ended by then, so the correction is a turn of its
  own; one started meanwhile by you takes its place. A turn
  that failed, was stopped, ended on a question to you, or only said a
  little without tools is not reviewed. The line above the composer
  stays until the next turn starts; the report is also kept with the
  conversation (below). It applies to every turn this host runs,
  a paired phone's included, though a phone is not shown the result.
- A review is one model request without tools, made by the reviewer model
  chosen in Settings, Conversation, or by the conversation's own model
  when none is chosen or the chosen one was removed. The review button
  under an answer reviews the conversation up to the end of that turn,
  leaving out what came after. It reads the
  conversation's latest messages up to 80,000 characters, with each
  tool's arguments and output cut at 4,000, so a claim that rests on
  something older or longer cannot be traced and is not reported. Every
  finished review, asked for or automatic, is kept with the conversation
  in the WebView's `session_reviews`, in its report shape, and shown in the
  transcript after the last message it read, with what it found and See
  to open the report again; going back to an earlier message drops the
  reviews of what came after. It is refused while a turn runs.
  Its tokens are not in the usage statistics or the trajectory. A model
  that does not reply with a report gives an error, not an empty review.
- Save as skill writes nothing by itself: it only puts the request in the
  composer, after whatever you had typed. The work is done by the bundled
  `skill-creator` skill in an ordinary turn, so it needs that skill turned
  on in Settings and asks for approval like any turn that writes files.
- A question asked aside makes at most two model requests without tools.
  First the conversation's model classifies it with the shared side-question
  classifier, given 30 seconds; a question it cannot classify uses the
  shared recent-state fallback. The same Rust evidence selector as the
  legacy desktop (`wisp_app::side_evidence`) then chooses up to eight
  chronological excerpts, centered on matching terms. Session questions
  favor recent dialogue; comparisons include earlier and later evidence;
  lookups require an actual match. No evidence means an explicit notice
  without an answering-model or ACP call. Otherwise only those excerpts,
  the latest eight side exchanges and the question go to the responder.
  Earlier side answers provide continuity, not factual evidence; the
  responder is instructed to cite [S1]… and avoid outside facts.
  The native host reads the complete visible message log in one snapshot
  before classification, including pre-compaction messages but excluding
  checkpoint copies, system instructions, private reasoning and image
  bytes. Thus a long message's late match can be selected without sending
  its unrelated beginning. The question limit remains 4,000 characters
  including quotes; a selected passage is cut at 3,000. While a turn runs,
  only persisted messages enter the frozen evidence. This searches the
  selected conversation, not other projects or conversations. Ask on a run card ties the next questions
  to that run: its live snapshot (status, timing, exit code, command,
  progress and stored output tails) goes along as the newest source, as
  the WebView's run-card questions do, without a classification, until it
  is put away or another conversation opens. An SSH-direct run whose
  workspace has not been cleaned also gets one read-only server check via
  the shared Run manager: the run's process group and files written since
  launch under its inputs and literal paths in its command. The SSH request has a
  20-second limit. Its report appears after the saved run state as a Remote
  server source; an unavailable host, missing workspace/handle or failed
  inspection stays explicit evidence, so the answer must not imply a
  successful output check. Local/WSL runs and cleaned remote workspaces
  use their saved run state only. Conversation/project/exploration scope
  is validated before inspection. The check neither changes run status,
  polls it into the store, harvests files nor adds a main-conversation
  message. Merely viewing a run card does not inspect its server.
  A selection can be quoted only from a file's text in
  the preview: the text of an answer, rendered Markdown, a document's
  text and the viewers keep their selection inside gpui-component, and
  there is no selection popup or right-click menu, only the preview's
  button. A quoted passage is named a workspace file to the model even
  where the WebView, by the file's kind, would name it a reference. The responder picker also offers configured ACP agents. Each ACP question
  starts a temporary agent session, using the question's own words to retrieve
  passages. It receives the quoted context and previous side answers. Wisp
  supplies no MCP servers and rejects ACP permission requests. This route
  works without a configured native model. The thread is kept per conversation in the window
  that asked, until the app closes; nothing is written to the database,
  and the tokens are not in the usage statistics or the trajectory.
  Verification (2026-12-04): 19 shared-service checks, two store checks,
  four native-host checks, the shared DTO fixture and fifteen GPUI/i18n
  checks pass (41 total). The locked GPUI check/build and legacy desktop
  compilation pass. These cover missing evidence without an answering call,
  centered excerpts, project isolation, compaction history, private payload
  exclusion, fake ACP routing and native source/notice state. Native-window,
  live-provider and macOS/Linux acceptance remain pending; the isolated
  loopback window fixture was prepared but not launched.
  Remote Run question acceptance: ask from an SSH-direct run card; Evidence
  should include the saved run followed by Remote server and the live
  process/file report. Make that server unavailable and ask again: the
  failure must be visible in Evidence and the answer must say it could
  not inspect the server. Ask about a local or already cleaned run: no
  server inspection source appears. This extension passes six targeted
  native-host checks, sixteen GPUI/i18n checks and the locked GPUI compile.
  Native-window and real SSH acceptance remain open; automated coverage
  uses fake command runners only.
- Follow-up questions cost one more, short model request after every turn
  that ends on an answer: the conversation's model reads the last four
  turns, with long messages and tool results cut short, and may write up to
  1,024 tokens. Those tokens are not in the usage statistics or the
  trajectory. The switch is the WebView's (`follow_up_questions`, on until
  turned off) and applies to every turn this host runs, so a paired phone
  is offered the questions too. Nothing is suggested after a turn that
  failed, was stopped, or ended on a question to you; a model that does not
  reply with a list suggests nothing, silently. The questions are kept in
  memory: they are gone when the next turn starts or the app restarts.
- "Always in this project" is kept in the database
  (`desktop.approvals.<project>`) and answers the standard tool question for
  every conversation of that project, in turns that start after it was given
  and for the rest of the one it was given in. It never answers the question
  a dangerous shell command asks. Taking it back in Settings applies to turns
  that start afterwards. "Always, in every project" does the same for every
  project and is kept in the WebView's global grants (`approval_grants`,
  its `global` list), whose other entries are left as they are; a tool the
  WebView allowed there is allowed here too. New conversations start in the mode Settings names
  only when the desktop makes them; one a paired phone makes starts in Ask
  first.
- A project's tool approval mode and its rules for single tools are the
  WebView's, read and written under its keys (`approval_scope:<project>`,
  `tool_approvals:<project>`, and the keys alone as the default for a project
  without its own). Per-tool rules keeps this desktop's question before
  changes and applies each tool's rule: Ask first asks before every call,
  even one that changes nothing; Deny never runs it. Auto-approve skips the
  question before changes and the Ask first rules; a dangerous shell command
  still asks. Full bypass skips every question, the dangerous command's too.
  Deny holds in every mode, and another lab member's mail asks before
  changes whatever the mode. Rules are set on the Connections page for the
  bundled connectors' tools, whose names are known, as in the WebView; the
  mode is chosen on Permissions; both for the project that is open, from
  the next turn. A connector's Skip approvals (`skip_approval_connectors:
  <project>`) lets all its tools run whatever their rules, a denied one
  included, as in the WebView.
- Where the tools are, on the Environments page, keeps the WebView's paths
  for the local environment's executables on its `local` execution context
  (`python_executable`, `rscript_executable`, `uv_executable`,
  `node_executable`, `npm_executable`, `sci_executable`, `pixi_executable`,
  `cua_driver_executable`), which is also where installing a tool records
  it. A path must name a file; nothing is run to check it. An empty one is
  looked for on the search path the app started with, shown as the hint.
- Command hooks are the WebView's, under its keys (`command_hooks`, and
  `project_hooks_trust` for the SHA-256 of each project's trusted
  `.wisp/hooks.json`, in Claude Code's layout). A hook runs in the project
  folder with the event as JSON on stdin (`session_id`, `cwd`,
  `hook_event_name`, and the prompt, the tool's name, input and response,
  or `stop_hook_active`), under `sh`, or PowerShell on Windows, for at most
  its timeout (a minute when none is given). UserPromptSubmit runs before a
  new message is taken: exit 2 refuses it, and what it prints is context
  for that turn. PreToolUse runs before a tool's approval: exit 2 or a
  deny blocks the call with the reason as its result, ask makes it ask, and
  a hook that fails or times out blocks it too. PostToolUse and
  PostToolUseFailure feed what they say back with the result. Stop runs
  when a turn has ended well and any correction the review asked for has
  run: exit 2 has the turn go on once with the reason; if it still blocks
  after that, it is only said. A failed hook, or a project file that was not
  run because it is not trusted as it is, is shown over the composer until
  the next turn. A project file runs only while its content is the one
  trusted; a script it calls is not checked. An ACP agent's turns run no
  tool hooks.
- Ordinary writable conversations and watched subagents use the same native,
  process-local Full access grant. Enabling releases eligible pending tool
  approvals and covers future operations, including dangerous commands;
  revoking makes later operations ask again, including during the current
  turn. No model restart or next message is required. Mandatory mandate/lab
  review, project Deny, planning, frozen state and reviewed workflow scopes
  remain enforced. Explicit choices such as image resizing and sharing a
  personal browser tab still require their own answers, even if Full access
  is toggled while they wait. External browser side-panel turns keep their
  independent approval flow.
  The permission command is separate from saved model/effort options, so an
  old options payload cannot re-enable a revoked grant. Old persisted
  `desktop.conversation.full_access.*` values are ignored. The global default
  remains a preference for genuinely new desktop conversations; existing
  conversations restart without grants. New subagents and batch tasks do not
  inherit it. Branches and explorations copy current permissions independently
  in memory; moving/copying to another project does not carry authorization.
  Other windows and explicit assistant chat commands share the same live
  state. Revision checks reject stale polling results, including while idle.
  "Allow for this conversation" still remembers only the standard tool
  question in memory; "Ask again" revokes those remembered tools.
  Validation on 2026-12-04: 25 targeted host checks passed (including live
  desktop/chat turns, restart/defaults, branch and cross-project behavior,
  protected choices, mandatory review, ACP bridge/exploration, assistant chat,
  browser side-panel and existing artifact/media paths). Eleven GPUI checks
  passed for stale permission replies, Escape ordering and translations.
  `cargo check --locked --manifest-path apps/gpui/Cargo.toml`, scoped rustfmt
  checks and diff checks passed. The ordinary-session UI toggle and immediate
  Escape still require manual native-window acceptance; no permission button
  was clicked by desktop automation in this phase.
- An ordinary subagent's watch-only card now offers Full access. Its separate
  native confirmation explains that the grant covers pending and future
  operations, including dangerous commands, until the host closes. It does
  not enable typing or sending into the child. The desktop host validates
  the selected project, a live parent in the same project, and an ordinary
  subagent rather than a reviewed batch/workflow task. The child has its
  own process-local grant; parent/sibling grants and persisted full-access
  defaults do not authorize it. Enabling releases that child's eligible
  pending confirmations under the same lock used to enqueue them. Revoking
  makes subsequent operations ask again; already executed work is not undone.
  Explicit tool Deny, planning, frozen projects and mandate/lab review stay
  enforced. ACP's own permission requests and Wisp-owned bridge tools see
  the same live grant, while task-scoped ACP grants remain separate.
  Switching/reopening conversations rejects old UI replies; monotonic grant
  revisions reject stale status reads. Idle child cards poll the host so
  another window's change becomes visible. The confirmation participates in
  the window Escape stack and is rendered before the watch-only early return.
  Twenty-one targeted checks passed on 2026-12-04: live grants, stopped and
  reviewed turns, actual Deny/plan/freeze tool refusal, actual child turns
  across revocation/restart, ownership and batch refusal, ACP bridge calls,
  existing ordinary permissions/dispatch, UI revision/Escape state, and
  translations. The locked GPUI check and native build passed. A Windows
  fixture confirmed the watch-only card and permission entry, parent
  navigation, returning to the child and the permanent card remaining after
  Escape. Its 20 stored messages were unchanged, and no model was called.
  Native permission confirmation/Escape and enabling/revoking
  through the card remain manual acceptance items; desktop automation does
  not act on security permission requests. Ordinary writable conversations now
  share the live mechanism described above; native confirmation, immediate
  Escape, toggle and cross-window acceptance remain manual checks.
- Model/effort/execution options changed while a turn runs apply to the next one.
  Full access changes apply live. What each model
  call used is saved with the conversation when the turn ends, as the event
  the WebView writes, and the Usage page counts from those rows; turns made
  before this was added are not in it. The figures under the composer are
  still kept in memory only: after a restart they are empty until the next
  turn. Usage has no ranking of skills and MCP tools, no per-conversation
  breakdown and no year calendar.
- The Files panel changes files only inside the project and never in its
  `.wisp` or `.git` folders. A new folder or file, and a rename, replace
  nothing that is already there; a name is a single name, without slashes.
  Deleting does not erase: the entry is moved into `.wisp/trash/<time>-<n>/`
  in the project, which the file browser does not show, and the panel says
  where it went. Nothing empties that folder; remove it yourself when you
  want the space back, which the Storage page counts as part of `.wisp`.
  The WebView erases at once instead. A link is renamed or moved as a
  link; what it points at is left alone. Uploading into a folder, moving
  between folders, sorting and the grid view are not ported. A picture is
  shown when it is at most 32 MB, as wide as the panel at 100% and zoomed
  from 25% to 400% from its own pixels; there is no pinch zoom (GPUI does
  not deliver the gesture). SVG previews now parse and render in native Rust
  through the optional `wisp-app/svg` service, shared with the region-upload
  host path. Local and already-downloaded remote SVG previews redraw at the
  current zoom and display scale factor. A single worker per open picture
  coalesces size changes; obsolete renders cannot replace a newer request,
  and changing files drops the old picture entity. Accepted redraws replace
  direct render images and release the previous atlas image; intermediate
  sizes do not accumulate in the global decoded-image cache. Pan and region coordinates
  continue to use the SVG's intrinsic dimensions. Add to chat renders only
  the selected intrinsic pixel rectangle into a PNG, independent of screen
  zoom or DPI, through the same project-path checks and non-overwriting
  upload naming as raster crops. A pending crop is bound to its conversation
  and preview opening: a result cannot close a newer preview, even when the
  same file has been reopened, or attach into another conversation.
  SVG source is limited to 32 MiB, intrinsic sides to 16,384 pixels, and a
  rendered bitmap to 16 megapixels and 16,384 pixels per side. Preview requests
  beyond the raster limit are reduced proportionally; oversized crops fail
  explicitly. PNG/JPEG/GIF/WebP data images within the same pixel limits and
  system fonts are supported. External image paths/URLs and nested data-URI
  SVGs produce an explicit error; SVGZ, scripts, browser styles/animation and
  foreignObject browser content are unsupported. No WebView is embedded.
  The feature is enabled by the GPUI workspace; ordinary headless builds
  keep SVG rendering out of their active dependency graph. Inline answer
  thumbnails still use their existing image path. A Windows native acceptance
  run on 2026-12-04 opened a 1600 x 900 SVG in an isolated project, zoomed
  repeatedly to 400%, observed the redraw, and marked a region. Immediate
  Escape closed only the region popup, leaving marking and the preview open.
  Marking again and choosing Add to chat created a 308 x 97 PNG in the local
  draft; its two pixel colors matched the selected source backgrounds. The
  final build also verified Add to chat and jump back to chat, a second
  matching PNG without replacing the first, and the explicit external-image
  refusal. The fixture retained its 20 messages; no model request was sent.
  Targeted checks cover the service, host upload with and without SVG enabled,
  render queue and picture geometry; macOS/Linux, DPI changes and real remote
  preview acceptance remain open. PDF, Office, notebook and table previews
  are described in the capability table above.
- A picture is drawn under an answer when the answer names it as a
  Markdown image (`![plot](figs/plot.png)`) and the target is a picture
  inside the project: PNG, JPEG, GIF, WebP, SVG or BMP, at most 32 MB. It is
  drawn after the answer's text, not where the link stands, at most four per
  answer and forty per project at a time, scaled down to fit. Web
  addresses, absolute paths and paths that leave the project are never
  fetched. A picture that only a tool wrote, or that the answer mentions
  without image syntax, is not shown; it is in the Artifacts tab and the
  Files panel. A click on one opens it in the Files tab, where it can be
  zoomed and its regions noted.
- The research assistant follows the WebView's `research_assistant.rs`:
  one conversation in a hidden project, made on first use, run through
  the ordinary turn pipeline but with its own system prompt and only its
  own tools: the projects, a week of recorded activity with the days'
  recaps, a project's progress memory, a project's conversations and
  execution contexts, the dated plan (add, list with earlier open items,
  open/done/dropped), dispatching work to a new or named conversation of
  a project (optionally on an execution context), and a conversation's
  latest answer. Each turn is told the local date and time. Dispatched
  work runs as an ordinary turn of that conversation, which keeps the
  name the assistant gave it; when it ends, the assistant's model
  reviews the outcome into a report added to the assistant's
  conversation once it is at rest, without resuming it. Dispatching and
  changing the plan ask first unless the conversation has full access.
  The progress memory follows `project_status.rs`: the daily recap run
  folds each project's complete days into it with the default model, up
  to a week of days per run, and only the assistant reads it. Not
  ported: privacy mode (every project is visible to the assistant),
  the side model that answers approvals of dispatched work, and a
  selected project as the message's scope. It is reachable on WeChat
  too (see Chat apps). Its
  `research_mandates` and `reply_to_mandate` list the mandates and pass
  the researcher's words on.
- Research mandates follow the WebView's `mandates.rs` and reuse
  `wisp-app`'s mandate logic: a mandate is a standing goal of a project
  whose agent works in rounds, on its cadence and daily cap, in one
  conversation of the project named after it. Every turn there, a due
  round or one the researcher writes, is given the mandate's brief and
  its `end_round` and `request_assistance` tools, and asks before
  anything that changes state unless the mandate allows it. A message
  the researcher writes there while it waits answers its request. A
  request is added to the research assistant's conversation; chat apps
  are not told. A round that ends without `end_round` is still recorded
  from its last answer, an ended period closes the mandate, and closing
  withdraws an open request. Rounds run while the app is open, looked
  for with the scheduled tasks. Reports follow `mandate_report.rs` (its
  tests are carried over): on the mandate's report cadence, on closing,
  or on request, the rounds of the period and the project's records
  become a cited report on the default model, from the rounds' own words
  when the period was quiet or the draft fails; it is kept on the
  mandate and added to the research assistant's conversation. The
  Research mandates page (the gauge on the home page, or the command
  palette) lists every project's mandates with their status, KPIs, last
  round, next round and latest report; an open request is answered on
  its card; a mandate can be run now, paused and resumed, reported on,
  edited, closed and reopened, opened in its conversation, and deleted
  after a question. The form takes the project, the goal, a name, one
  KPI as "name, target, period", the cadence of rounds and of reports,
  and whether it asks before changes. End dates, more than one KPI and
  the constraint notes the WebView's form also takes are not offered.
- Scheduled tasks and the daily recap are the other parts of the
  WebView's research assistant that are ported. Tasks fire only while the app is open, looked for
  every 30 seconds; a time that was missed fires once at the next look
  and the cadence keeps its place on the clock. A fired task is an
  ordinary turn in a new conversation named after the task: it uses
  the default model and waits for approvals like any other, and the
  sidebar shows the conversation the next time the project list is
  refreshed. A task cannot be bound to an existing conversation or to
  a skill, and cannot be edited, only deleted and made again. The rows
  are the store's own (`schedules`), shared with the WebView desktop;
  a task made here carries the embedded host's mark and fires only
  here, and a conversation's own timer made there is neither listed nor
  fired here (see `/timer`).
- Paper evidence keeps papers, versions, items and evidence in the same
  tables the WebView desktop uses, so a paper made in one shows in the
  other. A draft can be checked and finalized here with the WebView's
  own rules (the check is ported into the host from
  `src-tauri/src/publication_freeze.rs`), findings can be let stand with
  a reason (recorded as written by "Local user"), and New version copies
  any version into a draft. A version cannot be published from here. A
  finalized version is shown with its evidence and cannot be changed, and
  a paper with such a version cannot be removed. Finding messages come
  from the check in English; the few fixed ones are translated. Evidence
  is set, not searched for: by the `paper_evidence` tool in a
  conversation (`wisp_runs::paper_evidence`, the same tool the WebView
  host registers: a project file is registered as a result at the content
  it has now, or a registered result or a run is taken by its id), or
  from a file under Artifacts, which is bound at the version it has when
  set. Neither desktop lists results, runs or messages to choose from any
  more. Evidence bound earlier as a passage of a conversation message or
  as an exact anchor (a tool call, an execution or its code, an external
  resource) still shows as it was kept; the host can still bind those by
  their exact locator, but no page offers it. Whether evidence is selected for the
  paper and who may see it are the binding's own columns, changed only on
  a draft (only selected evidence is locked when finalizing). Where a
  source came from is the WebView host's lineage summary, now
  `wisp_store::publication_lineage`, and a newer version of a bound result
  is the store's drift list. Items nest as in the WebView's outline (an
  item cannot go inside itself or one of its own; one moved under another
  parent goes last among its new siblings; removing an item removes the
  items under it); like the WebView, items cannot be reordered. Reviews,
  supersession notes and item links are not shown: nothing in either
  desktop writes them. Evidence can also belong to the entire version and
  independently identify a claim in it.
- A finalized version's clean rerun and capsule are the WebView host's
  own code, moved into `wisp_runs::publication_reproduction` and
  `wisp_runs::publication_capsule` and called by both hosts. Verify in a
  clean folder runs at once, as the WebView's button does: the run's
  frozen command goes through the embedded host's run runner in a new
  temporary folder holding only the frozen inputs and code, with a
  cleared environment; only local runs can be rerun, every output is
  compared by SHA-256 (the other comparators exist but no control picks
  them, as in the WebView), the report is kept beside the version, which
  never changes, and the version reads Reproduced once every run it names
  has a matching report. Build capsule… asks where to save, as the
  WebView does, offering `wisp-publication-<title>-<version>.zip` in the
  Documents folder; it writes a new file only (an existing one is
  refused), built from the frozen manifest and content-addressed
  snapshots alone, and records each attempt.
- On an SSH host a terminal runs the WebView's interactive `ssh` for that
  host (port, key or password prompt, jump hosts), with the browsed
  folder as a quoted `cd` when there is one; a WSL distribution opens with
  `wsl.exe -d` in the project folder. Every press opens another tab.
- Debug request follows the WebView's `debug_request.rs` in its
  stored-messages form (this host keeps no agent between turns): the saved
  working set with each message's size and token estimate, the system
  prompt's share, the model, the turn step limit and how the last turn
  ended; tool definitions are not included.
- The research journey reads the project's history from the same tables the
  WebView does, a month at a time, grouped into your computer's local days.
  The native month calendar marks recorded days. Choose a day to read
  that day separately, including days omitted by a truncated month; Show
  full month returns to the monthly view. Marks reflect the loaded month,
  so an unmarked day remains selectable. Dates use the computer's time zone.
  A record of your own is progress, a finding, a decision or what comes
  next. Its date defaults to the selected day, or today, and can be changed
  before saving. Existing records cannot be edited or removed here.
  Ordinary records show their complete details beside the days, including
  their occurrence date and when a manual record was added. Run records
  offer View run record; archive records offer View the archive. Conversation
  rows open the conversation directly. An output's source details show its
  version, the inputs of its producing run (`Store::research_journey_source`),
  and that run, whose status, context, times, command and output tails open
  in a dialog. Captured outputs and inputs open their saved version; only
  reference-only inputs fall back to the current project file.
  Each day initially shows three outputs; Show more outputs reveals six
  more. Searching checks all loaded records, including collapsed outputs.
  Visible output cards are loaded one at a time from verified immutable
  snapshots: raster images at most 384 pixels per side, inert SVG, the first
  seven rows and four columns of CSV/TSV, or seven lines of plain text.
  The host verifies the snapshot checksum and project/mainline scope before
  previewing it, bounds source reads to 32 MiB, image decoding to 128 MiB,
  SVG to 1 MiB and text prefixes to 2,048 characters. Failed previews say
  why; they never substitute the current file. HTML is not rendered.
  The month's first output is selected when history is loaded, unless the
  selected record is still present. Relationships shows the
  project's research graph (`Store::research_graph_in_scope`, mainline):
  listed by kind with the relations leaving each node, or drawn with the
  layout both desktops share (`wisp_dto::research_graph`: a column per
  kind in stored order, each relation an S-curve to the next column, a
  bow within one, a lane between rows over longer distances), painted as
  lines and arrow heads, each relation's name a button that opens its
  details; the canvas scrolls both ways. The page's filter narrows the
  graph to the nodes it matches and those directly related to them. The
  history of an exploration branch is not ported. The calendar across
  projects remains a separate native page. Date/pagination and preview
  parsing tests, plus host snapshot-isolation tests, cover these paths
  offline; the native-window walkthrough remains pending.
- Daily recaps follow the WebView's `research_recap.rs`: a day's records
  (runs with their errors, files, decisions and notes, what was asked in
  conversations) go to the default model as a bounded digest whose
  records have short handles, and the draft it returns keeps only the
  handles that exist, as sources. Draft a recap (or Draft again) on a
  day of the journey replaces that day's recap; Confirm and Dismiss
  review it, and a dismissed day can be drafted again. The daily run,
  on the Scheduled tasks page (on at 09:00 at first, like the WebView),
  drafts each project's last three complete days that have records and
  no recap, never replacing one, while the app is open; Run now starts
  it at once. Change on a recap opens its headline and its four sections,
  one item a line, to edit; an item left as it was keeps its sources,
  and Escape closes the form alone. Sources are not opened from the
  card, and the WebView's Recap specialist model is not ported: the
  default model drafts them.
- The research calendar reads the same history as the journey for every
  project at once, a month at a time, in your computer's local days. It
  opens on today; another month opens on its last day with something on
  it. A project that cannot be read is named with the reason instead of
  being shown as empty. Which projects are left out is kept only while the
  app runs. A row that came from a conversation opens it. Records cannot be
  added from the calendar.
- Every window talks to the one host in the app, so projects, settings and
  conversations are the same in all of them, and each keeps its own page,
  open conversation and panels; waiting messages are the host's, so every
  window on a conversation shows the same queue. A window does
  not hear at once what another changed: lists catch up when they are next
  read or refreshed. Two windows on one conversation both follow its turn;
  the host still runs one turn at a time in it. Closing a window leaves
  the others; the app quits with the last. A project's card and its row
  in the palette open it in a new window. Such a project window is kept
  (as the preference `project_windows`) until it is closed: quitting keeps
  it, and it opens again in that project at the next start, if the project
  is still there. Windows opened on the home page are not kept, and a
  conversation cannot be sent to a new window from its row.
- A project archive is the WebView desktop's format (`wisp-project`,
  version 1: a manifest, a snapshot of the project's records, and the
  workspace files), written and checked by the same code, copied into the
  host (`wisp_server::project_archive`), so an archive made by either
  desktop opens in the other. Export is refused while a turn or a run of
  the project is going, and no turn starts while it is written. Import
  keeps the project's id, so a project that is already here is refused
  rather than merged, and the project is placed in a new folder under the
  one you choose, never inside the app's data. There is no progress
  display, a large project simply takes a while; the folder form of a
  package, relay sync and remote access are not ported.
- Trajectory reads what is saved, so a turn that is still running shows
  only as far as it has been saved, and its model calls appear when it
  ends. Saved times are whole seconds: model time and speed are rough for
  short calls, and a call is timed from the question or the latest tool
  result before it. A tool's own time is measured to the millisecond. A
  model call with nothing in its turn to be timed from is listed, but is
  left out of the model time and the speed.
  Conversations from the WebView desktop show their steps, but that
  desktop records tool outcomes differently, so their tools show no
  outcome or time here. A step's opened text stops at 4,000 characters.
- Capabilities counts what the Settings pages and the Memory tab already
  hold, in one place, and looks along the search path the app was started
  with for `python3`, `Rscript`, `uv`, `pixi`, `conda`, `git`, `ssh` and
  `node`. A tool installed where that path does not reach reads as not
  found although a shell may find it. An SSH host counts as usable only
  after a check of it has passed. The list of tools cannot be changed, and
  no interpreter or tool path can be set from here.
- Export writes one Markdown file: the title, the project, what you and
  the model said in full, and each tool call with what it was given and
  what it returned, each cut to about four thousand bytes. It is read from
  what is saved, the whole conversation and not only the loaded part; a
  turn that is still running is in it only as far as it has been saved.
  Pictures are not embedded. The HTML option in **Share conversation** uses
  the share stylesheet in `apps/gpui/assets/share-export.css`, its one
  source, which the WebView's export includes too; a test checks that it
  styles every part of the page: your messages and the
  answers, light or dark as the window is, with reasoning only when selected. Answers are rendered from Markdown with raw HTML shown as
  text and links that could run code dropped. Select the messages to include before exporting.
- The notebook is a reading of the transcript, as in the WebView, not
  something saved: every `python`, `r` and `shell` call with its output,
  and every code block an answer shows; code that was shown and then run
  is one cell. It covers the part of the conversation that is loaded.
  Output is cut to fourteen lines in the panel. Whether a run failed is not
  marked, because the host does not record it on the row. Cells cannot be
  run or edited, and a run started with `run_in_context` is in the Runs
  tab, not here.
- The outline lists your own messages in the part of the conversation that
  is loaded, by their first line. While earlier messages are not loaded it
  says so, and Load earlier loads every earlier page, so the whole
  conversation is listed (and in the transcript). It has no headings from
  the answers and no search of its own.
- Find looks through the part of the conversation that is loaded, ignoring
  case, in messages and in what tools printed. It marks whole rows, not the
  words inside them, and does not open a folded tool row. Earlier messages
  are searched once they are loaded; to search every conversation's whole
  text use the command palette. The place is kept while a turn adds to the
  transcript.
- A message written while a turn runs waits in a queue above the composer
  with what was attached to it, up to ten per conversation, and is sent when
  the turn ends; several go one turn at a time, in order. A waiting message
  can be taken back into the composer or dropped. The queue holds, and says
  why, when the turn ended with a question or a plan that waits for your
  own answer, or with an error; "Send the next one" overrides that. As in
  the WebView the host keeps the queue, in memory: it moves on whether or
  not its conversation is open, in any window, and quitting drops it. A
  correction an automatic review asks for goes before it. Deleting or
  moving the conversation drops what waits in it, and a paired phone
  neither sees nor feeds it. While the turn runs, the lightning button
  on a waiting message without attachments gives it to the turn at once: the
  turn reads it at its next step, as your message, and answers it before it
  ends; one that arrives after the turn's last look is answered in the same
  turn. If the turn has already ended the message simply stays in line.
- Project settings saves the name and description in the database and the
  rules in the project's own `.wisp/WISP.md`, the file the WebView calls
  Agent Context. The file is the truth: it is read again at the start of
  every turn, so rules saved here, or edited in the file, reach
  conversations that are already open, and so does a change to the
  project's `AGENTS.md`. A name is one line of at most 120 characters, a
  description at most 2,000, the rules at most 20,000; the WebView has no
  such limits, so longer rules written there can be read here but not saved
  again unshortened. The description is for you and is not shown to the
  model. The built-in workspace can be renamed like any other. Its
  automatic server cleanup is the WebView's: how many days a succeeded
  run's folder on a server is kept after its results came back, a failed or
  cancelled run's, and server files nothing refers to any more, each from
  1 to 3,650 days or empty to keep them; they are kept with the project and
  the run manager's sweep, which runs while the app is open, applies them.
  A refused form saves none of its fields.
- Storage measures, as the WebView's page does, the database, the
  favorites, the Python, R and Node.js installed into the data folder, the
  plugins, the rest of the data folder and its total, and for each project
  its whole folder (your own files included) with its `.wisp` and
  `uploads` parts, each walked up to 50,000 entries (a larger folder reads
  "over" what was counted). Nothing can be moved or cleaned from the page,
  in the WebView either. Thinking is kept as the model reported it; a model that reports
  none leaves no Thought. Fast mode is a lightning button in the composer
  for a conversation on OpenAI's own API, its Responses API or a ChatGPT
  sign-in; it is saved as the WebView saves it (`service_tier=priority`)
  and sent from the next turn. There is no per-model default for it.
- Plan mode uses the WebView's switch (`frame_plan_mode:<conversation>`) and its
  prompt section, which now lives in `wisp_tools::plan` for any host to use;
  `src-tauri` still carries its own copy of the same text. Approving sends
  "Approve and execute", or whatever is typed in the composer.
- Files dropped onto a conversation are attached the way picked ones are.
  A picture pasted into the composer with Cmd+V (Ctrl+V elsewhere) is kept
  as `uploads/pasted-<date>-<time>.<format>` and attached the same way;
  when the clipboard also holds text, the text is what is pasted.
  A drop takes at most twenty files; folders are left out, and it says how
  many items it did not attach. Pasting a file (rather than a picture)
  from the clipboard is not ported.
- A file attached from outside the project is copied into the project's
  `uploads` folder (up to 100 MB, never overwriting); a file inside it is used
  where it is. The model receives project-relative paths and reads the files
  with its tools. A model marked as seeing pictures also gets the attached
  pictures themselves (PNG, JPEG, GIF, WebP), as the WebView sends them:
  one over 5 MB is sent smaller without asking first, and the file is not
  changed. A model that cannot see gets the paths and what the picture
  model saw in them, as with the WebView's image model: the saved model
  chosen as Picture model on the Conversation page of Settings, or else the
  first saved model that can see, looks at each picture with the message,
  and what it says is added after the message. With no saved model that
  can see, the paths are all it gets. Whether a model can see is the model
  catalog's word for its ID until Reads images on its form in Settings,
  Models is switched; the choice is saved with the model (`sees` in its
  fields, the WebView's `supports_vision`, carried over by WebView import
  when it was on), so a gateway model the catalog does not know can read
  pictures. A referenced conversation is
  passed as its most recent exchange (about 12,000 bytes), and a skill as its
  instructions. The add-context box also lists, each under its own heading
  and filtered by what is typed, the project's artifacts (this
  conversation's first, then the newest, then a few of other projects'
  whose file name holds what is typed, each saying its project, as the
  WebView's `@` searches every project), where work can run (this computer
  and the saved SSH hosts; found by "server" too), the runtimes (found by
  "runtime"; by the WebView's rule, Python and R on this computer and on
  each saved SSH host whose interpreter is known, either a path kept on it
  or one its check found, Python always on this computer and R there until
  a check finds none, plus any the conversation already has and known
  interpreters in registered WSL distributions), the workflow library and the memos. These are told to the model the way
  the WebView tells them: an artifact as its name and where its file is
  now, an environment as its context id and kind (a saved host is also
  attached to the conversation, so its runs may go there), a runtime as the
  `python` or `r` tool to call with its context id and to inspect rather
  than re-run, and a workflow as its goal and staged tasks to apply to the
  request. A memo is never a reference: picking one puts its text into the
  message after what is written, as the WebView's `/memo` does, so the model
  reads a memo only when it is sent that way. All of it is for that turn
  only: none is saved with the message, so the chips a message shows for
  them last while the window that sent it is open, as in the WebView. A
  runtime named on a saved SSH host is told the same way and attaches that
  host. Another project's artifact is found through the store when the
  message is sent, as in the WebView; with project databases kept in the
  project folders (decentralized storage) both refuse it as unavailable,
  since the store looks for it in the open project's database. Inside an
  exploration no other project's artifacts are offered, where the WebView
  refuses the search. Select a conversation or the current project for a Reader search. The shared Reader retrieves evidence from saved sessions and grounds quotes in their message sequences. Paste,
  drag and drop work, and typing `@` or `#` where a word starts opens the
  add-context picker (the character is taken back out). A slash command
  runs when it is the whole message. Typing `/` where a word starts opens
  the composer's `/` menu, as the WebView's `/` opens its skill picker:
  the commands that begin with what follows the `/`, the workflows of the
  library whose name or goal holds it, and the project's skills that match
  it, narrowing as you type. A command picked there runs, or is written
  out when it needs words after it (`/btw`, `/timer`); a workflow or a
  skill is attached to the message; either way the typed word goes. A word with another `/`
  in it is a path and opens nothing. Escape shuts the menu until that word
  is gone. The `/` button opens the same menu.
- Runs can be cancelled, moved to the background from their card in the
  transcript and reviewed (harvest, delete, clean up) on an SSH host; see the
  Runs row above. Moving a run to the background is a command of the
  desktop only, not of remote access.
- Favorites are the WebView's library: a database of their own
  (`library.sqlite` in the data directory) that holds copies, so they outlive
  the conversation and the project they came from. A message is saved whole,
  as text, and is recognised as saved by its exact text, so two identical
  replies share one star. Saving a selected passage and saving a code cell
  are not ported; code saved by the WebView is listed and shown. Saved code
  keeps versions as the WebView does (`library_item_versions`, append-only;
  the item as saved is version 1): the newest is shown, any other can be
  chosen, Edit code opens the version shown in a code editor and Save as
  new version (or Cmd/Ctrl+S) adds the next one through
  `LibraryStore::edit_code`, the checks both desktops share; saving code
  the same as the newest adds nothing, and a passage cannot be edited.
  Insert into chat puts the WebView's request to re-run that version, with
  its code fenced, into the open conversation's message box; it is off
  where no conversation is open or the open one is read only. A figure is an image file of the project, up to
  32 MB, copied when it is saved. The file is created the first time a desktop
  opens the favorites, never by a headless host.
- Memory uses the WebView's switch (`memory_enabled`), its habits table and
  the same note files (`.wisp/memory/<day>.md`), and the wording that shows
  habits to the model now lives in `wisp_core::global_memory_block` for any
  host; `src-tauri` still carries its own copy. The switch applies to every
  turn this host runs, a paired phone's included: before, the search tool
  was always on and habits were never shown. Saving a message opens it for
  trimming, and Suggest has the model draft it; nothing is saved until you
  choose where. After a turn that asked Wisp to remember something, or
  whose tool calls failed often (Settings, Conversation, Draft a memory
  when tools fail: off until turned on, at 30% and two failures, the
  WebView's `auto_failure_analysis`), the reviewer model drafts a memory
  with the WebView's prompts; a line above the composer says why, and
  Review opens it in the editor with the scope it suggests. It is put away
  when the next turn starts. One entry or habit holds 4,000 characters.
  The Memory tab's project picker independently chooses whose daily notes to
  browse, edit or delete. It does not change the open conversation, its context
  or the notes its model can search. The note heading, editor and delete/clear
  questions name the selected project. Clear all deletes that project's notes
  after confirmation; global habits stay. The picker also stays available
  when a project's notes cannot load. Selecting the project again retries.
  List and editor results are scoped to the selection and request, so switching
  away and back cannot revive old data or a cancelled editor. Switching panel
  tabs or closing the panel invalidates pending editor work. A message's Save
  to memory and Review proposal first return the browser to that conversation's
  project. The memory switch and habits still apply globally. The project
  picker joins the window Escape stack and closes before its parent panel.
- The habit tidy follows the WebView's `memory_tidy.rs` (its tests are
  carried over): once a week while memory is on (on at first, looked for
  with the scheduled tasks while the app is open), or with Run now, the
  default model is shown the habits and proposes merges and retirements;
  a proposal naming a habit it was not shown, or one an earlier proposal
  took, is dropped. Nothing changes until a proposal is applied, and one
  whose habits were edited since is no longer offered and cannot be
  applied. A merge keeps the newest habit with the merged text. Project
  notes are not tidied.
- Memos use the WebView's table and limits (a body of 1 to 20,000 characters,
  a title of up to 200), so both desktops see the same notes on the same
  database. There is no search within memos and no `/memo` command in the
  composer. Putting a memo into the message box appends it to what is there;
  nothing is sent until you send it.
- An artifact is a project file a tool wrote during a turn, recorded with the
  WebView's identity (`path:<relative path>`) and snapshot rules, so the two
  desktops would agree on the same database. Files outside the project, and
  under `.wisp` or `.git`, are not recorded. Each says which tool call wrote
  it, in which conversation, with the code it ran, what it printed and the
  files it read. **Earlier producing calls** opens the input file with the
  generating call that preceded the read in the same conversation. Its code
  and output come from the execution log. The file preview shows the current
  workspace copy. An existing package snapshot appears under **Recorded
  environment**. New native calls still need package collection.
- Status refreshes every two seconds while any turn is running and once more
  when the last one stops; it is not pushed by the host.
- General has language, appearance, fonts and sizes, send key, notifications,
  sound, update check, startup behavior, workspace directory, per-project storage
  and selection quick actions. Local tool paths are on Environments. Selection
  actions default on; turning them off keeps native right-click access in chat
  and local/SSH previews, and the local preview's More menu. The send key is saved
  under the WebView's words (`enter`, `modifier_enter`) but in the host's
  settings; Bring over can now read the saved `send_with_modifier` field from
  the legacy database. Browser-local-only values are not inspected. Return sends through a key binding of the composer's own that
  outranks the input's new line, so it applies to the composer only. "Where
  I left off" reopens the last conversation that was opened, in its project; if that
  project or conversation is gone the app says so and stays where it is.
- Removing a project deletes its conversations from the preview database and
  leaves the folder alone. The workspace the app starts on cannot be removed,
  and a project with a running turn must be stopped first.

Icons are Wisp's one shared set in `contracts/icons`, the kinds GPUI draws
copied one file per kind into `apps/gpui/assets/icons` and embedded in the
binary. A test compares every copy with its source byte for byte and fails if
the set is missing, so GPUI, the mobile clients and the WebView cannot drift;
add an icon to `contracts/icons` first. The palette
in `apps/gpui/assets/wisp-theme.json` uses the WebView's colour tokens, and a
test rejects keys the component library would silently ignore.

Escape is intercepted for the window before key dispatch, so it does not depend
on which element has focus. `apps/gpui/src/layers.rs` owns the order; a new
dismissible surface must be added there rather than handling the key itself.

Agent-produced R and Python files show the package names and versions
reported by the worker at the end of the producing call. The environment label
identifies the language, available interpreter version and execution context.
These records are stored alongside the execution log. Old workers and historical
calls can have no inventory. Local Python and R workers were exercised on
Windows. SSH and WSL targets still need live acceptance.

## Remaining replacement work

The [migration audit](gpui-parity.md#2026-12-0304-migration-audit) records the
remaining user-visible differences and the source that owns each one. For
desktop replacement, the outstanding work includes:

1. Complete settings and credential migration and in-app installation of updates;
   accept the native SSH / WSL history import with real sources.
2. Accept ACP workflow tasks in the native window and with real agents; add
   generation of scientific images and videos.
3. Accept native MCP OAuth with real providers and complete browser extension interactions. Interactive HTML /
   JavaScript MCP Apps remain an unsupported gap if they require an embedded
   WebView. Individual HTTP MCP servers already have a Route field.
4. Accept native equation typesetting in the running window and add native Office layout where feasible.
   Browser-based document rendering
   remains unsupported; do not embed a WebView to close this gap.
5. Verify platform menus, accessibility, window restoration and interactive
   performance on all supported systems. On Windows, current long-chat
   measurements cover synthetic input and streaming.

## Native image and video generation

Settings → Image and video generation keeps named image and video profiles
independently of the conversation model. New profile opens a blank form; enter
its name, exact model ID, endpoint and API key, then save. Saving a new profile
does not select it: **Use for generation** selects and enables it for future
turns. Images and videos each have one independent selection. Image requests use an OpenAI
compatible Images API or Gemini's native `generateContent` protocol; the
existing xAI image adapters and Gemini OpenAI-compatible fallback are shared
with the old desktop. Video generation supports the existing xAI
`grok-imagine-video`, `grok-imagine-video-1.5` and
`grok-imagine-video-1.5-preview` adapters, including gateway-prefixed IDs.
A custom image model ID is preserved, without requiring a catalog entry.

The page exposes size, quality, aspect ratio, resolution, video duration,
request identity headers and a per-endpoint route. A blank route follows
Network → Model API; `none` connects directly. Keys use the host's keyring,
never SQLite. Each saved profile has a stable ID and its own key. Blank key
input preserves that profile's key; Forget key disables that profile and
removes its key. Test checks the edited profile's model metadata without
generating or charging for a media request. A new draft never borrows the
selected profile's key. Save does not contact the provider.

Edit can change an active or inactive saved profile. Only the selected and
enabled profile supplies generation tools. Stop using a model clears the
selection while preserving all profiles and keys. Removing a profile requires
confirmation and forgets its key; removing the selected one clears the
selection, without falling back to another saved profile. These changes affect
future turns, not an already-running request. Existing native single-profile
settings migrate once into the library, preserving their enabled state and
original keyring addresses. Deleting or deselecting a migrated profile cannot
restore its selection from the old settings on restart or legacy import.

Import from WebView → Image and video generation brings over supported saved
image and video profiles, including names, provider protocol, options, endpoint
suffix, network route and identity headers. Explicit media capability flags,
native Gemini providers and exact known media model IDs identify unassigned
profiles; model prefixes never count. These profiles never enter the chat model
picker. Keys copy directly from the old keyring names to each native profile's
keyring entry. A missing or unusable key leaves that profile switched off.

Only the old desktop's explicit image/video assignment can select a profile,
and only when that media kind has no existing native choice. Capability or
stale role flags alone never select one. Other imported profiles remain
unselected and disabled until Use for generation. Existing native choices,
including disabled or deselected profiles, are preserved even if they change
between preview and import. Import can add profiles to a populated library.
Each source profile ID and media kind is recorded with its import; repeating
the import does not replace native edits or keys, or recreate a deleted import,
including after a restart. A newly added source ID can still be imported later.
Unsupported protocols/options, missing assigned IDs, duplicate source IDs and
unreadable profiles are reported as left behind without hiding valid entries.
Importing does not contact a provider or change the source database or keys.

Enabled, configured endpoints supply `generate_image` / `generate_video` to
ordinary native conversations and the normal ACP bridge. An expert can use
these tools too. Workflow children retain their approved tool allowlist;
media generation is not added to that grant by selecting a media model.
The tools save PNGs directly under `figures/` and MP4s directly under `media/`.
The shared host records the result as a versioned conversation artifact,
linked to its producing tool call. PNGs use the native image preview. The
video preview offers **Open in system player**; no browser renderer is used.
Inline video decoding is not provided by GPUI at this stage.

The provider implementations now live in `wisp-tools`, with data-only options
in `wisp-dto`; the old desktop uses the same tools. Stop interrupts HTTP waits,
retries and video polling and does not save an unfinished file. An already
submitted provider job may still finish remotely because these adapters do
not expose a provider cancellation operation. Existing plan-mode and approval
rules still govern media tool calls. The configured key is redacted from tool
errors before they reach the conversation.

Offline checks cover provider request formats, native Gemini, custom model IDs,
metadata-only testing, video status/retry handling, path confinement, keyring
settings, actual host turns, artifact provenance and stopping an unfinished
video. Import tests cover separate media/chat selection, legacy protocol
aliases, missing keys, source preservation, unassigned profile options,
explicit assignments, malformed/duplicate entries, native choice races and
keeping edits and deletions across re-import and restart.
Native-window and live-provider acceptance are still required; the migration
ledger keeps that distinction. The native library supports multiple saved
profiles with one active selection per media kind. Library tests cover selection,
metadata requests using each profile's key, actual generation with the selected
profile's options, key deletion, restart persistence and one-time migration.

Targeted checks (with permission):

```sh
cargo test --locked -p wisp-tools --lib generate_image::tests
cargo test --locked -p wisp-tools --lib generate_video::tests
cargo test --locked -p wisp-server --lib native_media
cargo test --locked --manifest-path apps/gpui/Cargo.toml settings_media::tests::
cargo test --locked --manifest-path apps/gpui/Cargo.toml media_removal_escape
cargo test --locked --manifest-path apps/gpui/Cargo.toml native_video_files
cargo check --locked --manifest-path apps/gpui/Cargo.toml
```

Native smoke on Windows and macOS: save two named image profiles and one video
profile, reopen Settings and verify their options and saved key state. Select
each image profile in turn; confirm the video selection stays unchanged.
Test an inactive profile without changing selection or generating a file;
request an image and video in a
conversation; open their recorded artifacts and the video in the system
player; stop a pending request; disable generation and confirm it is absent
from the next turn. Settings closes through the existing window Escape stack.
Import the old desktop's media group, verify its assigned models and options,
then repeat after saving a different native configuration; it must stay as
saved. Also import an old library with unassigned image/video profiles: their
names, keys and options should appear without activating them. Edit one,
delete another, restart and import again: the edit must remain and the removed
profile must stay absent. Add a new source profile and confirm it can still
come. An unavailable source key must leave generation disabled. Stop using a
model and verify its profiles remain saved. Open Remove and immediately press
Escape without moving focus: only the confirmation closes, Settings stays
open. Cancel leaves the profile intact; confirm removal of the selected profile
and verify no other profile becomes active. Changing Settings sections must
not leave an invisible removal confirmation in the Escape stack.

## Native browser sharing, downloads and chat checks

The shared host's browser tests use a fake extension on an ephemeral loopback
port and temporary downloads/project folders. They cover explicit consent,
other-conversation isolation, navigation/reconnection races, cancellation,
shared-tab cleanup exclusion, download staging, checksums, preserving existing
files, partial-batch results and URL/path rejection. Chat tests cover explicit
sharing, connection/navigation/pause races, login/CAPTCHA, cancellation,
stable-answer waiting, previous-answer exclusion and citation preservation.
The extension's tests mock Chrome, fetch and chat DOMs; no website or real
browser is contacted.

```sh
cargo test --locked -p wisp-server --lib browser::
cargo test --locked -p wisp-server --lib the_browser_tools_are_offered_only_while_the_bridge_is_switched_on
node --test browser-extension/downloads.test.mjs
node --test browser-extension/chat_adapter.test.mjs browser-extension/protocol.test.mjs
cargo test --locked -p wisp-runs --lib browser::chat::
cargo test --locked -p wisp-runs --lib chat_control_without_a_page_guard
cargo test --locked -p wisp-server --lib native_browser_panel_
cargo test --locked -p wisp-server --lib browser_panel_
cargo test --locked -p wisp-runs --lib browser::side_panel::
cargo test --locked -p wisp-runs --lib side_panel_without_stream_updates
cargo test --locked -p wisp-runs --lib browser::workspace::
cargo test --locked -p wisp-server --lib browser::workspace::
cargo test --locked -p wisp-server --lib loading_tabs_keep
cargo test --locked -p wisp-server --lib acp_bridge::tests::
cargo test --locked -p wisp-server --lib acp_browser_tools_keep_native_context_across_persistent_process_turns
cargo test --locked -p wisp-server --lib the_bridge_offers_wisps_science_tools_over_mcp_and_a_relay_carries_stdio
cargo test --locked -p wisp-server --lib output::tests::
cargo test --locked --manifest-path apps/gpui/Cargo.toml --bin wisp-gpui browser::tests::
node --test browser-extension/sidepanel.test.mjs browser-extension/side_relay.test.mjs
cargo check --locked --manifest-path apps/gpui/Cargo.toml
```

Native acceptance remains open: with the external extension connected, ask to
read an existing tab, decline once and then share it; verify that a different
conversation cannot use it and turn cleanup leaves it open. Download two
assets with the same name and confirm both appear in Files/Artifacts without
replacing the first. Stop a pending download and confirm no unfinished project
file remains. Existing approval cards and Settings use the window Escape stack;
these changes add no overlay or WebView.
For each supported chat site, share a signed-in tab, send a prompt, wait and
read its answer/citations. Repeat from a tab that already has an answer;
the earlier answer must not be returned for the new prompt. Verify waiting
while the site is still generating, timeout followed by another wait, and
Stop. Pause control or navigate between fill and send: no later action should
be performed. Verify sign-in/verification prompts are left for the user.
With two native project windows, focus one and ask about a selected passage
from the browser's Wisp side panel. Confirm its saved conversation appears in
that project, streamed text and approvals match the desktop, and Stop affects
only that turn. Focus the other project: a follow-up stays in the first;
New chat uses the second. Focus Home or close the last target window: a new
question asks for a project. Disconnect during approval and settle it in the
desktop; reconnect and start a new chat. These manual browser/window checks
remain open; automated coverage uses a fake extension and offline models.

For workspace acceptance, explicitly ask for isolated browsers in two projects.
Verify separate login/profile state and tool routing with `session=workspace`,
while omitting it still uses the daily browser. Repeated starts should reuse
the same project browser; a fourth active project must be refused. Stop one,
restart it and verify its profile remains but old tab prompts/grants are gone.
Cancel a startup before its extension connects and confirm its owned window
closes. Test a browser build that refuses unpacked extensions: timeout must
close the owned process and explain the supported alternative. Ask from a
workspace side panel while Home/another project has focus: its conversation
belongs to the workspace's project. Open tabs in shared and workspace browsers
in one turn; unticking one tab must not untick another browser's same-numbered
tab. Show this tab and human-verification completion must affect the indicated
browser only. Repeat on Windows and macOS with no real automated login.

## MCP OAuth in the native desktop

On Settings → Connections, add or edit an HTTP MCP server and enable **OAuth
sign-in**. Save it, then press **Sign in** on its row. GPUI opens the system
browser and waits on a temporary loopback callback. Cancel sign-in stops both
discovery and callback waiting. Sign out removes the saved authorization and
closes the cached connection. This uses no embedded WebView and introduces no
new overlay; the existing Settings/MCP form Escape stack is retained.

The shared `wisp-mcp::oauth` service implements protected-resource discovery
(including a `WWW-Authenticate` challenge), OAuth/OIDC discovery, dynamic client
registration and authorization code + PKCE S256. The chosen network route is
used for discovery, exchange and refresh. Authorization and token requests carry
the MCP resource URI. Remote endpoints require HTTPS; loopback HTTP is available
for local services and test fixtures. Token requests do not follow redirects.
See the [MCP authorization specification](https://modelcontextprotocol.io/specification/2025-11-25/basic/authorization).

The host saves access/refresh tokens and registration credentials only through
its existing keyring provider. SQLite contains the server's address, route and
OAuth flag. Expiring tokens refresh before connecting, with rotated tokens saved
back. A missing or failed OAuth credential refuses the connection; it cannot fall
back to anonymous access, a manual bearer token or an Authorization header.
Changing the address or authentication mode clears the old credential. Edits,
disabling/deleting the server and sign-out cancel its pending attempt; a late
callback cannot restore it, and cancelling an older attempt does not cancel a
new one. Sign-out waits for an in-flight connection attempt before closing it.

Current limits: the authorization server must advertise PKCE S256 and dynamic
client registration. Pre-registered clients, hosted client metadata documents,
and automatic step-up consent are not yet exposed in this native flow.
Live-provider and native-window acceptance are still separate from offline checks.

Bring over now includes OAuth server settings and usable credentials from the old
desktop's keyring. Credentials are bound to the URL saved with that connection,
written only to the native keyring and refreshed through the same service. Missing,
unreadable, expired unrefreshable or mismatched credentials import as signed out;
Connections asks for sign-in. An OAuth connection cannot inherit an old
Authorization header. The old database and keyring entries remain unchanged.

ACP workflow templates preserve the task's agent ID, capabilities, token/tool-call/cost budgets
and timeout. The agent must already be saved or be selected in the same import.
If it is missing, or a task also selects a native model, the template stays behind
with an explicit reason. Import does not launch an ACP process. Unsupported
external executors and task-bound skills still stay behind.

Targeted checks (after permission) use an in-process loopback OAuth/MCP peer:

```sh
cargo test --locked -p wisp-mcp --lib oauth::tests
cargo test --locked -p wisp-mcp --test oauth_flow
cargo test --locked -p wisp-server --lib native_mcp_oauth
cargo test --locked -p wisp-server --lib workflow_acp_import
cargo test --locked -p wisp-server --lib the_webview_desktops_lists_come_as_they_are_only_while_none_are_here
cargo test --locked --manifest-path apps/gpui/Cargo.toml a_list_says_what_comes_what_needs_a_secret_and_what_stays
cargo check --locked --manifest-path apps/gpui/Cargo.toml
```

Native smoke: save an OAuth server, sign in in the external browser, return and
Test; cancel an in-progress sign-in; sign in again, then sign out and verify
Test requires a new sign-in. Change its URL while sign-in is pending and verify
the old callback cannot authorize the edited server. Press Escape immediately
after opening the MCP form: only the form closes and Settings stays open.

## ACP workflow tasks

Settings → Workflows → Agent settings offers saved ACP agents alongside native
model choices. Selecting one clears the native model choice. Missing programs
and removed agents remain visible, and the Agents task card names the selected
agent. No WebView is involved.

The host binds the approved command and arguments to each task. Renaming an
agent is allowed; changing its program/arguments or removing it requires a new
draft. An ACP-only workflow does not need a native model to run its tasks. Its
result is still recorded in the parent conversation; automatic synthesis needs
a native model there.

Each attempt has its own child conversation and persisted ACP session binding.
The existing ACP transport streams text, thoughts and tool results. The host
checks structured output with the same schema as a native task. Retry starts a
new child/session, preserving the failed attempt. Stop and timeout send ACP
cancellation and terminate an unresponsive process after a bounded grace period;
the task's MCP bridge is revoked on completion or failure.

ACP agents are trusted local executables, not OS-sandboxed processes. Permission
requests for recognized project file operations must fit the task's capabilities
and stay inside its project/worktree. Unknown commands, network operations and
requests for permanent approval are refused. Code execution uses only the
approved Wisp Run tools on the filtered bridge; unrelated connectors, private
MCP servers and nested delegation are not offered to workflow ACP tasks.

ACP usage reports describe current context occupancy, not billed input/output
splits. A token budget uses the maximum reported occupancy; cost and tool-call
limits are enforced when present in the approved task. A task with a token/cost
limit fails if its agent omits the required telemetry. This does not establish
billing guarantees for agents that do not report their activity faithfully.

Targeted checks (after test permission):

```sh
cargo test --locked -p wisp-server --lib workflow_acp
cargo test --locked -p wisp-server --lib workflow_profile_is_used_by_the_child_and_changes_require_a_new_draft
cargo check --locked --manifest-path apps/gpui/Cargo.toml
```

The process fixture is a dependency-free Rust program compiled into a temporary
directory. It runs on Windows, macOS and Linux without a real agent, API key,
SSH/WSL target or network service. Native-window acceptance is separate: select
an ACP agent in a workflow, save/reopen it, approve the draft, open its child,
verify streaming and the agent badge, stop a task, and retry it. Change its
arguments between drafting and approval and verify that the old draft is refused.
Run this acceptance on each supported OS; do not mark the ledger Done from tests
or compilation alone. No new overlay is introduced; the workflow editor retains
its existing window Escape stack.

## Recovering conversations from a workspace

When a project's record is gone (the database was lost, or the folder came
from another computer without it) but its folder still holds
`.wisp/history`, the conversations can be brought back from there. On the
home page open **More ways to start → Recover conversations** (the `history`
icon). The system's folder dialog opens at once; choose the workspace folder.
The dialog then shows:

- the folder, with **Choose folder…** to read another one;
- the project name, filled in from `.wisp/project.toml` or the folder's name;
- how many conversations and messages would come back and the days they span;
- **Will come back**: each conversation, as the start of its first message,
  its last day and its number of messages;
- **Left behind**: each archive that would not come back and why: not a
  readable file (a link, a folder, empty or over 50 MiB), damaged (not an
  archive of messages), written in a newer format, no message from the user,
  an earlier copy of another archive of the same conversation (the longer one
  comes instead), or a conversation that is still in a project here (named).

**Recover N** registers the folder as a new project and saves the
conversations into it, in one transaction; the result says how many came, and
**Open project** opens it. A folder that is already a project, one that keeps
its own project database (`.wisp/project.sqlite` or `.wisp/project.json`;
use **Import**, which opens it with everything in it), one inside or holding
the app's data folder, and one that cannot be written to are refused, each
with its reason. Escape, pressed at once after the dialog opens, closes the
dialog alone; while a recovery is being saved, Escape and a click beside the
dialog leave it open.

The host side is `crates/wisp-server/src/workspace_recovery.rs`, ported from
the WebView's `src-tauri/src/workspace_session_recovery.rs`, behind
`Server::preview_workspace_recovery` and `Server::recover_workspace`; the
preview's shape is `wisp_dto::WorkspaceRecoveryScan`. The dialog's states are
`apps/gpui/src/workspace_recovery.rs`, its view
`apps/gpui/src/workspace/workspace_recovery_view.rs`.

What it does not do:

- Only message timelines come back. Runs, artifacts' records, reviews,
  approvals, memos, a conversation's title, folder, model choice and every
  other record kept only in the project database do not; the conversations go
  into a folder named Recovered, under the default model.
- The archives in `.wisp/history` are only read, never changed or removed.
  The only things written in the folder are a write probe, removed at once,
  and, when projects keep their own database, that database, made after the
  conversations are saved.
- It does not add to an existing project: a folder that is already a project
  is refused, so its conversations are never copied a second time.
- A compaction snapshot carries no conversation id, so one whose conversation
  is still in another project here is recovered again; only exploration
  checkpoints, which name their conversation, are recognised as already here.
- The limits are the WebView's: at most 1,000 archives, 50 MiB each and
  200 MiB together, and 100,000 messages.

Differences from the WebView's version: the WebView shows only counts and
opens the project as soon as it is recovered; this dialog lists each
conversation and each archive left behind with its reason, and shows the
result before **Open project**. It also leaves out a conversation still in a
project here, and refuses a folder that keeps its own project database in the
preview instead of failing at the save. The host's refusals are fixed
sentences, translated in the app, instead of the WebView's
`workspace_recovery_*:` codes with the system's error text after them.

Automated coverage uses fixture workspaces in temporary directories. After
local test permission:

```sh
cargo test --locked -p wisp-server workspace_recovery --lib
cargo test --locked -p wisp-dto workspace_recovery_scan_tests --lib
cargo test --locked --manifest-path apps/gpui/Cargo.toml workspace_recovery --bin wisp-gpui
cargo test --locked --manifest-path apps/gpui/Cargo.toml escape --bin wisp-gpui
```

For manual acceptance, copy a project folder that has `.wisp/history` to a
temporary place (never use the real one), remove `.wisp/project.sqlite` and
`.wisp/project.json` from the copy if they are there, and recover it. Check
the lists and reasons, the result, and that every file under the copy's
`.wisp/history` is unchanged. Recover the same copy again: it is refused as a
project. Open the dialog and press Escape at once without clicking into it:
only the dialog closes.

## History import acceptance

Automated coverage uses temporary projects and fake SSH / WSL command runners,
never a real host, distribution or API key. After local test permission:

```sh
cargo test --locked -p wisp-runs external_history::tests --lib
cargo test --locked -p wisp-server context_history_import_preserves_identity_and_local_continuations --lib
cargo test --locked -p wisp-server remote_history_listing_uses_the_same_provider_parsers --lib
cargo test --locked -p wisp-server a_codex_conversation_is_imported_once_and_brought_forward_after --lib
cargo test --locked --manifest-path apps/gpui/Cargo.toml changing_history_source_or_refreshing_discards_stale_scans --bin wisp-gpui
cargo check --locked --manifest-path apps/gpui/Cargo.toml
```

For manual acceptance in a temporary project: open Import conversations, select
a previously probed SSH host (or a registered WSL distribution on Windows),
check both providers' lists, import a conversation, and open it. Extend its
source and re-import: only the new messages should appear. Continue in Wisp
and then extend the external source differently: importing must report the
conflict and retain the local continuation. Switch locations during a scan:
only the latest selection's result should appear. Refresh a failed scan after
fixing the connection. Open the dialog and immediately press Escape without
focusing it: only the dialog closes and an existing Files panel stays open.
Real-source and native-window acceptance are not established by unit tests.

## Verification

Cross-project memory targeted checks:

```sh
cargo test --locked --manifest-path apps/gpui/Cargo.toml --bin wisp-gpui memory::tests::
cargo test --locked --manifest-path apps/gpui/Cargo.toml --bin wisp-gpui memory_project_menu_escape
cargo test --locked -p wisp-server --lib memory_browse_operations_address_the_selected_project
cargo test --locked -p wisp-server --lib clearing_memory_deletes_this_projects_notes_only
```

Native acceptance on Windows and macOS: keep a conversation in project A open,
open Memory and select B. The conversation must stay in A while B's notes and
name appear. Edit a same-named daily note in B, reopen A's notes and confirm
A was unchanged. Delete or Clear all in B: the question names B, and A's notes
and global habits stay. Switch A→B→A rapidly while loading and leave the panel
while a note is opening; old results must not replace the current view or reopen
an editor. From A's transcript, choose Save to memory or Review proposal while
browsing B; the editor must name A. Open the project picker and immediately
press Escape without moving focus, including with the terminal previously focused: only the picker closes. These native-window
steps remain open; the targeted tests cover request ordering, Escape stack
ordering and shared host operations in temporary projects.

Centre divider targeted check:

```sh
cargo test --locked --manifest-path apps/gpui/Cargo.toml --bin wisp-gpui centre_divider_escape
```

Manual acceptance on Windows and macOS: open a document beside a conversation,
start dragging the divider and press Escape without moving keyboard focus.
The width should stop changing when the pointer continues moving; both tabs
stay open. Repeat with focus previously in the terminal. If a palette or menu
opens above the gesture, one Escape closes only that overlay. Release the
mouse normally and verify the next Escape reaches the current topmost surface
without an extra press. The stack ordering has a targeted unit test; these
native pointer/window checks remain open.

For the Windows conversation-opening regression, after local test permission is
granted, run `cargo test --locked --manifest-path apps/gpui/Cargo.toml --test windows_stack`
and the `organise::tests` unit tests. For a separately authorized manual smoke
check, use a debug build, open a project with existing conversations, and confirm
the loading state changes into its sidebar and first conversation with a working
composer. Check an empty project and a project switch as well, and keep the loaded
conversation open across an activity refresh. No model or network is needed.

Local checks/tests require the permission specified in `AGENTS.md`:

```sh
cargo check --locked --manifest-path apps/gpui/Cargo.toml --all-targets
cargo test --locked --manifest-path apps/gpui/Cargo.toml
cargo test --locked -p wisp-dev
cargo test --locked -p wisp-server
python3 -m unittest discover -s scripts -p test_ci_scope.py
node --test docs/test/downloads.test.mjs docs/test/worker.test.mjs
```

Tests use synthetic state and temporary projects; no model keys or remote hosts.
CI checks GPUI on macOS/Windows/Linux and keeps the iOS workflow independent.
Compiler checks do not establish visual or IME parity.

`apps/gpui/Cargo.lock` holds `libc` at 0.2.186, the version the root workspace
uses. `libc` 0.2.191 no longer has the Linux `ENOATTR` alias that `xattr` 0.2.3
(pulled in by Zed's `zed-async-tar`) references, so it compiles on macOS and
Windows and fails only on the Linux job. If `cargo update` moves it, restore it
with `cargo update --manifest-path apps/gpui/Cargo.toml -p libc --precise 0.2.186`
until that dependency moves to `xattr` 1.x.

Manual acceptance after approval: on the home page star a project and confirm
it moves first; ask to remove one, press Escape, then remove it and confirm its
folder is untouched; open a recent conversation from another project. Use a
disposable project and two chats; type
Chinese, emoji and multiline text; switch rapidly while loading; check draft and
response ownership; send, approve/deny, stop, load history and copy Markdown.
Open the palette from the search button and with Cmd/Ctrl+K; with nothing
typed it lists projects, recent conversations and commands. Type part of a
file name from another project, move with the arrow keys and press Return: the
project opens with the file previewed; press Escape and its folder is listed.
Ask something that makes the model ask back: answer by clicking an option, and
in another conversation by typing. Let a tool ask for approval and allow it for
the conversation; have it run again and confirm no question appears; press Ask
again and confirm the next run asks. Click Ask first, press Escape, then turn
Full access on while an ordinary tool approval waits: it proceeds immediately.
Revoke it during the turn and confirm the next operation asks. With Full access
on, image resize and personal-tab sharing must still ask separately; toggling
Full access must leave those questions open. Restart and confirm Full access is
off while the chosen effort remains set. In a second window, toggle the same
conversation's grant and confirm its idle composer updates. Confirm explicit
mandate review still asks even with project-level Full access and a remembered
tool. Check that branches copy grants independently and new subagents do not
inherit them.
Open the effort menu and press Escape. Copy a message and paste it elsewhere.
Turn Plan first on and ask for a change: a plan card appears and no file is
written; approve it and confirm the work then runs and Plan first is off. With a
model that reports reasoning, confirm the Thinking box appears and goes away,
and that the answer then has a folded Thought above it that opens to what
it thought, also after reopening the conversation.
In Settings add two models, test the connection of one, make the second the
default, choose the first for one conversation and confirm the header names it;
ask to remove a model, press Escape (Settings stays), then remove it and confirm
the conversation falls back to the default.
Attach a file from outside the project and one inside it; add another
conversation and a skill from the add-context box; remove a chip; send, and
confirm the file chips stay on the message and `uploads/` holds the copy. Send
files with no text. Type `@`, then `server`: this computer and the saved hosts
are listed under Environments; pick one with the arrows and Return, add an
artifact, the Python runtime and a workflow with the pointer, send, and
confirm each shows as a chip on the message and What the model is sent lists
them for that turn. With a second project that has an artifact, type `@`
and part of its file name: it is listed under Artifacts after this
project's, with that project's name; add it and send: What the model is
sent gives its path in the other project. With a saved SSH host whose check
found Python (or with a Python path kept on it), type `@runtime`: Python on
that host is listed; add it and send: the host is attached to the
conversation. Type `/` and part of a workflow's name: it is listed under
Workflows; pick it: a workflow chip is added and the typed word goes. Pick a memo: its text is put into the message box and no
chip is added. Press Escape with the box open: only the box closes.
Type a word that occurs only in a message, and one that matches nothing. Press
Escape with the palette over Settings and over the Files panel: only the
palette closes. Click outside it: it closes.
Open Files, enter folders, go up, preview Markdown, a large CSV and a binary file;
switch folders and projects rapidly and confirm no other folder's rows appear.
With the preview open press Escape once: only the preview closes. Press it again:
the panel closes. Repeat right after opening, without clicking inside, and with
focus in the composer; cancelling an IME composition must not close a layer.
Run a tool that fails and one that succeeds and check status and elapsed time.
Start a long run that is not waited for, open the Runs tab, confirm its status
moves on by itself after the turn ends, cancel it and confirm it ends. Have a
turn write a file, confirm it appears in Artifacts for the conversation and for
the project, and open it from there.
Start a turn, switch to another conversation and confirm its status and the
inbox update without pressing Refresh; open it and confirm it becomes read.
Start with an empty data directory and no `WISP_*` variables: Settings opens;
save an invalid form, then a valid one, and send a message without restarting.
Relaunch and confirm the model is still configured. Rename with Enter and with
the button; press Escape in the title editor and in the delete confirmation and
confirm only that layer closes. Pin, archive, find the archived conversation by
a word from one of its messages, restore it, then delete it.
Make two groups; rename one with Enter; move one up and down; put the open
conversation in a group from its bar and take it out again. Open the sort menu
and switch between Groups, Date and None and between Newest and Name; restart
and confirm the choice is kept. Fold a section. Enter select mode, pick one
conversation, Shift-click another further down and confirm the range is picked;
move the picks to a group; pick again and archive, then restore them from the
archive; ask to delete, press Escape (select mode stays), press Escape again
(select mode ends). Start a turn that waits for approval, include it in a batch
delete and confirm the line says it was left and why. Delete a group and confirm
its conversations remain. Copy the open conversation to another project and
confirm both exist; move it and confirm it left this project, arrived read in
the other, and asks before changing files there.
In a conversation with three turns, press Branch under the second reply: a new
conversation opens with two turns, listed under its source in the same group.
In the branch press Edit under your second message, press Escape (nothing
changes), press it again and confirm: one turn remains and the message is in
the composer; change it and send. Open the source and confirm all three turns
are still there. Try to delete the source and confirm it asks for its branches
to be deleted first. Start a turn and confirm Edit and Branch are disabled
while it runs.
Open Memos from the sidebar: write one with a title and one without, pin the
older one and confirm it leads; press Use and confirm its text is added to the
message box after what was there; edit one, press Escape in the editor (the
panel stays, nothing is saved); ask to delete, press Escape, then delete. Switch
project and confirm the other project's memos are its own.
Press the memory button under a reply: the Memory tab opens with its text;
press Suggest: the text is replaced by the model's draft, and a line says
where it suggests keeping it. Trim it and save it for the project, and
confirm it is in today's note. Save
another as a habit and confirm it is listed under Habits in a second project
too. Add a habit by hand, edit it, ask to delete it and press Escape. Open
today's note, change it and save. Turn memory off and on. With a real model,
ask something a habit should shape and confirm it does while memory is on and
does not while it is off. With two habits that say the same thing, press Run
now under Tidy habits: after a moment a Merge proposal lists both with what
they become; Apply leaves one habit with that text.
Press the star under a reply: it fills; press it again: it empties. Save two
messages, open Highlights and use one in the message box. Open Favorites from
the sidebar, from the home page and from the palette; search for a word in one
item and for the project's name; filter by kind; open an item, press Remove,
press Escape (the page stays), press Escape again (the page closes). Open the
conversation an item came from. Have a turn write an image, save it from
Artifacts, delete the file and confirm the figure still shows in Favorites.
Delete a conversation and confirm what was saved from it is still listed.
Open a saved code item: v1 is shown. Press Edit code, change a line and
press Cmd/Ctrl+S: v1 · Original and v2 are listed and v2 is shown; choose
v1 and confirm it is unchanged. With a conversation open, press Insert into
chat: the page closes and the message box holds the re-run request with the
code; in a read-only conversation the button is off.
On the home page press the flask button and choose a folder: a "Wisp
sample project" folder appears there and opens as a project with its
README, data and script. Cancel the folder dialog: nothing is made.
On the home page press the play-file button: Example conversations opens on
the first recording. Choose another; open a tool row and a thinking row
and close them again. Press Copy to a project, press Escape (the menu
closes, the dialog stays), press Escape again (the dialog closes). Copy
the RNA-seq example into a project: its conversation opens there, named
after it, and the counts matrix is in the project folder; copy it again
and confirm a file you had changed is left as it was.
With a real SSH host that has passed its check, open the Files tab:
the host is offered beside This project. Choose it: its home folder is
listed, folders first; go into one and back Up; Reload. Choose This
project: the project's files are back as they were. With a host that has
not been checked, confirm the tab says a check is needed.
On the host, click a text file: its text shows with its size, and for one
over a megabyte the header says only the first megabyte is shown; a `.csv`
shows as a table and a `.md` laid out. Click a picture: it shows and zooms
with the wheel. Click a PDF: it says to copy it here. Press Escape: the
folder is back and the panel stays. In Environments press a host's list
button: the project's runs there are listed; press its archive button: the
files the project placed there are listed with whether a run still needs
each. Press the trash button on one no run needs: a dialog names the host
and the whole path and says it cannot be undone; press Escape and only the
dialog closes; press it again and Delete from the host: it is gone from the
list and from the host.
On the host, press a file's download button and choose a place: the
Transfers tray shows it coming, and the file is there when it ends. Press
the upload button in the folder's header, pick two small files: they show as
uploads, and Reload lists them in the folder. Send one of them again: it is refused, not
replaced.
Have a turn write a file, open the file in the Files tab and press
Origin: the line names the tool and the conversation, the code is shown,
and Open the conversation goes there. For a file you made yourself it
says none is known.
In the Files tab go into a folder and press the terminal button: a
terminal opens in the dock at the foot of the conversation, in that
folder. Type `ls` and Return: the listing shows, coloured. Press Ctrl+C
during `sleep 10`: it stops. Open a second one with +: two tabs. Hide the
dock with Terminals in the top bar and show it again: both are still
there with what they wrote. Close one with its ×. With the project's
folder moved away, confirm a message says it is not there.
In a terminal, switch the system's input source to Pinyin (or Japanese)
and type `nihao`: the letters show underlined at the cursor and nothing
reaches the shell; choose 你好 from the candidates, which open under the
cursor: 你好 is typed once. Type `nihao` again and press Escape: the
composition goes and nothing is typed. With a dead key (Option+E then E on
a U.S. layout on macOS) é is typed; on macOS Option+B types ∫, and on
Linux or Windows Alt+B moves back a word in the shell. Open the emoji
picker (Ctrl+Cmd+Space on macOS, Win+. on Windows) and choose one: it is
typed. Hold a letter on macOS: it repeats.
Run `seq 1 100` there and drag across two lines: they are highlighted;
press Cmd+C (Ctrl+Shift+C) and paste into the composer: those lines, one
per line. Double-click a word in `echo (foo.bar) baz`: foo.bar is
selected; triple-click a line longer than the terminal is wide: all its
rows are. Shift+click further down: the selection reaches there. Scroll
back with the wheel: the selection stays on its text; type a letter: it
goes. Press Cmd+C with nothing selected: the clipboard is unchanged. On
Linux or Windows press Ctrl+C over a selection during `sleep 10`: it
stops. On macOS press Cmd+A: everything, scrolled away or not, is
selected.
In a conversation open the command palette and choose Python console:
the console opens over the composer with an interpreter chip. Run
`x = 41 + 1` and then `x`: it prints 42 and the variables list shows `x`.
Run code that draws a matplotlib figure: the plot shows under it. Press
Restart: the variables list is empty. Press Escape: only the console
closes.
With an SSH host saved, press Terminal on its row in Settings,
Environments: a terminal opens in the dock and connects to it (a password
is asked there, unless the host signs in with a saved one). Change the
host to sign in with A password and type one: the row reads password;
open it again and confirm the field is empty with Saved in it; switch it
back to A key and confirm the row no longer says password. Browse the host's folders in Files, go into one and press
Terminal: the shell starts in that folder. Press it again: a second
terminal opens.
Have the model start a run on this computer that prints more than a
screenful, open the Runs tab, press Output and then Whole log: everything
the run wrote is shown, stdout and stderr apart. Press it again while a
long run is still writing and confirm more appears.
When that run has ended, press its trash button: a question opens under
the card; press Escape and only the question closes. Press it again and
Clean up: the card says its workspace was cleaned and the button is gone.
For a run that declared outputs which were never brought back, Clean up
asks again, saying they would be lost, and only Clean up anyway deletes it.
On a saved SSH host, have the model start a run that writes a few files and
a folder, and wait for it to end. Press the run's folder button: the
dialog lists the top of its workspace. Open the folder, choose a file, go
up and choose another, and press Bring into the project: both appear in the
Artifacts tab. Choose one, press Delete chosen… and then Escape: only the
question closes. Delete it: it is gone from the list. Type part of a name
and press Return: only matching names stay. Press Delete the whole
workspace… and confirm: the dialog closes and the card says it was cleaned.
Press Output and Whole log on that card: the run's log is read from the
project's `runs/<id>` folder.
Open the side panel's Environments tab in a new conversation: This computer
is listed as always available and the saved host as Not attached. Ask the
model to run `hostname` on that host: it is refused as not selected. Press
Attach and ask again: it runs there. Choose the host in the composer's
Runs on menu: the card says New work runs here, and Take away is refused
until another place is chosen. Press its terminal and folder buttons: a
terminal opens on the host, and the Files tab shows its folders.
Press its storage button: the form shows the defaults and says so; press
Escape and only the form closes. Open it again, type `../x` as the results
folder and Save: it is refused and the form stays. Type `/scratch/lab` as
the data folder and Save: the form says it is saved; open another project
and the same host shows the defaults again.
Press the host's pencil button (The Python and Rscript used there): the
form shows the paths kept on it, empty at first with what its check found
as the hint; type a Python path that exists there and Save, and the notice
says they are saved; change the host in Settings and open the form again:
the path is still there. Press Escape: only the form closes. With the host
chosen in Runs on, ask the model to run `import platform;
print(platform.node())` with the `python` tool without naming a host: it
prints the host's name, the chip above the composer reads `Python … · on`
the host, and the host's runtimes button (This conversation's Python and R
there) lists it with its path, version and PID; Console opens its
variables, and Stop stops it. Press Start on R there: it starts with the
Rscript the check found (or says why it cannot, such as no Rscript known or
`jsonlite` missing). Choose This computer in Runs on and run Python again:
it runs here, and the host's interpreter is untouched.
Choose the host in Runs on again, run Python there, and ask the model to
use `/opt/conda/bin/python` there (a path that exists on the host): it
calls `set_runtime_interpreter`, says it saved the path and restarted the
conversation's Python, the host's interpreter form shows the path, and the
runtimes button lists the Python with it. Ask it to set a Python for this
computer the same way: it says this app does not read a path saved for
`local`, and nothing is saved.
Ask the model to download a large file from that host into the project:
while it moves, a Transfers tray above the composer shows the file, bytes,
share done, rate and time left; fold it to one line and unfold it. When it
ends, it says Download complete and leaves a few seconds later; the run's
card in the Runs tab keeps the same meter.
In Settings, General, press Check for updates: it reads Checking… and
then says this is the latest version or names a newer one, with Open
releases opening the project's release page. Without a network it says
it could not check. Turn At start off, quit and start again: no check is
made; turn it on and start a build older than the latest release: a card
at the foot of the sidebar names the newer version (on the home page,
under its column), Don't check at start turns the switch off and Not now
puts the card away. A newer version found by Check for updates puts the
same card there.
Open three conversations, one of them in another project: tabs appear
above the conversation from the second on. Click a tab of the other
project: its project and conversation open. Close the tab in view: its
neighbour opens; close a tab that is not in view: nothing else changes.
Delete a conversation and confirm its tab goes.
Start a slow turn, switch to another app and wait: a notification names
the conversation when the turn ends, and another when a tool asks for
approval. Stay in Wisp and confirm nothing is posted. Turn Notify me off
and Play a sound on in Settings, General: only the sound comes.
Start a slow turn in one project and open another: when it ends, a card
in the lower right corner names the project and the conversation and
leaves fifteen seconds after the pointer leaves it; a turn that fails
leaves a card that stays. With a second window on the first project,
Open conversation brings that window forward on the conversation;
without one, a new window opens on it. Escape closes the newest card.
In a project with more than a hundred conversations, scroll to the end
of the list: Load earlier conversations lists the next hundred under
them, and the selection, the scroll position and the open groups stay.
Press the import button in the conversation list's header: conversations
from Codex and Claude Code on this computer are listed; Import one, and it
appears in a group named after the tool, reads as it did there, and is not
listed under Needs you; press the row's button to open it. Import it again:
it says there is nothing new.
Click **Choose Wisp session archive** and select a session ZIP exported from Wisp.
Check the title, message count and archived file count, then choose **Import
this archive**. It appears in the project's `imported` folder. A later
archive with the same history appends the new messages. A local continuation
with different content is preserved. The dialog reports any files it could
not restore. Import reads archives up to 256 MiB, with up to 512 MiB expanded and 64 MiB per required JSON text entry. It restores files on the first import. Subsequent imports update the messages. After context compaction the ZIP contains the current model context. A project ZIP belongs in the home page's project importer.
Branch a conversation from an answer, send a message in the branch, then
press Bring back: the dialog says how many messages the branch added; Write
the summary fills the field with the model's summary, which can be changed;
Bring it back opens the source conversation with the summary as its last
row, a Merged branch result card with the branch's title; press it to read
the summary and Open the branch to go there. Press Bring back in the branch
again: it says it was brought back already. Escape closes the dialog at any
step.
When the model proposes a new plan, its steps show above the composer: write
what should change in the box and press Return; the plan call shows as
refused and the model is told your words. Approve on another one and the
work starts.
Ask for a long piece of work that the model plans: its plan update shows as
a checklist, and the line above the composer says how many steps are done
and names the current one; it goes once every step is done.
After a turn that started a run, the run call in the transcript has the
run's card with its state, where it runs and for how long, all changing as
the run does; Show in Runs opens the Runs tab with that run's output open.
Ask for a long run that the model waits on (`monitor_run`, or
`run_in_context` with `wait_for_completion`): while it waits, the card has a
bell button (Move to background) and a stop button (Cancel run). Press the
bell: the turn ends with a short reply, the card says the run goes on in the
background, and a new message can be sent. When the run ends, one message in
the conversation names it, its outcome, exit code and time; with another
conversation open, or Wisp in the background, a notification says Task
completed or Task failed with the conversation and the run. A run that is
stopping and does not stop has a Force cancel button (a struck circle) on
its card and in the Runs tab, which marks it cancelled. A run the
conversation started that no call in the transcript names (a scheduler job
followed through `shell`) has a card of its own, above the first message
sent after it began or at the end, while it goes on and for a minute after
it ends; an ended one has a close button that puts it away. With a run on an
SSH host, once it has ended its card has a folder button that opens the run
review dialog; Escape closes it.
Open a PDF in the Files tab: after a moment its pages show as they look,
each labelled, under a line that says how many there are (a long one says
which twelve pages are shown, with Next pages and Previous pages); Show the text gives its text and tables,
and Show the pages brings the pages back. Open a Clustal `.aln` file:
its sequences show one per row with their names, residues coloured by
kind, under a line with how many sequences and columns there are; the
arrows step through the columns a hundred at a time, and Show as text
gives the file. Open a `.fa` file of reads: the same, coloured by base. Open a `.sdf`
file: its bonds show with oxygen red and nitrogen blue; drag across it and
it turns; Face on turns it back. Open a `.pdb` file of a protein: each
chain shows as a coloured trace, and the line says how many residues.
Open a Word file: after a moment
it shows its text under a note that layout and pictures are not shown.
Open an XLSX/XLSM/XLS/XLSB/ODS workbook: switch worksheet tabs, scroll the native grid,
and select a cell to inspect/copy its saved value or formula. Older spreadsheet
formats continue to show their extracted sheets as text/tables.
Open a Jupyter notebook in the Files tab: its text cells read as text, each
code cell shows its run number, its code and what it printed or returned, a
figure is named in its place and an error shows its name and message; Show
as text gives the file's JSON and Show as a notebook brings the cells back.
In the Files tab press the order button: By name becomes Newest first (the
file written last at the top, folders still first), then Largest first, then
By name again; restart and the last order is kept.
In a project, press the button left of the conversation's title: the
sidebar goes and the conversation fills the window; press Cmd+B and it
comes back, again and it goes. Quit and start again: it is as it was left.
With the sidebar hidden press Cmd+Shift+F: it comes back with its search
field ready; type a word that only appears inside an answer and the
conversation holding it is listed.
In a conversation, type a line, press Shift+Return and type another: the
composer holds two lines; press Return and both are sent as one message.
In Settings, General, choose ⌘Return under Send with: the empty composer
says so; Return now starts a new line and ⌘Return sends. With a Chinese
input method, type pinyin and press Return: the letters are committed and
nothing is sent. Choose Return again before going on.
In Settings, General, choose 中文: the sidebar, the home page and the
composer read in Chinese at once, without a restart; choose English and
they read in English; choose System on a Chinese system and they read in
Chinese. Restart and confirm the choice was kept.
On a project you can lose (a folder made for the test), press its remove
button and then Delete folder too: the question names the folder's full
path, its file count and size. Type part of the name: the delete button
stays off. Press Escape: nothing is deleted. Open it again, type the
name, delete: the folder is gone from disk, the project and its
conversations are gone from the home page, and the neighbouring folders
are untouched. Register a folder that holds another project's folder and
confirm deleting it is refused with the reason.
After a turn, click Context N% by the composer: the dialog lists
Instructions first, then your messages, the answers and each tool result,
with about how many tokens each takes and its share. Open the
Instructions row and read the system prompt; open a tool row. Press
Escape: only the dialog closes. In a conversation long enough to have
been compacted, confirm a Summary row stands where the older turns were
and the line under the title says so.
Have a turn run Python code (the bundled worker and a Python are
needed): a "Python … · ready" chip shows above the composer, and reads
running while code runs. Point at it for its path and memory. Press
Stop: it reads stopped; ask the model to use the variable it had set and
confirm the reply says the interpreter was stopped. Press Dismiss: the
chip goes, and the next code call starts a fresh interpreter.
Point an ACP agent at a program that speaks ACP. In a new conversation
press the composer's Wisp button: Wisp and the agent are listed; press
Escape (only the menu closes), open it again and choose the agent. The
button names the agent and is fixed, and the model, effort, plan first,
expert and review buttons are gone. Send a message: the agent's answer
streams in with its thoughts folded, its tool calls as rows and its plan
as a checklist with the plan line above the composer, and the title bar
names the agent. Ask it to do something that needs permission: the
approval card shows its tool and input; Reject, and the agent is told so.
Send something long and press Stop: it stops and nothing is added; send
again and it answers in the same session. With an agent that reports
modes or options, after its first answer the composer shows Mode and its
options; choose another mode or value: the button follows, and the next
message runs that way. Press "/": the agent's commands are listed, and
one is written into the message box.
With the external-browser bridge enabled, ask the ACP agent to call Wisp's
`web_open_tab`, then list its tabs. The native approval card should name that
tool; approve once and confirm the turn's cleanup prompt belongs to this
conversation. Send a second prompt in the same ACP session: its newly opened
tabs belong to a new turn. Sharing a user tab asks separately, including under
Full access. Reject once, then approve; a different conversation must not gain
access. Stop while a bridge approval or browser operation is waiting: the
approval disappears and the old request cannot continue in the next turn.
These real-agent/window steps remain manual acceptance; the automated process
test uses a local ACP fixture and fake extension, with no provider or web page.
Also ask the agent to call `wisp_list_artifacts` with a filename filter and
`wisp_get_research_graph`. Verify their results against this project's artifacts
and Relationships view; another project's files and nodes must not appear.
Repeat in plan mode, then explicitly deny one query in the project's tool
rules and verify it is refused. The offline scope test uses two exploration
candidates as well; ACP conversations inside explorations are unsupported
in both hosts. Start a native exploration in another conversation of the same
project: the ACP composer should explain that it must wait. End the round:
the composer becomes writable and the existing ACP conversation can continue.
In Settings, Models, the Subscriptions list names ChatGPT, ChatGPT
(Codex) and SuperGrok, each Not signed in. Press Sign in for ChatGPT: the
browser opens on the OpenAI sign-in and the panel waits, with a field for
the address the browser ends on; finish in the browser and the list says
Signed in as your account and a ChatGPT model is added (the default when
there was none). Send a message on it. Press Sign in with a code for
ChatGPT (Codex): a code shows with Open the sign-in page. Sign out: the
model stays, marked as not signed in. Started with `WISP_*` model
variables, the list says so and offers nothing.
With `codex login` done on this computer, press Import from Codex CLI
under ChatGPT (Codex): the account is listed with its plan and In use,
and the row says Signed in. Sign in with a second account: both are
listed; press Use on the other and send a message on a Codex model.
Press Check usage: each account shows its short and weekly windows with
the part used and when it resets. Press Remove, then Escape: the question
closes and Settings stays; Remove again and answer it: the next account
is in use.
In Settings, ACP agents, add an agent with a name and a program that is
not installed: it is listed with Program not found, and Test says its
program was not found on this computer. Change it to an installed ACP agent (or adapter)
with its arguments, one of them quoted: Test shows its name, version,
`ACP v1` and how it signs in. Press Add, then Escape: the form closes and
Settings stays. Remove it: the question has to be answered first.
In Settings, Experts, add an expert with a name and instructions; a
name already in use is refused. In a new conversation choose it from the
composer's Expert menu, send a message, and confirm in What the model is
sent that the Instructions row ends with the expert's section; the menu
is then off and names the expert. Remove the expert in Settings: the
conversation still carries its instructions. Press Escape with the form
open: only the form closes.
In Settings, Quick actions, add one with a name and a request ending in
"Sample: "; a name already in use is refused. In a conversation type a
few words, open the composer's quick actions menu (the bolt) and choose
it: the request follows what was typed, the caret is at its end, and
nothing is sent. Choose it again: it is not written twice. Press Escape
with the menu open, then with the form open in Settings: each press
closes only that. Remove the action: it leaves the menu.
With a workflow saved in Settings, Workflows, add a quick action, choose
Starts and that workflow, and save: its row says it starts the workflow.
In a conversation type a question and choose the action from the bolt
menu: a new conversation named after the workflow opens on its Agents tab
with the batch waiting for approval, and the composer is empty.
On the home page press the clock: Scheduled tasks says there are none.
Press the Weekly report template: the form opens with its prompt; choose
a project, Daily and a time a minute ahead, and save. The task is
listed with "Next:" at that time; within half a minute of it a
conversation named after the task appears in the project (refresh the
list) and the task's line says when it last ran; clicking that line
opens the conversation. Press Run now: another conversation is made and
"Next:" does not move. Switch it off: it reads Off. Give "25:00" as the
time in a new form: it is refused. Press Escape with the form open:
only the form closes. Delete the task: the question has to be answered.
In a project press Papers: the page says there is no paper yet. Press
New paper, give a title and save: it shows with the version "v1 ·
Initial submission" (初次投稿 in the Chinese interface). Add a figure: it is listed with "No source yet".
The page says evidence is added from a conversation or from Artifacts,
and the figure has no Add evidence button. In the Artifacts panel press
Set as paper evidence on a file: the page opens saying which file is
being set; press Use here on the figure, type why and press Set as
evidence: it appears under the figure with the reason, and the summary
line counts it. Press Set as paper evidence again and then Cancel: the
figure's Use here is gone. In a conversation ask the assistant to set
`figures/fig1.png` as evidence of Figure 1: after the turn the page
lists that file under Figure 1; change the file, ask again, and the
figure still lists it once. Remove the evidence, change the figure's title, remove the
figure. With a form open press Escape: only the form closes; press it
again: the page closes. Rename the paper, then remove it: the question
has to be answered first.
In a draft with a figure and no evidence press Finalize…: Private is
chosen. Press Check this version: "no_selected_evidence" and the figure
are listed under Stands in the way and Finalize and lock the evidence
stays off. Choose Public: the check is cleared and two reviews appear;
check again and both reviews are listed until they are ticked. Bind a
finished run to the figure and check: what the run lacks is listed;
press Let it stand… on each, give a reason and save: the check runs
again and shows the reason. When the verdict reads Ready to finalize,
finalize: the panel closes, the version reads Finalized with its
fingerprint and its evidence level, and Change is gone.
On a local run's evidence press Verify in a clean folder: a note says it
is rerunning, then Reproduction reports lists it with each output
marked Matches or Differs and whether the environment matched. Press
Build capsule…, keep the offered name: Capsule builds lists it as
Succeeded with its path and fingerprint, and the ZIP holds
`capsule.json`; save to the same name again: the error says the file
exists. Press New version:
"v2 · Version 2" opens as a draft with the same figure and evidence.
With the reason field open press Escape: only the field closes; press it
again: the panel closes and the page stays.
In a draft add a Section "Results", then a figure whose Parent item is
"Results": the figure is listed indented under it. Change the section:
the figure is not offered as its parent. Change the figure to Top level:
it moves to the end of the list, unindented. Press Set as paper evidence
on a file under Artifacts, Use here on the figure, choose Candidate and
Public, then Set as evidence: its line reads Candidate and Public. Open it with the arrow: Analysis source lists
the run's inputs, the run with its code and the result, and below them
the lineage, version, checksum, counts and environment; press Selected
and Private there: the line changes. Once that result has a newer
version in the project (a turn writes the same file again), the line
says a newer result exists, bound v1, latest v2.
With the Set as evidence form open press Escape at once: only the form
closes and the page stays, with the file still waiting. On a finalized
version open a source: its details show, without the selection and
visibility buttons; with a file waiting, the page says the version is
finalized and no item offers Use here.
Send `/timer 1m say the time`: a note confirms it, a strip above the
composer shows the prompt with "Every 1 min · Next: <time>", the
Scheduled tasks page lists it as a conversation's timer, and within a
minute and a half the prompt arrives in the same conversation as a turn
and the strip's next time moves on. Send `/timer 2m say the date`: the
strip shows the new prompt and "Every 2 min", and the Scheduled tasks
page still lists one. Press Pause: the strip reads "Timer paused" and
nothing arrives; quit and reopen the app: the strip is still there,
paused. Press Resume: the prompt arrives at the next look. Start a long
turn and let the time pass: the strip says Due now and the prompt
arrives only after the turn ends. Press Cancel timer: the strip goes.
Send `/timer off`: a note says none was cancelled. Send `/timer soon`:
it is refused and the text comes back.
With a legacy desktop timer in the shared local database, first close
that desktop. Open its conversation in GPUI: the strip identifies a
legacy timer, offers Move to GPUI, and cannot edit or resume it yet.
Move it: the same prompt, interval, pause state and previous failure
remain. Open Edit timer and press Escape immediately; restart GPUI and
verify the same migrated timer remains. Repeat with an enabled fixture:
the next run is about one interval from the move, and its first firing
replaces only the old timer turn, preserving messages between timer
turns. An imported project archive has no machine-local timer to move.
Freeze a conversation's research archive: in place of the message box a
card says its research is archived, with View the archive / Continue
research; press it: the archive opens. Open a subagent's conversation: a
card says whose subagent it is, with Open the parent, and no bar above
the transcript says it again. In either, drop a file on the transcript
and press the paste shortcut: nothing is attached.
In a new conversation open the context percentage after the first turn:
above the messages are seven kinds, Tool definitions among them, each
with its tokens and share of the window, and a line saying how full the
latest request made it. Open Tool definitions: the built-in tools, one a
line, with the first line of each description; MCP & dynamic tools and
Sub-agent definitions list theirs; Conversation does not open. Restart
the app and open it again before sending: all seven category counts and the
context percentage return when the saved working set is unchanged. The note
identifies restored counts; tool and instruction details return after a new turn. With a model endpoint
that drops its answer stream half-way once (a local proxy cutting the
connection), send a message: a bar above the composer says the stream
was interrupted, which attempt of five, and when it is tried again, then
Reconnecting to the model…; the half answer leaves the transcript, the
bar goes when the answer streams again, and the answer appears once.
After a few turns send `/compact`: a dialog offers Regular compact and
Semantic compact, each explained. Press Escape right away: only the
dialog closes. Send `/compact` again, keep Regular and press Start
compaction: a note says how many tokens there were before and after, a
file appears under `.wisp/history/`, What the model is sent is shorter
while the transcript is not, and a line at the end of the transcript says
the context was compacted, with Undo the compaction. Press it: the line
goes and the context percentage rises again. Open the context percentage,
press Compact…, choose Semantic compact and start it: the line says older
turns were summarised and opens to the summary with a click. Send a
message: the line stays before it and no longer offers Undo.
Open the context percentage and press Hand off…: a dialog over it writes
a note under four headings. Press Escape right away: only the note's
dialog closes. Press Hand off… again, type an instruction, press
Regenerate, change the note and press Start new conversation: a new
conversation opens whose first message is the note as changed, and the
old one is unchanged. With a model whose context window is small (a
profile with a low context limit against a small local model), keep a
conversation going until the model refuses a turn as too long: a bar above
the composer says the conversation is too long. Press Pause conversation:
the bar goes and the error shows above the transcript. On the next refusal
press Compact and continue: the compact dialog opens set to Semantic
compact with Compact and continue as its button; once it is done the turn
goes on and ends with an answer. On another refusal press Continue in a
new conversation: a new conversation opens with the conversation attached
and goes on with the request.
Ask the model to write a new file and to edit an existing one, with
Full access on. Point at the message, choose to go back, and press Go
back and undo its files: the new file is in `.wisp/trash/`, the edited
one reads as before, the message is back in the composer and a note
lists both. Repeat after changing the edited file by hand: it is left
as it is and the note says why.
Preview a `.csv` file: it shows as a grid with its header in bold, and
Show as text switches to the file's text and back.
Preview a file in Files: Copy path puts its full path on the clipboard,
Attach adds it to the message as a chip, Show in the file manager and
Open with the system's application do what they say, and Keep as an
artifact of this conversation lists it in the Artifacts tab (again: a new
version of it).
In the Artifacts tab press By folder (the folder button in its header): the files are under headings, the
top of the project first and files outside it last. Press a file's trail
button: the line names the tool and the conversation, with the code; press
it again and the line goes.
In a conversation type `/trajectory` and send: the trajectory opens and
nothing is added to the transcript. Send `/btw why did that fail?`: the
Aside tab opens and the question is asked there. Send `/fork`: a
branch opens under the conversation. Send
`/data/reads.fq looks odd`: it is sent as a message. Press the "/"
button, then Escape: only the list closes. Type `/re`: the menu lists
`/review`, `/remember` and `/rewind` and the skills that begin with
"re"; type `v`: only `/review` is left; press Escape and type more: the
menu stays shut. Type `please /` and pick a skill: it is attached and
"please " is left. Type `/tim` and pick `/timer`: the composer reads
`/timer `.
In Settings, Browser, the line reads Off. Switch it on: it reads
"Waiting for the extension to connect" (or says the port is taken while
another Wisp runs). Load the extension from the folder the page names:
after Refresh the line shows its version and the pages open. Add
example.com to the blocked hosts with a reason, and "not a host": the
second is refused and stays in the field. In a conversation ask for a
page to be opened and read: each tool asks first; the tab opens in your
browser, and the answer quotes the page. Ask it to read a tab you
opened yourself: it is refused. Ask it to open the blocked host: it is
refused with the reason. Switch the tools off: the next turn no longer
has them.
In Settings, Workflows, two are listed with their tasks and stages. Press
New workflow, give a name and a goal, add a second and a third task and
mark the third as after tasks 1 and 2: saved, it reads "3 tasks · 2
stages · up to 2 independent". Change it, add a fourth task, and on the
map drag the fourth onto the first: while dragging a line follows the
pointer and the first is highlighted under it; dropped, the first moves
after the fourth (the numbers change) and needs it. Drag the last task
onto one of the tasks it needs: it is refused as a circle and nothing
changes. Press a task
without moving: it is picked as before; click another to join them.
Cancel. Change it and remove the first task:
the remaining dependency follows the task it pointed at. Leave a title
empty: it is refused and the form stays. Press Escape with the form
open: only the form closes. With a project open press Run: Settings
closes and a conversation named after the workflow shows the goal and
the tasks under Stage 1 and Stage 2. Remove the workflow: the question
has to be answered.
In Settings, Chat apps, press Bind with a QR code: a QR code shows with
a note to scan it. Scan it with WeChat on your phone and confirm: the
line reads Bound · off. Press Escape while the code shows: Settings
closes and the code is put away. Turn Answer messages on: the line
reads Connected. From the phone send `/help`: the commands come back.
Send a question: the reply asks for `/project`; send `/project 1`, then
the question again: the conversation shows in the desktop and the
answer comes back. Ask for a file to be written: an approval with a
code arrives; send `/approve` with it and the answer follows. From
another WeChat account send a message: nothing is answered. Press
Unbind, then Escape: only the question closes; Unbind again and answer
it: the line reads Not bound.
Under Research assistant on WeChat, bind a second bot the same way (the
first bot is refused here) and turn it on. Send `/help`: the assistant's
commands come back. Send a question about your projects: it appears in
the research assistant's conversation and its answer comes back. Send
`full`, then `/status`: full access reads on; `full off` turns it off.
Run a mandate that asks for something, then write to the bot: the
mandate's notice arrives with the reply. Unbind it and Escape at once:
only that card's question closes.
On the same page, under Feishu, turn Answer messages on with nothing
filled in: it is refused. Press Make the app by scanning and scan the
code with Feishu: the line reads Bound · off and the Owner field holds
your open_id. Turn it on: the line reads Connected. Send `/project 1`,
then a question: a card shows the progress and ends as the answer.
Empty the Owner field and save, then write to the bot: it says no owner
is confirmed, and Settings shows your open_id waiting with Make owner
and Refuse; press Make owner and write again: it answers. From another
account write to the bot: it says it answers only its owner. Unbind,
then Escape: only the question closes; Unbind and answer it: the line
reads Not bound and the App ID field is empty.
Under Wisp Lab, with a wisp-relay of your own started with `WISP_LAB=1`,
leave the invite code empty, give the relay's address, its token, your
name and a lab name, and press Found the lab: the line says you lead it
and you are listed. Make an invite code and copy it. On a second
computer (or a second data folder) paste the code, the token and a name
and press Ask to join: it waits for approval, and the first computer
lists it as waiting; Approve it. On the second computer choose a project
under Answer lab mail in. On the first, ask a conversation to send Lin a
question with `lab_send`: within a quarter minute the second computer
has a conversation named Lab: and the answer comes back into the asking
conversation. Choose None and ask again: the answer says that computer
takes no lab mail. Remove the member, then Escape: only the question
closes; remove it: the second computer reads removed and offers Forget
the lab.
In Settings, Remote access, switch it on with nothing filled in: it is
refused. Give a relay address that is plain http on another machine: it
is refused. With a relay of your own running, give its https address
and token and switch it on: the line reads Connecting, then Connected,
and a code shows. Copy the link and open it in a browser: the projects
are listed and the line counts one browser. Press Show the QR code and
scan it with a phone: the same page opens there. Press Reset code, then
Escape: only the question closes. Reset it: the browser is dropped and
the old link no longer works. Under StickS3 desk display give 0.0.0.0
and turn it on: it is refused. Give this computer's LAN address and turn
it on: the line reads Listening at that address; Show token and enter it
on the device (or `curl -H 'x-wisp-device-token: …' http://<address>:18766/state`):
the state is idle, working while a turn runs, done after it. Send the
device's focus action for that conversation: the window comes forward on
it. New token: the old one is refused. Turn it off: the line reads Off. Give a wrong token: the line says why it
is not connected. Switch it off: the line reads Off. Confirm with
`sqlite3` that neither the token nor the code is in the settings table.
In Settings, Plugins, press Install from a folder and choose a folder
that is no plugin: it is refused and nothing is listed. Choose a plugin
folder: it is listed with its version, skills and any MCP servers, off.
With a project open switch it on, start a conversation and ask which
skills there are: the plugin's are among them; another project does not
have them. Press Remove, then Escape: only the question closes. Remove
it: it leaves the list, and the folder it was installed from is
untouched.
In Settings, Decision model, turn it on with TypeSafe Jev and no key and
press Save: it is refused. Choose StartLux (self-hosted): the address,
model and timeout change to that service's. Press Test connection with
nothing listening: the error names the address; with a server running
it names the model that answered and how long it took. Save: the page
says it is in use, and What the model is sent lists `map_items` with a
`decide` step from the next turn. Type a key for a hosted service and
save: the field empties, the page says a key is saved, and Forget key
removes it.
In Settings, Pet, turn the pet on without a folder: it is refused. Choose
a folder that holds a version 2 pet and turn it on: its name shows on
the page and the pet idles in the transcript's lower right corner. Click
it: it waves once. Send a message: it works while the turn runs, waits
while an approval is open, and jumps when the turn ends. Turn it off:
it goes.
In a conversation that wrote a few files press Research archive: the
dialog says a draft is being written, then shows a title and a report to
edit, the scripts with the first open in the code editor, and the files
the conversation recorded, each with Keep snapshot, Keep in place and
Permanently delete (unavailable, with a tooltip, for an input). Change a
line of one script, open another and come back: the change is there.
Choose Permanently delete on a scratch file: the line under the files
names it with its size. Freeze stays unavailable until the switch saying
you reviewed the materials is on, and turns off again after any change.
Press Escape: a question asks before the changes are given up; Escape
again leaves the draft open. Press Freeze: the dialog shows the frozen
report, each file with what became of it and Open saved material for a
snapshot; the scratch file is gone from the project,
`.wisp/research-archives/<id>/` holds REPORT.md with your change and,
in a folder of its own, the edited script and the snapshots; in this
conversation a card stands in the message box's place, and a new
conversation works as before.
Press Continue research: a conversation named "Continue · <title>" opens
with the report and where the materials are as its first message, and
the composer sends there.
Press Escape on a draft you did not change: the dialog closes and nothing
is written; Research archive again reopens the same draft.
Switch Review turns on in the composer and have a turn run a tool: when
it ends the line above the composer reads Reviewer is checking the
margins…, with the WebView's line under it, then the result. Press See: the findings open; Ask Wisp to correct puts them in the
composer. Send a short message: no review follows and the old result is
gone. Put a result away with its close button. In Settings, Conversation,
turn Review turns on and confirm a new conversation starts with the
switch on while one you switched off stays off; choose a Reviewer model
and confirm the Review dialog names it. With a model that cannot see as
the conversation's and one that can saved beside it, attach a picture and
ask what it shows: the answer describes it. Picture model lists only the
models that can see. Save a model whose ID the catalog does not know:
Reads images is off; switch it on, save, and Picture model lists it.
Under an earlier answer press its review button: the dialog is titled
Review of one turn and what it reports does not draw on later turns.
In a conversation where a tool ran, press Review: the dialog says it is
reading, then lists what was found, each with its claim, evidence and
fix, or says nothing was found. Press Ask Wisp to correct: the dialog
closes and the corrections are in the composer, after anything already
typed, unsent. Press Review while a turn runs: the button is off. Open it
and press Escape at once: only the dialog closes. Confirm the transcript
is unchanged by a review.
Press Save as skill in a conversation: the request is in the composer and
nothing is sent; with a draft in the composer the request follows it; a
second press adds nothing. Send it and confirm the model reads the
`skill-creator` skill.
Ask something that makes the model call `explore`, then open the Agents
tab: the helper is listed with its question, reads Running until it
reports back, then shows its findings; the arrow goes to its row in the
conversation. In the transcript the call is a card with the question and
its status; Tab reaches Findings and Enter opens them.
Ask the model to delegate two independent read-only tasks: the call is a
Delegated tasks card with the goal, a line per task moving from Waiting to
Running to Done and the counts under the goal; the chat button on a task
opens its watch-only conversation, Show in Agents opens the tab, and Stop
is there only while the batch runs. Ask for a background batch: the card
says In the background and keeps updating after the turn ends; its result
coming back is one folded line naming the batch. Restart the app and open
the conversation: the cards come back from the saved batches. Ask for a
subagent: the call is a Subagent card with the conversation's title,
Running, then Idle, and Open its conversation opens it.
Open the Aside tab in a conversation with an answer in it, ask what the
answer was, and confirm the reply is about that conversation while the
transcript is unchanged. Ask a second question that leans on the first
("and why?"). Switch to another conversation: its thread is its own; switch
back and the first thread is still there. Clear empties it. Ask while a
turn runs and confirm the turn is undisturbed. Press Escape with the caret
in the question field: the panel closes.
Under an answer press Quote: the message box keeps what was typed and
adds the answer as a quotation with the caret below it. Press Ask aside
under a multi-line answer: the Aside tab opens with the answer quoted on
one line in the question field, and nothing is sent until you press Ask.
After an answer, wait a moment: up to three questions show above the
composer. Click one: it is in the composer, not sent. Send it and confirm
the list is gone while the turn runs and a new one follows the answer. Put
the list away with its close button and confirm it stays away after
switching conversations and back. In Settings, Conversation, turn Suggest
what to ask next off: the next answer is followed by no list and the model
endpoint receives no extra request.
In Settings open Conversation: type a letter into Steps per turn and save (it
is refused), then 50, and confirm it is still 50 after a restart; turn
compaction off and on; move the threshold to both ends. Open Permissions:
choose Full access and confirm a new conversation starts in it while an
existing one keeps Ask first. Let a tool ask, answer Always in this project,
and confirm a second conversation of the project is not asked, another
project's is, and the tool is listed in Settings; take it back and confirm
the next conversation is asked again. Answer Always, in every project:
another project's conversation is not asked, Settings lists the tool under
Every project, and taking it back makes both ask again. In a project, open Connections,
unfold PubMed and set one of its tools to Deny: ask for a search that needs
it and confirm the call is blocked without a question; Permissions lists the
rule, and pressing it allows the tool again. Set it to Deny again and press
Skip approvals on PubMed: its rule buttons grey out and the search runs.
Choose Auto-approve and ask
for a file to be written: it is written without a question; choose Per-tool
rules again and it asks.
In Settings, Hooks, add a PreToolUse hook for `write` with the command
`exit 2` and ask for a file to be written: the call is blocked and the
transcript says why; switch the hook off and it is asked about again. Add
a UserPromptSubmit hook `echo use GRCh38` and ask which genome to use: the
answer names it. Change the hook to `exit 3`: the next message still goes
and the composer shows that a hook failed. In a project, write a
`.wisp/hooks.json` with a PreToolUse hook: the Hooks page lists it as not
trusted and a turn says it was not run; Trust it as it is now, and it
runs; change the file and it reads as not trusted again. Press Add a hook,
then Escape: only the form closes.
In Settings, Network, set the subscription sign-in route and save; open
the page again and confirm it is kept. Give a saved model the Route `none`
while the Model API route names a proxy that is not running: that model
still answers, another one does not.
In Settings, Connections, change an MCP server over HTTP and add the header
`X-Api-Key: <a made-up key>`; Test reaches it with the header; open the form
again: the line reads `X-Api-Key:` with no value, and saving it so keeps the
key. Remove the line and save: the header is no longer sent. For a server
that is a program, add `LAB_TOKEN=<a made-up value>` and confirm the program
sees it.
On the Plugins page install the same plugin from a `.zip` of its folder; press
From an address…, then Escape: only the form closes; give an HTTPS address
with a wrong SHA-256 and confirm it is refused.
Install a plugin whose `.mcp.json` names a server inside it, switch it on
for one project, and ask for its tool there: it asks, then answers; in
another project it is not offered.
In Settings, Skills, under Get skills, press Look at it on an entry of the
directory: the package shows with its repository and commit; Install puts it
in `~/.wisp/skills` and it is listed as Your own. Press From GitHub…, then
Escape: only the form closes. Refresh the directory with the network off:
the shipped directory stays, with a line saying why.
Open the side panel on Memos and press − beside it: Memos leaves the row and
the tab before it shows. Press +, then Escape: only the menu closes, the panel
stays. Press + and choose Memos: it is back in its place. Take every tab away:
the panel closes, and the header button opens it again on the last one. Take
Aside away, quit and start again: it is still away until + or a run's Ask
brings it back.
In Settings, Environments, under Where the tools are, each hint shows where
the search path finds that program. Type a path that does not exist for
Python and Save paths: it is refused and named; type the real one and save,
leave the page and come back: it is kept. Clear it and save: the hint is
used again.
In the Files tab press the tiles button: the folder shows as tiles, its
pictures as themselves; open a folder and a file from their tiles; restart
the app and the Files tab is still tiles; press the list button to go back.
In Settings, Experts, change an expert to Only these skills and pick one,
and Only these connectors with none picked: its row says so. Start a
conversation as it and ask for a skill it was not given and for a PubMed
search: neither is available, while a conversation without the expert has
both.
Open Skills from the home page and from inside a project: the bundled skills
are listed, and the project's own only in the second case. Search by a word
from a description and by a tag. Turn one off, confirm the count says so and
that the add-context box no longer offers it; turn it on again. Add a skill
folder to the project, press Reload and confirm it appears.
Open Connections: unfold a connector and confirm its tools and links are
shown; search by a tool's name; turn one off and confirm the count of tools
drops. With a real model, ask for a PubMed search and confirm a connector tool
runs without an approval; turn PubMed off and confirm the model no longer has
it.
Send a message, open Usage and confirm today's bar, the model's share and the
project's totals moved; hover a bar for its day and count. Open Storage, press
Show, and confirm the folder that opens is the one named.
Open Credentials: save a contact email and confirm the field empties and says
Saved; restart and confirm it is still Saved; press Forget. With a real NCBI
key saved, run several PubMed searches in a row and confirm none is refused
for rate.
In Connections add an MCP server over HTTP and one as a local program (for
example with a quoted argument); press Test on each and confirm the tools are
listed, or the reason when it fails. Ask the model to use one of the tools:
it asks first, then runs. Switch the server off and confirm the model no
longer has the tool. Change its name and confirm Test lists the new names.
Press Remove, then Escape (Settings stays), then remove it.
On a fresh data folder the first-run guide opens over the first screen:
Next walks through welcome, what Wisp can do, the model step and the
tools step; Back goes back. Settings does not open behind it. With a
DeepSeek key typed, Next saves it and Settings, Models lists both DeepSeek
models with Flash as the default; choose Kimi instead and a key typed
there saves kimi-k3 as the default; with nothing typed the button reads
Set up later. Started with `WISP_*`
model variables, the model step says there is nothing to do. On the last
step press Escape: the guide closes and does not come back at the next
start.
Open Environments: Tools on this computer says nothing is installed and
names its folder under the data folder. Untick everything: Install is off.
Tick R, press Install: the steps count up with a log (Getting pixi, then
Installing R) while the page stays usable; press Stop: it reads Stopped
and Install is back. With a network, install Python and wait: it reads
Installed, Installed here lists uv and Python, and a conversation's
Python interpreter starts without a system Python.
Add an SSH host with a name and an address and confirm it
is listed as `user@address`; press Add again, then Escape (the form closes,
Settings stays). With hosts in `~/.ssh/config`, add one from the list and
then the rest with Add all; a `Host *` pattern is not offered. Press Check on
a host that cannot be reached and confirm it says so with OpenSSH's reason;
on a reachable host confirm it lists the system, processors, GPU, scheduler
and interpreters. Choose a host under "New work runs on", ask the model
where it would run a job and confirm it names that host; start a run on a
checked host, and confirm one on an unchecked host is refused. In a
conversation open the menu beside Effort that names where it runs: choose a
host and confirm the next message's runs start there while another
conversation still follows the default; press Escape with the menu open and
confirm only the menu closes. Press Remove,
then Escape, then remove the host and confirm new work is back on this
computer.
Open Network: save a model route that cannot be reached (for example
`http://127.0.0.1:9`) and send a message: it fails and names that route.
Write `none`, save, and the next message is answered. Save an address with a
password in it and confirm it is refused, names the field, and keeps what was
typed. Give the code route an address and have the model run
`echo $HTTPS_PROXY`: the command prints it. With a real proxy, set the
connector route and run a PubMed search, and press Test on an HTTP MCP
server. Set a Python package index, ask the model to install a package and
confirm it uses the index. Restart and confirm the page still shows what was
saved.
Have the model write a figure into the project and show it with Markdown
image syntax: the picture appears under the answer, and is still there after
the conversation is reopened. An image link to a web address shows nothing.
Drag two files and a folder from the system's file manager onto an open
conversation: the pane is tinted while they are over it, the two files
become chips on the message being written, and a line says one item was not
attached.
In Files open a PNG or a JPEG: the picture is shown, with its size above
it, and Escape returns to the listing.
In Files make a folder and, inside it, a file; try a name with a slash and
confirm it is refused and the field keeps what you typed. Rename the folder
with the pencil. Press the trash on it, then Escape (the question goes, the
panel stays); press it again and confirm: the folder leaves the list, the
panel says where it went, and it is there under `.wisp/trash` in the project
with its file.
On the home page press the calendar: the month is a grid, each day that
has records says how many, and today is chosen with its records listed
below. Choose another day; leave a project out and confirm the counts
drop; go to an earlier month and back. Press a row that came from a
conversation and confirm it opens in its project. Press Escape with the
calendar open: it closes.
In a project press Journey: this month's records are listed under their
days, newest first. Type a word in the filter and confirm the count says
how many of them are shown. Go to an earlier month and back with the
arrows; the later arrow is off in the present month. Press Add a record,
choose Finding, give it a line and save: it is the newest record of today.
With a model set, press Draft a recap on today: a Draft card appears under
the day with the finding; Confirm turns it Confirmed, Dismiss removes it
and the day offers Draft a recap again. On the Scheduled tasks page the
Daily recap card shows On at 09:00; set 25:00 and Save: it is refused;
set 07:30 and Save: the field keeps 07:30 after the page is opened again.
With a model that can use tools and full access by default, press the
robot on the home page: the Research assistant conversation opens with a
bar saying what it is for and that nothing is planned. Ask it to plan
"check the alignment" for today: the bar lists the item; press its check
mark: it shows Done. Ask it to have a project count its files: a
conversation named for the work appears in that project, and when it is
answered a report appears in the assistant's conversation. New
conversation is off in the assistant's sidebar.
Press the gauge on the home page: Research mandates says there are none.
Press New mandate, give a goal and Save: a card shows it Active with its
next round. Press Run now: a conversation named after it appears in its
project; Open its conversation opens it. Press Edit, then Escape: only the
form closes. Press Delete, then Escape: only the question closes; press
Delete and confirm: the card goes and the conversation stays.
Save one without a title and confirm it is refused and the form stays.
Press a conversation row and confirm that conversation opens. Select a
calendar day, including an unmarked day, and check that only that local
day is listed. Show full month restores the monthly view. Add a record:
the selected date is prefilled; invalid dates keep the form and explain
why. Save a valid past date and select the record: its full details and
actual added date appear beside the days. Open the form and immediately
press Escape: only the form closes. In a day with more than three outputs,
press Show more outputs; six more appear without hiding other records.
Search for an initially hidden output and confirm it is found. Check a
picture, CSV/TSV and text output card. Change the current project file and
verify the card still shows its captured version. A missing snapshot must
show a preview failure. Select a run record and press View run record,
then immediately Escape: only the dialog closes. Select an archive record
and open its saved archive. In a month with a file a run produced, press
the output or its preview: Source details names the run and its inputs.
Open output shows the captured version in the centre. Change months and
projects while previews load, then reopen Journey; earlier replies must
not populate the new page.
Press Relationships in a project whose agent recorded decisions or data:
the nodes are listed by kind; press Graph: they are drawn in columns with
arrows between them; press a relation's name: its details open beside the
graph, and Escape closes only them. Type a node's word in the filter:
the graph keeps it and what it is related to.
Open Journey again and press Escape: the page closes.
On a project's card press Export, choose a place, and confirm a zip is
written and the home page says where. On another data directory (or after
removing the project from Wisp) press Import on the home page, choose the
zip and then a folder: the project appears with its conversations, and its
files are in a new folder there. Import the same zip again and confirm it
is refused as already present. Open the zip in the WebView desktop's
import, and one of its exports here.
Press the folder-package button on a project's card and choose a folder: a
new folder named after the project is written there, and a second export
makes a second folder. On another data directory press Import and choose
that folder (not a file): the project opens where it is, with its
conversations. Do the same with a folder package the WebView exported.
Export a project with a few hundred megabytes of files: the home page's
line goes through Preparing, Looking through the files and Writing with
the files and bytes counting up and the file named, then Saved to.
In a project press Capabilities: the counts match the Settings pages, the
tools on this computer are listed with where they were found, Settings on a
line opens that page, and Escape closes the dialog.
In a conversation that ran a tool press Trajectory: the totals are at the
top, each turn is headed by its number, time and cost, and the steps read
You, Tool, Model call, Wisp in the order they happened. Click a tool step:
its input and result open under it; click again to close. A failed tool is
marked failed. Press Escape: only the dialog closes. Open it from the
command palette as well, and in a conversation with nothing asked yet
confirm it says so.
Press Cmd/Ctrl+Shift+N: a second window opens a little down and to the
right of the first, on the home page, with the same projects. Open a
different conversation in each, send a message in one and confirm the other
is undisturbed; close one and confirm the other stays.
Press **Export Markdown** on a conversation, choose a place, and open the file: it has
the title, every message in order and each tool call; cancel the dialog and
confirm nothing is written.
In a conversation where the model ran commands open the Notebook tab of the
side panel: each run is a cell with its output, and a code block that was
only shown is marked so. Press the arrow on a cell and confirm the
transcript scrolls to it; press the star and confirm the code is in
Favorites; press it again to take it out.
In a conversation with several messages press the outline button in the
header: your messages are listed in order; choose the first and confirm the
transcript scrolls to it; open the outline again and press Escape, and
confirm only the outline closes. In a conversation long enough that its
start is not loaded, open the outline and press Load earlier: the first
message you sent is listed as 1 and choosing it scrolls to it.
In a conversation press Cmd/Ctrl+F and type a word that appears several
times: the count is shown, the newest match is marked strongest, Return and
the up arrow go to earlier ones and around again, and Escape closes the bar,
removes the marks and leaves the conversation as it was. Type a word that
does not appear and confirm it says so.
Start a turn that takes a while and, before it ends, write two messages and
press Queue for each: both are listed above the composer and the composer is
empty again. When the turn ends the first is sent by itself, and the second
after that. Queue one more, take it back with the pencil and confirm it is in
the composer again; queue it and drop it with the cross. Queue a message,
open another conversation before the turn ends, and come back: the message
was sent when the turn ended. Queue a message
during a turn that ends with a question card and confirm it waits until you
answer or press "Send the next one". Start a turn that waits for an approval,
queue a message and press its lightning button: it leaves the queue; approve,
and the message shows after the tool's result with the answer to it below,
in the same turn.
In Settings, Remote access, under Project sync, give a relay of your own
and its token and Save. Open a project's settings: Sync reads Not
synchronized; press Sync now: it reads Published, then Synchronized
through the relay, just now. Copy device code. On a second computer (or
a second data folder) set the same relay, press Join a project from
another device on the home page, paste the code and choose a folder: the
project opens with its files and conversations. Change a file on each,
Sync now on one, then on the other: the second says both changed and
offers Use the other device's copy and Keep this device's copy; press
one, then Escape: only the question closes; answer it: the files match
the side chosen.
With a model that can use tools and full access in a conversation, ask
it to start a subagent that lists the project's files: a conversation
named after the task appears under it, with the instruction and, in
its composer's place, a card saying it is watched. When it ends, the
parent shows a report and its agent answers it without a new message of
yours.
With such a model and without full access, ask it to have two temporary
agents read the project, one after the other: a plan card lists the
tasks; approve it (a batch that only reads with a local model is not
asked about). Open the side panel's Agents tab while it runs: the batch
shows Running, one task after the other turns Done with its summary,
and each task's chat button opens a conversation named after the task
whose composer does not send. The answer sums up both. Ask for another
batch and press Stop on its card: the batch and its running task show
Stopped.
Ask for the same work in the background: the turn ends at once saying
it started; a little later a delegate_tasks_completion row appears in
the conversation and the agent answers again without a new message of
yours.
On the batch you stopped, press Change under a task that did not finish
and press Escape at once: only the field closes. Press Change again, type
`50000` and press Return: the line reads Runs again with up to 50000
tokens. Type `lots` instead: an error asks for a whole number. Press Run
again: its tasks that had finished stay Done, the others run, the changed
task's line reads Up to 50000 tokens, and its result arrives in the
conversation the same way.
With a real model, ask for a batch in which one task leads the work and
may hand parts of it on (the `delegation` capability): the plan card lists
it; approve. Open that task's conversation from its card: its Agents tab
lists a batch marked Nested whose tasks are named after it, and each of
those opened shows no further delegation.
In a project that is a clean Git checkout, ask for a task that changes a
file to run isolated: its card shows Own worktree, and once it is Done
the file is changed in the project and `git log` shows a new commit by
Wisp Science Agent. Change the same line yourself before such a task
ends: the task fails, the project keeps your line, and its conversation
has an `isolated-agent-….patch` artifact.
In a project with a file `notes.txt`, ask something and wait for the
answer; on it press Start an exploration from here, keep the offered
name and Start: a conversation opens with the same history and a bar
naming the exploration. Ask it to change `notes.txt`. Back to the
mainline: the bar there lists the exploration, the composer refuses to
send, and the mainline's `notes.txt` is unchanged. Start a second one
from the same answer, open it and Discard, then Escape: only the
question closes; Discard and answer: it goes. Open the first, View
changes and keep: `notes.txt` is listed as modified; Keep it as the
mainline: the mainline conversation opens with the exploration's turns
and `notes.txt` changed. Start one more and Abandon the round: the
mainline is as it was.
On a project's card press Project settings: clear the name and Save (it is
refused and the dialog stays), then give a name, a description and a rule
and Save: the card and the recent conversations show the new name, and
`.wisp/WISP.md` in the project holds the rule. Send a message in a
conversation that was already open and confirm the model follows the rule;
empty the rules, save, and confirm the file is gone. Type 0 in Failed
runs and Save: it is refused and nothing is saved; type 14 and Save, open
the dialog again and confirm 14 is there, and that the WebView's Project
settings shows the same. Press Escape with the
dialog open and confirm only the dialog closes. Inside a project, find
Project settings in the command palette.
Press the book on the home page, and Documentation and Known problems in
Settings, and Documentation in the command palette: each opens in the
system's browser, the first two the tutorials, the last the issue tracker,
and the app stays where it was. Press Report a problem in Settings, and
again from the home page through the palette: a new conversation opens (in
the built-in project from the home page) with the Wisp version, system,
architecture and model in the composer, and nothing is sent until you add
what happened and send it.
In Settings type a word in the search field above the pages, for example
"proxy" or "ssh": only the pages about it stay listed, Return opens the
first, and a word no page is about says so. Close Settings and open it again:
every page is listed.
In General, type a relative path as the workspace folder and Save: it is
refused. Choose… a folder and Save: the note says it is used from the next
start; quit and start again (without `WISP_GPUI_WORKSPACE`): the built-in
project's Files tab shows that folder. Clear the field and Save to go back.
Turn Each project its own database on, make a new project: its folder
holds `.wisp/project.sqlite`; turn it off and the next one does not.
With the WebView desktop's data on this computer (or with its
`wisp.sqlite` copied under `$HOME/Library/Application
Support/science.wisp-science/wisp-science/` of a scratch `HOME`), press
Bring over on the home page: its projects are listed with their folders and
conversation counts, the built-in one marked Already here, and under
Settings the groups the WebView has set and this desktop has not, and
under Saved models its models with whether their key comes (start without
`WISP_*` model variables, with a scratch `HOME`, so no real key moves).
Untick one project and one group and press Bring over: the line says how
many projects and models came and which settings, the home page lists
them, their conversations open, the settings show on their pages, and
Settings → Models lists the models. Open the dialog
again: the projects are now marked Already here and the groups that came
are gone. Press Escape: it closes. The WebView's database file is
unchanged.
In a conversation of more than twelve turns, ask aside about something
said early on, by a word it used: the answer cites [S1] and Evidence
lists the selected excerpt. Repeat after context compaction: the original
fact is still retrievable without duplicate checkpoint copies. Ask for a
specific fact that is absent: the tab reports insufficient evidence, with
no answering request. Ask about overall progress: recent dialogue is
selected even without a literal keyword match. A question never adds a
message to the main conversation.
Press ⌘⇧H: the privacy dialog lists the projects; press Escape and it
closes. Open it again, tick one and Hide selected: its card and its recent
conversations leave the home page, and the palette no longer finds it.
Restore all brings them back. Turn it on here and open the WebView
desktop: the same project is hidden there.
In the command palette type "dark": Dark appearance switches the window;
type "larger": Larger text grows the text and is kept; type "environments"
inside a project: the side panel opens on that tab; "first-run" shows the
guide again from its start.
In General, under Which sound, press Submarine: it plays, and the next
notification sound is Submarine.
In General choose the GitHub light palette: the window's accent, page and
text change at once; switch to Dark and choose Gruvbox: the dark window
wears it. Press the text size's + twice: the interface's text grows at
once; Reset goes back. Type a font installed on this computer for code and
Apply: code blocks use it. Quit and start again: all of it is kept.
Open General: choose Dark, Light and System and confirm the whole window
changes at once; with System chosen, switch the system's appearance and
confirm the window follows, and with Dark chosen that it does not. Choose
Where I left off, open a conversation, quit and start again: the conversation
is open. Choose Home page and confirm the next start opens on Home.
Restart and confirm persisted messages. Close during a running tool and verify
worker cleanup. Check missing credentials and invalid workspace errors. Validate
each target OS; a macOS build does not establish Windows/Linux behavior.

## Native equation typesetting

The GPUI Markdown renderer lays out LaTeX in Rust and draws self-contained SVG
paths through GPUI. It includes the math fonts: no WebView, JavaScript, system
TeX installation or online rendering service is used. This is separate from
interactive HTML/JavaScript MCP Apps, which remain an unsupported gap.

`$...$` and `\(...\)` flow with the surrounding text on a shared baseline.
`$$...$$` and `\[...\]` use a centered display block. Fractions, roots,
scripts, sums, integrals and matrices are supported by the native engine.
Code spans and fenced code blocks keep literal delimiters. Text can wrap around
inline formula boxes; formulas wider than the paragraph can be scrolled
horizontally. Explicit Markdown line breaks remain line breaks.

Select a formula with nearby prose to copy its LaTeX source without delimiters.
Quote, save an excerpt, and Show in conversation use that same visible source;
links and emphasis around formulas retain their native behavior. Theme changes
update inherited formula colors while keeping explicit TeX colors.

This is a bounded math renderer, not a complete TeX document engine. Unsupported
commands or glyphs, invalid expressions, inputs over 16 KiB, and excessive image
dimensions remain visible as source text. They never invoke a browser fallback.
The renderer and font notices ship in the package's `resources/third-party/ratex`
(or `Contents/Resources/third-party/ratex` on macOS).

Targeted tests cover native SVG rasterization, UTF-8 styles, unsupported-source
fallback, nested formulas, layout at different widths, selection/copy, excerpt
coordinates, hard breaks and scrolling. Running-window acceptance is still
pending. For manual acceptance, paste an answer with a fraction in a sentence,
a display matrix, a wide sum, a formula link and an unknown command; resize the
window, scroll the wide expression, switch theme, copy a mixed selection and
save/reopen that excerpt. Repeat on each supported desktop platform.

## Run environment snapshots and completion status

Open a run's tool call in the transcript, or expand its entry in Runs, then
choose **Environment snapshot**. It shows the environment recorded when the run
was submitted, including the captured context, host and process metadata where
available. Strings are shown as text and nested objects as compact JSON; the
whole block can be selected and copied. It does not probe the current machine
or reconnect to a remote host. Empty or invalid snapshots from older records
have no snapshot control. Each run expands independently; switching conversations
clears these expanded states.

The transcript snapshot keeps only the latest 100 runs. Opening an older run
card now reads its full saved details on demand, including command, output tails
and environment snapshot. A loading indicator and Retry handle unavailable
records. Active historical runs refresh while their card is open; closing the
card or switching conversation stops those reads. Recently supplied snapshot
records take precedence. The host checks the selected conversation's project
and exploration visibility, including inherited checkpoint runs; this is a
read of saved state and never executes the run.

When a run moved to the background ends, each window showing its project and
conversation receives an inline status with the run's name and final state.
**Show in Runs** opens that run's details, and Dismiss removes the status. This
line is shown even with system banners and sounds disabled; the existing
system notification remains once per app and is suppressed while that
conversation is visible in the focused window. Other conversations and projects
keep their own status. Switching conversation clears the inline status.

Targeted checks cover snapshot formatting, old records, virtual-row remeasurement,
completion scope and terminal states, history beyond the 100-run snapshot,
archived conversations, exploration visibility, retry coalescing and stale replies.
Native-window acceptance is pending: expand
and copy two runs' snapshots, fold them independently, switch conversations, and
complete a background run with notification settings off. Verify Show in Runs,
dismissal, failure/cancellation colors, and two windows showing different projects.
In a conversation with more than 100 runs, open an older card, verify its command,
output and captured environment, then switch away during loading. For an active
older run, close/reopen its card and confirm that its final state updates without
needing a new chat message.


## Semantic compaction instructions and idle reminders

Semantic compact now accepts an optional summary instruction. Enter it in the
compact dialog, or start with `/compact --semantic preserve QC blockers` (a
plain `/compact <instruction>` also selects semantic mode). The instruction
shapes the shared Rust compactor's checkpoint and is not saved as a new user
turn. Regular compact still prunes without asking a model for a summary.
Switching modes within the dialog retains the draft instruction; opening the
dialog again starts with an empty instruction. Start compaction remains an
explicit action, including when recovering a context-too-long turn.

Settings → Conversation has **Prompt for semantic compact after idle hours**,
24 by default; 0 disables it. The value persists and comes over with the legacy
desktop's compaction settings when that group has not been configured locally.
When reopening an eligible idle conversation, an inline reminder above the
composer offers **Semantic compact** and **Not now**. Accepting opens the compact
dialog in semantic mode; it does not call a model until Start compaction is
pressed. Not now suppresses that conversation's reminder for the current window's
lifetime. Navigation clears the displayed reminder, and late replies cannot
restore a dismissed reminder or display one for another conversation.

Activity is the latest saved message timestamp, including assistant replies;
old ranking timestamps and empty conversations do not qualify. Running,
read-only, ACP and failed conversations are not prompted. Continuing work removes
the reminder. The check itself only reads local state and never calls a model.

Targeted tests cover instruction delivery, no extra user turn, regular-pruning
behavior, saved/reopened settings, import, latest activity, disabled and extreme
thresholds, repeated reminders and late dismissal replies. Native-window
acceptance remains pending: open the dialog from What the model is sent, press
Escape immediately and verify only the compact dialog closes; reopen and enter
an instruction, switch modes, cancel and reopen to check draft reset. Reopen an
old conversation, dismiss its reminder, revisit it, then restart the window and
accept the reminder; cancel before Start and confirm no checkpoint was created.
Set idle hours to 0 and repeat. Inspect the generated summary and full transcript
after explicitly starting semantic compaction with an instruction.


## Context usage after restarting

The host now saves the last native request's seven context categories and turn
usage totals after the turn's working set has been persisted, including any
automatic compaction. The saved record contains counts, its context epoch and
a SHA-256 digest of the saved messages. It does not duplicate prompt or tool
schema text. Existing usage events continue to feed token and cost statistics.

After restarting, the composer percentage and What the model is sent restore
those counts only while the exact working set and epoch still match. A note
identifies restored statistics; category details remain unavailable until the
next turn provides them. Manual compaction, a changed conversation or a newer
incomplete usage record cannot silently revive stale counts. Undoing compaction
can recover the prior request when it restores that exact working set. Older
records without saved categories keep the existing working-set estimate.

ACP agents own their model context. The native compact dialog and service now
refuse to compact an ACP conversation, including one whose agent was removed
from Settings; use an agent-advertised command when available. The existing ACP
command path remains separate from the native compactor.

Targeted tests cover saved-count restoration and invalidation, unchanged usage
totals, native compaction refusal and category presentation. Native-window
acceptance remains pending: finish a native turn, record its context percentage
and categories, restart and compare them, then compact and undo. Confirm the
restored-count note appears only for saved counts and category expanders return
after another turn. In an ACP conversation, verify Compact is disabled with an
explanation and that no native checkpoint is created.


## Context version and compaction health

What the model is sent now shows the current context version, whether a summary
stands in for older turns, and the number of retained user turns. Checkpoints do
not count as user turns. The panel also shows how many compactions belong to the
current context and the percentage freed by the latest one, when known. The
undo action covers both regular and semantic compaction and is hidden once a new
turn follows the checkpoint; repair epochs and new-discussion boundaries are not
offered as compactions to undo.

The health classifier is shared in `wisp-dto` with the legacy client. It follows
the current epoch's parent chain, ignores undone/sibling epochs and repairs,
and stops at a new-discussion boundary. Compaction count alone does not produce
a warning. Repeatedly small reductions, diminishing reductions with a large
conversation residue, or a nearly full window after compaction suggest splitting.
Unknown windows and missing token counts do not fabricate a ratio or fullness.

A nudge offers the existing Compact and Hand off dialogs plus New conversation.
New conversation follows the configured defaults and sends no message. All
compaction restrictions still apply; ACP-owned contexts receive no native health
advice. A panel stays under its child dialogs while refreshed, and accepts only
responses for its current opening and selection generation. Usage polling and
turn completion update an open panel; explicit compact/undo refresh it as well.

Targeted tests cover healthy long-running conversations, diminishing returns,
threshold boundaries, unknown counts, repairs/new discussions, malformed lineage,
epoch/turn reporting and undo, ACP suppression, and stale panel replies. Shared
Rust logic is also compiled for wasm32 to preserve the legacy client boundary.
Native-window acceptance remains pending: inspect a multi-compaction conversation,
compact then undo, compare the version/count/ratio, open each suggested action,
and press Escape immediately to close only the top child dialog. Switch A → B → A
and reopen the panel during a load; no old data should replace the new selection.
The panel is now a nonmodal GPUI inspector, initially docked above the composer’s
context meter (or near the bottom right when no meter is available). Drag its
title to float it; double-click the title or choose Dock panel to return it.
Float panel is also available as a button. A floating panel resizes from its
bottom-right grip. Position and size are saved through the native preference
service, and are clamped into the current window on restore or window resize.
Restart starts docked while retaining the saved dimensions; closing/reopening
inside a window retains its current placement. No browser surface is involved.

Escape during a move or resize cancels just that gesture and restores its prior
placement. A later Escape closes the panel. Compact/Handoff and other root dialogs
remain above the inspector and close first. Closing a parent or leaving the
conversation invalidates the gesture and pending context replies; navigating to
another full-window page closes the inspector. Geometry reads cannot overwrite a
gesture that happened before the read completed.

Offline geometry, persistence and Escape-order tests cover these paths.
On 2026-12-04, a Windows debug build with an isolated 20-message synthetic
conversation passed immediate Escape after opening, title drag (including one
large pointer movement), grow/shrink from the corner, double-click docking,
typing and transcript scrolling outside the inspector, and immediate Escape
from Compact while the inspector stays open. Native preferences retained the
resized dimensions after exiting and reopening the app. No model call was sent.
The first drag movement now uses the recorded mouse-down position, including
the movement that crossed GPUI's drag threshold.

Remaining native acceptance: Escape while the pointer is still held, resizing
the window smaller, anchoring to a live context meter, Handoff layering, and
macOS/Linux pointer interactions. The Windows automation's drag operation ends
with mouse release, so gesture cancellation is currently covered by offline
state/Escape tests rather than that native run.


## Recovery success and live review transitions

The composer now confirms successful model-connection recovery with the retry
count. Only the core's explicit recovered event produces this notice. A token or
tool callback merely removes the retry-in-progress bar. The success notice stays
through a successful turn end, so polling can observe a short recovery, and is
cleared by another retry, a new turn or a failed turn. Stop hides it immediately.
The idle wording does not claim generation is still continuing. Nothing is saved
or replayed from a previous process.

The transcript also shows the legacy client's live review handoff notices:
Reviewing when the reviewer actually starts, Correcting when an automatic
correction turn starts, and Passed when the current review finds no issues.
Manual reviews use the same notices; placing a correction draft in the composer
does not imply that Wisp already started correcting it. Findings and review
reports keep their existing durable history.

The embedded host keeps at most 64 transient review events per conversation,
with monotonic IDs and a durable message-sequence anchor. GPUI opts into these
rows; older clients receive none. Paging places each event once, rewind removes
notices for removed messages, and a new window establishes a baseline cursor
without replaying prior events. Switching away and back within one window keeps
that conversation's baseline. Host restart establishes a new baseline. The
shared DTO fields are optional, with no database migration or WebView dependency.

Targeted checks cover retry cleanup and success, automatic review/correction
ordering, manual review scope and restart, event paging/bounds/rewind, per-window
cursors, presentation and translation. Native-window acceptance remains pending:
observe a recoverable model request, then stop/retry/start another turn; watch a
review and automatic correction, switch conversations, load older history and
restart. Verify notices neither duplicate nor become saved assistant messages.


### Discovery of existing local tools

The first-run Tools step and Settings → Environments check existing local
Python, R, uv, Node.js, npm, sci, pixi and the computer-use driver. The host
uses the runtime’s filesystem/PATH discovery, including common user install
folders and Wisp’s managed tools, without launching programs or installers.
A saved Local override (including old Python/R keys) wins. If it no longer
exists, that tool is shown as missing, even when another install is found.
Discovered paths fill only unset Local settings so runtime and command
execution use the programs shown. Capabilities uses the same effective paths.

Recheck refreshes availability without replacing path-field drafts. Saving
paths and finishing an installation refresh availability too. Checks have
request generations, so old replies cannot replace newer results. While a
check is pending or fails, installation choices wait for a successful check.
Only missing tools are offered; uv can be installed on its own when Python
already exists. The default remains Python when missing, then uv if needed.
The user must press Install; discovery never installs anything.

Targeted tests cover configured/legacy precedence, broken overrides, atomic
fill and repeated discovery, managed Python hints, capability paths, stale
replies, failure and selection defaults. Starting an install also invalidates
older status polls, so a late idle result cannot hide its progress; repeated
clicks wait for the start request to resolve. Errors are visible in onboarding
as well as Settings.

Windows native-window acceptance on 2026-12-04 used an isolated data/workspace
folder with automatic update checks off and no model configured. The guide
identified existing Python, uv, Node.js, npm and sci, showed no Install Python
button, and refreshed through Recheck. Escape closed only the guide, leaving
Settings open. In Environments, Recheck preserved an unsaved Python-path draft;
a read-only database check confirmed the discovered path remained saved.
No tools were installed and no remote host was contacted. Successful/failed
installation refresh, saved-path edits, and macOS/Linux window acceptance remain
separate follow-up checks; their logic has offline regression coverage.


### Manual review response ownership

Each manual conversation or turn review is bound to its dialog request and
selection generation. Closing the dialog (including Escape), opening another
review or showing a saved report invalidates its pending reply. Switching from
conversation A to B and back to A cannot accept A’s earlier response, including
errors. A completed host report is still saved normally; dropping its obsolete
UI response does not cancel the reviewer or discard the durable report.
Offline lifecycle tests cover immediate Escape with Settings underneath,
close/reopen, repeated review requests, A → B → A and saved-report replacement.
Native-window acceptance of delayed model responses remains pending.


### Native signed updates

The independent `gpui-latest.json` feed and its detached signature bind the
version, architecture, exact GPUI download URL, byte count and SHA-256 of both
final macOS ZIPs. GPUI Release generates the manifest after notarization and
repacking, signs it with the existing release key and verifies it with the
public key shipped to native clients. Rebuilding an older tag uses the current
workflow's generator and fixtures. PR checks use fake archives and no secrets;
a publishing dry run is still pending. WebView's `latest.json` stays separate.

`wisp-app` owns authentication and the download lifecycle, `wisp-dto` owns its
manifest/progress shapes, and the local host supplies bounded HTTPS transport.
Checks fetch metadata only; Download requires the displayed version. Progress
and verified bytes are shared by the host's windows. Cancellation drops the
request and invalidates late completions; a stale Cancel cannot stop a later
operation. Network/signature/size/digest failures never produce installable
bytes. A failed package download keeps its offer for an explicit retry. Checks
from other windows preserve the current transfer or verified package; quitting
loses the in-memory package.

The host rejects bodies beyond their signed length (including chunked or
incorrectly advertised lengths), limits redirects and request duration, and
strips URLs from HTTP error details. These native APIs are not remotely callable.
The [contract](../contracts/gpui-updates/README.md) records bounds and fixtures.

On macOS, Check for updates opens a native dialog with the installed version,
release notes, an optional release-page link, and explicit Download. The dialog
shows progress, cancellation and retry; checking never installs or downloads.
The startup card opens the same dialog, and the startup-check preference still
applies. Windows/Linux keep release-page/manual installation for parity. No
WebView host or renderer dependency was added.

The verified download offers Install and restart, followed by a separate
confirmation tied to that version and download operation. Escape immediately
closes only that confirmation; another press closes the update dialog and leaves
Settings open. Closing the dialog leaves a download running, so it can be opened
again or observed from another window. Old progress replies cannot restore an
earlier download. Cancellation remains an explicit action.

Before installation, every window is checked for unsaved script edits (including
closed previews), an ongoing script save, unsent messages in other conversations,
attached references and pending sends. These must be saved, sent or cleared first.
During replacement all windows show installation status instead of their work
views, and new windows, window closing and keyboard shortcuts are blocked.
Failure restores the work views and leaves the verified package available to
retry. Restart is armed only after successful replacement, followed by normal
host shutdown. If arming fails, the status offers Retry restart or Quit and
manual reopen. If successful installation retains update files, automatic restart
pauses: the status shows the backup location with Copy backup location and Restart
Wisp. The work views stay frozen; a failed restart keeps the location visible.
macOS may ask for administrator authorization when permissions
prevent staging or replacement. Wisp does not receive the password; cancellation
returns to the verified download. Real macOS acceptance remains open.

Targeted offline coverage includes signature/metadata/package tampering,
version/architecture selection, shared generator fixtures, download limits,
check-without-download, cancellation, concurrent/stale actions and retry.
Manual native-window acceptance must still cover immediate
Escape over Settings, two windows observing one download, cancellation and
retry, bad signatures, an active turn/approval/review/run and unsaved editors
blocking installation, then a signed macOS upgrade and relaunch.

The shared macOS installer now validates the entire archive before extraction:
only the GPUI bundle and its resource metadata, no escaping paths or symlink
chains, no files below symlinks, bounded expanded bytes and the required native
executable/plist/signature files. `ditto` preserves the packaged modes, links and
signature. The extracted app must match the current Developer ID, GPUI bundle
identifier, signed version, binary architecture and minimum macOS version.
Mach-O headers are read in Rust; installing an update does not require Xcode.

Without elevation, staging is beside the original `.app`, including user-renamed bundles. Moving
the new app into place after backing up the old one either succeeds or attempts
rollback. A failed rollback keeps the previous app and reports its path; cleanup
failure after success can also retain a backup. A power loss between directory
moves still needs manual recovery from that backup or the matching GPUI ZIP.
Project data and settings are outside this transaction. Translocated apps must
be moved to Applications and reopened first. Permission-denied staging or app
replacement now invokes macOS's one-shot administrator authorization. Other
errors, including a full or read-only disk and a busy update lock, do not ask for
authorization. No permanent privileged helper is installed.

The authorized transaction requires canonical, root-owned parent directories
that are writable only by root/admin, such as Applications. Untrusted writable
ancestors are refused; move Wisp to Applications or use a writable per-user
installation. After authorization, the ZIP is copied into a private root-owned
directory under the sticky system temporary directory and checked against the signed length and SHA-256 before
extraction. The bundle signature, Developer ID, identifier, both versions and
minimum OS are checked there again. Rust verifies the architecture directly in
the immutable signed ZIP entry and supplies its digest for the root-owned binary
check. The installed version must still match the one seen before the prompt.
Protected staging and the app must share a filesystem; otherwise move the app
to Applications or use a writable per-user installation. Privileged commands
start with an empty environment and a fixed system PATH. Replacement uses POSIX
rename through the system Perl runtime (also used by `shasum`), so a destination
symlink is not followed and a newly created directory cannot receive a nested
app. No Xcode or third-party runtime is downloaded.

Both installation paths use the same per-bundle directory lock. A second updater
leaves that lock untouched. Failed replacement restores the old app; if rollback
also fails, its backup is retained even when interruption happens immediately
after a rename. A crash or power loss can leave a stale lock: remove it only when
no updater is running, and recover any retained previous app before retrying.

The local host reserves the exact confirmed version/operation and refuses
installation while any conversation has a turn, approval, question, automatic
review or post-turn model work, while a manual review/interpreter request is
pending, while a persisted Run Manager job is active, or while tools install.
Manual review/interpreter requests register under admission but do not hold its
lock while waiting, preserving bounded ordinary shutdown. Replacement holds
exclusive admission; success seals new work. Cancellation and replacement of an
install in progress are refused, while failure keeps the verified package.
The host remembers the original bundle path and arms one detached relaunch
after exit. The native window invokes this and then performs normal shutdown.

Offline tests use temporary directories, fake native commands, synthetic Mach-O
files and mock models. They cover successful replacement, signature/identity/
version/architecture/OS refusal, path/link attacks, replacement/rollback failure,
installation lifecycle and host activity admission. These do not count as real
macOS installation or relaunch acceptance. The shipped authorization transaction
also runs under a test shell with all native/filesystem commands replaced by a
confined fake runner. It covers package/identity/OS refusal, untrusted ancestors,
existing locks/staging, replacement and rollback failures, interruptions between
rename and state recording, and cleanup failure. This test runs in GPUI CI on
macOS, Windows and Linux; it never prompts for authorization or changes a real app.
On macOS, a separate test compiles the AppleScript without executing it and checks
the native stat/plutil/shasum command formats. POSIX platforms also check rename
against a destination symlink and an occupied directory using temporary fixtures.
These platform-specific checks remain pending when run from Windows.

### Images referenced by HTML and notebooks

Native HTML and notebook previews resolve relative PNG/JPEG/GIF/SVG/WebP/BMP images from the opened local project or SSH document. Parent-directory references work within the permitted filesystem scope; encoded Chinese names work too. Repeated references share one decoded image, including across notebook cells. Source view continues to show the saved file.

Project images must remain inside the project after resolving links. SSH images use the same registered-host and discarded-path checks as Files. Automatic resource loading excludes HTML base/style/script resources and internal project metadata. Notebook outputs also exclude absolute paths and `file:` URLs; standalone HTML supports these within its document owner, as described below. A missing or refused image shows its alternative text and a notice. Resources are bounded to 64 distinct image requests and 32 MiB aggregate reads, within the existing 64-figure and 16,777,216-pixel limits; every GIF frame counts. Reads stop after a 30-second window, and closing the preview cancels pending image work. This uses shared Rust services and the GPUI image cache, without a WebView. Native-window and real-SSH acceptance remain pending.

Standalone HTML pages also display HTTP/HTTPS images through the native host's
connector proxy route. Signed URLs, bounded redirects and animated GIFs are
supported; repeated references reuse decoded images. HTTP and local/SSH pictures
share the same byte and pixel limits, and failed reads also spend the byte budget.
No cookies, authorization headers or referrer are sent. Notebook HTML outputs
continue to block network images, matching their existing behavior. Scripts,
interactive controls and CSS remain unsupported; source view retains the original
page. See [the parity ledger](gpui-parity.md#native-html-http-images) for limits
and pending manual acceptance.

Standalone HTML also accepts absolute image paths and `file:///` URLs. Local
pictures must remain inside the opened page's project after resolving links.
SSH pages read POSIX absolute paths from the same saved host; they never read a
desktop file or switch to another host. Windows local paths include their drive.
Equivalent file URLs and absolute paths reuse one decoded image, and all image
sources share the existing limits and cancellation. UNC/device paths, streams,
internal metadata and file-URL authorities are excluded. Notebook outputs retain
their relative-only file policy. See [absolute image files](gpui-parity.md#native-html-absolute-image-files)
for verification and pending platform acceptance.


### Native workbook preview

Opening a local or SSH `.xlsx` / `.xlsm` / `.xls` / `.xlsb` / `.ods` file shows native worksheet tabs and a scrollable grid. Select a cell to inspect and copy its value or saved formula. Horizontal and vertical merged regions appear joined. Selecting any part inspects and copies the upper-left cell and shows the merged range, including when the upper-left row has scrolled out of view. Covered cell values are hidden; the selected region is highlighted as a whole. A saved HTTP(S) or mailto link can be opened manually. Formulas are not recalculated, macros do not execute, and external workbook sources are not fetched.

XLSX/XLSM/XLS/XLSB previews preserve saved built-in and custom number formats, including percentages, currency, scientific notation, dates, elapsed time and literal units. XLSX/XLSM formatting honors both the 1900 and 1904 date systems. Formula inspection/copy continues to show the expression, while the grid formats its saved result. Cell styles, charts, embedded figures and editing are not supported. A bounded preview is labelled when it reaches the source, worksheet, cell or text limits; corrupt worksheets show an error. The source limit is 32 MiB, with at most 128 sheets, 10,000 rows and 256 columns per sheet, and 20,000 scanned cells across the workbook. Large declared dimensions do not allocate a dense spreadsheet. ODS also formats saved scalar values using their number styles when no display paragraph is present. Styles, charts, pictures and editing are not exposed by the legacy spreadsheet viewer and are outside this migration baseline; no WebView is introduced. Native-window and real-SSH acceptance remain pending.


ODS previews preserve saved numeric, boolean, date/duration and text values, including paragraphs, explicit spaces and tabs. Saved display paragraphs take precedence over raw numeric/date values, retaining local percentage, currency and date formatting; explicit string-value attributes keep precedence. Cells without saved display text use their ODF number styles, including common and automatic definitions, parent/default cell styles, numeric conditions, literal units, fractions, dates and elapsed time. Cycles and missing styles keep the saved value readable; formulas are never evaluated. OpenFormula expressions keep their saved namespace syntax in the formula/copy field. Repeated rows and columns retain coordinates without creating a dense grid; a huge trailing empty region does not make a small sheet appear truncated. Real values beyond the preview bounds produce a notice. Sheet names remain available after another sheet exhausts the cell-text budget. Annotations and drawing text are not added to cell contents, and external data sources are not fetched. Malformed XML or unsupported entity declarations show an error. ODS uses the same native workbook controls and has the same pending native-window/real-SSH acceptance as other workbooks.


XLS (including raw BIFF streams) and XLSB use a pinned SheetJS 0.20.3 full decoder inside an optional QuickJS runtime in `wisp-app`. This is a data parser on a background worker: it has no DOM, browser, filesystem, network or module-loading bindings. GPUI receives the same typed workbook data and draws the controls. The existing legacy mini build omits binary Excel support; the native full asset is vendored with its checksum and license. XLSX/XLSM and ODS continue to use their Rust readers. XLSX/XLSM send bounded values and number-format metadata to the same existing runtime for SSF formatting only; they are not reparsed as spreadsheets there.

Binary parses are serialized and each starts with a fresh interpreter, a 256 MiB engine heap cap, 512 KiB stack limit and a 15-second cooperative execution deadline. ZIP preflight applies to XLSB before interpreting it. Output is capped at 32 MiB and revalidated as typed Rust data. Names, values, formulas and links share a 4 MiB UTF-8 budget with a 4,096-byte per-string cap; names are reserved first. Merges and links are each capped at 4,096 across the binary workbook. Truncated link targets are omitted. Files that exceed decoder limits or cannot be decoded show an error; encrypted/password-protected workbooks are not supported. No formula, macro or external data connection is executed.


### Embedded pictures in native document previews

Local and SSH Word, PowerPoint, OpenDocument text/presentations, RTF and EPUB previews now use the existing converter's structured document, retaining pictures in their paragraph/table/slide reading position. Supported embedded images are PNG, JPEG, GIF, SVG, WebP and BMP; GIF frames use the same bounded native animation cache as notebooks. Repeated references share one decoded image. External images, missing parts, unsupported image formats and oversized/corrupt pictures show alternative text and a notice. Opening a document never fetches its linked image URLs or reads an image from the surrounding filesystem/SSH host. RTF opens the rich preview even when its bytes also look like plain text.

Text remains selectable. Headings, basic text emphasis, lists with their resolved marker text, table headers/cells and footnote/endnote bodies are retained. Safe HTTP(S)/mailto links remain manual actions; unsupported targets and internal-document links are text only. The preview does not reproduce original page/slide geometry, shapes, chart graphics, WordArt, text wrapping or interactive objects. Table spans keep the origin's content and covered grid positions; visual spanning is a native follow-up. Legacy DOC/PPT picture coverage depends on the converter retaining those assets; the current image fixtures verify DOCX/DOCM, PPTX/PPTM/PPSX/PPSM, ODT/ODP, RTF and EPUB. WMF/EMF/TIFF images remain native follow-ups. Spreadsheet figures/styles are outside the legacy spreadsheet viewer's exported data. Browser-equivalent DOCX/PPTX layout remains an unsupported gap.

Sources are bounded at 32 MiB. ZIP packages allow at most 4,096 entries, 32 MiB per expanded entry and 128 MiB total, with CRC/length verification. Across XML/rels/xhtml/opf package parts the preview checks 100,000 events, 128 nesting levels, 20,000 potential OpenDocument table slots (including repeat/span products) and 512 KiB of explicit repeated spaces. UTF-16 BOM XML is normalized before these checks. External DTD declarations are inert; internal entity subsets are refused. The rendered model is capped at 4,096 visited items, 64 levels and 512 KiB escaped text, with a visible truncation notice. Image decoding shares the existing 64-image, 16-million-frame-pixel and 32 MiB encoded-image budgets. All parsing and decoding run on workers and return existing `wisp-dto` parts; GPUI alone renders them. No WebView or new parser version is introduced.

Manual acceptance remains pending: open a document with inline and table pictures locally and over SSH; verify text/image order, repeated pictures, animation and selectable text. Check an external or unsupported picture's alternative text and notice. Close/reopen the same path while loading and switch projects; old results must not reappear. Press Escape immediately after opening the preview and verify that only the topmost surface closes.


Native merged cells retain row virtualization: a large vertical merge stores one rectangle, and only visible row slices are rendered. A malformed overlapping range cannot take ownership from an earlier accepted range. Invalid ranges are ignored and ends outside the preview are clipped, with a visible notice. Switching sheets clears selection and scrolling before installing that sheet's merge layout. Manual window acceptance for merged borders, scrolling and click/copy/link behavior remains pending.


ODS formatting keeps the original sparse row reader and sends only retained scalar values and bounded format strings to the existing SSF worker. Repeated cells share format strings; their displayed text shares the 4 MiB workbook budget. Number-style metadata is bounded to 65,536 definitions, 4 MiB text, 1,000,000 XML events, depth 128 and 4,096 bytes per format. Up to 64 comparison rules per style and 64 reference hops are allowed. The style parser reads only the ODF namespaces in style containers; it does not load external definitions. Week-of-year, quarter and arbitrary calendar/locale rendering are not reproduced by SSF. Native-window and real-SSH verification of the formatted grid remains pending.


## Workflow descriptions

Workflows now keep an optional description in the existing native template record.
Settings → Workflows → Change edits it independently of the execution goal and
context. Descriptions retain line breaks, trim surrounding whitespace and allow
up to 4,000 Unicode characters; an overlong value is refused without changing the
saved template. Older records without this field still load with an empty
description, and clearing it removes the optional field again.

The library, slash workflow menu and add-context picker show a one-line description,
falling back to the goal when empty. Both pickers search descriptions as well as
names and goals, ignoring case. Picking a result still attaches the same workflow
id. Descriptions do not enter the task prompt or delegated execution context;
editing metadata does change the template revision, so an already selected
revision must be refreshed before execution.

Bring over keeps a legacy template's description, including Chinese and multiline
text. Missing descriptions remain empty. Invalid types and descriptions exceeding
the native limit are held with a reason. The source database is read unchanged,
and repeated imports preserve native edits under the existing import rules.
Templates imported by earlier versions without descriptions can be edited here;
import does not overwrite them automatically.

Offline coverage checks compatibility, Unicode limits, save/edit/clear/reopen,
execution-context isolation, import preview and persistence, source preservation,
repeat-import behavior, picker search, reference identity and Chinese notices.
Native-window acceptance remains pending: edit a multiline Chinese description,
save and reopen it, search a word unique to it in both pickers, and clear it to
check the goal fallback. Open Change and press Escape immediately; only the form
should close and Settings should remain open.

Verification: 9 targeted checks passed (3 description service tests, 1 existing
legacy-import regression, 4 native presentation/search/translation tests and the
translation inventory). Locked Windows GPUI compilation, scoped formatting and
diff whitespace checks passed. No native window acceptance was performed.


## Quick actions on selected text

Select a passage in the conversation and choose Quick actions in the selection
bar. For a file shown as native text (including a script or a table switched to
text), select text and use More → Quick actions on selected text. The existing
composer menu opens with a preview of the frozen passage. A document in the
centre keeps the conversation beside it so the menu remains reachable.

A request action prepares the quote, source path when present, and its prompt in
the current composer without sending. A workflow action drafts the saved graph
in a new conversation under its existing approval policy. The host treats the
passage and source as JSON-quoted evidence; the source is a label, not a file-read
request. Surrounding whitespace is trimmed, but text is never silently cut: at
most 6,000 Unicode characters of selection and 4,096 of source are accepted.
This uses the shared `QuickActionSelection` DTO and `wisp-app` validation.

Selection runs preserve the original conversation's draft and attachments.
Only one workflow submission can be pending in this window. If the user changes
text or attachments, opens another surface, or switches conversations while it
is prepared, the reply refreshes the lists without taking over that view or
clearing the current draft. Returning to the original conversation still counts
as a new view. A normal composer workflow action consumes its text only while
that originating view and draft remain unchanged. Errors leave the draft intact.

The menu uses the existing window Escape stack: immediately pressing Escape
closes it alone. A newer palette closes first. This applies to writable native
conversation and text-file selection surfaces. Rendered Markdown, HTML, notebook
and Office text also use these actions, as described below. Raster PDF pages,
spreadsheet cells and specialized scientific viewers still need their own
selection-action parity audit. Runtime/terminal selection keeps its existing
separate actions.

Native-window acceptance remains pending: select Chinese multiline text, open
the menu and immediately press Escape; repeat from a text-file preview and
confirm the preview stays open. Prepare a request and verify its quote and source.
Draft a review-all workflow, verify no task starts before approval, then return to
the source conversation and verify its unsent draft remains. During another
preparation edit the draft or switch A → B → A and verify the reply does not
navigate or clear text.

Verification: 12 targeted checks passed (2 shared selection/quoting tests,
1 native host workflow test, 6 selection/submission state tests, 1 Escape-stack
test, 1 notice translation test and the translation inventory). The host test
checks persisted batch approval, no child start, unchanged budgets, no added
write/execute permissions and exact quoted evidence. Locked Windows GPUI
compilation, scoped formatting and diff whitespace checks passed. Native-window
acceptance remains pending.


## Actions on rendered document selections

Select native rendered text in a local Markdown, HTML, notebook or Office
preview, then use More → Add to chat, Save highlight, Ask aside about the selected
text, or Quick actions on selected text. PDF text extracted into the text view
has the same actions; the raster page view does not expose text selection.
Notebook code and saved text/HTML outputs participate, including the plain-text
alternative of a formatted output. Images do not expose a text selection.

In an SSH rendered document, a selection bar offers Add to chat, Ask aside and
Quick actions. Its source label includes both the host alias and remote path.
It is a reference, not a local workspace file to read. Remote highlights are not
saved through the local file API. Raw SSH text and source views still need their
own selection-action integration.

A selection belongs to one file opening, conversation generation and view mode.
Closing/reopening even the same path, switching projects or conversations, and
switching between source and rendered views invalidates the previous passage.
Switching a notebook output representation clears its selection without clearing
a selection in another output. Readers rebind to the current conversation so a
fresh selection works after switching. Delayed callbacks from old representations
are ignored. Clicking an action preserves the captured text when focus moves.
Existing quote/aside limits and quick-action validation still apply.

No new dialog or Escape layer is introduced. The existing More and Quick actions
menus use the window Escape stack. No WebView or browser host is introduced.

Native-window acceptance remains pending: select multiline Chinese text in each
format, use all available actions, verify the quote and source, and immediately
press Escape after opening each menu (only the topmost menu should close).
Repeat for SSH Markdown, HTML, notebook and Office previews. Switch source/rendered
mode, toggle notebook outputs, close/reopen the same path, and switch A → B → A;
verify old text is unavailable and a fresh selection works in the current view.

Verification: 16 targeted checks passed (6 rendered-selection ownership/quoting
tests, 8 contextual quick-action regressions, 1 existing local-quote regression
and the translation inventory). Locked Windows GPUI compilation, scoped
formatting and diff whitespace checks passed. Native-window acceptance remains
pending.


## Managing quick actions

Settings → Quick actions now offers a description, native icon choice and enabled
switch for each request/workflow shortcut. The list also has enabled switches and
Move up / Move down controls. Saved order is used by both the composer menu and
selected-text actions. Disabled entries remain editable in Settings and are hidden
from action menus; the host rejects attempts to start their workflows. Clicking
an older menu entry checks the latest loaded action and its current binding.

Descriptions are optional, trimmed, limited to 4,000 Unicode characters, and
shown in menus rather than added to the request. Icons are stored as bounded
identifiers rather than paths or URLs. Existing native actions without these
fields remain enabled and retain their request/workflow icon. Unknown imported
icon names are preserved; this client displays its ordinary fallback icon when
the asset is unavailable. Editing another field does not discard that name.

Custom legacy actions imported through More from the WebView retain descriptions,
icons, enabled state and relative order. Disabled actions are brought over as
disabled rather than skipped. Their workflow still must be supported and present;
the four compiled built-in workflows are now available from the shared catalog;
the built-in literature action retains its editable fields as described below. Malformed or
overlong metadata is listed as held, and imports never overwrite an existing
native action library or modify the source database.

Only one library change is pending in a window. Save, toggle, move and remove are
serialized in the host; an older list load cannot undo a newer mutation in the
UI. A failed save leaves the form available to correct. The form and removal
question retain their existing window-level Escape layers.

Native-window acceptance remains pending: add a request with a Chinese description,
change its icon, save/reopen it, move it and toggle it off/on; check both composer
and selection menus. Confirm a description is absent from prepared prompt text.
Repeat with a review-all workflow and confirm it still waits for approval.
Import enabled and disabled custom legacy actions and verify their metadata and
relative order. Immediately press Escape after opening the editor or removal
question and verify only the topmost layer closes.

Verification: 20 targeted checks passed: 7 host metadata/import/execution checks,
3 GPUI metadata/state/notice checks, 8 contextual-action regressions, the
translation inventory and translation-table consistency check. Host coverage
includes concurrent enable/order changes, rejection before creating a workflow
conversation, presentation metadata excluded from execution, read-only legacy
source bytes and repeated import. Locked Windows GPUI compilation, scoped
formatting and diff whitespace checks passed. Native-window acceptance remains
pending.


## Built-in workflows

Settings → Workflows includes four protected templates shared with the legacy
desktop through host-independent Rust services:

| Template | Native graph |
| --- | --- |
| Literature evidence review | Two independent supporting/challenging literature searches, then a source-based synthesis; three tasks. |
| Roundtable | Two opening perspectives, two cross-reviews and a chair synthesis; five tasks. |
| Data-driven research design | Project-data analysis and literature landscape, followed by an eight-section synthesis with source-task markers; three tasks. |
| Develop computational method | Literature/data/baseline audits, evaluator-contract preparation, a durable local method search, independent finalist verification and a report; seven tasks. |

Instructions, output schemas, capability grants, inherited model/agent budgets
and approval policies are shared with the legacy definitions. The computational
method template keeps Review all and a frozen search contract bounded to 20
candidates, 14,400 wall seconds, 120 evaluator seconds and 5,000,000 cost microunits.
The ordinary native Run/Agents/approval services execute these graphs; the
method-search workflow uses Run as agents and its existing Run review controls.

Built-in templates are always offered, including after all personal templates
are removed. They cannot be changed or deleted. Make an editable copy opens the
existing editor on a separate template; renaming a task keeps its identifier and
contract references. The earlier two editable recipes remain usable by their
saved ids; fresh copies are named Simple literature evidence review and Simple
data-driven research design to distinguish them from the shared compiled graphs.
Existing saved user edits are retained. The compiled catalog does not count
against the personal library limit.

A custom legacy quick action may bind any of the four shared templates when
imported. Such actions keep their description, icon, enabled state and order.
The built-in literature quick action prepares the current conversation, as described below.

Native-window acceptance remains pending: open the library, inspect the four
Built-in rows and their graphs, create and rename a copy, save/reopen it and
confirm the original remains unchanged. Remove a personal copy and verify the
compiled entry remains. Inspect the computational-method graph's contract input
and budgets in Agents/Run review, and verify it awaits approval before execution.
Import a custom action bound to a compiled template and verify its binding and
review behavior. Existing editor/removal overlays retain their Escape stack.


## Research literature from a selection

Select text in a conversation or a supported local/SSH native document preview,
open Quick actions and choose Research literature (文献调研). The current
conversation receives the full selected passage, its source label, a
literature-review skill attachment and a request to verify citations and compare
supporting/conflicting evidence. Existing draft text and attachments remain.
Nothing is sent or run until you press Send. Repeating preparation of the same
passage does not duplicate that prepared block or the skill attachment.

This built-in action is visible only in selection menus. The earlier editable
Research the literature request is still a separate personal starter. In
Settings → Quick actions, rename, enable/disable or reorder the compiled action;
its definition is protected and cannot be removed. Custom actions bound to the
Literature evidence review workflow continue to create reviewed agent workflows.

Import from the legacy desktop keeps the compiled action's saved name, enabled
state and relative order while restoring its fixed metadata and binding. It
leaves the source database unchanged and preserves an existing native library,
including disabled built-in actions. No embedded browser is used.

Native-window acceptance remains pending: prepare a passage with an existing
draft and attachments, verify the quote/provenance and one literature-review
skill, click again and confirm no duplicate preparation, then send explicitly.
Repeat for a local rendered file and an SSH rendered preview. Rename and disable
the action, verify it disappears from selection menus, re-enable and reorder it,
and import a renamed/disabled legacy copy into a fresh native library. Switch
conversations after opening a selection menu and confirm stale selection cannot
be applied. Press Escape immediately after opening the menu/editor and verify
only the topmost existing layer closes. Raw SSH text is covered below; non-text selections remain subject to the
separate viewer parity audit.


Verification: 26 targeted checks passed (12 host persistence/import/execution
checks and 14 GPUI preparation/ownership/Escape/translation checks). The host
checks include actual read-only legacy database import, preserved native edits,
immutable compiled behavior and refusal before conversation creation. Locked
Windows GPUI compilation, scoped formatting and diff whitespace checks passed.
Native-window acceptance remains pending.


## Selecting raw SSH text

In an SSH text preview, select a passage to show Add to chat, Ask aside and
Quick actions. These use the text already loaded, with its SSH host/path as the
source. Quick actions includes Research literature, which prepares the current
conversation and waits for Send. HTML, notebook and CSV source mode use the same
input and actions. The file remains read-only; no SSH write or second read is
performed by selecting/quoting it. Existing truncation notices still apply to
large text previews.

Switching conversation, closing/reopening a preview, or changing source/rendered
mode clears the old input selection without moving keyboard focus. A hidden raw
selection cannot override a visible rendered selection. Read-only conversations
allow aside questions but cannot add to chat or invoke quick actions.

Native-window acceptance remains pending: select Chinese/emoji/multiline text
with the mouse and keyboard, verify exact quoted text and SSH provenance, then
repeat in HTML/notebook/CSV source mode. Deselect and confirm the bar disappears.
Switch source/rendered modes and conversations (including A → B → A), then close
and reopen the same remote file; old selections and callbacks must not apply.
Press Escape immediately after opening Quick actions: only that menu closes,
leaving the remote preview open. Automated checks use in-memory state and fake
host services; they do not contact a real SSH host.

Verification: 19 targeted checks passed (6 document-selection state checks,
10 quick-action regressions, 1 Escape-stack check covering local and remote
previews, 1 SSH provenance/quote regression and the translation inventory).
Locked Windows GPUI compilation, scoped formatting and diff whitespace checks
passed. No native-window or real-SSH acceptance was performed.


## Selecting workbook cells

In local or SSH XLSX/XLSM/XLS/XLSB/ODS previews, drag across cells or Shift-click
the end of a range. Arrow keys move the active cell; Shift+arrows extends the
range, with the selected row/column kept in view. Ctrl/Cmd+A selects the loaded
preview, and Ctrl/Cmd+C or Copy selected cells copies its saved displayed values
as TSV. Empty cells retain their positions, embedded tabs/newlines/quotes are
escaped, merged cells include their whole region and their anchor value once.
Formulas are not recalculated. Copy cell value or formula still copies the active
cell's formula when present; selecting part of its inspector text quotes that
part rather than the whole grid range.

From the local preview's More menu choose Add to chat, Ask aside, Save highlight
or Quick actions. The SSH preview offers quote, aside and Quick actions in its
selection bar. Evidence names the worksheet and range and keeps the file's source
path (including SSH host/path). Research literature prepares the current draft
with its skill attachment and waits for Send. Read-only conversations retain
the existing restrictions. Changing worksheet, reopening the file or changing
conversation discards old evidence and prevents late selection results from
entering the new view.

Range text is prepared in the background; Copy selected cells becomes available
when ready. Only the bounded loaded preview can be selected, not omitted data
beyond its truncation notice. An oversized selection is refused with a message
rather than copied partially (16 MiB output / 3,000,000 cells). Quick actions keep
the existing 6,000-character limit; select a smaller passage if needed.

Native-window acceptance remains pending: select forward/backward across merged
cells and blanks, extend with Shift-click/keys, scroll beyond the viewport, and
copy into a plain text editor. Check formatted numbers, Unicode and multiline
cells, then quote the range and a partial formula. Switch worksheet/conversation
while preparation is pending and ensure old evidence never replaces the new
selection. Repeat on an SSH workbook and confirm its provenance. Press Escape
immediately after opening Quick actions and verify only that menu closes while
the preview stays open. No real SSH host is used by automated tests.

Verification: 31 targeted checks passed (11 workbook range/merge/formula checks,
6 document ownership checks, 10 contextual quick-action regressions, 1 Escape
stack check and 3 translation checks). Locked Windows GPUI compilation, scoped
formatting and diff whitespace checks passed. Native-window and real-SSH
acceptance remain pending.


## Selecting text on PDF pages

In local and SSH PDF previews, drag over the page's text or Shift-click to extend
an existing selection. A selection can span the loaded group of up to twelve
pages. Ctrl/Cmd+A selects that group's text; Ctrl/Cmd+C or Copy selected text
copies it. The local More menu offers Add to chat, Ask aside, Save highlight and
Quick actions; the SSH selection bar offers quote, aside and Quick actions.
Quoted evidence includes page numbers and the original file path. Research
literature prepares the existing draft and skill attachment and waits for Send.
Existing read-only and 6,000-character quick-action limits apply.

The selection layer comes from Rust glyph positions aligned with the native
raster, including PDF crop and rotation. Unicode ligatures stay whole; an existing
invisible OCR text layer is usable. No OCR engine is included, so scanned pages
without text cannot be selected. Undecodable characters and a page exceeding
100,000 glyphs / 1 MiB decoded text show an incomplete-selection notice. Text
follows PDF content order with geometric word/line breaks; complicated multi-
column/tagged reading order may need correction. Non-rectangular clip boundaries
use conservative bounding boxes. The local Show the text view remains available.

Loading another page group, switching text/page mode, changing conversation or
reopening the preview clears old evidence. The file bytes are already in memory;
selection performs no additional local/SSH read. No WebView or additional native
dependency is introduced.

Native-window acceptance remains pending: select forward/backward within lines,
across lines and across pages; test Shift-click and copy/all shortcuts on Windows
and macOS. Resize and scroll the pane, then check that highlights still align
with cropped and rotated pages. Verify Chinese, emoji, ligatures and invisible
OCR text; a scan without text must report the limitation. Exercise quote, aside,
local highlight and Quick actions, including read-only conversations. Switch
page groups, modes and conversations (A → B → A), then reopen the same file and
confirm previous selections cannot be applied. Repeat through an SSH preview
and inspect host/path provenance. Immediately press Escape after opening Quick
actions: only that menu should close, leaving the preview open. Automated checks
use generated PDF bytes and in-memory state, with no real SSH host or network.

Verification: 28 targeted checks passed (9 PDF rendering/selection/translation
checks, 6 document ownership checks, 10 contextual quick-action regressions,
1 Escape-stack check and 2 translation inventory/table checks). Locked Windows
GPUI compilation, scoped formatting and diff whitespace checks passed.
Native-window, macOS and real-SSH acceptance remain pending.


## Quoting scientific source text

For a local FASTA/alignment, molecule or structure preview, choose Show as text,
select a passage and open More to add it to chat, ask aside, save a highlight or
use a quick action. These actions use the selected source text, including its
line breaks and Unicode, without re-reading the file. Returning to Show as
sequences or the molecular drawing prevents hidden source selections from being
used. Existing read-only and quick-action length limits still apply. Colored
sequence grids now support their own selections locally and over SSH (below);
remote molecular/structure files now use the same native model/source switch; their raw text selection bar is active only while source is visible.

Native-window acceptance remains pending: select a passage in each scientific
source view and exercise quote/aside/highlight/Quick actions. Switch back to the
rendered view and verify the actions cannot use the hidden text. A malformed
scientific file that falls back to text must still be selectable. Verify the
existing immediate Escape behavior for the Quick actions menu.

Verification: 8 targeted checks passed (1 source/rendered eligibility matrix and
7 aside quotation/thread regressions). Locked Windows GPUI compilation, scoped
formatting and diff whitespace checks passed. Native-window acceptance remains
pending; no live scientific service or SSH host was used.


## Selecting sequence ranges

Local and SSH FASTA, Clustal and Stockholm previews share a native colored grid.
Drag or Shift-click across residues to select a rectangle. Arrow keys move the
active cell; Shift+arrows extends the range and moves to the next/previous group
of 100 columns when needed. Column-page buttons retain the range, so Shift-click
can extend it on another page. Click a record name to select that row; Ctrl/Cmd+A
selects all loaded rows/columns. Ctrl/Cmd+C or Copy selected FASTA copies the
selected records and columns with their names, original case and gap symbols.
A short record with no bases in that range is omitted, not padded or invented.

The local More menu offers Add to chat, Ask aside, Save highlight and Quick
actions. SSH uses its selection bar. Evidence includes file provenance and
one-based row/column ranges. Column coordinates include alignment gaps; they
are not ungapped residue numbers. Changing conversation, reopening the file or
switching source/grid mode clears the previous selection. Research literature
prepares the draft and waits for Send; read-only restrictions and the 6,000-
character quick-action limit remain in force.

Only the bounded preview (at most 400 rows and 5,000 columns) can be selected.
Invalid residue symbols and files whose source was cut at the read limit remain
in the raw text view, as do empty records or multiple Stockholm documents. FASTA
comments are ignored in the grid, and `?`, `*`, `.` and `-` remain intact. The
source input always retains the original file text that was read.

Native-window acceptance remains pending: use forward/backward mouse selections,
Shift-click, row-name clicks and keyboard selection across column pages; scroll
vertically and resize the pane. Copy Unicode record names, mixed case, gaps and
ragged FASTA records, then verify exact FASTA and quoted row/column labels. Repeat
locally and over SSH and confirm original path provenance. Switch conversations
(A → B → A), files and source/grid mode and verify old evidence cannot be used.
Check malformed/truncated input falls back to source selection. Open Quick
actions and press Escape immediately: only that menu should close. Automated
checks use generated text and in-memory state, with no live SSH/service.

Verification: 28 targeted checks passed (7 sequence parsing/range checks,
6 document ownership checks, 10 contextual quick-action regressions, 1 Escape-
stack check, 1 scientific source-mode check and 3 translation checks). Locked
Windows GPUI compilation, scoped formatting and diff whitespace checks passed.
Native-window, macOS and real-SSH acceptance remain pending.


## Selecting delimited table cells

Local and SSH CSV, TSV and TAB files now use the native selectable grid. Drag or
Shift-click a range, use arrows/Shift+arrows to move/extend, and Ctrl/Cmd+A to
select the loaded table. Ctrl/Cmd+C or Copy selected cells copies TSV with correct
quoting for tabs, multiline cells and double quotes. Row 1 contains the file's
first record (the header); column labels A, B, C and row numbers identify quoted
ranges. The existing 200-data-row / 30-column limit still applies.

Select a cell to inspect its complete value, copy that value, or select part of
its inspector text. Only the visible grid label is shortened; copying and quoting
preserve full text, leading zeros, whitespace and Unicode. Formula-like strings
such as `=1+2` remain literal text and are not evaluated. The local More menu
provides Add to chat, Ask aside, Save highlight and Quick actions; SSH provides
its selection bar and retains host/path provenance. Read-only conversation
restrictions and quick-action length limits remain unchanged.

Show as text keeps the source view available. Switching representation, opening
a different preview or changing conversation clears previous evidence and ignores
late range results. Parsing occurs once per preview, with no second file read.
A file cut at the host's preview limit shows complete records from the available
prefix and a notice; an unterminated last record is omitted. Invalid quoted input
falls back to raw text. Reported table dimensions describe records already read,
not unseen rows beyond the source read limit.

Native-window acceptance remains pending: copy ranges including headers, empty
cells, leading/trailing whitespace, long Unicode and multiline fields. Inspect
and quote a partial cell, then repeat from SSH. Verify `=...` remains literal.
Switch source/table modes and conversations while range preparation is pending
and confirm old evidence cannot reappear. Check a truncated source with a quoted
newline in its last field never exposes that partial record. Open Quick actions
and press Escape immediately: only that menu should close. Automated checks use
in-memory CSV/TSV fixtures and existing ownership/layer state; no real host is
required.

Verification: 38 targeted checks passed (5 delimited/source-mode checks,
12 workbook/table range and inspection checks, 6 document ownership checks,
10 contextual quick-action regressions, 1 Escape-stack check, 3 translation
checks and 1 journey-table regression). Locked Windows GPUI compilation,
scoped formatting and diff whitespace checks passed. Native-window, macOS
and real-SSH acceptance remain pending.


### Automatic selection actions

Settings → General → Selection quick actions controls the automatic action bars
in chat and local/SSH file previews. It defaults on. With it off, text remains
selectable and copyable: right-click to show its actions manually, then Escape
closes just that bar. Local file actions also remain in More. Source and rendered
views use the same conversation/file ownership checks; a different file or view
mode does not reuse the earlier selection.

The preference persists across restarts. Bring over from the WebView desktop
can import an explicit `selection_popup_enabled` boolean from its saved
`appearance_prefs`; malformed/missing values are skipped, and a setting saved in
GPUI always wins. The imported choice applies immediately, even if the import
dialog was closed while the import finished. Appearance and send-key settings have separate import groups; custom CSS stays
unsupported in the native desktop.

Manual acceptance: with English and Chinese UI, select text in chat and in a
local/SSH preview (both source and a native reader). Turn the switch off and
confirm the automatic bar disappears while copy still works. Right-click,
press Escape immediately, and verify only the manual bar closes. Switch files,
conversations and source mode; confirm old selections cannot be quoted. Restart
and repeat an import after a native edit to verify persistence and precedence.

Verification for this selection-preference slice: 31 targeted checks passed
(28 native preference/selection/quick-action/Escape/translation/import-label checks
and 3 host import checks), plus locked GPUI compilation, scoped formatting and
`git diff --check`. Tests used temporary databases and no live SSH or provider.
Native-window acceptance remains pending.


### Importing appearance and the send key

Bring over → Appearance, palettes and fonts imports the saved system/light/dark
choice, both palettes, both font sizes and both font names. Send key imports
Enter or modifier+Enter separately. A group comes only when none of its native
preferences have been saved; re-imports preserve native edits. Invalid or absent
legacy fields are skipped. Font names need to exist on this computer. Custom
CSS is explicitly unsupported and remains only in the old desktop.

Imported preferences apply without restarting. This refresh does not run startup
navigation, override an in-flight native save, or discard an unsaved font-field
draft. The selected font-size range is now 0–30 px; controls render at least 8 px
and code at least 1 px. Reset still selects the bundled size. Older native zero
reset values remain resets; an imported/selected zero is kept separately.

Manual checks: import appearance and send key separately; switch both palettes,
use an installed font and 0/8/24/30 px, reset, and restart. Keep a font draft open
while importing and verify it remains. Preview an import, save a native setting,
then import: that group must be retained here and other chosen groups may come.
Verify the composer uses the imported Enter/modifier+Enter choice without moving
to another conversation. Native-window acceptance is pending.

Verification for appearance/send-key migration: 34 targeted checks passed
(3 shared font-size contract checks, 5 host mapping/transaction/import checks,
3 existing import regressions, and 23 native theme/preference/send-key/selection/
translation/import-label checks). Locked GPUI compilation, scoped formatting
and `git diff --check` passed. Native-window acceptance is still pending.


### Notification sounds and importing notification preferences

General → Which sound now includes Windows notification, instant-message, mail,
reminder and SMS events, plus the system and earlier GPUI message-box sounds.
Choosing one previews it. Playback uses native Windows sound APIs and follows
the system sound scheme and volume; missing/muted aliases stay silent. Banners
are silent so the selected cue is the only sound. macOS and Linux keep their
existing sound choices and system players.

Bring over → Notifications and sounds imports the independent banner switch,
sound switch and known saved tone. Native preferences protect the whole group,
including edits made after previewing the import. Unknown names and file paths
are skipped. A sound saved on another OS uses the current OS default if that
sound is unavailable here. Importing does not preview a sound, change conversation
or require a restart. Explicit earlier GPUI Windows tone choices are retained.

Manual acceptance: verify Windows system notification/mail/reminder/SMS sounds,
including a muted system event; verify sound-only, banner-only and both-off modes
without duplicate playback. Restart and re-import after a native edit. Check
macOS/Linux cues and cross-platform fallback. Native-window/actual OS playback
acceptance remains pending; automated tests only inspect identities and playback
plans and use temporary databases for imports.

Sound preview failures are shown in Settings (for example an unavailable player
or sound event). Background notification failures remain nonfatal. External
macOS/Linux players are reaped off the UI thread. Preview/error-path tests use
fake native and process runners, with no actual sound or notification.

Verification: 30 targeted checks passed (2 shared catalog, 4 notification import,
8 existing import regressions and 16 native playback/preference/translation
checks). Locked GPUI compilation, scoped formatting and `git diff --check` passed.
Native-window and actual OS playback/delivery acceptance remain pending.


### Opening a project and importing its resume preference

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

The menu bar has the app menu (About Wisp Science, Settings… with
Cmd/Ctrl+, and Quit; on macOS also Services, Hide Wisp Science (Cmd+H),
Hide Others and Show All), File (New Window), Edit (Undo, Redo, Cut,
Copy, Paste, Select All: the text fields' own actions, known to macOS as
its standard editing commands, so they act on the field with focus and
are greyed out elsewhere), Window (Minimize, Cmd+M on macOS, and Zoom)
and Help (Documentation, Known problems). About shows the version in a
system alert. There is no Close Window item yet: closing goes through the
window's own button, which keeps the guard for unsaved script edits.
Every entry follows the chosen language at startup, after a change and
after a supported history import; actions and keyboard shortcuts stay the
same. The menu model is shared across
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


### Native share pictures and static HTML

Sharing now includes embedded and project-relative PNG/JPEG/GIF/SVG/WebP/BMP
figures from the selected assistant messages. The shared Rust service prepares
those figures after keyword masking, using the project that opened the dialog.
Changing projects or editing the current selection while the save picker is open
cannot change the accepted export's snapshot. User and thinking messages remain
literal. Preparation reads no unselected message and never rereads conversation
history. Repeated file references share their prepared payload.

Long PNG and paged ZIP exports draw whole pictures with alpha-aware scaling;
animated GIFs contribute their first frame. Static HTML paragraphs, marks,
headings, lists, quotes, tables and figures use the GPUI HTML reader's native AST.
HTML exports embed their image payloads, retain GIF frame timing/repeat counts,
and keep native formula SVGs, so these figures need no network access when opened.
An export includes notices for missing, refused or unsupported pictures.

Resource loading retains the original local project's permitted files and
embedded data. The later file-reference extension below also accepts absolute
paths inside that project and explicit saved-host `ssh://` references. The HTTP
follow-up below adds network pictures; implicit remote-context paths remain
follow-up work. File reads retain
the preview service's 64-attempt, 32 MiB aggregate and
30-second bounds; decoded figures retain the 64-image / 16-million-frame-pixel
budget. HTML's final file remains capped at 16 MiB; PNG/ZIP keep their existing
pixel/page limits. No source script, stylesheet, iframe or executable link runs.

PNG uses native document layout. Later changes below preserve HTML image dimensions,
unsigned ordered-list starts and table spans/alignment in the native export tree.
Broader CSS and remaining native layout gaps stay tracked without being classified
as requiring a WebView. Native-window/macOS/Linux acceptance is
also pending. Manual acceptance should compare both themes and 320/840-pixel
exports with inline/block images, a GIF, HTML tables, formulas and missing files;
check redaction and the final line, and repeat after switching projects while the
save picker is open. Open the saved HTML offline to check animation and figures.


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


### Native molecular 3D preview

Local and SSH MOL/SDF V2000/V3000, MOL2, PDB, mmCIF/CIF and SMILES previews now use
shared Rust geometry and native depth rendering. Full first-model polymer atoms
are retained, including side chains, ligands and ions. Connected polymers open
with ribbons over the full model; Backbone switches to a chain-coloured trace
without replacing the full model. Native spheres and bond
capsules have real per-pixel occlusion. Explicit double/triple/aromatic bond
orders remain visible. SMILES is drawn from its existing planar coordinates,
without generating a 3D conformer.

Multi-record MOL2 files keep the first molecule's name, coordinates and
record-local bonds, and display the record count. Later molecules cannot replace
earlier atom IDs or overlap the selected model. Duplicate atom IDs, missing
bond endpoints and malformed atom/bond rows in that model are refused.

Drag to rotate, use the wheel or +/− to zoom, Shift-drag to pan, and click the
percentage to restore the fitted view. Camera movement keeps the model's scale
stable while rotating. Show as text uses the existing selectable source, including
copy/quote/aside actions. The source and model belong to the preview that opened
them. Slow parsing/rendering cannot install pixels in a different preview.
Incomplete files are refused rather than drawing a partial model as complete.

The parser is bounded to 32 MiB source, 50,000 atoms, 500,000 bonds and five million
bond candidates; the existing 300-atom SMILES layout bound remains. Native frames
allow 2,048-pixel edges, two megapixels and 32 million fragment attempts. Oversized
or excessively dense views report an error and can be zoomed out or switched to
backbone. Parsing and rendering run on workers with coalesced requests. No WebView,
WebGL context, browser script or online conversion is introduced.

Extended V3000 topology, complete stereochemical 2D depiction and
native-window/macOS/Linux/real-SSH verification remain open. Native polymer
cartoons are described below.
The legacy distance-based bond heuristic is preserved; inferred edges are a
preview convenience, not chemical bond-order analysis. Actual large-model
performance and pointer/DPI behavior still need native acceptance.

Verification on Windows (2026-12-05): 30 targeted tests passed — 23 shared
molecular parser/depth-renderer tests, four native reader/label tests, one
scientific source-selection regression and two translation-table checks.
`cargo check --manifest-path apps/gpui/Cargo.toml --locked` passed after the
MOL2 record-boundary fix. Scoped Rust formatting and `git diff --check` passed.
Two pure-render PNG fixtures (full model and backbone) were visually inspected;
no native-window, real SSH or cross-platform acceptance is claimed. No new
dependency, WebView, JavaScript renderer or browser host was added.

### Native V3000 MOL/SDF preview

Local and SSH molecular previews now read ordinary V3000 connection tables in
`.mol` and `.sdf` files, including files above the old 999-atom/bond field limit.
Names, the first molecule's coordinates, explicit bond orders and the SD record
count feed the native reader. The first model is independent of later molecules
with reused atom numbers. Rotation, zoom, pan, fit and source switching use the
same GPUI reader as other molecular formats.

Chemical and stereo annotations that are not drawn are called out above the
image; Show as text preserves access to the source. An unannotated model has no
such notice. The renderer uses the file's coordinates and does not generate 3D
geometry or assign stereochemistry. Truncated, malformed and over-limit input
is refused instead of drawing a partial model. The [parity ledger](gpui-parity.md#native-v3000-molecular-input)
records syntax, bounds, supported annotations and remaining native format work.

Subsequent follow-ups below cover chemical labels, element-list queries,
R-group usage sites, directed coordinate bonds and alternative-order query bonds.
Ring/chain query constraints and single-atom link-node ranges are also retained
and drawn. Sgroups, R-group definitions, templates, general multi-atom link
groups and 3D constraints
remain unsupported. The source remains available when a drawing is unsupported.
No WebView or browser renderer was added. Actual window, macOS/Linux and real
SSH acceptance is still pending.

Verification on Windows (2026-12-05): 42 targeted tests passed — 33 shared
molecular parser/renderer tests (including ten V3000 cases), six native
reader/label tests, one scientific source-selection regression and two
translation checks. The final GPUI `cargo check --locked` passed, as did scoped
Rust formatting and `git diff --check`. The authored fixture is at
`crates/wisp-app/tests/fixtures/molecules/acetate-v3000.mol`. The checks use pure
models and the native CPU renderer; they do not claim actual-window, live SSH
or macOS/Linux acceptance.

### Native polymer cartoon view

Protein and nucleic-acid previews now include native smooth ribbons. Connected
polymers open with Cartoon + atoms, preserving every retained side chain,
ligand and ion. All atoms and Backbone are separate choices. Switching views
keeps the same camera; rotation, zoom, pan, reset and Show as text still work
for local and fetched SSH files.

Protein helices use ribbons, sheets have arrowheads, and unassigned regions
use coils. Nucleic strands use their phosphate/C4' backbone with base direction
guides. Colours follow each continuous strand. Ribbons, spheres and sticks
occlude each other through the same native depth buffer. Chain/TER breaks,
missing residues and excessive distances do not acquire interpolated links.

The text above a cartoon identifies whether its secondary structure came from
PDB/mmCIF annotations, a backbone-contact estimate, or no available assignment.
A contact estimate is for display, not a scientific secondary-structure
analysis. File annotations take priority; insertion codes and mmCIF author and
label identifiers are preserved. Inputs and rendering work remain bounded,
and dense views can use Backbone. The [parity ledger](gpui-parity.md#native-secondary-structure-cartoons)
records the parsing and geometry limits.

The authored `crates/wisp-app/tests/fixtures/molecules/cartoon.pdb` fixture
contains a helix, sheet and nucleic strand. Native-window/DPI/macOS/Linux/real-SSH
acceptance and large-real-structure performance remain open. The feature uses
shared Rust parsing and CPU geometry with GPUI input/image upload; it adds no
embedded browser or WebView dependency.

Verification on Windows (2026-12-05): 54 targeted tests passed — 43 shared
molecular parser/renderer tests, eight native reader/label tests, one scientific
source-selection regression and two translation checks. The final GPUI
`cargo check --locked`, scoped Rust formatting and `git diff --check` passed.
Two CPU-rendered PNG views of the authored cartoon fixture were visually
inspected. Actual-window, real SSH and macOS/Linux acceptance remains pending.

### Native small-molecule chemical diagrams

Planar MOL/SDF and SMILES files now open in Chemical diagram. It displays atom
symbols, absolute isotopes, charges, explicit bracket hydrogens, radicals and
mapping numbers. Explicit CTfile bond marks appear as solid/hashed wedges,
wavy bonds or crossed double bonds. Drag pans the diagram; wheel and buttons
zoom. All atoms switches to the existing spatial viewer. Both modes keep their
source, camera state and background render ownership for local and SSH files.

The diagram uses supplied MOL/SDF coordinates or the native SMILES layout. It
now derives ordinary implicit hydrogen labels as described below, without
inventing a new stereochemical arrangement. Remaining query/stereo information
is called out above it, and All atoms restores notices
for chemical labels absent from that view. Source mode retains the full input.
The follow-ups below add SMILES chirality, validated aromatic CTfile hydrogen
counts, generated 2D coordinates, enhanced stereo groups and verified
square-planar configurations. Directed coordinate bonds are also supported.
Incomplete non-tetrahedral depiction and complete query/topology support
remain native migration work.

The diagram is limited to 2,000 atoms/6,000 bonds and complete planar coordinates.
Larger or non-planar structures keep the spatial view; unsupported or malformed
files keep source and a refusal. Protein/nucleic previews still default to
cartoons. No embedded browser or new dependency was added. See the
[parity ledger](gpui-parity.md#native-chemical-diagrams-and-source-labels) for
format rules, source isolation, limits and acceptance steps. The authored
`crates/wisp-app/tests/fixtures/molecules/labels-v2000.mol` demonstrates isotope,
charge, radical, mapping and all four bond marks. Native-window, real SSH and
macOS/Linux acceptance remains pending.

Verification of the chemical-diagram follow-up on Windows (2026-12-05): 67
targeted tests passed — 54 shared molecular tests, ten native reader/label tests,
one scientific source-selection regression and two translation checks. Final
GPUI `cargo check --locked`, shared compilation without the `svg` feature,
scoped Rust formatting and `git diff --check` passed. Two pure-render PNGs were
visually inspected. Actual-window and cross-platform acceptance is still open.

### Hydrogen labels in native chemical diagrams

Ordinary molecules now show implied hydrogens, for example CH3–CH2–OH for
SMILES ethanol. Explicit bracket H counts take priority; already drawn H atoms
are counted through their bonds. MOL/SDF uses default valences adjusted for
charge/radicals or an explicit total valence. Aromatic SMILES keeps pyridine
`n` distinct from pyrrole `[nH]`. Counts label the existing geometry rather than
adding spatial atoms or changing the molecule's bonds.

The caption identifies unresolved counts and omits those H labels. Query
hydrogen constraints, inconsistent valences and ambiguous aromatic CTfile
heteroatoms are not silently interpreted as a definite hydrogenation. All atoms
keeps its omitted-label notices. The [parity ledger](gpui-parity.md#native-implicit-hydrogen-labels)
records format rules, bounds and remaining chemistry work. The feature uses
shared Rust models and native rendering for local and SSH previews, without
a WebView or an external chemistry runtime. Actual-window and cross-platform
acceptance remains pending.

The optional native chemistry engine now resolves missing H counts in valid
aromatic MOL/SDF input, including pyridine, furan, thiophene and protonated
pyridine with a specified valence. It verifies atom and bond identity before
adding labels, preserves original coordinates and avoids counting a separate
hydrogen atom twice. Queries, invalid/ambiguous aromatic rings and oversized
inputs keep their omission notice. See
[aromatic CTfile counts](gpui-parity.md#native-aromatic-ctfile-hydrogen-counts)
for bounds, the labelled pyridinium fixture and acceptance steps.

V3000 and CXSMILES enhanced stereo groups now retain their source membership
and numbers in the shared native model. Diagrams label the member atoms with
ABS, ANDn or ORn, and a bilingual caption explains specified configuration,
mixture and unknown-configuration semantics. Group data survives native layout
generation; missing member configurations retain an omission notice. Other
CX extensions and conflicting membership fall back to source text. See
[enhanced stereochemistry](gpui-parity.md#native-enhanced-stereochemistry)
for supported grammar, bounds, fixtures and remaining acceptance work.

Square-planar SMILES configurations and perceived 3D CTfile centres now have
their full explicit-ligand arrangement checked before the preview claims that
stereochemistry is drawn. A bilingual caption identifies the verified centres;
All atoms retains its omitted-stereo notice. Implicit/missing ligands and other
non-tetrahedral classes retain their notice. See
[square-planar stereochemistry](gpui-parity.md#native-square-planar-stereochemistry)
for the reference comparison, fixtures and precise limitations.

Native molecule previews now accept SMILES arrow bonds and V2000/V3000 type-9
coordinate bonds. Both diagrams and spatial views show donor-to-acceptor
arrows, hydrogen labels use the two endpoints' different valence contributions,
and square-planar coordinate complexes retain cis/trans arrangements. Invalid
or contradictory direction declarations fall back to source text. The
[coordinate-bond follow-up](gpui-parity.md#native-coordinate-bonds) records
format boundaries, source fixtures and manual acceptance steps.

The coordinate-bond follow-up passed 109 shared molecular tests, 18 GPUI
reader/notice tests and two translation checks on Windows (2026-12-05), plus
seven default headless and eight SVG-only dative checks. Diagram/spatial PNGs
were inspected; locked GPUI compilation and scoped formatting/diff checks
passed. Actual-window and cross-platform acceptance remains pending.

CXSMILES `C:donor.bond` annotations now use the same native coordinate-bond
path. Source bond indices include ring closures; malformed references and
conflicting donors keep source-text fallback. Mixed enhanced-stereo fields,
hydrogen labels, first-record names and square-planar arrangements are retained.
The [CX coordinate-bond follow-up](gpui-parity.md#native-cxsmiles-coordinate-bonds)
records bounds, remaining unsupported CX fields and the local/SSH fixture.

The CX coordinate-bond follow-up passed 114 shared molecular, 19 GPUI reader/notice
and 15 default-headless SMILES tests on Windows (2026-12-05). Native CX and
explicit-arrow diagrams/spatial PNGs match at narrow/wide sizes; images were
inspected. Locked GPUI compilation and scoped formatting/diff checks passed.
Actual-window and cross-platform acceptance remains pending.

CXSMILES atomic coordinate blocks now retain the first source conformer and
zero defaults. Usable 2D drawings keep their supplied orientation and native
stereo marks. 3D/collapsed input gets a separate chemical diagram while All
atoms keeps the original geometry. Conflicting or collinear double-bond stereo
keeps its omission notice. The [atomic-coordinate follow-up](gpui-parity.md#native-cxsmiles-atomic-coordinates)
records supported fields, bounds, fixtures and local/SSH manual acceptance.

The atomic-coordinate follow-up passed 121 shared molecular, 20 GPUI
reader/notice and 18 default-headless SMILES tests on Windows (2026-12-05).
Native diagram/spatial PNGs were inspected; locked GPUI compilation and scoped
formatting/diff checks passed. Actual-window, real-SSH and cross-platform
acceptance remains pending.

CXSMILES custom atom labels now render natively, with sub/superscripts and
escaped text, while preserving the underlying chemical data and geometry.
Atom values remain source metadata with an omission notice, matching the
legacy default drawing. The [atom-label follow-up](gpui-parity.md#native-cxsmiles-atom-labels)
documents character escapes, bounds, reserved semantic labels and manual
local/SSH acceptance. No WebView is introduced.

The atom-label follow-up passed 128 shared molecular, 21 GPUI reader/notice,
21 default-headless SMILES, six SVG-only label and two translation checks on
Windows (2026-12-05). Narrow/wide native PNGs were inspected; locked GPUI
compilation and scoped formatting/diff checks passed. Actual-window and
cross-platform acceptance remains pending.

V2000 atom alias/value records now retain their metadata without blocking
native MOL/SDF previews. They leave the chemical drawing unchanged, matching
the legacy default renderer, and retain the omission notice and source-text
view. Alias payloads that spell `M  END` no longer truncate native layout input.
The [V2000 metadata follow-up](gpui-parity.md#native-v2000-atom-metadata)
documents limits, record boundaries and local/SSH manual acceptance. No WebView
is introduced; query types and S-group topology remain native gaps. On Windows
(2026-12-05), 134 shared molecular, 22 GPUI reader/notice, eight default-headless
V2000 and four SVG-only metadata tests passed. Locked GPUI compilation and
scoped formatting/diff checks passed; actual-window acceptance remains pending.

MOL/SDF previews now retain the basic `*`, `A`, `Q` and unnumbered `R` query
symbols with their distinct native labels and unknown hydrogen counts.
Separate query layouts keep the original 3D geometry and source predicates;
ordinary SMILES wildcards now also pass native layout and stereo projection.
The [wildcard/query follow-up](gpui-parity.md#native-wildcard-and-query-atoms)
records supported equivalents, limits, omission notices and manual local/SSH
acceptance. Element-list queries are covered below; R-group definitions and
extended topology remain source-text gaps. No embedded browser is used.

Numbered `R#`/`R7`-style sites now have native chemical labels too. V2000 RGP
and V3000 RGROUPS records retain their usage numbers, including multiple members.
Numbers appear as subscripts and stay separate from isotope masses; unknown
hydrogen counts and the original 3D view are preserved. Generated diagrams retain
the full source membership list even when the chemistry library writes only
its last member. See [R-group usage labels](gpui-parity.md#native-r-group-usage-labels)
for bounds, native-library normalization and manual acceptance. Substituent
definitions and R-group logic still fall back to source text.

Native MOL/SDF previews also display allowed-element lists (`[C,N]`) and excluded
lists (`NOT [N,O]`). V2000 old lists and `M ALS` records and V3000 bracket lists
retain their members and exclusion. List sites keep unknown hydrogen counts and
remain distinct from concrete elements, including single-member lists. Generated
diagrams validate the same membership before accepting coordinates; All atoms
preserves original spatial geometry. See [element-list queries](gpui-parity.md#native-element-list-queries)
for bounds, unsupported query features and manual local/SSH acceptance steps.

The element-list follow-up passed 192 targeted checks on Windows (2026-12-05),
GPUI locked compilation and scoped formatting/diff checks. CPU PNGs were
inspected at 320 and 640 pixels. Native-window, real-SSH and macOS/Linux
acceptance remain pending.

MOL/SDF query bonds now have native depictions in both the chemical diagram and
All atoms. Grey split lines show single/double/aromatic alternatives; a fully
dashed grey line means any order. Both views include a translated legend.
The original query types and spatial coordinates are retained, and generated
diagrams must preserve each predicate. Query endpoints keep unresolved hydrogen
counts while unaffected atoms resolve normally. See [query-bond alternatives](gpui-parity.md#native-query-bond-alternatives)
for remaining query features and manual acceptance steps.

The query-bond follow-up passed 203 targeted checks on Windows (2026-12-05),
GPUI locked compilation and scoped formatting/diff checks. Diagram and spatial
PNGs were inspected at 320 and 640 pixels; actual-window and cross-platform
acceptance remain pending.

Ring/chain bond constraints now appear in both native views: a small hexagon
marks a ring-bond query and linked circles mark a chain-bond query. The translated
legend distinguishes these from actual molecular connectivity. Source edges,
orders and spatial coordinates are preserved, including combined order/topology
queries that need generated diagrams. See [ring and chain constraints](gpui-parity.md#native-ring-and-chain-bond-constraints)
for validation boundaries and pending manual acceptance.

The ring/chain follow-up passed 211 targeted checks on Windows (2026-12-05),
GPUI locked compilation and scoped formatting/diff checks. Native diagram and
spatial PNGs were inspected at 320 and 640 pixels. Native-window, real-SSH
and macOS/Linux acceptance remain pending.

V3000 hydrogen bonds now render as blue dots in both native views, with a
translated legend. The default, `HBOND1` and `HBOND2` display options retain their
source metadata and share the same depiction. Hydrogen bonds do not consume
covalent valence or close aromatic rings; generated diagrams retain their exact
types while All atoms preserves source geometry. See [native hydrogen bonds](gpui-parity.md#native-hydrogen-bonds)
for format boundaries, remaining gaps and manual local/SSH acceptance steps.

The hydrogen-bond follow-up passed 220 targeted checks on Windows (2026-12-05),
GPUI locked compilation, scoped formatting/diff checks and the no-WebView
dependency check. Diagram/spatial PNGs were inspected at 320 and 640 pixels.
Native-window, real-SSH and macOS/Linux acceptance remain pending.

V3000 multiple bond endpoints now render in both native views. Solid teal guides
and endpoint markers identify `ATTACH=ALL`; dashed amber guides identify
`ATTACH=ANY`. The diagram prints the mode, and both views have a translated
legend. These annotations preserve the original carrier bond, endpoint set and
spatial geometry without adding chemical edges. Generated diagrams validate
the complete groups after normalizing sparse endpoint IDs for the native
writer. Ambiguous hydrogen counts remain visibly unresolved. See
[multiple bond endpoints](gpui-parity.md#native-multiple-bond-endpoints) for bounds,
unsupported forms and manual local/SSH acceptance steps.

The multiple-endpoint follow-up passed 233 targeted checks on Windows
(2026-12-05), GPUI locked compilation, scoped formatting/diff checks and the
no-WebView dependency check. Source/generated PNGs were inspected at 320 and
640 pixels; native-window, real-SSH and macOS/Linux acceptance remain pending.

V2000/V3000 link nodes now show purple boundary brackets and repeat ranges in
both native views, with a translated legend. The preview displays one source
copy and preserves its atoms, bonds, hydrogen counts and original spatial
coordinates. Generated layouts retain all link records, including multiple
V2000 LIN rows; long range labels no longer hide neighbouring chemical bonds.
The [link-node ledger](gpui-parity.md#native-link-node-repeat-annotations) records
supported single-atom boundaries, bounds, unsupported general repeat-group
forms, and pending manual local/SSH acceptance. Attachment sites are covered below.

The link-node follow-up passed 244 targeted checks on Windows (2026-12-05),
GPUI locked compilation, scoped formatting/diff checks and native/headless
dependency-boundary checks.
Source/generated and long-range diagram/spatial PNGs were inspected at 320 and
640 pixels; native-window, real-SSH and macOS/Linux acceptance remain pending.

V2000/V3000 R-group attachment points now have native labels in both views:
rose AP1/AP2/AP1,2 in Chemical diagram, and numbered rose circles in All atoms.
The translated legend distinguishes these annotations from actual bonds.
Generated layouts retain every site and preserve the source spatial geometry;
unresolved hydrogen counts at open sites remain explicitly omitted. See the
[attachment-point ledger](gpui-parity.md#native-r-group-attachment-points) for
format differences, bounds, remaining full-R-group/template gaps and
manual local/SSH acceptance steps.

The attachment-point follow-up passed 258 targeted checks on Windows
(2026-12-05), GPUI locked compilation, scoped formatting/diff checks and native/headless dependency-
boundary checks. Source/generated diagram/spatial PNGs were inspected at 320
and 640 pixels. Native-window, real-SSH and macOS/Linux acceptance remain open.

Explicit R-group attachment ordering now renders natively. V2000 `M  AAL`
and numeric V3000 `ATTCHORD` map each neighbour to a member attachment site,
shown as rose AP labels beside bonds or boxed numbers in All atoms. These
numbers do not change chemical bond order; the translated legend makes that
distinction explicit. Generated layouts retain all mappings while source
geometry remains available. See the [attachment-order ledger](gpui-parity.md#native-r-group-attachment-ordering)
for bounds, remaining full-R-group/template gaps and manual local/SSH checks.

The wildcard/query follow-up passed 141 shared molecular, 23 GPUI reader/notice,
three default-headless and four SVG-only query tests on Windows (2026-12-05).
Narrow/wide native PNGs were inspected. Locked GPUI compilation, scoped
formatting/diff checks and native/headless dependency-boundary checks passed.
Native-window, real-SSH and cross-platform acceptance remains pending.

The square-planar follow-up passed 99 shared molecular tests, 17 GPUI
reader/notice tests, two translation checks and ten default headless SMILES
tests on Windows (2026-12-05). The three SP configurations were inspected in
native PNGs at narrow/wide sizes. Locked GPUI compilation and scoped
formatting/diff checks passed; actual-window acceptance remains pending.

The enhanced-stereo follow-up passed 93 shared molecular tests, 16 GPUI
reader/notice tests, three translation checks and seven default headless
tests on Windows (2026-12-05). Native PNGs were inspected at narrow and wide
preview sizes; locked GPUI compilation and scoped formatting/diff checks
passed. Actual-window and cross-platform acceptance remains pending.

Verification of the aromatic-count follow-up on Windows (2026-12-05): 83 shared
molecular tests, 15 GPUI reader/notice tests and seven default headless tests
passed. The narrow and wide native PNG samples were visually inspected. GPUI
locked compilation and scoped formatting/diff checks passed; no real remote
host, chemistry subprocess or app window was used.

Verification on Windows (2026-12-05): 77 targeted tests passed (62 shared
molecular tests, twelve native reader/label tests, one source-selection check
and two translation checks), plus seven pure hydrogen tests without `svg`.
Final GPUI and shared no-SVG compilation, scoped Rust formatting and
`git diff --check` passed. Native CPU PNGs of ethanol and pyrrole were visually
inspected; actual-window and cross-platform acceptance is not claimed.

### Native SMILES stereo and chemical layout

SMILES previews now generate two-dimensional chemical layouts with a native
Rust engine. Tetrahedral stereocentres use solid/hashed wedges; `/` and `\`
alkene specifications determine the substituents' relative sides. Fused rings
also use the chemical layout. Existing GPUI diagram controls and the complete
source remain available, with explicit H atoms, isotopes, charge, mapping and
the first record's identity preserved.

If chemical validation or layout fails, the preview says it is approximate.
Unsupported non-tetrahedral stereo retains its omission notice; switching to
All atoms restores the source-stereo notice. No embedded browser or external
chemistry runtime is introduced. The optional native dependency is enabled
by GPUI, with licenses included in packaging; default headless builds remain
independent. See [the parity ledger](gpui-parity.md#native-smiles-stereochemical-layout)
for bounds, validation and remaining chemistry-format work.

Verification on Windows (2026-12-05): 85 targeted molecular/native/source/
translation tests and six default-headless SMILES tests passed. Final GPUI
`cargo check --locked`, headless compilation and dependency isolation, scoped
formatting and diff checks passed. Four native CPU PNGs were visually inspected;
actual-window and macOS/Linux acceptance remains pending.

### MOL/SDF diagrams alongside original coordinates

Three-dimensional or missing-coordinate MOL/SDF files now have a generated
native Chemical diagram as well as All atoms. The latter keeps the original
file coordinates and bond orders. The caption identifies the generated view;
existing usable two-dimensional source layouts are preserved. If native
generation fails or exceeds the preview limits, the file remains visible in
its original coordinates with an explicit notice and Show as text.

V2000 relative isotope fields now show absolute mass labels using the most
common isotope as reference, with M ISO overrides respected. This avoids
confusing average atomic weights with isotope mass numbers. These additions
use the existing optional Rust chemistry library and native drawing pipeline,
with the same local/SSH reader. See the [parity ledger](gpui-parity.md#native-ctfile-isotopes-and-generated-diagrams)
for bounded input rules, preserved metadata and remaining query/stereo gaps.

Verification on Windows (2026-12-05): 94 targeted molecular/native/source/
translation tests and 60 default-headless molecular regressions passed. Final
shared and GPUI locked compilation, dependency isolation, scoped formatting
and diff checks passed. Generated 2D and original 3D CPU PNGs were visually
inspected; actual-window and cross-platform acceptance remains pending.

### Preserve procedure numbering

Native Markdown and HTML readers now keep ordered-list starts, including zero
and independent nested sequences. Nested markers stay decimal, matching the
legacy desktop. Raw HTML lists keep those same numbers when shared as long or
paged PNGs; HTML exports already retained them. Large unsigned counters continue
without wrapping. This applies to the transcript and document surfaces using
the shared reader, without adding a WebView. The later signed-counter extension
adds negative/reversed HTML counters and per-item values. CSS counter styles
remain outside the native list contract.
See [the parity ledger](gpui-parity.md#native-ordered-list-numbering) for checks
and remaining acceptance.

Verification on Windows (2026-12-05): three pure reader/prefix tests and 49
share regressions passed, along with final GPUI locked compilation and scoped
formatting/diff checks. CPU PNGs were visually inspected, with identical decoded
pixels for equivalent HTML/Markdown procedures. Actual-window acceptance remains
pending.

### Keep image sizes in shared PNGs

HTML images now retain their individual widths and heights in long and paged
PNG shares. Reusing a picture at two sizes keeps both choices. Pixel sizes and
percentage widths work in paragraphs, lists and table cells; specifying one
axis preserves the image's aspect ratio. Oversized pictures fit wholly inside
the page/cell, and invalid sizes retain the intrinsic-size fallback. GIFs still
use their first frame in PNG and remain animated in HTML exports.

This uses the existing native reader and prepared images, with no WebView or
external renderer. Percentage heights stay auto in content-height flow; user
CSS and automatic external image loading remain unsupported. See the
[parity ledger](gpui-parity.md#native-html-image-dimensions-in-shared-pngs) for
bounds, verification and manual acceptance.

Verification on Windows (2026-12-05): 57 targeted projection/share tests passed,
as did final GPUI locked compilation and scoped formatting/diff checks. Pixel
area comparisons and visual inspection of a long PNG plus its three numbered
pages confirmed per-image sizing and complete cross-page retention. Native-window
and cross-platform acceptance remains pending.

### Native merged HTML tables

HTML documents, notebook HTML and static HTML in the transcript now retain
cell alignment, merged row/column regions, header cells, captions and separate
row groups through the native reader. PNG shares use the same cell placement,
including images sized relative to a merged region. A long merged group splits
at complete content lines when paged; text and pictures are neither cropped nor
duplicated, and cell borders retain the merged structure.

The native reader uses GPUI grid layout. Export keeps table/image metadata in
a typed tree beside Markdown semantics; no WebView or browser service is used.
Overlapping or oversized tables fail explicitly, and raw source remains
available. See [the parity ledger](gpui-parity.md#native-html-table-alignment-and-merged-cells)
for bounds, remaining HTML-layout gaps and manual acceptance.

Verification on Windows (2026-12-05): 85 targeted parser, projection, placement,
sanitizer and share tests passed, along with final GPUI locked compilation.
Generated PNGs at narrow/wide widths and narrow continuation/footer pages were
visually inspected. Explicit HTML line breaks now survive in table cells and
inline paragraphs. Actual-window and cross-platform acceptance remains pending.

### Keep image dimensions in native readers

Native HTML and embedded HTML images now honor their height as well as width.
One specified pixel axis keeps the original ratio; both axes keep the requested
rectangle. Percentage widths and narrow paragraphs/table cells resolve before
the final image height, avoiding a stale blank area below the picture. These
rules are shared with PNG export. Percentage heights remain auto, invalid sizes
fall back to intrinsic sizing, and loading/animation/links retain GPUI's existing
image control and attachment cache. No WebView is introduced. See the
[parity ledger](gpui-parity.md#native-reader-image-dimensions) for bounds and
manual acceptance; actual-window and cross-platform checks remain pending.

Verification on Windows (2026-12-05): 65 targeted sizing/share tests and final
GPUI locked compilation passed, along with scoped formatting/diff checks.
The long and paged PNG sizing artifacts were visually inspected. This verifies
the shared geometry and CPU export; native-window interaction remains pending.

### Share project and SSH file pictures

Sharing now includes pictures named by absolute paths or `file:///` URLs inside
the captured project, as well as explicit `ssh://alias/path` and
`ssh://alias/~/path` references to saved SSH hosts. The export prepares bounded
pixels through the same native services as document previews, then embeds them
in HTML, long PNG or paged PNG. Repeated spellings such as a Windows drive path
and its file URL share one prepared resource. Source messages remain unchanged.

Only selected, redacted assistant rows can request pictures. User/thinking text
and code remain literal. Local paths must resolve inside the original project;
SSH aliases use saved host settings and the existing readiness/discarded-path
checks. A missing, refused, cancelled or incomplete picture keeps alternative
text and a notice. No SSH file is staged into the project. The HTTP follow-up
below also supports network pictures. Implicit remote-context paths and
outside-project/UNC local paths are not enabled.
The shared byte/image/pixel/time limits remain in force, with no WebView or new
dependency. See [the parity ledger](gpui-parity.md#native-share-file-image-references)
for checks and native/real-host acceptance steps.

Generated warnings and format notices are now labelled “Export notes” / “导出说明”
in HTML and PNG, separately from selected model thinking. They remain plain text,
and the standard preparation notices follow the app's English/Chinese language.

Verification on Windows (2026-12-05): 93 related shared-service, host/IO, GPUI
share and translation checks passed, plus final GPUI locked compilation and
scoped formatting/diff checks. Fake SSH responses and temporary local projects
covered the file reads. Native PNG pixel areas and visual inspection confirmed
both figures and separately attributed export notes. Native-window, real-host
and cross-platform acceptance remains pending.


### Share HTTP and HTTPS pictures

Selected assistant pictures with HTTP(S) URLs can now be included in HTML,
long PNG and paged PNG exports. Wisp downloads them through the connector network
route, prepares bounded native image data, and embeds it in the saved file.
Signed URL parameters and extensionless image endpoints work; repeated URLs
share one read. User/thinking text and code stay literal, and source messages
are unchanged. Failed, cancelled, partial or oversized downloads keep their
alternative text and an export note.

The fetcher follows up to five validated redirects, shares the existing export
byte/image/pixel/time limits, and sends no browser cookies or provider credentials.
Pictures requiring browser login or blob URLs remain unsupported. The file and
notebook preview policies are unchanged. See [the parity ledger](gpui-parity.md#native-share-http-image-references)
for bounds, offline test coverage and remaining native-window acceptance steps.


Verification on Windows (2026-12-05): 95 related preparation, mock HTTP, host,
native-export and translation checks passed, plus final GPUI locked compilation
and scoped formatting/diff checks. Native PNG artifacts were visually inspected.
Tests used injected HTTP responses without contacting websites or providers.
Actual-window and macOS/Linux acceptance remain pending.

### Preserve signed and descending list numbers

Native HTML lists now keep negative starts, reversed numbering and `li value`
resets in the reader, copied list text, saved HTML and long/paged PNG shares.
Nested lists count independently; empty items retain their number. A reversed
list without a valid start begins at its own item count. Markdown and task-list
behavior is unchanged. Shared native parsing and typed export metadata carry
these semantics without a WebView. CSS counter styles remain outside this change.
See [the parity ledger](gpui-parity.md#native-signed-html-list-counters) for bounds
and acceptance steps.

The source audit also distinguishes a proposed enhancement from legacy parity:
the WebView share functions do not resolve paths through the conversation's
current SSH/WSL context. Native sharing supports explicit saved-host references;
automatically inferring remote ownership remains a separate product follow-up.

Verification on Windows (2026-12-05): 92 related shared-sanitizer, native-reader
and share-export checks passed, plus final GPUI locked compilation and scoped
formatting/diff checks. Long and paged PNG artifacts were visually inspected.
Native-window and cross-platform acceptance remain pending.

### MCP program working folders

Settings → Connections → Program now includes an optional Working folder.
Enter the path literally, without quotes around spaces. Relative paths resolve
from the app's working directory; leave the field blank to inherit that directory.
Shell variables and `~` are not expanded. Saving and importing do not launch the
program or require the folder to exist. Test connection and agent launches use
the saved folder, reporting a launch error if it is missing.

Bring over now retains a legacy program's `cwd` instead of skipping that server.
Editing or clearing the folder preserves saved environment credentials and the
server's on/off state. Credentials remain in the keyring, while the non-secret
folder is saved with the connection. Plugin servers retain their plugin folder.
See the [parity ledger](gpui-parity.md#mcp-program-working-folders-2026-12-05)
for migration behavior and manual acceptance steps.

Program connections also have a Route field. Leave it empty to follow Settings
→ Network → Connector proxy, enter `none` to connect directly, or supply a proxy
URL for this server alone. Editing a program now preserves its imported route.
The resolved route is passed to the child through proxy environment variables;
it does not change the app's environment. Explicit connector routes override a
user program's configured proxy variables. Plugins keep their existing isolated
environment precedence. Saving a changed route reconnects the affected server
when next used.

Verification on Windows (2026-12-05): 17 targeted configuration, launch,
proxy-environment, import, persistence, form, translation and Escape-stack
checks passed, as did GPUI locked compilation and scoped formatting/diff
checks. Tests used temporary storage, fake credentials and a local directory
reporting child; no real connector or external host was contacted. Native-window
and macOS/Linux acceptance remain pending.
