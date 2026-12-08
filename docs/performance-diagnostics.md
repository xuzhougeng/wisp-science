# Performance diagnostics

The desktop window records where its time goes, so "it feels slow" can be traced
to a place in the code. The lifetime counters described in
[Long conversations](conversation-performance.md) say how bad the worst stall
was; this table says what the window was doing at the time.

## What is recorded

`ui/src/perf.js` keeps one table for the window, keyed by a kind and a label.

| Kind | What one record is | Over budget from |
| --- | --- | --- |
| `block` (Main-thread work) | Synchronous work under a named scope, or one backend event handler | 50 ms |
| `ipc` (Backend call) | Time awaiting one backend command. This is latency, not main-thread time | 300 ms |
| `input` (Input response) | A click, key press or text input until the frame that shows its result, including time queued behind a busy main thread | 100 ms |
| `stall` (Slow frame) | A frame that took 50 ms or longer | 50 ms |

Each row holds the count, the number of records over budget, the longest record,
the time spent in records over budget, and the total time. Rows are ordered by
time over budget, then by total time.

A slow frame is named after what filled it: the longest stretch inside the frame
that is either a recorded block or the unrecorded time right after a backend
reply or an input (the code that handles it runs next). When nothing recorded
explains the frame it is named `scroll <element>` if an element was being
scrolled, otherwise `unattributed`. A large `unattributed` row means a code path
needs a scope.

Labels come from these sources:

| Label | Source |
| --- | --- |
| `transcript.decode`, `transcript.restore`, `transcript.publish`, `transcript.project`, `transcript.render_row`, `transcript.replace`, `stream.flush_deltas`, `markdown.render`, `markdown.enrich` | `perf_scope` calls in the UI crate |
| `event:<name>`, `event:agent.<Variant>` | The Tauri event a handler ran for. Only the streaming `agent` event is split by its variant name |
| `<command>`, and `ipc:<command>` on a slow frame | The backend command |
| `click button.side-item`, `keydown textarea#composer-input`, and `input:click …` on a slow frame | Event type, then the nearest control: its `data-perf` value, or its tag with its first class (or, without a class, its id when the id has no digits) |
| `click content a` | A control inside rendered Markdown: tag only, because its class can come from content |
| `click other` | No control around the target |

`markdown.render` counts Markdown-to-HTML conversions, which are cached by
content. `markdown.enrich` counts the pass that turns that HTML into links,
chips and copy controls; it is not cached and runs again whenever something a
block reads changes, so a count far above `markdown.render` means rendered
blocks are being redone.

The three labels for a loaded conversation page follow its path through the
window: `transcript.decode` turns the backend reply into Rust structures,
`transcript.restore` turns those into transcript items, and
`transcript.publish` hands them to the view, which runs row rendering
(`transcript.render_row`, counted on its own row as well) before it returns.

A click on a sidebar conversation is timed to the frame that highlights its
row. The transcript swap runs in the task after that frame, so a slow swap
shows up as its own slow frame rather than as a slow click.

Only names written in the code and numbers are recorded. Message text, paths,
ids, URLs and error text never enter a label.

## Where to read it

- **Settings → Usage → Performance diagnostics** lists the top 40 rows.
  **Reset** clears the table, so the usual way to investigate is: reset, repeat
  the slow action, **Refresh**. **Copy report** puts a tab-separated copy on the
  clipboard for an issue.
- The application log's per-minute `webview health` line carries `sampled_frames`,
  `slow_frames` and `hotspots`: the eight rows with the most time over budget.
- Feedback attaches the same eight rows next to the numeric summary.

The table is cumulative since the window loaded (or since the last reset), is
per window, and is not saved.

## Adding a measurement

Wrap synchronous work in the UI crate:

```rust
let _perf = crate::bindings::perf_scope("area.action");
```

The scope ends when `_perf` is dropped. The label must be a fixed name. Scopes
may nest; a slow frame is named after the outermost one, and each scope still
has its own row. `perf_scope` does nothing in native unit tests.

To give a control a stable name instead of its tag and class, set
`data-perf="area.action"` on it.

Backend commands and event handlers are recorded automatically by `invoke` and
`listen` in `ui/src/api.js`.

## Limits

- Frames are sampled only while the window is focused and visible, and for
  500 ms after the last recorded activity (input, scroll, backend reply, event or
  scope). An idle window schedules no animation frames. A stall caused by a timer
  that touches none of these is not sampled; on Windows it still counts in
  `long_tasks`.
- WKWebView on macOS does not report long tasks, so `long_tasks` and
  `longest_task_ms` stay 0 there. Slow frames and blocks are measured the same
  way on every platform.
- A frame or an interaction that spans a focus or visibility change is dropped,
  because the platform delayed it.
- The table holds 96 rows; later labels are counted under `other`.
- Only scopes of 4 ms or longer can name a slow frame.
- Pointer drags (pane splitters, drag and drop) are not timed as interactions.

## Tests

With permission to run tests: `performance-diagnostics.spec.ts` and
`webview-health.spec.ts` in `ui-tests/`, the `perf_view` unit tests in `ui/`,
and `renderer_health_accepts_partial_numeric_snapshots` and the `ui_health`
tests in `src-tauri`. None needs a model API or a real backend.

Manual check on Windows and macOS: open a long conversation, open Settings →
General, press **Reset**, close Settings, switch conversations and scroll the
transcript, then reopen the panel. Expect `transcript.*` and backend call rows,
a `click button.side-item` row, and no row containing conversation text.
