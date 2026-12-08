import { test, expect, type Page } from "@playwright/test";
import { tauriMock } from "./mock-tauri";

// How a conversation switch feels: the clicked row answers at once, verified
// path links do not blink while the next check runs, and a quick load does not
// flash a "Loading" notice.
async function setup(page: Page) {
  await page.addInitScript(tauriMock);
  await page.addInitScript(() => {
    const w = window as any;
    const invoke = w.__TAURI__.core.invoke;
    w.feelTest = { loads: [] as string[], classifyGate: null as Promise<void> | null, classifyFails: false, loadGate: null as Promise<void> | null };
    w.__TAURI__.core.invoke = async (cmd: string, args: any) => {
      const arg = (key: string) => args instanceof Map ? args.get(key) : args?.[key];
      if (cmd === "list_sessions_page") return {
        items: ["a", "b", "c"].map((name, index) => ({
          id: `feel-${name}`, title: `Session ${name.toUpperCase()}`, ts: 3 - index, folder_id: null,
        })),
        next_cursor: null,
        running_ids: [],
      };
      if (cmd === "load_session" && String(arg("id")).startsWith("feel-")) {
        w.feelTest.loads.push(String(arg("id")));
        if (w.feelTest.loadGate) await w.feelTest.loadGate;
        return {
          items: [
            { role: "user", text: `Question for ${arg("id")}` },
            { role: "assistant", text: `Answer for ${arg("id")}: see \`results/table.csv\`.` },
          ],
          next_before_seq: null,
          user_offset: 0,
        };
      }
      if (cmd === "classify_workspace_paths") {
        if (w.feelTest.classifyGate) await w.feelTest.classifyGate;
        if (w.feelTest.classifyFails) throw new Error("workspace offline");
        return Object.fromEntries((arg("paths") ?? []).map((path: string) => [path, "file"]));
      }
      return invoke(cmd, args);
    };
  });
  await page.goto("/");
  await page.locator(".proj-card-main").first().click();
  await expect(page.locator('[data-session-id="feel-a"]')).toBeVisible();
}

const row = (page: Page, id: string) => page.locator(`[data-session-id="${id}"]`);
const answer = (page: Page, id: string) => page.locator(".msg.assistant").filter({ hasText: `Answer for ${id}` });
const pathLink = (page: Page, id: string) => answer(page, id).locator('a[data-workspace-path]');

async function open(page: Page, id: string) {
  await row(page, id).click();
  await expect(answer(page, id)).toBeVisible();
}

test("a clicked conversation is highlighted before its transcript is swapped, and a superseded click never loads", async ({ page }) => {
  await setup(page);
  await open(page, "feel-a");
  // Two clicks in one task: the state right after them is what the next frame paints.
  const afterClicks = await page.evaluate(() => {
    const click = (id: string) => (document.querySelector(`[data-session-id="${id}"]`) as HTMLElement).click();
    click("feel-b");
    click("feel-c");
    const active = (id: string) => document.querySelector(`[data-session-id="${id}"]`)!.classList.contains("active");
    return {
      a: active("feel-a"), b: active("feel-b"), c: active("feel-c"),
      stillShowsA: document.querySelector(".chat")!.textContent!.includes("Answer for feel-a"),
    };
  });
  expect(afterClicks).toEqual({ a: false, b: false, c: true, stillShowsA: true });
  await expect(answer(page, "feel-c")).toBeVisible();
  await expect(row(page, "feel-c")).toHaveClass(/\bactive\b/);
  await expect(row(page, "feel-b")).not.toHaveClass(/\bactive\b/);
  expect(await page.evaluate(() => (window as any).feelTest.loads)).toEqual(["feel-a", "feel-c"]);
  // The keyboard takes the same path.
  await row(page, "feel-b").focus();
  await page.keyboard.press("Enter");
  await expect(answer(page, "feel-b")).toBeVisible();
  await expect(row(page, "feel-b")).toHaveClass(/\bactive\b/);
});

test("verified path links stay links while the next conversation's paths are checked, and a failed check clears them", async ({ page }) => {
  await setup(page);
  await open(page, "feel-a");
  await expect(pathLink(page, "feel-a")).toBeVisible();
  await page.evaluate(() => {
    const w = window as any;
    w.feelTest.classifyGate = new Promise<void>(resolve => { w.feelTest.releaseClassify = resolve; });
  });
  await open(page, "feel-b");
  // The check for this conversation has not answered, yet the path it shares
  // with the previous one was verified a moment ago in the same project.
  await expect(pathLink(page, "feel-b")).toBeVisible();
  await page.evaluate(() => {
    const w = window as any;
    w.feelTest.classifyFails = true;
    w.feelTest.releaseClassify();
  });
  await expect(pathLink(page, "feel-b")).toHaveCount(0);
  await expect(answer(page, "feel-b").locator("code").filter({ hasText: "results/table.csv" })).toBeVisible();
});

test("the loading notice waits before it appears", async ({ page }) => {
  await setup(page);
  await page.evaluate(() => {
    const w = window as any;
    w.feelTest.loadGate = new Promise<void>(resolve => { w.feelTest.releaseLoad = resolve; });
  });
  await row(page, "feel-a").click();
  const notice = page.getByTestId("transcript-loading");
  // A load that takes long still gets its notice, after the delay.
  await expect(notice).toBeVisible();
  expect(await notice.evaluate(element => {
    const style = getComputedStyle(element);
    return { name: style.animationName, delay: style.animationDelay, fill: style.animationFillMode };
  })).toEqual({ name: "transcript-loading-appear", delay: "0.18s", fill: "both" });
  await page.evaluate(() => (window as any).feelTest.releaseLoad());
  await expect(answer(page, "feel-a")).toBeVisible();
  await expect(notice).toHaveCount(0);
});
