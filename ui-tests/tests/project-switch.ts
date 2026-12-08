import { expect, type Page } from "@playwright/test";
import { tauriMock } from "./mock-tauri";

// Two projects for the project-switch specs. The mock answers the list
// commands for whichever project is open when the command runs, as the backend
// does, and can hold a reply back (`hold` / `release`) so it arrives late.
export async function setup(page: Page, otherRows: Array<{ id: string; title: string }> = [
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
      failOpen: "",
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
        if (w.sw.failOpen === id) throw new Error(`cannot open ${id}`);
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
      if (cmd === "load_session" && arg("id") === "beta-1") {
        await held("load:beta-1");
        return {
          items: [
            { role: "user", text: "Beta question" },
            { role: "assistant", text: "Beta reply" },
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

export const session = (page: Page, id: string) => page.locator(`.sidebar [data-session-id="${id}"]`);
export const alphaGroup = (page: Page) => page.locator('.sidebar [data-folder-id="alpha-group"]');
export const emptyHint = (page: Page) => page.locator(".sidebar .side-list .side-hint");
export const loadEarlier = (page: Page) => page.locator(".sidebar .side-load-more");
export const hold = (page: Page, key: string) => page.evaluate((k) => (window as any).sw.hold(k), key);
export const release = (page: Page, key: string) => page.evaluate((k) => (window as any).sw.release(k), key);
export const heldReplies = (page: Page) => page.evaluate(() => (window as any).sw.held as number);

// A released reply is handled in microtasks; two frames later the sidebar has
// drawn whatever it was going to draw from it.
export const settle = (page: Page) => page.evaluate(() => new Promise<void>((resolve) =>
  requestAnimationFrame(() => requestAnimationFrame(() => resolve()))));

export async function openAlpha(page: Page) {
  await page.locator(".proj-card-main").first().click();
  await expect(page.locator(".proj-name")).toHaveText("wisp-science");
}

export async function switchTo(page: Page, project: string) {
  await page.locator(".proj-switch").click();
  await page.locator(".proj-menu").getByRole("button", { name: project }).click();
}

export const switchToOther = (page: Page) => switchTo(page, "Other project");

// The backend appends to the saved reply and tells every window about it.
export const streamAlpha = (page: Page, delta: string) => page.evaluate((text) => {
  const w = window as any;
  w.sw.alphaReply += text;
  w.__tauriEmit("agent", { kind: "Text", frame_id: "alpha-1", delta: text });
}, delta);
