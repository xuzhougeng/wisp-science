import { test, expect, type Page } from "@playwright/test";
import { hold, openAlpha, release, session, setup, switchToOther } from "./project-switch";

// Switching projects keeps the outgoing project's frame on screen while the
// next project is opened and drawn underneath, then shows it in one step. The
// frames in between (an empty conversation, an unnamed project, an empty
// sidebar) exist in the page but are never drawn, unless the open is slow
// enough that showing its progress is better than a still window.
//
// The browser does not produce frames during a hold, so these tests read the
// page itself at the two moments that matter: right after the old workspace
// was torn down, and when the hold ends.

type Snapshot = { project: string; sessions: string[]; welcome: boolean; chat: string };
type Hold = { state: "waiting" | "held" | "shown"; torn: Snapshot | null; shown: Snapshot | null };

// By default a hold in these tests ends only when the page says it is
// complete, never because time ran out, so a slow machine cannot change what
// a test sees.
async function watchHolds(page: Page) {
  await page.addInitScript(() => {
    const w = window as any;
    w.__WISP_SCREEN_HOLD_MAX_MS = 60_000;
    w.holds = [];
    const start = (document as any).startViewTransition?.bind(document);
    if (!start) return;
    const snapshot = () => ({
      project: document.querySelector(".proj-name")?.textContent ?? "",
      sessions: [...document.querySelectorAll(".sidebar [data-session-id]")]
        .map((row) => row.getAttribute("data-session-id")),
      welcome: Boolean(document.querySelector(".chat .empty")),
      chat: document.querySelector(".chat")?.textContent ?? "",
    });
    (document as any).startViewTransition = (update: () => unknown) => {
      const record = { state: "waiting", torn: null as any, shown: null as any };
      w.holds.push(record);
      return start(async () => {
        record.state = "held";
        const built = update();
        record.torn = snapshot();
        await built;
        record.shown = snapshot();
        record.state = "shown";
      });
    };
  });
}

const holds = (page: Page) => page.evaluate(() => (window as any).holds as Hold[]);
const lastHold = async (page: Page) => (await holds(page)).at(-1)!;
// The newest hold, once it has ended. A row can be in the page while the hold
// that will reveal it is still waiting for something else.
async function endedHold(page: Page) {
  await expect.poll(async () => (await lastHold(page)).state).toBe("shown");
  return lastHold(page);
}
// How each hold ended, as the application recorded it.
const outcomes = (page: Page) => page.evaluate(() =>
  performance.getEntriesByName("wisp.screen_hold").map((entry) => (entry as PerformanceMeasure).detail.outcome as string));

async function openBothWithConversations(page: Page) {
  await watchHolds(page);
  await setup(page);
  await page.evaluate(() => {
    (window as any).sw.latest = { default: "alpha-1", other: "beta-1" };
  });
  await openAlpha(page);
  await expect(page.getByText("Alpha reply so far", { exact: true })).toBeVisible();
}

test("switching projects shows the next project complete in one step", async ({ page }) => {
  await openBothWithConversations(page);
  const before = (await holds(page)).length;

  await switchToOther(page);
  await expect(page.getByText("Beta reply", { exact: true })).toBeVisible();

  const swap = await endedHold(page);
  expect((await holds(page)).length).toBe(before + 1);
  // Underneath the held frame the old workspace was torn down as before...
  expect(swap.torn).toMatchObject({ project: "Opening project…", sessions: [], welcome: true });
  expect(swap.torn!.chat).not.toContain("Alpha reply");
  // ...and the first frame drawn afterwards already has the project's name,
  // its conversations and the conversation it resumes.
  expect(swap.shown).toMatchObject({ project: "Other project", sessions: ["beta-1"], welcome: false });
  expect(swap.shown!.chat).toContain("Beta reply");
  expect((await outcomes(page)).at(-1)).toBe("settled");
});

test("entering a project from the project page shows it complete in one step", async ({ page }) => {
  await watchHolds(page);
  await setup(page);
  await page.evaluate(() => {
    (window as any).sw.latest = { default: "alpha-1" };
  });
  await openAlpha(page);
  await expect(page.getByText("Alpha reply so far", { exact: true })).toBeVisible();

  const entry = await endedHold(page);
  expect(entry.shown).toMatchObject({ project: "wisp-science", sessions: ["alpha-1"], welcome: false });
  expect(entry.shown!.chat).toContain("Alpha reply so far");
  expect((await outcomes(page)).at(-1)).toBe("settled");
});

test("a project with no conversation to resume is shown once its lists have arrived", async ({ page }) => {
  await watchHolds(page);
  await setup(page);
  await openAlpha(page);
  await expect(session(page, "alpha-1")).toBeVisible();

  await hold(page, "sessions:other:first");
  await switchToOther(page);
  await expect.poll(async () => (await lastHold(page)).state).toBe("held");
  await expect(page.locator(".proj-name")).toHaveText("Other project");
  expect((await lastHold(page)).state).toBe("held");

  await release(page, "sessions:other:first");
  await expect(session(page, "beta-1")).toBeVisible();
  const swap = await endedHold(page);
  expect(swap.shown).toMatchObject({ project: "Other project", sessions: ["beta-1"], welcome: true });
  expect((await outcomes(page)).at(-1)).toBe("settled");
});

test("a slow open stops holding the old frame and shows its progress", async ({ page }) => {
  await openBothWithConversations(page);

  await hold(page, "open:other");
  await page.evaluate(() => {
    (window as any).__WISP_SCREEN_HOLD_MAX_MS = 50;
  });
  const before = (await outcomes(page)).length;
  await switchToOther(page);
  await expect.poll(async () => (await outcomes(page)).length).toBe(before + 1);
  expect((await outcomes(page)).at(-1)).toBe("timeout");
  // The window now shows the project still opening rather than a still frame.
  const slow = await endedHold(page);
  expect(slow.shown).toMatchObject({ project: "Opening project…", sessions: [] });
  expect(slow.shown!.chat).not.toContain("Beta reply");
  await expect(page.locator(".proj-name")).toHaveText("Opening project…");

  await release(page, "open:other");
  await expect(page.getByText("Beta reply", { exact: true })).toBeVisible();
  await expect(page.locator(".proj-name")).toHaveText("Other project");
});

test("a project that fails to open ends the hold at once", async ({ page }) => {
  await openBothWithConversations(page);
  await page.evaluate(() => {
    (window as any).sw.failOpen = "other";
  });

  const before = (await outcomes(page)).length;
  await switchToOther(page);
  await expect(page.locator(".proj-card-main").first()).toBeVisible();
  await expect.poll(async () => (await outcomes(page)).length).toBe(before + 1);
  expect((await outcomes(page)).at(-1)).toBe("settled");
});

test("a second switch during the hold wins and the first is never shown", async ({ page }) => {
  await openBothWithConversations(page);
  const before = (await holds(page)).length;

  await hold(page, "open:other");
  await switchToOther(page);
  await expect.poll(async () => (await lastHold(page)).state).toBe("held");
  // No frame is produced during a hold, so act on the page directly.
  await page.evaluate(() => {
    (document.querySelector(".proj-switch") as HTMLElement).click();
    const row = [...document.querySelectorAll(".proj-menu .proj-menu-row")]
      .find((button) => button.textContent?.includes("wisp-science")) as HTMLElement;
    row.click();
  });
  await release(page, "open:other");

  await expect(page.locator(".proj-name")).toHaveText("wisp-science");
  await expect(page.getByText("Alpha reply so far", { exact: true })).toBeVisible();
  await expect(session(page, "alpha-1")).toBeVisible();
  await expect(session(page, "beta-1")).toHaveCount(0);
  await expect(page.getByText("Beta reply", { exact: true })).toHaveCount(0);
  expect((await holds(page)).length).toBe(before + 2);
});

test("without frame holding a switch still completes", async ({ page }) => {
  await page.addInitScript(() => {
    (document as any).startViewTransition = undefined;
  });
  await setup(page);
  await page.evaluate(() => {
    (window as any).sw.latest = { default: "alpha-1", other: "beta-1" };
  });
  await openAlpha(page);
  await expect(page.getByText("Alpha reply so far", { exact: true })).toBeVisible();

  await switchToOther(page);
  await expect(page.getByText("Beta reply", { exact: true })).toBeVisible();
  await expect(page.locator(".proj-name")).toHaveText("Other project");
  await expect(session(page, "beta-1")).toBeVisible();
  await expect(session(page, "alpha-1")).toHaveCount(0);
  expect(await outcomes(page)).toEqual([]);
});
