# UI design principles

## Icons

- Interactive icons must be SVGs from the shared UI icon renderer or the existing SVG mask set.
- Do not use Unicode characters, emoji, or text glyphs as icons. Their shape, alignment, and availability vary across Windows, macOS, browsers, and fallback fonts.
- Text remains appropriate for labels, status values, scientific notation, and keyboard hints such as `↑↓` or `⌘K`.
- Icon-only controls must retain an accessible `title` or `aria-label`.

## Buttons

- Standalone CTAs use `.btn-primary` / `.btn-ghost` from `ui/src/styles/base.css`.
- Toolbar rows that already own chrome (modal/settings `.row`, settings toolbar, plan/approval actions, file retry) use `button.primary` for the filled clay look; do not redefine clay fills per surface.
- Keep form confirmation buttons in their action row, after secondary actions. Outside a styled row, use the complete `.btn-primary` primitive, including for plugin installation, manual sign-in submission, and method-search start/resume. `.primary` alone does not supply standalone button chrome.
- Do not use bare `button.primary` for sidebar nav — `.side-btn.primary` is a soft affordance, not a filled CTA.
- Toggle switches use the shared softened clay track and light thumb; keep the full accent fill for primary actions instead of making settings switches visually compete with them. Softened has a floor: the "on" track keeps 3:1 against the card or canvas it sits on, so it never reads as disabled.
- One filled button per screen. A notice that sits beside a primary action (the home screen's missing-model notice next to New project) uses `.btn-ghost`.

## Dividers

- One hairline per boundary. Between resizable panes the resize handle draws it (`.sidebar-resizer`, `.resizer`, `.center-split-resizer`): a 1px `--border` rule that turns `--clay` on hover. The pane itself carries no border on that edge; a border plus the handle's line stacks two translucent rules into a darker, two-tone 2px edge.
- Where a pane has no handle (the compact sidebar rail), the pane draws the border itself.
- A header's bottom rule spans the content it heads, not a wider box (see the settings header in [settings-layout.md](settings-layout.md)).

## Sidebar

- The sidebar shows one current place. An open project page (Research journey, Paper organizer) covers the conversation, so its nav entry is the filled row and the active conversation row keeps its ink but drops its fill. A right-pane tool such as Memos lights its entry only while its pane is on screen.
- Nav rows are places. An action on the session list (New group) lives in the list header with Select, Shelved and Sort; the compact rail hides that header, so the rail keeps the action in its nav.
- The nav never scrolls. Short windows move its tail into a More flyout, and the bar under it gives the session list more room two ways: the button folds every secondary entry into More, and dragging the rule beside it moves the bar one nav row at a time. Hidden entries share the single More row, so the first row up hides two entries. A dragged height is kept on this device and outranks the 820 px height tier; dragging back to what the window would show anyway returns to following the window. Below 640 px the bar is hidden and everything folds regardless.
- Which session groups are collapsed is remembered per project on this device, so a project reopens the way it was left. A project that was never touched shows its groups open.

## Project pages

- Research journey, Paper organizer and the starred Library share one title style (Source Serif, 600, 30px/1.2) and one close control: `.page-close`, a 32px borderless × at the top right. The serif is the display face of these pages only; Settings, dialogs and the welcome screen stay on `--font-ui`.

## Spacing, type, and radius

- Prefer `--space-1`…`--space-7`, `--text-xs`…`--text-display`, and the three radius tiers (`--radius-xs` / `--radius-sm` / `--radius`) from `base.css`.
- Map near-miss radii onto those tiers (6–9→xs, 10–14→sm, 16–22→lg). Keep `999px` pills, `50%` circles, and asymmetric chat bubbles as literals.
- Adopt the scale first on brand surfaces (projects landing, chat empty, research graph); avoid one-off px when extending those surfaces.

- The smallest size for running interface text is `--text-xs` (11px), written as `calc(var(--text-xs) * var(--ui-font-scale, 1))` so it follows the user's font scale. Sizes below it are reserved for fixed-size chrome: count and status badges, SVG graph labels, and miniature previews.

## Colour contrast

- `--text-faint` clears 4.5:1 on every surface of the default Paper and Charcoal palettes, including sunken and panel tints. Check a new value against all of them, not just `--bg-app`.
- `--on-clay` is the ink for text and icons on an accent fill. Dark palettes have light accents, so their ink is dark; do not hardcode white on `--clay`.
- The settings toggle thumb uses `--toggle-thumb`, which stays light in both themes.

## Conversation layout

- The conversation column fills the pane up to 1280px so tables, code, figures and tool cards can use the space. Prose blocks (paragraphs, lists, blockquotes, headings) are held to `--md-prose-measure`; a Markdown table is as wide as its content, between that measure and the column.
- Cards in the thread are left-aligned with the prose. Do not centre a narrower card inside the column.
- The right pane's default width yields to the conversation: until the user drags it, it takes at most 42% of the space beside the sidebar, so the conversation stays the wider column at the 1100px default window. A dragged width is respected and only capped to the window.
- The composer shortcut hint sits in the toolbar row between the tools and the model controls. It takes only leftover space and truncates; it never reserves a row of its own.

## Home

- A recent-session row shows the title, its project and its age. Only Running and Needs-you rows carry a status badge; Complete is the resting state.
- Project card actions other than the star appear on hover or keyboard focus (always visible where the pointer cannot hover). Delete is spaced apart from the other actions and turns the error colour on hover.
- Compact ages switch from a day count to a calendar date after 30 days.

## Notices

- The missing-model notice is a boxed banner on the home screen and a one-line status row above the composer: a tinted box on every conversation outweighed the composer it annotates.
- A file preview with no recorded provenance shows one line instead of an empty Code / Log / Inputs / Environment tab strip. A preview that fails to load centres its message in the figure area, and a path that resolves outside the project says so in the user's language rather than quoting the backend error.

## Motion

- Arrival is instant. A page, pane, or tab the user navigated to — the home screen, a project's workspace, the conversation or a file tab, Settings, Library, the docked right pane, the terminal dock, an opened artifact preview, a list's rows — is complete on its first frame. An entrance fade holds the content the user asked for at partial opacity and reads as slow loading, and nested entrances (shell, then conversation, then pane) stack.
- Motion belongs to surfaces that float above the page and go away again: menus, popovers, dialogs, and the right pane when a narrow window turns it into a drawer. They use the shared `motion-*` keyframes and tokens in `base.css`.
- Motion also reports live work (spinners, pulses, progress) and an object the user just created (a new workflow node). It never estimates progress.
- A loading notice may wait before it appears so a fast load does not flicker; the content itself is never delayed.
- Opening a project is one arrival, not several. The frame on screen is held while the workspace is rebuilt and released when its name, lists and conversation are all there, or after 300 ms, whichever is first; the swap itself is not animated. Pieces drawn as they arrive would be a run of half-built screens.
- Every animation is switched off under `prefers-reduced-motion: reduce`.

## Menus

- A trailing chevron on a menu row means the row opens a submenu. Rows that run an action or open a dialog carry none.

## Brand surfaces

- Projects landing and chat empty use the full molecular wordmark (`.brand-wordmark`) with transparent backgrounds. Select its light or dark asset through the app theme; explicit appearance choices override the system preference.
- Keep the wordmark large enough for the “science” lettering to read. Compact chrome and the research-graph empty state retain a small symbol; chat greetings retain the serif typography.
- Research graph headings use Source Serif at `--text-lg`; list/canvas stay utilitarian.
- The projects home puts a documentation control immediately to the right of Settings. It opens the tutorials index, the same page as Help → Documentation.
- Home actions stay on one row when space permits. In narrower desktop windows, the shortcut icons form the first row and Research assistant / Import project / New project form the second, aligned right beside the brand. At small widths the action area moves below the brand; button labels may wrap to keep every action visible.

## Queued follow-ups

- Follow-ups typed while a turn is running sit in a compact card above the composer, not as dashed transcript bubbles.
- The card shows a count, the parked text, and icon actions. Reorder controls appear only when two or more items are waiting. Cut-in stays a labeled clay pill because it is the distinctive action.
- Icon-only queue controls keep both `title` and `aria-label`.
- **Guide now / 立刻引导** in a native API conversation submits the selected
  follow-up to the current loop at its next safe boundary. The current model
  request or tool call may finish first; remaining tool calls from its old plan
  are skipped with paired results, and the next model request receives the
  guidance. Existing messages and completed tool results remain in history.
  Guidance received during automatic context compaction is included before the
  prepared model request is dispatched.
- Queue actions wait for the selected item's backend enqueue acknowledgement,
  even when its optimistic card is already visible. An enqueue failure prevents
  the waiting action from being sent; action failures are shown in the status
  area instead of silently succeeding.
- Queue rows reconcile by their backend id and receive lifecycle updates. A
  queued row with a duplicate body but different attachments remains a distinct
  intent. `Interrupt and replace` marks parked intents with identical text,
  attachments, and references superseded so they cannot be drained again.
  Replacement reserves priority before cancelling the current workflow, so
  waiting queue turns cannot slip in between cancellation and replacement.
- After a cut-in is requested, the row stays visible as “Sent · waiting for the
  current step” until the running loop consumes it. This reflects the safe
  boundary contract; it does not claim to cancel an already running tool.
- A final text response cannot finish a loop while guidance is already pending.
  If the turn has ended, errors, or reaches an explicit stop/iteration limit,
  unconsumed cut-ins take priority over ordinary queued turns. Each message is
  either injected once or handed off once. In-loop guidance uses the queued
  text; fallback turns retain the original attachments and references as well.
  ACP conversations continue to use ordinary queued follow-ups.

## Native question cards

- Selecting an option in a native `ask_user` card sends it immediately as the
  next user message and settles the card; any unrelated composer draft is kept.
  To add conditions, type a custom answer in the card's freeform field instead.
- The sent answer contains the option label and, when present, an explicit
  `说明：` line so the option description is not lost from the submitted turn.
- ACP `ask_user` cards resolve through their protocol response path instead of
  sending a new user message.

## Composer attachments and references

- The WebView composer rejects leaked macOS arrow-key control characters
  (U+001C–U+001F) before insertion and removes them from pasted/restored drafts
  before sending. Fallback cleanup preserves UTF-16 caret/selection positions
  and waits for IME composition to finish; normal arrow navigation, selection,
  tabs, newlines, and Unicode text keep their native behavior.
- The composer keeps its top-edge resize affordance invisible at rest while preserving the full-width drag target and persisted custom height.
- Context usage sits immediately left of the model picker as a number-free gauge; its needle sweeps from upper-left to upper-right as the active conversation fills its context window.
- The context-usage panel opens docked in the composer column, pushing the transcript up instead of covering it. Dragging the header undocks it into a floating window that stays open while typing; a dock button or double-click returns it. There is no full-screen click-swallowing backdrop.
- Context-usage category rows use semantic elevated, sunken, hover, and accent tokens rather than native button fills, so every light and dark palette keeps the panel visually consistent.
- Files, images, skills, artifacts, conversations, execution environments, and runtime references must remain visually distinguishable before and after send.
- Image attachments use a real thumbnail when the project file is readable. Other files use a document card with a filename and type label.
- Persisted transcript markers such as `Uploaded files:` and `Selected skills:` are transport metadata. The chat UI renders them as cards instead of exposing the raw marker text.
- Opening or reopening a saved conversation shows its latest message. After the user scrolls up within that conversation, deferred content growth preserves the visible reading position; switching conversations starts at the latest message again.
- Long attachment names truncate inside the card; the full value remains available through the control's title.
- Remove controls live inside the related card and retain an accessible label.

## Transcript rendering

- `update_plan` renders an execution checklist with a single completed/total count, segmented progress, and labeled pending, running, completed, and cancelled steps. An accepted update is distinct from completion of the work. Pending or running plans expand by default; only a successful result with every step completed defaults to a compact header. Explicit disclosure choices survive transcript refreshes.
- A compact plan strip above the composer runtime row follows the latest accepted `update_plan` in the current user turn, even when tool history is folded or scrolled away. It shows the current running (or next pending) step and completed/total count. Clicking the strip expands the full checklist in place; a second click collapses it. After every step completes, a dismiss control removes the strip until a later plan appears. Progress advances only from reported step completion; animation indicates activity, never estimated progress. Stopping the turn stops the activity animation, completion remains visible until dismissed or the next user turn, and switching sessions uses that session's transcript. Failed/pending updates retain the last accepted snapshot. Motion respects the reduced-motion preference; full checklists remain in transcript cards.
- Before the tool result arrives, its count-only preview displays an updating notice; step titles come from the actual result. Older results without a checklist show an unavailable notice instead of invented steps. Failed or rejected updates show their error. Tool name, duration (zero milliseconds shown as `< 1 ms`), and raw input/output live in a separate, initially collapsed details section. Each call remains a historical snapshot; existing activity-group folding still applies.
- A live assistant message keeps a throttled Markdown prefix plus an immediate, whitespace-preserving plain-text tail. The Markdown budget adapts from 50 ms for short answers to 150 ms above 8,000 bytes and 300 ms above 32,000 bytes; once the turn settles, the remaining tail is rendered once as full Markdown.
- Turn-boundary affordances such as Undo update inside the existing message row; they must not remount or reparse an unchanged historical answer.
- Collapsed activity summaries, tool details, reasoning, and provenance rows do not keep hidden body DOM. Mount the body when its disclosure opens and remove it when the disclosure closes; headers and status remain available while collapsed.
- Transcript-derived Inspector data (artifacts, notebook cells, saved highlights, and the conversation outline) refreshes on structural events and settled revisions rather than on every text delta. Live tool status and provenance headers may update independently through compact keyed projections.

## Topbar and inspector chrome

- The conversation topbar keeps session tabs as the primary signal. The Full transcript / Model view switch (two icon tabs, labelled by hover title), outline, share, trajectory, archive, inbox, terminal, and inspector toggles all live in one `.topbar-actions` group.
- When the conversation pane is 720 px or narrower (side panels count), everything but the inspector toggle folds into a More (⋮) menu. The same buttons become labelled rows there, with the view switch on top; a dot on More stands in for the inbox badge, the inbox list opens below the menu, and Escape closes the inbox before the menu.
- The conversation outline opens from a list icon and question count in the topbar, keeping navigation off the message canvas. The outline is a bounded, scrollable card with quieter numbers and timestamps; the selected question has an accent edge, and Escape closes the card before its parent surface.
- Status text appears only when non-empty (or when an API-key action is required) and truncates with a `title` for the full value.
- Specialist labels stay quiet text, not status pills.
- Artifact type badges are neutral mono labels; only tabular data keeps a clay accent. Prefer `--ok` / `--err` / `--clay` over one-off HSL pill colors.

## Responsive workspace layout

- The default 1100 px desktop window keeps the sidebar, conversation, and Inspector as resizable columns. At 960 px and below, the Inspector becomes a modal drawer, preserving the conversation width. After shrinking the window, Escape closes the drawer's own menu first, then the drawer, then any composer menu or conversation outline it covered. Each press dismisses only the topmost layer; growing back restores the split-pane order.
- Conversation messages, runtime controls, and the composer grow together with the available center pane, leaving 16 px outer gutters and capping the column at 1280 px on wide screens. Resizing the window or opening the Inspector recalculates that width through CSS; document/chat split views continue to fill their narrower chat pane.
- Scrollable lists keep stable scrollbar gutters and contain overscroll so a nested list does not unexpectedly move the surrounding workspace.

## Command palette

- Ctrl+K (search) and Ctrl+P (commands) move the highlight through rows already on screen. The list scrolls only when the next row would leave the visible area, and then only far enough to show that row and its section label.
- The active row is an inset rounded highlight (`--clay-soft`) with the icon in the accent color. Do not paint a full-bleed stripe or a selection rail against the dialog edge.

## Dense settings lists

- Long capability lists expose status filters and a visible/enabled count before the rows.
- Secondary editors such as skill tags stay collapsed until requested; the row keeps a short summary so existing metadata remains discoverable.
- Settings that save on interaction say so explicitly, including when changes apply only to new sessions. Empty filter results show an explanatory state instead of a blank list.
