import { test, expect, type Page } from "@playwright/test";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { tauriMock } from "./mock-tauri";

/** A blank page that can import the UI's JS modules (`ui/src/*.js`) directly. */
async function openModulePage(page: Page) {
  await page.route("**/__performance-test/**", async route => {
    const file = new URL(route.request().url()).pathname.split("/").at(-1)!;
    await route.fulfill(file === "index.html"
      ? { contentType: "text/html", body: "<!doctype html><body></body>" }
      : { contentType: "text/javascript", body: readFileSync(resolve(__dirname, "../../ui/src", file), "utf8") });
  });
  await page.goto("/__performance-test/index.html");
}

test("health reports interval stalls and switch counters without transcript content", async ({ page }) => {
  await openModulePage(page);
  await page.evaluate(async () => {
    const w = window as any;
    w.snapshots = [];
    w.__TAURI__ = { core: { invoke: async (_cmd: string, args: any) => { w.snapshots.push(args.snapshot); } } };
    w.PerformanceObserver = class {
      static supportedEntryTypes = ["longtask"];
      constructor(callback: any) { w.longTask = (duration: number) => callback({ getEntries: () => [{ duration }] }); }
      observe() {}
    };
    const moduleUrl = "/__performance-test/api.js";
    w.diagnostics = await import(moduleUrl);
    w.diagnostics.start_ui_health();
  });
  await page.evaluate(() => {
    const w = window as any;
    w.longTask(900);
    w.diagnostics.report_ui_health();
  });
  await expect.poll(() => page.evaluate(() => (window as any).snapshots.at(-1).recentLongestTaskMs)).toBe(900);
  await page.evaluate(() => (window as any).diagnostics.report_ui_health());
  const next = await page.evaluate(() => (window as any).snapshots.at(-1));
  expect(next.recentLongestTaskMs).toBe(0);
  expect(next.longestTaskMs).toBe(900);
  await page.evaluate(() => {
    const api = (window as any).diagnostics;
    const stale = api.begin_transcript_switch();
    const token = api.begin_transcript_switch();
    api.record_transcript_projection(50);
    api.finish_transcript_switch(stale, 99, 999);
    api.finish_transcript_switch(token, 1, 3700);
  });
  await expect.poll(() => page.evaluate(() => (window as any).snapshots.at(-1).transcriptItems)).toBe(3700);
  const snapshot = await page.evaluate(() => (window as any).snapshots.at(-1));
  expect(snapshot).toMatchObject({ transcriptRebuilds: 1, transcriptRetries: 1, transcriptRows: 50 });
  expect(snapshot.transcriptSwitchMs).toBeGreaterThanOrEqual(0);
  const summary = await page.evaluate(() => {
    const api = (window as any).diagnostics;
    api.record_ui_fault("a private fault must not enter feedback");
    return JSON.parse(api.ui_performance_summary());
  });
  const { hotspots, ...counters } = summary;
  expect(Object.values(counters).every(value => typeof value === "number")).toBe(true);
  expect(Array.isArray(hotspots)).toBe(true);
  expect(JSON.stringify(summary)).not.toContain("private");
  expect(summary).toMatchObject({ transcriptItems: 3700, transcriptRetries: 1 });
});

test("slow work is recorded under code-defined labels and ordered by time over budget", async ({ page }) => {
  await openModulePage(page);
  const result = await page.evaluate(async () => {
    const w = window as any;
    w.__TAURI__ = { core: { invoke: async () => null } };
    const perfUrl = "/__performance-test/perf.js";
    const apiUrl = "/__performance-test/api.js";
    const perf = await import(perfUrl);
    const api = await import(apiUrl);
    const now = () => performance.now();
    // Not started: nothing samples frames, so the table holds only these calls.
    perf.perf_block("transcript.project", now() - 80);
    perf.perf_block("transcript.project", now() - 1);
    perf.perf_ipc("load_session", now() - 400);
    await api.invoke_strict("list_runs", {});
    await api.invoke_strict("ui_heartbeat", {});
    const seen: string[] = [];
    const agent = perf.perf_event_handler("agent", (payload: any) => { seen.push(payload.kind); });
    agent({ payload: { kind: "TextDelta", text: "private reply" } });
    const notice = perf.perf_event_handler("session-notice", (payload: any) => { seen.push(payload.kind); });
    notice({ payload: { kind: "private notice" } });
    const report = JSON.parse(perf.perf_report(30));
    perf.perf_reset();
    return { report, seen, afterReset: JSON.parse(perf.perf_report(30)) };
  });
  const { entries } = result.report;
  expect(entries[0]).toMatchObject({ kind: "ipc", label: "load_session", count: 1, slow: 1 });
  expect(entries[0].slowMs).toBeGreaterThanOrEqual(400);
  expect(entries[1]).toMatchObject({ kind: "block", label: "transcript.project", count: 2, slow: 1 });
  expect(entries[1].maxMs).toBeGreaterThanOrEqual(80);
  expect(entries[1].slowMs).toBeLessThan(entries[0].slowMs);
  const labels = entries.map((entry: any) => `${entry.kind} ${entry.label}`);
  expect(labels).toContain("ipc list_runs");
  expect(labels).toContain("block event:agent.TextDelta");
  // Only the streaming event is split by its variant name.
  expect(labels).toContain("block event:session-notice");
  expect(labels).not.toContain("ipc ui_heartbeat");
  expect(result.seen).toEqual(["TextDelta", "private notice"]);
  expect(JSON.stringify(result.report)).not.toContain("private");
  for (const entry of entries) {
    for (const key of ["count", "slow", "totalMs", "slowMs", "maxMs"]) expect(Number.isInteger(entry[key])).toBe(true);
  }
  expect(result.afterReset).toEqual({ sampledFrames: 0, slowFrames: 0, entries: [] });
});

test("a slow frame is named after the work recorded inside it", async ({ page }) => {
  await openModulePage(page);
  const named = await page.evaluate(async () => {
    const perfUrl = "/__performance-test/perf.js";
    const perf = await import(perfUrl);
    const now = () => performance.now();
    const nothing = perf.perf_attribute(now() - 100, now());

    // A block that fills most of the frame names it.
    const blockEnd = now();
    perf.perf_block("stream.flush_deltas", blockEnd - 120);
    const byBlock = perf.perf_attribute(blockEnd - 130, now() + 10);

    // The outer of two nested blocks names the frame.
    perf.perf_reset();
    const nestedEnd = now();
    perf.perf_block("markdown.render", nestedEnd - 60);
    perf.perf_block("transcript.project", nestedEnd - 100);
    const byOuter = perf.perf_attribute(nestedEnd - 105, now() + 5);

    // Unrecorded time right after a backend reply is the code consuming it.
    perf.perf_reset();
    const beforeReply = now();
    perf.perf_ipc("load_session", beforeReply - 10);
    const byReply = perf.perf_attribute(beforeReply - 5, now() + 300);

    // A short block inside a long unrecorded frame does not take the blame.
    perf.perf_reset();
    const shortEnd = now();
    perf.perf_block("markdown.render", shortEnd - 10);
    const byGap = perf.perf_attribute(shortEnd - 300, now() + 300);
    return { nothing, byBlock, byOuter, byReply, byGap };
  });
  expect(named).toEqual({
    nothing: "unattributed",
    byBlock: "stream.flush_deltas",
    byOuter: "transcript.project",
    byReply: "ipc:load_session",
    byGap: "unattributed",
  });
});

test("an interaction is timed to its next frame and labeled by its control, not its content", async ({ page }) => {
  await openModulePage(page);
  await page.evaluate(async () => {
    const w = window as any;
    const perfUrl = "/__performance-test/perf.js";
    w.perf = await import(perfUrl);
    w.perf.start_perf();
    document.body.innerHTML = `
      <button class="side-row" id="session-123"><span class="private-title">private title</span></button>
      <div class="md"><a class="language-private" href="#private">private link</a></div>
      <button data-perf="composer.send" class="private-state">Send</button>
      <p class="private-paragraph">private text</p>`;
    for (const selector of [".private-title", ".language-private", "[data-perf]", ".private-paragraph"]) {
      (document.querySelector(selector) as HTMLElement).click();
    }
  });
  const inputs = () => page.evaluate(() => JSON.parse((window as any).perf.perf_report(30)).entries
    .filter((entry: any) => entry.kind === "input").map((entry: any) => entry.label).sort());
  await expect.poll(inputs).toEqual([
    "click button.side-row", "click composer.send", "click content a", "click other",
  ]);
  expect(await page.evaluate(() => (window as any).perf.perf_report(30))).not.toContain("private");
});

test("heartbeat and feedback carry only the work that was over budget", async ({ page }) => {
  await openModulePage(page);
  await page.evaluate(async () => {
    const w = window as any;
    w.snapshots = [];
    w.__TAURI__ = { core: { invoke: async (cmd: string, args: any) => { if (cmd === "ui_heartbeat") w.snapshots.push(args.snapshot); } } };
    const perfUrl = "/__performance-test/perf.js";
    const apiUrl = "/__performance-test/api.js";
    const perf = await import(perfUrl);
    w.diagnostics = await import(apiUrl);
    perf.perf_block("transcript.project", performance.now() - 80);
    perf.perf_block("markdown.render", performance.now() - 1);
    perf.perf_ipc("load_session", performance.now() - 400);
    w.diagnostics.start_ui_health();
  });
  await expect.poll(() => page.evaluate(() => (window as any).snapshots.at(-1)?.hotspots?.length ?? 0)).toBeGreaterThanOrEqual(2);
  const { snapshot, summary } = await page.evaluate(() => {
    const w = window as any;
    return { snapshot: w.snapshots.at(-1), summary: JSON.parse(w.diagnostics.ui_performance_summary()) };
  });
  for (const source of [snapshot, summary]) {
    expect(source.hotspots).toContainEqual(expect.objectContaining({ kind: "ipc", label: "load_session", slow: 1 }));
    expect(source.hotspots).toContainEqual(expect.objectContaining({ kind: "block", label: "transcript.project", slow: 1 }));
    expect(source.hotspots.map((hotspot: any) => hotspot.label)).not.toContain("markdown.render");
    expect(source.hotspots.length).toBeLessThanOrEqual(8);
    expect(Number.isInteger(source.sampledFrames) && Number.isInteger(source.slowFrames)).toBe(true);
    for (const hotspot of source.hotspots) {
      for (const key of ["count", "slow", "totalMs", "slowMs", "maxMs"]) expect(Number.isInteger(hotspot[key])).toBe(true);
    }
  }
});

test("General settings show the attributed table and can reset it", async ({ page }) => {
  await page.addInitScript(tauriMock);
  await page.goto("/?mockLocale=en");
  await page.getByRole("button", { name: "Settings", exact: true }).click();
  await page.locator(".settings-nav").getByRole("button", { name: "General", exact: true }).click();
  const panel = page.getByTestId("perf-diagnostics");
  await expect(panel.getByRole("heading", { name: "Performance diagnostics" })).toBeVisible();
  // Starting the app already awaited backend commands.
  const table = panel.getByTestId("perf-table");
  await expect(table.locator('tr[data-kind="ipc"]').first()).toBeVisible();
  await expect(table.locator('tr[data-kind="ipc"]').first()).toContainText("Backend call");
  await expect(panel.getByTestId("perf-frames")).toContainText("Frames sampled while in use");
  // Opening Settings was a click on a control; it shows after a refresh.
  await panel.getByTestId("perf-refresh").click();
  await expect(table.locator('tr[data-kind="input"]').first()).toContainText("Input response");
  await expect(table.locator('tr[data-kind="input"] .perf-label').filter({ hasText: /^click / }).first()).toBeVisible();
  // Reset empties the table before reading it again.
  const rowsBefore = await table.locator("tbody tr").count();
  await panel.getByTestId("perf-reset").click();
  await expect.poll(async () => panel.locator("tbody tr").count()).toBeLessThan(rowsBefore);
  expect(await page.getByTestId("general-settings-pane").evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
});
