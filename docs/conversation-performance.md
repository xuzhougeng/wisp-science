# Long conversations and background maintenance

For long autonomous turns, the conversation keeps the latest 48 activity items
eligible for live rendering and folds earlier process activity into disclosures.
Approvals, questions, final answers, and standalone Run/media cards remain visible.
Opening a large process group constructs its latest 100 items; **Show 100 earlier
activity items** reveals the next batch. This changes rendering, not saved history.
The model-context view retains its raw working-set order.

Switching conversations publishes the cached/empty view as one batch and the
persisted snapshot as another, preserving live-event revision checks. Normal
transcript row reads borrow the history, and activity boundaries and timestamps
are projected in linear passes. Rendered Markdown is cached by content, limited
to 64 entries and 2 MiB of source plus HTML per window.

The needs-you inbox coalesces refresh bursts for 150 ms and allows only one
request in flight per window, with a trailing refresh for intervening changes.
Desktop windows share a serialized backend query with a one-second cache;
changes to running/approval membership bypass it, and loading a session
invalidates it after marking the reply seen. Successful hydration immediately
clears the viewed reply from the local inbox, even if an older inbox request is
still in flight, while retaining pending approvals and questions. Other saved
metadata can take up to one second to appear. The additive `messages(frame_id, ts)` index covers
activity timestamp lookups, including marking a reply seen. Building it on an
existing large database still incurs a one-time cost on the first open.

While a turn streams, the saved-event writer no longer commits each UI event
on its own. Events it has finished merging accumulate, and every drained batch
is written as one transaction (`append_session_ui_events`), bounded to 128 rows
and to the existing 250 ms flush interval, so a slow stream still reaches the
saved transcript within one interval. Project databases keep the rollback
journal, where every autocommit insert is its own fsync, so a turn of N events
used to cost N commits; it now costs at most one commit per 250 ms tick that
finds rows waiting, plus one per 128-row batch in a burst. Rows written in one
batch share a commit timestamp. Transcript reads still flush the writer first,
the terminal Done/Error event is still written after the writer has drained,
and App context notices outside a turn keep the single-row path. A failed batch
writes nothing and leaves the sequence where it was, so later rows cannot land
past a hole.

[Automatic copies](upgrade-backups.md) now run after the main page loads. Clean
startup skips the exploration-promotion scan when no journal directories exist.
Actual file recovery remains synchronous before tools can change workspace
files; interrupted recovery and upgrades can therefore still delay startup.

## Per-conversation settings on a switch

Opening a conversation used to send about fifteen single-setting reads next to
`load_session`: model, service tier, reasoning effort, subagent model, plan
mode, Full Permission, auto-review, specialist, the default and enabled
compute environments, the ACP agent and its cached modes, saved batch progress,
the conversation timer (through `list_schedules`) and the research archive.
Measured on Windows, they all finished within a few milliseconds of each
other, 15–90 ms after they started, and later on longer conversations. None of
them loads the project or holds a lock across its reads; each is a few keyed
store reads, one pooled connection at a time. The diagnostics time a call until
the WebView runs its reply, and the WebView's main thread was busy laying out
the hydrated transcript, so every reply waited for that work and then cost its
own reactive update.

The switch now reads them in one `get_session_controls` call
(`wisp_dto::SessionControls`). Settings that the single getters only returned
for a conversation of the window's project come back under `scoped`; for a
conversation of another project it is empty, and the UI applies the same
fallbacks a failed getter did (Full Permission and plan mode off, no specialist
inherited from the previous conversation). A reply for a conversation the user
has already left is dropped. The research archive state comes from
`load_session`, which already reports `archived`. The single getters remain for
refreshing one setting after it changes, and the conversation timer still
re-reads `list_schedules` every 30 seconds and when a timer changes.

Still issued separately on a switch: `load_session`, `list_artifacts` and
`list_session_library_items` (each also refreshed at turn boundaries and after
library edits), and the needs-you inbox pair, which is coalesced across the
window. `browser_extension_status` shows up in a switch's trace only because it
is polled every two seconds.

## Agents pane and Run list polling

While open, the Agents pane refreshes every second. Only one read runs at a
time; refreshes requested during a slow read collapse into a single read after
it, and a reply for a conversation the pane has since left is dropped. The
subagent feed keeps a per-conversation fold of what it needs (each child's
latest instruction, answer, last activity time and tool count, and the parent's
`explore` and `consult_expert` calls with their results) and reads only the
messages appended since the previous poll. Compaction, undo, rewind and timer
turn replacement change the head-epoch log below the saved position, so that
conversation is folded again from its full history.

Every Run card used to read its Run record when it mounted. A transcript keeps
one card per `monitor_run` call, and the cards of finished Runs draw nothing
because the Run is shown under its submission row, so opening a conversation
sent one `get_run_detail` per such call: 17 to 31 reads per switch in the
Windows measurement, 0.7 to 6.3 s of summed wait. A card now reads only when it
is shown and the Run list reports something its record lacks; see
[Conversation Run cards](run-cards.md).

While a turn or transfer runs, the Run list re-reads only submitted, running and
cancelling Runs every second and merges them into the list it already shows. When
a Run starts or stops being active, the whole list is read at once; otherwise the
whole list is still read every five seconds. Each Run row stores up to 64 KiB each
of stdout and stderr tail ahead of most summary columns, so a full read still
touches every finished Run's tails; moving the tails out of the row needs its own
schema design.

The one-second Run and runtime polls (`list_runs`, `list_runtimes`) only need the
window's state scope, so they no longer load the project to get it. Loading the
project rebuilds its skill index, which reads every `SKILL.md` in the bundled,
project and global skill folders twice (once to hash it, once to parse it), and
creates the workspace and memory folders if they are missing; a Windows
retest in #1690 saw each `SKILL.md` read about 160 times in 61 seconds while a
task ran. The scope-only lookup makes the same checks as a full load: the
conversation, project and exploration still exist, the exploration has not
failed, and its workspace still resolves inside app data. It reports the same
errors. Other commands that only read the scope (Run detail, runtime
inspect/stop/dismiss, research graph and journey, memory write target, project
import) use it as well. Commands that read the project's files, skills or memory
still load the project.

## First page and chat search (2026-12)

A measurement on five real project databases found two repeatable waits: a
conversation of long autonomous turns took about 0.9 s to open, and one project
chat search took about 1 s on the largest project.

Opening asked for the latest 20 turns and nothing else bounded the page. In the
measured conversation those turns were 3,134 messages and 18,728 visual events,
returned as 4,596 items (4 MiB) that the thread folded into 96 rows. A page now
also has an event and message budget (see
[Browsing conversation history](conversation-history.md)). The page reader scans the
conversation's event log once per page for the outline and the message
boundaries, where it used to run two more boundary queries over the same rows
and `load_session` read the outline a second time. On a copy of the 545 MiB
project (macOS, warm cache, store read only) the two conversations the budget
reaches went from 58 ms to 36 ms and from 41 ms to 20 ms, with half the event
bytes; conversations inside the budget return the same page as before. The
24,974-event conversation from the original report was not available for a
remeasurement.

Chat search decoded every message's JSON on every query. It now reads
`message_search_text` (see [Find in a conversation](conversation-find.md)). On
the same copy, the query went from 393 ms to 38 ms for a keyword with hits and
from 340 ms to 39 ms for one without, and from 341 ms to 41 ms for a Chinese
keyword; all three returned identical rows before and after.

## How a switch feels (2026-12)

Three things made a conversation switch feel late or unsettled even when the
data arrived quickly.

- **The clicked row did not answer.** The click handler swapped the transcript
  before returning, so with a long conversation in the cache the sidebar
  highlight waited for the whole render: 110-290 ms in the Windows
  measurement. The sidebar now marks the clicked row at once and runs the swap
  in the task after the next frame. A second click before then replaces the
  first, which is never loaded. Other ways of opening a conversation (search,
  outline, events) are unchanged.
- **Verified path links blinked and Markdown was redone.** Every rendered
  Markdown block reads the workspace-path verdicts. Each switch cleared them,
  set them from the check, then did both again when the conversation's artifact
  list arrived, so every block was enriched several times and links turned
  into plain text and back. Verdicts now accumulate per project: a check
  replaces only the paths it asked about, a failed check or another project
  clears them, and a path no check has seen is still never clickable.
- **"Loading conversation…" flashed.** An uncached conversation showed the
  notice for the few frames its page took. The notice now appears only after
  180 ms.

On a copy of a 545 MiB project (macOS, optimized build, window in front),
switching among a handful of conversations: the slowest click-to-frame went
from 86 ms to 47 ms, the slow frame attributed to the click disappeared (the
swap is now its own frame, 78 ms at worst), and `markdown.enrich` fell from
13.7 to 10 runs per switch. That machine was already quick; the click delay
this removes was measured at 110-290 ms on Windows and has not been remeasured
there.
Opening the project (11 ms in `open_project`, 1 ms in `get_project_info`) and
listing projects (3-5 ms) were already fast; the one-second project list seen
once was the first open of a project database after an upgrade, which runs its
migrations.

## First paint of a switch (2026-12)

A switch rendered the whole 20-turn window in the frame that answered it, to
show the last screenful: hundreds of rows built and laid out at once. The view
always opens at the latest message, so the switch now draws the newest 3 turns
and adds the earlier ones above them, 3 turns per frame, each step after a
paint and with the view held where it is (`fill_transcript_tail`). The fill
waits for the saved page, so an uncached conversation is not filled while it
is empty, and it stops when another switch takes over. A window the user asked
for (outline jump, search hit, "Show earlier loaded messages") is drawn whole,
and re-reading the conversation already on screen keeps its rows.

On a copy of a 545 MiB project (macOS, optimized build, window in front), nine
switches between two large conversations (566 and 770 loaded items):

| | Before | After |
| --- | ---: | ---: |
| Frames of 50 ms or more | 8 | 5 |
| Time in those frames | 710 ms | 375 ms |
| Frames attributed to the swap (`scroll div.chat`) | 5, up to 80 ms | 2, up to 64 ms |
| Frame after the page arrived (`ipc:load_session`) | 144 ms | 90 ms |
| Frames attributed to `classify_workspace_paths` | 1, 55 ms | 2, up to 108 ms |

The path-check frames got worse in this run: its reply re-renders every
Markdown block, and that can now land during the fill. The final row count of
the last conversation was the same before and after.

Rows already on screen stay in the DOM while earlier ones are added above them.
Published `leptos_dom` 0.6.15 took every kept row out and put it back on each
step, so a step laid out the whole window again and cost more the fuller it was;
`vendor/leptos_dom/WISP-PATCH.md` describes the override. With twenty 32 KB
replies (debug build, Chrome on macOS) the fill took 27 s before the override
and 7.5 s after, about the same as drawing the window at once.

## Event-log reads by kind (2026-12)

With the stage timings in place, a load of a 24,974-event conversation on
Windows took 143 ms in the backend command, and about 90 ms of that was four
walks over the conversation's whole event log, each parsing every event's JSON
to read its kind:

| Read | Stage it shows up in | Measured |
| --- | --- | ---: |
| Turns, reply times and message boundaries, for the outline | `outline_events_ms` | 33.5 ms |
| The latest MCP presentation (none in that conversation) | `state_ms` | about 20 ms |
| Undone compactions (none) | `context_ms` | about 18 ms |
| Turns and boundaries again, for the in-context marker | `context_ms` | the rest of 42 ms |

`session_ui_events` was only keyed by conversation and event sequence. It now
has five partial indexes, one per kind those reads ask for (user turns, reply
text, message boundaries, presentations, undone compactions). The combined
`kind IN (...)` reads became one read per kind (`Store::turn_events`), because
only a read that names a single kind as a literal can use a partial index. The
reply-time and boundary indexes carry everything their reads return, so those
rows are not fetched at all.

On a copy of a 545 MiB project, for its 7,708-event conversation, with the
SQLite the app bundles (medians of 11 runs after warm-up):

| Read | Before | After |
| --- | ---: | ---: |
| Outline: turns, replies, boundaries | 7.62 ms | 1.49 ms (0.14 + 0.53 + 0.82) |
| In-context marker: turns and boundaries | 6.29 ms | 0.96 ms |
| Latest presentation (none) | 6.10 ms | 0.05 ms |
| Undone compactions (none) | 4.31 ms | 0.05 ms |

Building the indexes took 0.64 s on that database (97,000 events) and added
2.4 MiB. It happens once per project database, on its first open after the
upgrade, after the chat-search backfill. If an event row is not valid JSON the
indexes are skipped with a warning, the reads walk the log as before, and the
next open tries again. The effect on the 24,974-event conversation itself has
not been measured.

## Switching projects (2026-12)

Switching from one project to another drew the next project's shell at once
but left the previous project's conversations, groups and explorations in the
sidebar until the whole open sequence had finished: open the database, read
the project, find the last conversation, start loading it, and only then list
the sidebar. That was a fraction of a second of the wrong project's rows, and
longer on the first open after an upgrade.

- The sidebar's lists are emptied in the click that starts the switch, together
  with the file listing and the transcript. Reopening the project that is
  already on screen (from the project page, a notification) keeps its lists.
- The lists are requested as soon as the backend has opened the project,
  alongside its metadata rather than after the conversation. They are read once
  more when the sequence ends, so the conversation being opened is listed even
  if it is an unsaved draft.
- The list commands answer for whichever project the window has open when they
  run, and a reply does not name it. Every list request, including "Load
  earlier sessions", is therefore tied to the switch it was made under: a reply
  that was requested before the switch, or while the backend was still opening
  the target, is dropped instead of filling the new project's sidebar.
- While the new lists are on their way the sidebar draws nothing. "No saved
  sessions yet" appears only once the project's own list has come back empty.

**One swap.** Emptying the sidebar removed the wrong rows but not the
impression of a workspace being rebuilt. In the click the old conversation was
replaced by the welcome screen, the project name by "Opening project…" and
the sidebar by nothing; then the name arrived, then the lists, then the
conversation. Each was drawn as it came: four or five different screens in a
tenth or two of a second.

A project open now keeps the frame that is on screen (the outgoing project, or
the project page) and tears down and rebuilds underneath it. The frame is
released when the open sequence has asked for everything and the sidebar lists
and the conversation have been published, plus the file listing when the Files
pane is showing. The next frame drawn is the finished project. The swap is not
animated.

- The menu closes in the click; that is the acknowledgement. The teardown
  itself runs one frame later, when the frame has been captured.
- The hold ends by itself after 300 ms. A slow open (the first after an
  upgrade, a cold disk) then shows "Opening project…" and fills in as before
  instead of leaving a still window. A failed open ends it at once.
- Only frames are held. The page underneath is live, so replies, events and
  timers are handled as usual and a newer switch replaces the one in progress.
  Animation-frame callbacks do not run during a hold, so nothing that ends it
  may wait for one.
- It relies on `document.startViewTransition` (WebView2, and WKWebView from
  Safari 18). A WebView without it draws the steps as they arrive, as before.
- Each hold leaves a `wisp.screen_hold` entry in the page's performance
  timeline, with its duration and how it ended (`settled`, `timeout`).

The right-hand panes other than Files, and anything else that loads after the
conversation, are not waited for and still fill in after the swap.

A reply still streaming in the project being left is not affected. The turn
keeps running, its conversation is not listed in the other project's sidebar,
and on return it is drawn from what the window kept, including what arrived
while the other project was on screen, before the saved conversation is read
again.

The Playwright file `project-switch-sidebar.spec.ts` holds each reply back in
turn to cover the sidebar cases, and `project-switch-hold.spec.ts` reads the
page at the moment a hold ends to check that the first frame drawn is the
finished project.

## Diagnostics and regression checks

The application log has two lines per conversation load. All times are whole
milliseconds.

`session transcript queried` is the store read:

| Field | What it covers |
| --- | --- |
| `sql_ms` | The whole read. It excludes waiting for event-writer flushes |
| `turns_ms` | Finding the page's turns, including the budget check |
| `outline_messages_ms` | Reading every saved question and reply of the conversation, for the outline |
| `outline_events_ms` | Scanning the conversation's whole event log, for the outline and message boundaries |
| `messages_ms` | The page's messages, read and decoded |
| `events_ms` | The page's visual events |
| `extras_ms` | Reviews, resource links, branch merges and the latest sequence |
| `messages`, `events` | Rows in the page |

The two `outline_*` fields grow with the whole conversation; the others grow
with the page.

`session transcript loaded` is the whole command:

| Field | What it covers |
| --- | --- |
| `total_ms` | The whole command, including flush waits and response preparation |
| `read_ms` | Flush waits plus the store read above |
| `state_ms` | Window bookkeeping on a first page: presentations, branches, binding the window to the conversation, marking it seen, the turn queue |
| `items_ms` | Turning the page into transcript items |
| `context_ms` | Context epochs, the in-context marker and the archive flag |
| `serialize_ms` | Encoding the response once to count `response_bytes`. The IPC layer encodes it again after the command returns, which the command cannot time, so read this as the cost of that second pass too |
| `items`, `response_bytes`, `paginated` | Size of the response and whether it was an older page |

To split what the window waited for `load_session` (the `load_session` backend
call row in Performance diagnostics):

- Store read: `sql_ms`, and its parts.
- Backend work around it: `total_ms - sql_ms`, and its parts.
- Transfer and queueing: the window's wait minus `total_ms`. This is the second
  encoding, the hop into the WebView, parsing the reply there, and any time the
  reply waited for a busy main thread; those are not separated.
- In the window after the reply: `transcript.decode`, `transcript.restore` and
  `transcript.publish`; see [Performance diagnostics](performance-diagnostics.md).

WebView health snapshots retain lifetime `longest_task_ms` and add
`recent_longest_task_ms`, aggregated until the next minute log. They also report
the latest successful switch's paint time, projection count, retry count, loaded
item count, and latest projected row count. These are numeric diagnostics only;
no message content or session identifiers are added. Feedback automatically
attaches the current numeric performance summary alongside startup information. A switch may have a cache
publication followed by a hydrated publication, so two projections can be normal.

These counters say how long the worst stall was, not what caused it. The
snapshot's `hotspots`, the same rows in feedback, and Settings → Usage →
Performance diagnostics name the work that was over budget; see
[Performance diagnostics](performance-diagnostics.md).

With permission to run tests, use the store index/backup tests, shared app query
tests, transcript projection/cache unit tests, the `session_controls` unit tests, and
Playwright `session-hydration.spec.ts`, `session-switch-calls.spec.ts` and
`performance-diagnostics.spec.ts`. For polling,
use the `load_messages_since` and active Run summary store tests, the subagent
fold tests, the UI refresh guard and Run merge tests, and the slow-read case in
`subagent-activity.spec.ts`. The mocks need
no model API, SSH host, GPU, or user database. Deterministic assertions cover the
covering index, idempotent migration, lazy row counts, one in-flight inbox request,
backup timing, and interval/cumulative diagnostics.

Targeted local verification on macOS passed 41 Rust tests, all 11 tests in the
two Playwright files, and `cargo check --target wasm32-unknown-unknown` for the
UI. Browser coverage includes a 3,700-item live turn with an approval card.
These checks validate behavior and bounds; the Windows latency targets still
need measurement on the affected machine.

Manual checks on Windows and macOS:

1. Switch away from and back to a running turn with several thousand events.
   Verify the latest text and approval stay visible; expand older activity and
   verify it appears in batches. Finish the turn and check its final answer.
2. Open two project windows, view an unread reply, and trigger an approval in
   another session. Check inbox badges and confirm there is no repeated full
   message-table scan in a file-I/O trace.
3. Start with an overdue daily backup on a large project. Check the window loads
   before the daily-copy log, and that a second pass does not copy it again.
4. Exercise crash recovery with a disposable promotion journal: file rollback
   must still finish before agent work starts.

## Follow-up profiling

This implements the immediate W0–W3 work from #1690 around #1689's three reported
bottlenecks. The report's latency targets need a Windows WebView2 trace and
remeasurement on the affected data; they are not guaranteed by row-count bounds.
Item-level snapshot pagination, projected outlines, subscription/cursor changes,
and W4–W6 storage work remain separate follow-ups. WAL policy for portable/network
workspaces, unchanged-database backup detection, free-page reclamation, and
user-visible maintenance progress need their own design and regression
coverage; the daily-copy size quota and Run code snapshot retention (W6.4) are
described in [Automatic copies](upgrade-backups.md). Journal-less committed promotion metadata is left for a
later recovery scan; it does not require workspace file repair.
