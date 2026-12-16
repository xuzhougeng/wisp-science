# ACP Agents

Wisp can run an external coding agent through the [Agent Client Protocol](https://agentclientprotocol.com/) (ACP v1) over local stdio.

ACP Agents are **not** HTTP model profiles. Settings → Models configures API providers for the built-in Wisp agent. ACP configures a separate local process that owns its own session, tools, and auth.

Each conversation retains its own agent binding when switching sessions or
restarting Wisp. Model/reasoning configuration options are cached per conversation
and launch-profile fingerprint, including subsequent agent option updates. When
an agent omits options from load/resume, Wisp restores the last received list;
an explicitly empty list clears it. Restored controls work before the first
message by resuming the bound agent when a setting is changed. Older sessions
without a saved list must receive options once before Wisp can cache them.

## Prerequisites

1. Install Node.js (needed for the official npm ACP adapters).
2. Install or authenticate the underlying agent the adapter wraps (Codex login / API key, Claude credentials, and so on).
3. Confirm the adapter starts from a terminal. It should wait on stdin for ACP JSON-RPC; that is expected.

Do **not** put plain `codex`, `claude`, or `claude -p` in the ACP form. Those CLIs are not ACP agents. Use an ACP adapter such as:

- [`@agentclientprotocol/codex-acp`](https://github.com/agentclientprotocol/codex-acp)
- [`@agentclientprotocol/claude-agent-acp`](https://github.com/agentclientprotocol/claude-agent-acp)

## Where to find it

Under **Settings → Models** there are two categories with the same list → add/edit flow:

1. Open **Settings → Models**
2. Switch tabs: **Models (n)** | **ACP Agents (n)**
3. Click **Add provider** or **Add ACP Agent** (breadcrumb subpage form)
4. Or from the chat model picker: **Add provider** / **Add ACP Agent** — same forms

Click a row to edit. HTTP and ACP both use Cancel / Save on the subpage.

## Add an ACP Agent in Wisp

1. Open a project. You may start from an empty session or an existing
   conversation; selecting ACP from a populated conversation automatically
   starts a new empty session while preserving the composer draft.
2. Open the ACP dialog with one of the paths above.
3. Fill the form:

| Field | Meaning |
| --- | --- |
| Label | Display name in the picker (for example `Codex ACP`) |
| Command | Executable only — no shell quoting, no combined `cmd args` string |
| Arguments | One argument per line |

4. Click **Save Agent**.
5. Click **Test Connection**. A success message means Wisp could launch the process and complete ACP `initialize`.
6. If auth methods appear after the test, click the advertised button. Agent-managed methods run through ACP directly. For a terminal method, Wisp opens the adapter's advertised login command in the integrated terminal; complete the interactive login there, then test or start the ACP session again. Credentials stay with the agent; Wisp does not store them in SQLite.
7. Close the dialog, open the model picker again, and select the ACP Agent under **ACP Agents**.
8. Send a prompt. The first prompt locks that session to the selected agent.

To switch back to a normal HTTP model profile, start another empty session and pick a Models entry instead.

## Example profiles

Wisp launches `Command` plus each Arguments line as a process argv. Put every shell token on its own line.

### Codex ACP via `npx`

Install/check once:

```bash
npx -y @agentclientprotocol/codex-acp --version
```

In Wisp:

| Field | Value |
| --- | --- |
| Label | `Codex ACP` |
| Command | `npx` (on Windows prefer `npx.cmd`, or the full path to `npx`) |
| Arguments | `-y`<br>`@agentclientprotocol/codex-acp` |

Global install alternative:

```bash
npm install -g @agentclientprotocol/codex-acp
```

| Field | Value |
| --- | --- |
| Label | `Codex ACP` |
| Command | `codex-acp` (or the absolute path returned by `where codex-acp` / `which codex-acp`) |
| Arguments | _(empty)_ |

Optional env for the agent process (set in your OS / shell before launching Wisp):

- `CODEX_API_KEY` or `OPENAI_API_KEY`
- `CODEX_PATH` if you want a specific Codex binary

### Claude Agent ACP via `npx`

```bash
npx -y @agentclientprotocol/claude-agent-acp --version
```

| Field | Value |
| --- | --- |
| Label | `Claude ACP` |
| Command | `npx` / `npx.cmd` |
| Arguments | `-y`<br>`@agentclientprotocol/claude-agent-acp` |

Or:

```bash
npm install -g @agentclientprotocol/claude-agent-acp
```

| Field | Value |
| --- | --- |
| Label | `Claude ACP` |
| Command | `claude-agent-acp` |
| Arguments | _(empty)_ |

## Using an ACP session

- Select the agent on an empty session, then chat normally.
- Selecting an ACP Agent from a conversation that already has messages creates
  and opens a fresh ACP session automatically. Existing transcript history is
  left unchanged because ACP cannot bind it as native session history.
- Permission cards show the exact options the agent returns; choose one to continue.
- If the agent advertises session config options (model, mode, …), open the compact ACP model menu beside Send to adjust them.
- Stop cancels the active ACP turn for the bound session.
- ACP startup, authentication, disconnect, and resume/load failures stop the
  request. The error card retains the original error and explicitly says Wisp
  did not fall back to an HTTP model. It offers no native transcript **Resume**
  action: check the ACP connection/login and send the message again. To use an
  HTTP model, start a new conversation and select it explicitly; HTTP API usage
  may incur separate charges. A legacy HTTP value in `frames.model` does not
  override an existing `acp_sessions` binding.
- When the first send creates the conversation, a startup failure before ACP
  binds it keeps the selected ACP Agent in the picker for the next send.
- After restart, Wisp reconnects only when the same profile fingerprint and project path still match and the agent supports resume/load. Editing Command/Arguments creates a new fingerprint; start a fresh session.

Wisp injects its scientific MCP bridge into the ACP session, so the external
agent can call bundled Wisp tools while it works in the project directory. The
bridge exposes the following project-scoped Wisp Harness gateway:

This full bridge description applies to a user-owned ACP chat session. A
temporary delegated ACP task is narrower: it receives no bridge by default and
only the individual gateway tools granted by that task's resolved capabilities.

- `wisp_get_capabilities` — inspect the exact grant and current limitations
- `wisp_list_skills` / `wisp_use_skill` — discover and load enabled skills
- `wisp_search_tools` / `wisp_use_tool` — discover and call scientific or custom MCP tools without loading the full schema catalog
- `wisp_search_memory` — read durable project memory
- `wisp_list_artifacts` — list artifacts owned by the active project
- `wisp_get_research_graph` — read project research nodes and edges
- `wisp_list_execution_contexts` — read context capabilities and probe status
- `wisp_run_in_context`, `wisp_get_run`, `wisp_monitor_run`, and `wisp_cancel_run` — persisted Run controls; `wisp_monitor_run` waits without repeated model polling
- enabled scientific tools and custom MCP connections, available through the search/use pair above

This is deliberately a capability gateway, not an unrestricted export of every
internal Rust object or UI command. Memory/artifact/graph writes and persistent
runtime mutation are not exposed until Wisp has an ACP approval broker. Context
connection configuration is redacted, and all artifact/graph reads remain
scoped to the active project. The ACP process can still use its own filesystem
tools with the OS permissions described under **Current limits**.

Composer references work in ACP sessions too:

- `/` adds the selected enabled skill's rendered `SKILL.md` guidance to that
  ACP prompt as text.
- `#` adds the selected session transcript as reference-only text, with the
  same size limits and prompt-injection guard as Wisp's built-in agent.
- `@` sends the selected artifact as a standard ACP file link. Cross-project
  artifacts remain at their original validated local path.

## Reviewing ACP sessions

The Reviewer specialist can review both built-in HTTP-agent sessions and ACP
sessions. Automatic review now runs after a qualifying ACP turn that ended
normally (`end_turn`; cancelled, refused, or cut-off turns are not reviewed,
as in built-in sessions), persists the report, and can send one correction turn back to the original ACP session when
findings are present. Manual **Review** uses the same backend selection.

Reviewer backend choices are:

- **Default HTTP model** — the active/default Wisp HTTP model profile
- **Follow session** — an HTTP session uses its HTTP default; an ACP session
  launches a separate one-shot reviewer with the same ACP profile
- a specific **HTTP model** profile
- a specific **ACP Agent** profile, launched as a separate read-only one-shot
  reviewer session

The reviewer never shares the original ACP session state. It reviews the
persisted transcript and cannot request tool permissions. ACP tool snapshots
also persist standard `rawInput` and `rawOutput` evidence when the adapter
provides them. If an adapter records only a terminal handle/status and no
inspectable output, Wisp reports the result as **Unreviewable** with an evidence
coverage warning instead of incorrectly showing a green pass. Reviewer launch,
API, timeout, or JSON parsing failures are shown in the chat rather than
silently disappearing. One-shot ACP reviewer calls time out after 90 seconds
and can be cancelled with the active turn. Automatic correction instructions
remain control-plane messages instead of being added to the user-authored
conversation history. **Go to transcript** on a finding scrolls to the cited
message even when token-usage or reviewer-status rows appear between turns.

## Importing Codex CLI and Claude Code conversations

Conversations run in the standalone Codex CLI or Claude Code (outside Wisp)
can be imported into the current project without copy/paste (#464).

- Open **Edit → Import Codex conversations** or **Edit → Import Claude Code
  conversations**. Both actions are also available in the **Ctrl/Cmd+P**
  command palette.
- Choose the local machine, a registered WSL distribution, or a configured SSH
  server. Codex sessions come from `~/.codex/sessions`; Claude Code sessions
  come from `~/.claude/projects`. The newest 500 sessions are listed 25 at a
  time with the title, working directory, message count, and last activity.
  Use the search field to match a title, project path, session ID, or source
  path. Click a row to load a bounded preview of its first conversation turns.
- Local Codex conversations appear in three groups, most recent first within
  each group. The project root comes first, followed by its subfolders and
  then other directories. **Current project only** limits search and bulk
  import to the first two groups. Changing the source clears that filter.
- Wisp uses the local Codex Desktop thread name when available and falls
  back to the first real prompt. The list excludes background reviews and
  subagents. Multiple files with the same thread ID appear once. Independent
  conversations that share a title remain separate. The first listing after
  this upgrade rebuilds the Codex cache and preserves existing imports.
- **Import** copies the conversation, tool calls and their results included,
  into a regular Wisp session; the original chronology is preserved in the sidebar ordering. Wisp creates or
  reuses a `codex` or `claude` group for newly imported sessions. The dialog
  keeps an item counter and progress bar visible until the import completes.
- Re-importing is idempotent. If the source gained new turns since the last
  import, the row shows **Update** and importing fast-forwards the session; a
  session that was continued inside Wisp is left untouched, and the import
  result says how many were kept for that reason.
- Discovery metadata is cached per app/source combination. Reopening the
  dialog or switching back to a source uses that cache; **Refresh** compares
  file size and modification time and only rereads metadata for changed files.
  Local Codex metadata is read from complete JSONL records, so large instruction
  preambles do not turn a title or message count into a directory-name or zero.
  Remote scans transfer a small metadata prefix, while **Import** reads the
  selected full transcript. Importing updates the visible row without starting
  another scan.
- Codex context plumbing (AGENTS.md preamble, `<environment_context>` wrappers,
  reasoning items) and Claude Code metadata rows are filtered out. Text, tool
  calls, and tool results are retained for both. Codex conversations imported
  by earlier versions hold text only; they show **Update** and gain their tool
  records when imported again.
- Wisp records which machine and working directory a conversation came from,
  and when it ran. Conversations imported earlier get this the next time their
  source is listed.

### Discovering local ChatGPT and Codex results

When ChatGPT or Codex Desktop works in the **same project root** and writes
a local Codex rollout, Wisp can offer the conversation and its deliverables
together. Web-only chats and files in a cloud sandbox are outside this scan.
Wisp checks the latest 500 local rollouts when you open the project, when
you return to its window, and once a minute while the window is visible.
It reads past the header only if the working directory matches. Discovery
makes no model calls and does not import messages or register files.

The list above the chat collects local links and images from completed final
replies. It includes direct children of linked folders and filters by file
modification time during the analysis. Hidden entries, symlinks, dependency
folders and paths outside the project are excluded. Check the list, then click
**Import conversation and files**. Select files over 100 MiB manually. If a
new turn changes the list during review, files you unchecked stay unchecked
and large files require another check. Dismissing a conversation hides it
until you reopen the project.

Wisp registers selected files in place, taking its usual snapshots up to
32 MiB and keeping checksummed references for larger files. Other outputs
remain available through **Results**.

Wisp waits for a turn-completion record. When the same thread delivers more
files, **Update conversation and files** appends the intervening turns to the
existing conversation. A follow-up without deliverables does not trigger
another offer. If a reply just says “updated”, Wisp also checks previously
linked files and direct children of linked folders for writes during a later
completed turn. Writes by other programs during that time may appear too.
A change between turns alone does not trigger an offer. A changed file at
the same path gets a new version. If the transcript or files change before
you confirm, Wisp asks you to check the refreshed list.
If the histories diverged, the Wisp conversation stays intact and **Results**
can still register files separately.

Local Codex logs over 32 MiB are read one record at a time, omitting embedded
media. The limits are 256 MiB of raw input, 32 MiB per record and 32 MiB of
retained JSONL. The remote import limit is unchanged.

### Results of an imported conversation

An imported conversation has a **Results** button, both in the import dialog
and in the strip above the conversation. It opens a card for deciding what is
worth keeping. Nothing is copied and no model is called until you ask.

- **Files** lists what the conversation left behind, grouped by why a file is
  listed: requested in the handoff (see below), written by the conversation
  according to its tool records, changed in the working directory while it ran,
  or changed after it ended. The last two are found by modification time, so
  other programs' files can appear there. Hidden folders and dependency folders
  are skipped, and the directory search is left out when the conversation ran
  in the home folder.
- **Copy to project** copies the selected files to
  `imports/<date>-<codex|claude>-<id>/` and registers them as artifacts of the
  conversation. Files outside its working directory go to `_outside/` in that
  folder. A local conversation's file that is already inside the project stays
  where it is and is only registered. A copy you have edited since is never
  overwritten. Only requested deliverables and files the summary recommends are
  preselected, and never files over 100 MB.
- **Link only** (SSH) leaves the files on the server and lists them as remote
  artifacts. Use it for large data.
- **Summarize with AI** has the conversation's model read the transcript and write down
  the goal, conclusion, key steps, and open points, and recommend files to
  keep. The summary is saved with the conversation and marked when the
  conversation has moved on since. Check key numbers against the files: the
  model reads the transcript, not the files, and long transcripts are
  shortened.

The self-hosted Wisp server's own session import does not yet read Codex tool
records or offer the result card.

### Handing a task to Codex or Claude Code

To have a standalone Codex or Claude Code take on a task, for example on a
server, ask the agent in a Wisp conversation: "prepare a handoff so Codex on
gpu-server can rerun this with the corrected design". It writes a package to
`handoffs/<date>-<title>-<id>/` in the project:

| Path | Content |
| --- | --- |
| `PROMPT.md` | Self-contained prompt: task, inputs, deliverables, how to report |
| `files/` | Copies of the project files the task needs |
| `outputs/` | Empty folder for the results |
| `handoff.json` | What was packed and which deliverables are expected |

Data that already lives on the server is named in the prompt, not copied.
The reply gives the command that copies the package and the one that starts the
agent. **You run both yourself**: Wisp starts nothing and uploads nothing, so
logins, permissions, and sandboxing stay with you in that terminal.

When the task is done, import the conversation as above. The prompt carries a
`wisp-handoff:<id>` line; with it the result card names the handoff and lists
its deliverables first, including those that are missing. A handoff is optional:
conversations started without one have the same card.

## Troubleshooting

| Symptom | Likely fix |
| --- | --- |
| Test Connection fails immediately | Command not on PATH, wrong Windows wrapper (`npx` vs `npx.cmd`), or Arguments still glued into Command |
| Auth button fails | Finish login/API key setup for the underlying agent outside Wisp, then retest |
| “selection is locked after the first prompt” | Expected; create a new empty session to change backend |
| “profile or project path changed” | Profile Command/Arguments or project cwd changed; start a new ACP session |
| Agent runs but has no science tools | Confirm the session started through Wisp (MCP bridge is injected automatically) |
| Agent does not call a bridge tool | Verify the selected ACP adapter supports MCP servers; the bridge tools are available to the agent, but its model decides when to invoke them |
| Review says Unreviewable | The ACP adapter did not persist inspectable tool output. Upgrade/configure the adapter to emit `rawOutput`, then run the task and review again |
| ACP reviewer fails to start | Test that ACP profile under Settings first and complete the adapter's authentication flow |
| Reviewer backend shows Missing ACP Agent | The saved reviewer profile was removed. Select and save another ACP Agent or an HTTP reviewer backend |
| ACP reviewer times out | The one-shot reviewer exceeded 90 seconds. Retry it or choose a faster reviewer backend; the primary answer remains available |
| A local script says Preview is not supported | In-app source preview currently supports `.R`, `.py`, and `.sh`; open or download other file types with an external application |

## Current limits

- Local stdio only — no remote / WSL / SSH ACP transport yet
- No in-app ACP registry installer — configure an already-installed agent command
- No ACP rewind/fork, image/audio prompt blocks, or client-provided terminal/filesystem in this release
- Harness writes (memory, artifacts, research graph, persistent runtime) are not yet exposed through ACP
- The local agent process has the OS permissions of the Wisp user

## Related docs

- [GitHub Pages tutorials](tutorials.html) — includes the advanced ACP configuration tutorial
- [Model configuration](model-configuration.md) — HTTP API profiles for the built-in agent
- [ACP protocol](https://agentclientprotocol.com/protocol/v1/overview)
