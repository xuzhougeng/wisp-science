import { reveal_chat_range } from "./scroll.js";

let state = null;
const ALL = "wisp-find";
const ACTIVE = "wisp-find-active";

// Only intercept the conversation shortcut. Editors, terminals and modal
// inputs retain their own find behavior, including in the split layout.
export function can_find_chat() {
  if (!CSS.highlights || typeof Highlight === "undefined") return false;
  const scroller = document.getElementById("chat-scroller");
  if (!scroller?.getClientRects().length) return false;
  const active = document.activeElement;
  if (active?.closest(".center-file, .terminal-dock, [role=dialog]")) return false;
  if (active?.matches("input, textarea, [contenteditable=true]")
      && !active.closest(".chat-stage, .composer")) return false;
  const rect = scroller.getBoundingClientRect();
  const top = document.elementFromPoint(rect.x + rect.width / 2, rect.y + rect.height / 2);
  return !!top?.closest(".chat-stage");
}

export function focus_chat_find() {
  const input = document.getElementById("chat-find-input");
  input?.focus({ preventScroll: true });
  input?.select();
}

function bodyMatches(bodies, query, firstOnly = false) {
  if (!query) return [];
  const matches = [];
  const pattern = new RegExp(query.replace(/[.*+?^${}()|[\]\\]/g, "\\$&"), firstOnly ? "gu" : "giu");
  for (const body of bodies) {
    // Don't double-count nested message bodies or hidden/collapsed content.
    if (body.parentElement.closest(".body")) continue;
    const walker = document.createTreeWalker(body, NodeFilter.SHOW_TEXT);
    let text = "";
    const spans = [];
    let lastBlock = null;
    while (walker.nextNode()) {
      const node = walker.currentNode;
      const parent = node.parentElement;
      if (!parent || parent.closest("button, script, style, textarea, [aria-hidden=true]")) continue;
      const probe = new Range();
      probe.selectNodeContents(node);
      if (!Array.from(probe.getClientRects()).some(rect => rect.width && rect.height)
          || getComputedStyle(parent).visibility !== "visible") continue;
      const block = parent.closest("p, div, li, pre, td, th, h1, h2, h3, h4, h5, h6");
      if (lastBlock && block !== lastBlock) text += "\n";
      lastBlock = block;
      spans.push({ node, start: text.length, end: text.length + node.length });
      text += node.data;
    }
    pattern.lastIndex = 0;
    let match;
    let ordinal = 0;
    while ((match = pattern.exec(text))) {
      const start = spans.find(span => span.end > match.index);
      const endOffset = match.index + match[0].length;
      const end = spans.find(span => span.end >= endOffset);
      if (!start || !end) continue;
      const range = new Range();
      range.setStart(start.node, match.index - start.start);
      range.setEnd(end.node, endOffset - end.start);
      const row = body.closest("[data-ui-index]");
      matches.push({ range, key: `${row?.dataset.uiIndex ?? ""}:${ordinal++}` });
      if (firstOnly) return matches;
    }
  }
  return matches;
}

// Project search resolves the saved message before touching the DOM. Keep its
// highlight separate from Ctrl+F, and restrict tool matches to output text.
export function clear_project_match() {
  CSS.highlights?.delete("wisp-project-match");
  document.getElementById("project-match-excerpt")?.remove();
}

export function reveal_project_match(index, role, before, matched, after, label) {
  clear_project_match();
  const thread = document.getElementById("chat-thread");
  const row = thread?.querySelector(`[data-step-index="${index}"], [data-ui-index="${index}"]`);
  if (!row) return false;
  const bodies = row.querySelectorAll(role === "tool" ? ".tool-output" : ".body");
  let [match] = bodyMatches(bodies, matched, true);
  if (!match && role === "user") {
    const expand = row.querySelector('.body-toggle[aria-expanded="false"]');
    if (expand) {
      expand.click();
      [match] = bodyMatches(row.querySelectorAll(".body"), matched, true);
    }
  }
  if (match && CSS.highlights && typeof Highlight !== "undefined") {
    CSS.highlights.set("wisp-project-match", new Highlight(match.range));
    // An output can have its own scrollbar inside the transcript scroller.
    const pre = match.range.startContainer.parentElement?.closest("pre");
    if (pre && pre.scrollHeight > pre.clientHeight) {
      pre.scrollTop += match.range.getBoundingClientRect().top - pre.getBoundingClientRect().top - pre.clientHeight / 2;
    }
    reveal_chat_range(match.range);
    return true;
  }
  // Truncated tool output or Markdown syntax can hide the original literal.
  const excerpt = document.createElement("aside");
  excerpt.id = "project-match-excerpt";
  const caption = document.createElement("strong");
  caption.textContent = label;
  const mark = document.createElement("mark");
  mark.textContent = matched;
  excerpt.append(caption, before, mark, after);
  row.append(excerpt);
  reveal_chat_range(mark);
  return true;
}

function paint(reveal) {
  if (!state) return;
  const { matches, index, report } = state;
  const current = matches[index];
  if (CSS.highlights) {
    CSS.highlights.set(ALL, new Highlight(...matches.map(match => match.range)));
    CSS.highlights.set(ACTIVE, new Highlight(...(current ? [current.range] : [])));
  }
  report(current ? index + 1 : 0, matches.length);
  if (reveal && current) reveal_chat_range(current.range);
}

function rebuild(reset = false, reveal = false) {
  if (!state) return;
  const previous = state.matches[state.index];
  state.matches = bodyMatches(state.root.querySelectorAll(".msg .body"), state.query);
  const retained = reset || !previous ? -1 : state.matches.findIndex(match =>
    (match.range.startContainer === previous.range.startContainer
      && match.range.startOffset === previous.range.startOffset)
    || match.key === previous.key);
  state.index = reset ? 0 : retained >= 0 ? retained : Math.min(state.index, state.matches.length - 1);
  if (state.index < 0) state.index = 0;
  paint(reveal);
}

export function start_chat_find(report) {
  stop_chat_find();
  const root = document.getElementById("chat-thread");
  if (!root) return;
  const observer = new MutationObserver(() => {
    cancelAnimationFrame(state?.pending);
    if (state) state.pending = requestAnimationFrame(() => rebuild());
  });
  state = { root, report, observer, query: "", matches: [], index: 0, pending: 0 };
  observer.observe(root, { childList: true, subtree: true, characterData: true, attributes: true,
    attributeFilter: ["open", "hidden", "style", "class"] });
}

export function query_chat_find(query) {
  if (!state) return;
  state.query = query;
  rebuild(true, true);
}

export function step_chat_find(direction) {
  if (!state) return;
  rebuild(); // Enter can race the pending DOM update notification.
  if (state.matches.length) {
    state.index = (state.index + direction + state.matches.length) % state.matches.length;
  }
  paint(true);
}

export function stop_chat_find() {
  state?.observer.disconnect();
  cancelAnimationFrame(state?.pending);
  state = null;
  CSS.highlights?.delete(ALL);
  CSS.highlights?.delete(ACTIVE);
}
