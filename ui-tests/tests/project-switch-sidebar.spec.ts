import { test, expect, type Page } from "@playwright/test";
import { tauriMock } from "./mock-tauri";

// The sidebar's conversations and groups belong to one project. Switching
// projects must never draw the previous project's rows inside the next one:
// not while the next project is still opening, and not when a reply that was
// requested for the previous project arrives late.
//
// The mock answers the list commands for whichever project is open when the
// command runs, as the backend does, and can hold a reply back so it arrives
// after a switch.
async function setup(page: Page, otherRows: Array<{ id: string; title: string }> = [
  { id: "beta-1", title: "Beta conversation" },
]) {
  await page.addInitScript(tauriMock);
  await page.addInitScript((otherProjectRows: Array<{ id: string; title: string }>) => {
    const w = window as any;
    const invoke = w.__TAURI__.core.invoke;
    const holds: Record<string, { wait: Promise<void>; release: () => void }> = {};
    w.sw = {
      active: "",
      held: 0,
      // Turns in progress are reported for the whole application, whichever
      // project the window shows.
      running: [] as string[],
      latest: {} as Record<string, string>,
      alphaReply: "Alpha reply so far",
      hold(key: string) {
        let release!: () => void;
        const wait = new Promise<void>((resolve) => (release = resolve));
        holds[key] = { wait, release };
      },
      release(key: string) {
        holds[key]?.release();
        delete holds[key];
      },
    };
    const held = async (key: string) => {
      const hold = holds[key];
      if (!hold) return;
      w.sw.held += 1;
      await hold.wait;
    };
    const row = (id: string, title: string, ts: number) => ({ id, title, ts, folder_id: null });
    w.__TAURI__.core.invoke = async (cmd: string, args: any) => {
      const arg = (key: string) => args instanceof Map ? args.get(key) : args?.[key];
      if (cmd === "open_project") {
        const id = String(arg("id"));
        await held(`open:${id}`);
        const result = await invoke(cmd, args);
        w.sw.active = id;
        return result;
      }
      if (cmd === "latest_used_session") return w.sw.latest[w.sw.active] ?? null;
      if (cmd === "load_session" && arg("id") === "alpha-1") {
        await held("load:alpha-1");
        return {
          items: [
            { role: "user", text: "Alpha question" },
            { role: "assistant", text: w.sw.alphaReply },
          ],
          next_before_seq: null,
          user_offset: 0,
        };
      }
      if (cmd === "list_folders") {
        const project = w.sw.active;
        await held(`folders:${project}`);
        return project === "default" ? [{ id: "alpha-group", name: "Alpha group" }] : [];
      }
      if (cmd === "list_sessions_page") {
        // Answered for the project that was open when the command ran, however
        // late the reply is delivered.
        const project = w.sw.active;
        const older = Boolean(arg("cursor"));
        const running_ids = [...w.sw.running];
        let reply = { items: [] as any[], next_cursor: null as any, running_ids };
        if (project === "default" && older) {
          reply = {
            items: [row("alpha-0", "Alpha earlier conversation", 1)],
            next_cursor: { id: "alpha-0", ts: 1 },
            running_ids,
          };
        } else if (project === "default") {
          reply = {
            items: [row("alpha-1", "Alpha conversation", 2)],
            next_cursor: { id: "alpha-1", ts: 2 },
            running_ids,
          };
        } else if (project === "other") {
          reply = {
            items: otherProjectRows.map((item, index) => row(item.id, item.title, 10 - index)),
            next_cursor: null,
            running_ids,
          };
        }
        await held(`sessions:${project}:${older ? "older" : "first"}`);
        return reply;
      }
      return invoke(cmd, args);
    };
  }, otherRows);
  await page.goto("/");
}

const session = (page: Page, id: string) => page.locator(`.sidebar [data-session-id="${id}"]`);
const alphaGroup = (page: Page) => page.locator('.sidebar [data-folder-id="alpha-group"]');
const emptyHint = (page: Page) => page.locator(".sidebar .side-list .side-hint");
const loadEarlier = (page: Page) => page.locator(".sidebar .side-load-more");
const hold = (page: Page, key: string) => page.evaluate((k) => (window as any).sw.hold(k), key);
const release = (page: Page, key: string) => page.evaluate((k) => (window as any).sw.release(k), key);
const heldReplies = (page: Page) => page.evaluate(() => (window as any).sw.held as number);

// A released reply is handled in microtasks; two frames later the sidebar has
// drawn whatever it was going to draw from it.
const settle = (page: Page) => page.evaluate(() => new Promise<void>((resolve) =>
  requestAnimationFrame(() => requestAnimationFrame(() => resolve()))));

async function openAlpha(page: Page) {
  await page.locator(".proj-card-main").first().click();
  await expect(page.locator(".proj-name")).toHaveText("wisp-science");
}

async function switchTo(page: Page, project: string) {
  await page.locator(".proj-switch").click();
  await page.locator(".proj-menu").getByRole("button", { name: project }).click();
}

const switchToOther = (page: Page) => switchTo(page, "Other project");

// The backend appends to the saved reply and tells every window about it.
const streamAlpha = (page: Page, delta: string) => page.evaluate((text) => {
  const w = window as any;
  w.sw.alphaReply += text;
  w.__tauriEmit("agent", { kind: "Text", frame_id: "alpha-1", delta: text });
}, delta);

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
