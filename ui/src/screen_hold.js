// Keep the frame that is on screen while the page is rebuilt underneath it,
// then show the rebuilt page in one step.
//
// A navigation that replaces the whole workspace (switching projects) tears the
// old one down at once and receives the new one in pieces: its name, its lists,
// its conversation. Drawn as they arrive, those pieces are several different
// screens within a fraction of a second. `document.startViewTransition` stops
// the browser producing frames from the moment its callback runs until the
// promise the callback returns settles, so the old frame stays up and the next
// frame drawn is the finished one.
//
// Only the frames are held. The page underneath is live: timers, replies and
// events are handled as usual, and input goes to it. `requestAnimationFrame`
// callbacks do not run until the hold ends, so nothing the hold waits for may
// depend on one.
//
// The swap is not animated (`base.css` switches the default cross-fade off):
// arrival is instant (docs/ui-design-principles.md, Motion).

const MEASURE = "wisp.screen_hold";

// `apply` rebuilds the page. It is called exactly once: one frame from now
// where the browser can hold the screen, otherwise before this returns.
// Returns a function that ends the hold; calling it late or twice is harmless.
// The hold also ends by itself after `max_ms`, so a slow load falls back to
// drawing its progress instead of looking frozen.
export function hold_screen(apply, max_ms) {
  if (typeof document.startViewTransition !== "function" || document.visibilityState !== "visible") {
    apply();
    return () => {};
  }
  // Tests set this to take the wall clock out of a hold: very long, so only a
  // finished page ends it, or very short, so the timeout always does.
  const override = globalThis.__WISP_SCREEN_HOLD_MAX_MS;
  const limit = Number.isFinite(override) ? override : max_ms;
  let outcome = null;
  let started = 0;
  let finish;
  const settled = new Promise((resolve) => { finish = resolve; });
  const end = (why) => {
    if (outcome !== null) return;
    outcome = why;
    if (started) {
      try {
        performance.measure(MEASURE, { start: started, end: performance.now(), detail: { outcome } });
      } catch (_) { /* Diagnostics only. */ }
    }
    finish();
  };
  let transition;
  try {
    transition = document.startViewTransition(() => {
      started = performance.now();
      if (outcome !== null) {
        // Released before the frame was captured: nothing to hold.
        apply();
        return undefined;
      }
      setTimeout(() => end("timeout"), limit);
      try {
        apply();
      } catch (error) {
        end("error");
        throw error;
      }
      return settled;
    });
  } catch (_) {
    apply();
    return () => {};
  }
  // A newer hold or a window that went to the background skips this one. The
  // page is then drawn as it stands, which is what would have happened anyway.
  for (const step of [transition.ready, transition.updateCallbackDone, transition.finished]) {
    step.catch(() => {});
  }
  return () => end("settled");
}
