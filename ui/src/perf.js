// Renderer performance attribution: not only "how long was the longest stall"
// (the health counters in api.js) but "what was this window doing at the time".
//
// Four kinds of measurement share one bounded table keyed by a label:
//   block  synchronous main-thread work: a Rust `perf_scope`, a backend event handler
//   ipc    time awaiting a backend command (latency, not main-thread time)
//   input  a click or key press until the frame that shows its result
//   stall  a frame that took 50 ms or longer, attributed to the work recorded inside it
//
// Labels are code-defined names only (scope names, command and event names, an
// element's tag and first class). Message text, paths, ids and attribute values
// other than `data-perf` never enter a label, so the table can go to the log
// and to feedback as it is.

const SLOW_MS = { block: 50, ipc: 300, input: 100, stall: 50 };
const MAX_ENTRIES = 96;
const MAX_LABEL_CHARS = 48;
const MAX_RECENT = 64;
/** Blocks shorter than this cannot explain a stall and would only push the
 * marks that can out of the recent list while a reply streams. */
const NOTE_BLOCK_MS = 4;
/** Frames are sampled only this long after the last recorded activity, so an
 * idle window schedules no animation frames. */
const SAMPLE_MS = 500;
/** A gap this long is a suspended or hidden window, not a stall. */
const MAX_STALL_MS = 30_000;
const CLASS_TOKEN = /^[a-z][a-z0-9_-]{0,31}$/;
const STATIC_ID = /^[a-z][a-z-]{0,31}$/;
const INTERACTIVE = "[data-perf],button,a,input,textarea,select,summary,label,[role],[tabindex]";
/** Rendered Markdown: its tags can carry class names that came from content. */
const CONTENT = ".md";

const entries = new Map();
/** Recent blocks ({start < end}) and marks ({start === end}), oldest first. */
const recent = [];
let frames = 0;
let slowFrames = 0;
let started = false;

const bounded = (value) => Math.min(1_000_000, Math.max(0, Math.round(value) || 0));

function cleanLabel(text) {
  return String(text ?? "").replace(/[^A-Za-z0-9_.:#\- ]+/g, "").trim().slice(0, MAX_LABEL_CHARS) || "unknown";
}

function record(kind, label, ms) {
  if (!(ms >= 0)) return;
  let key = `${kind}|${label}`;
  let entry = entries.get(key);
  if (!entry) {
    if (entries.size >= MAX_ENTRIES) {
      label = "other";
      key = `${kind}|other`;
      entry = entries.get(key);
    }
    if (!entry) {
      entry = { kind, label, count: 0, slow: 0, totalMs: 0, slowMs: 0, maxMs: 0 };
      entries.set(key, entry);
    }
  }
  entry.count += 1;
  entry.totalMs += ms;
  if (ms > entry.maxMs) entry.maxMs = ms;
  if (ms >= SLOW_MS[kind]) {
    entry.slow += 1;
    entry.slowMs += ms;
  }
}

function note(label, start, end) {
  recent.push({ label, start, end });
  if (recent.length > MAX_RECENT) recent.shift();
}

// ---- stalls: frame gaps while the window is being used ---------------------

let sampling = false;
let lastFrame = 0;
let lastFrameEpoch = 0;
let activeUntil = 0;
/** Bumped whenever focus or visibility changes: a frame or an interaction that
 * spans such a change was delayed by the platform, not by this page. */
let epoch = 0;
let lastScroll = { target: null, label: "", at: -Infinity };

function watching() {
  return document.visibilityState === "visible" && document.hasFocus();
}

function kick(now) {
  activeUntil = now + SAMPLE_MS;
  if (sampling || !started || !watching()) return;
  sampling = true;
  lastFrame = now;
  lastFrameEpoch = epoch;
  requestAnimationFrame(onFrame);
}

function onFrame() {
  const now = performance.now();
  if (lastFrameEpoch === epoch && watching()) {
    frames += 1;
    const gap = now - lastFrame;
    if (gap >= SLOW_MS.stall && gap < MAX_STALL_MS) {
      slowFrames += 1;
      record("stall", perf_attribute(lastFrame, now), gap);
    }
  }
  lastFrame = now;
  lastFrameEpoch = epoch;
  if (now < activeUntil && document.visibilityState === "visible") requestAnimationFrame(onFrame);
  else sampling = false;
}

/** Name what filled the stall `[start, end]`: the longest stretch inside it,
 * where a stretch is a recorded block, or the unrecorded time that follows a
 * mark (a backend reply or an input, whose handlers run right after it).
 * Unrecorded time after nothing falls back to the element being scrolled, then
 * to `unattributed`, which is where a new `perf_scope` is needed. */
export function perf_attribute(start, end) {
  const inside = recent.filter((item) => item.end >= start && item.start <= end)
    .sort((a, b) => a.start - b.start);
  let cursor = start;
  let mark = "";
  let best = "";
  let bestMs = 0;
  const offer = (label, ms) => {
    if (ms > bestMs) {
      bestMs = ms;
      best = label;
    }
  };
  for (const item of inside) {
    const from = Math.max(item.start, start);
    if (from > cursor) {
      offer(mark, from - cursor);
      cursor = from;
      mark = "";
    }
    if (item.end > item.start) {
      const to = Math.min(item.end, end);
      offer(item.label, to - from);
      if (to > cursor) {
        cursor = to;
        mark = "";
      }
    } else if (from === cursor) {
      mark = item.label;
    }
  }
  offer(mark, end - cursor);
  if (best) return best;
  if (lastScroll.label && lastScroll.at >= start - 100 && lastScroll.at <= end) return `scroll ${lastScroll.label}`;
  return "unattributed";
}

// ---- labels for DOM targets ------------------------------------------------

function elementLabel(el) {
  const named = el.getAttribute("data-perf");
  if (named) return cleanLabel(named);
  const tag = el.localName;
  if (el.closest(CONTENT)) return `content ${tag}`;
  const first = el.classList?.[0] ?? "";
  if (CLASS_TOKEN.test(first)) return `${tag}.${first}`;
  return STATIC_ID.test(el.id ?? "") ? `${tag}#${el.id}` : tag;
}

function interactionLabel(target) {
  const el = target instanceof Element ? target : null;
  const hit = el?.closest(INTERACTIVE);
  return hit ? elementLabel(hit) : "other";
}

// ---- input: event to the next painted frame --------------------------------

let pendingInputs = [];
let inputFrame = false;

function onInteraction(event) {
  const now = performance.now();
  const label = `${event.type} ${interactionLabel(event.target)}`;
  note(`input:${label}`, now, now);
  kick(now);
  // Time queued behind a busy main thread counts: that is the delay felt.
  const stamp = event.timeStamp;
  const at = stamp > 0 && stamp <= now && now - stamp < 10_000 ? stamp : now;
  if (pendingInputs.length < 32) pendingInputs.push({ label, at, epoch });
  if (inputFrame) return;
  inputFrame = true;
  // A timer queued from an animation frame runs after that frame is painted.
  requestAnimationFrame(() => setTimeout(flushInputs, 0));
}

function flushInputs() {
  inputFrame = false;
  const batch = pendingInputs;
  pendingInputs = [];
  const now = performance.now();
  for (const input of batch) {
    const ms = now - input.at;
    if (input.epoch === epoch && ms < MAX_STALL_MS) record("input", input.label, ms);
  }
}

function onScroll(event) {
  const now = performance.now();
  if (lastScroll.target !== event.target) {
    const el = event.target instanceof Element ? event.target : null;
    lastScroll = { target: event.target, label: el ? elementLabel(el) : "document", at: now };
  } else {
    lastScroll.at = now;
  }
  kick(now);
}

// ---- recording entry points ------------------------------------------------

export function perf_now() {
  return performance.now();
}

/** Synchronous main-thread work that began at `started` (a `perf_now` value)
 * and ends now. `label` must be a code-defined name. */
export function perf_block(label, started) {
  const now = performance.now();
  const ms = now - started;
  record("block", label, ms);
  if (ms >= NOTE_BLOCK_MS) note(label, started, now);
  // The style, layout and paint this work caused happen in the next frames.
  kick(now);
}

/** A backend command that was awaited since `started`. Its reply is a mark:
 * the code that consumes the reply runs right after this. */
export function perf_ipc(cmd, started) {
  const now = performance.now();
  const label = cleanLabel(cmd);
  record("ipc", label, now - started);
  note(`ipc:${label}`, now, now);
  kick(now);
}

/** Wrap a Tauri event listener so its handler is timed as `event:<name>`. The
 * streaming `agent` event is split by its serde tag, a variant name. */
export function perf_event_handler(event, cb) {
  const base = `event:${cleanLabel(event)}`;
  const byKind = new Map();
  return (e) => {
    const payload = e.payload;
    let label = base;
    if (event === "agent" && typeof payload?.kind === "string") {
      label = byKind.get(payload.kind);
      if (!label) {
        label = base;
        if (byKind.size < 64) {
          label = cleanLabel(`${base}.${payload.kind}`);
          byKind.set(payload.kind, label);
        }
      }
    }
    const startedAt = performance.now();
    try {
      return cb(payload);
    } finally {
      perf_block(label, startedAt);
    }
  };
}

// ---- reading the table -----------------------------------------------------

/** Entries ordered by time spent over budget, then by total time. */
export function perfEntries(limit, slowOnly) {
  return [...entries.values()]
    .filter((entry) => !slowOnly || entry.slow > 0)
    .sort((a, b) => b.slowMs - a.slowMs || b.totalMs - a.totalMs)
    .slice(0, limit)
    .map((entry) => ({
      kind: entry.kind,
      label: entry.label,
      count: bounded(entry.count),
      slow: bounded(entry.slow),
      totalMs: bounded(entry.totalMs),
      slowMs: bounded(entry.slowMs),
      maxMs: bounded(entry.maxMs),
    }));
}

export function perfFrames() {
  return { sampledFrames: bounded(frames), slowFrames: bounded(slowFrames) };
}

/** JSON for the diagnostics panel: frame counters and the top `limit` entries. */
export function perf_report(limit) {
  return JSON.stringify({ ...perfFrames(), entries: perfEntries(limit, false) });
}

export function perf_reset() {
  entries.clear();
  recent.length = 0;
  frames = 0;
  slowFrames = 0;
}

export function start_perf() {
  if (started) return;
  started = true;
  const interrupted = () => { epoch += 1; };
  window.addEventListener("focus", interrupted);
  window.addEventListener("blur", interrupted);
  document.addEventListener("visibilitychange", interrupted);
  for (const type of ["click", "keydown", "input"]) {
    window.addEventListener(type, onInteraction, { capture: true, passive: true });
  }
  document.addEventListener("scroll", onScroll, { capture: true, passive: true });
}
