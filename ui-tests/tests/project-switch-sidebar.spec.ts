import { test, expect } from "@playwright/test";
import {
  alphaGroup, emptyHint, heldReplies, hold, loadEarlier, openAlpha, release, session, settle, setup,
  streamAlpha, switchTo, switchToOther,
} from "./project-switch";

// The sidebar's conversations and groups belong to one project. Switching
// projects must never draw the previous project's rows inside the next one:
// not while the next project is still opening, and not when a reply that was
// requested for the previous project arrives late.

test("a project switch empties the sidebar until the next project's lists arrive", async ({ page }) => {
  await setup(page);
  await openAlpha(page);
  await expect(session(page, "alpha-1")).toBeVisible();
  await expect(alphaGroup(page).first()).toBeVisible();
  await expect(loadEarlier(page)).toBeVisible();

  await hold(page, "open:other");
  await switchToOther(page);

  // The next project's shell is on screen while its database opens. Nothing
  // of the previous project may be listed in it, and an empty list is not yet
  // "no conversations".
  await expect(page.locator(".proj-name")).toHaveText("Opening project…");
  await expect(session(page, "alpha-1")).toHaveCount(0);
  await expect(alphaGroup(page)).toHaveCount(0);
  await expect(loadEarlier(page)).toHaveCount(0);
  await expect(emptyHint(page)).toHaveCount(0);

  await release(page, "open:other");
  await expect(session(page, "beta-1")).toBeVisible();
  await expect(page.locator(".proj-name")).toHaveText("Other project");
  await expect(session(page, "alpha-1")).toHaveCount(0);
  await expect(alphaGroup(page)).toHaveCount(0);
});

test("an empty project says so only once its own list has arrived", async ({ page }) => {
  await setup(page, []);
  await openAlpha(page);
  await expect(session(page, "alpha-1")).toBeVisible();

  await hold(page, "sessions:other:first");
  await switchToOther(page);
  await expect(page.locator(".proj-name")).toHaveText("Other project");
  await expect.poll(() => heldReplies(page)).toBeGreaterThan(0);
  await expect(session(page, "alpha-1")).toHaveCount(0);
  await expect(emptyHint(page)).toHaveCount(0);

  await release(page, "sessions:other:first");
  await expect(emptyHint(page)).toBeVisible();
});

test("a list requested for the project being left cannot fill the next one", async ({ page }) => {
  await setup(page);
  // The first project's own lists are still loading when the user moves on.
  await hold(page, "sessions:default:first");
  await hold(page, "folders:default");
  await openAlpha(page);
  await expect.poll(() => heldReplies(page)).toBeGreaterThan(1);

  await switchToOther(page);
  await expect(session(page, "beta-1")).toBeVisible();

  await release(page, "sessions:default:first");
  await release(page, "folders:default");
  await settle(page);
  await expect(session(page, "alpha-1")).toHaveCount(0);
  await expect(alphaGroup(page)).toHaveCount(0);
  await expect(loadEarlier(page)).toHaveCount(0);
  await expect(session(page, "beta-1")).toBeVisible();
});

test("an earlier page requested for the project being left is not appended to the next one", async ({ page }) => {
  await setup(page);
  await openAlpha(page);
  await expect(session(page, "alpha-1")).toBeVisible();

  await hold(page, "sessions:default:older");
  await loadEarlier(page).click();
  await expect.poll(() => heldReplies(page)).toBe(1);

  await switchToOther(page);
  await expect(session(page, "beta-1")).toBeVisible();

  await release(page, "sessions:default:older");
  await settle(page);
  await expect(session(page, "alpha-0")).toHaveCount(0);
  await expect(loadEarlier(page)).toHaveCount(0);
  await expect(session(page, "beta-1")).toBeVisible();
});

test("a reply still streaming in the project being left carries on and is there on return", async ({ page }) => {
  await setup(page);
  await page.evaluate(() => {
    const sw = (window as any).sw;
    sw.running = ["alpha-1"];
    sw.latest = { default: "alpha-1" };
  });
  await openAlpha(page);
  await expect(page.getByText("Alpha reply so far", { exact: true })).toBeVisible();
  await expect(session(page, "alpha-1")).toHaveClass(/running/);
  await streamAlpha(page, " and more");
  await expect(page.getByText("Alpha reply so far and more", { exact: true })).toBeVisible();

  await switchToOther(page);
  await expect(session(page, "beta-1")).toBeVisible();
  await expect(session(page, "alpha-1")).toHaveCount(0);
  await expect(session(page, "beta-1")).not.toHaveClass(/running/);
  // The turn keeps writing while the other project is on screen. None of it
  // may be drawn there.
  await streamAlpha(page, " while away");
  await settle(page);
  await expect(page.getByText("Alpha reply so far", { exact: false })).toHaveCount(0);
  await expect(session(page, "alpha-1")).toHaveCount(0);

  // Back in the first project the reply is drawn from what the window kept,
  // before the saved conversation has been read again.
  await hold(page, "load:alpha-1");
  await switchTo(page, "wisp-science");
  await expect(page.getByText("Alpha reply so far and more while away", { exact: true })).toBeVisible();
  await expect(session(page, "alpha-1")).toHaveClass(/running/);

  await release(page, "load:alpha-1");
  await settle(page);
  await expect(page.getByText("Alpha reply so far and more while away", { exact: true })).toBeVisible();
  await expect(page.locator(".msg.assistant .body")).toHaveCount(1);
  await expect(session(page, "alpha-1")).toHaveClass(/running/);
});
