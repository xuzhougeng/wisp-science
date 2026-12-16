import { test, expect, type Page } from "@playwright/test";
import { tauriMock } from "./mock-tauri";

// A conversation switch draws the newest turns in the frame that answers the
// click and adds the earlier ones above them afterwards.
const TURNS = 12;

async function setup(page: Page) {
  await page.addInitScript(tauriMock);
  await page.addInitScript((turns: number) => {
    const w = window as any;
    const invoke = w.__TAURI__.core.invoke;
    w.firstPaint = { gate: null as Promise<void> | null, release: null as null | (() => void) };
    w.__TAURI__.core.invoke = async (cmd: string, args: any) => {
      const arg = (key: string) => args instanceof Map ? args.get(key) : args?.[key];
      if (cmd === "list_sessions_page") return {
        items: [
          { id: "paint-long", title: "Long conversation", ts: 2, folder_id: null },
          { id: "paint-short", title: "Short conversation", ts: 1, folder_id: null },
        ],
        next_cursor: null,
        running_ids: [],
      };
      if (cmd === "load_session" && arg("id") === "paint-long") {
        if (w.firstPaint.gate) await w.firstPaint.gate;
        return {
          items: Array.from({ length: turns }, (_, index) => [
            { role: "user", text: `Question ${index + 1} of the long conversation` },
            { role: "assistant", text: `Answer ${index + 1} of the long conversation\n\n${"More detail. ".repeat(40)}` },
          ]).flat(),
          next_before_seq: null,
          user_offset: 0,
        };
      }
      if (cmd === "load_session" && arg("id") === "paint-short") return {
        items: [
          { role: "user", text: "Only question of the short conversation" },
          { role: "assistant", text: "Only answer of the short conversation" },
        ],
        next_before_seq: null,
        user_offset: 0,
      };
      return invoke(cmd, args);
    };
  }, TURNS);
  await page.goto("/");
  await page.locator(".proj-card-main").first().click();
  await expect(page.locator('[data-session-id="paint-long"]')).toBeVisible();
}

const question = (page: Page, turn: number) =>
  page.getByText(`Question ${turn} of the long conversation`, { exact: true });
const userRows = (page: Page) => page.locator("#chat-thread [data-user-index]");

async function atLatest(page: Page) {
  return page.evaluate(() => {
    const scroller = document.getElementById("chat-scroller")!;
    return scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight;
  });
}

test("a switch draws the newest turns first, then fills the window above them without moving the view", async ({ page }) => {
  await setup(page);
  // First visit: everything arrives, in order, with the view at the latest turn.
  await page.locator('[data-session-id="paint-long"]').click();
  await expect(question(page, TURNS)).toBeVisible();
  await expect(userRows(page)).toHaveCount(TURNS);
  await expect(userRows(page).first()).toContainText("Question 1 of");
  await expect.poll(() => atLatest(page)).toBeLessThan(4);

  await page.locator('[data-session-id="paint-short"]').click();
  await expect(page.getByText("Only answer of the short conversation", { exact: true })).toBeVisible();
  // A conversation shorter than the first paint is simply drawn.
  await expect(userRows(page)).toHaveCount(1);

  // Coming back with the saved page held: the cached rows are shown at once,
  // but only the newest turns, because the rest waits for the page.
  await page.evaluate(() => {
    const w = window as any;
    w.firstPaint.gate = new Promise<void>(resolve => { w.firstPaint.release = resolve; });
  });
  await page.locator('[data-session-id="paint-long"]').click();
  await expect(question(page, TURNS)).toBeVisible();
  await expect(userRows(page)).toHaveCount(3);
  await expect(question(page, 1)).toHaveCount(0);
  await expect(userRows(page).first()).toContainText(`Question ${TURNS - 2} of`);

  // The page arrives: earlier turns are added above, the view stays at latest.
  // The rows already shown stay in the DOM. Taking them out and putting them
  // back lays each one out again on every step and reloads embedded frames.
  await page.evaluate(() => {
    const w = window as any;
    w.firstPaint.detached = 0;
    new MutationObserver((records) => {
      for (const record of records) {
        for (const node of record.removedNodes) {
          if (node instanceof Element && node.matches(".msg")) w.firstPaint.detached += 1;
        }
      }
    }).observe(document.getElementById("chat-thread")!, { childList: true });
    w.firstPaint.release();
  });
  await expect(userRows(page)).toHaveCount(TURNS);
  await expect(userRows(page).first()).toContainText("Question 1 of");
  await expect(question(page, TURNS)).toBeVisible();
  await expect.poll(() => atLatest(page)).toBeLessThan(4);
  expect(await page.evaluate(() => (window as any).firstPaint.detached)).toBe(0);
});
