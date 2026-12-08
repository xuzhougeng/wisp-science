// #1794: an image opened from the Files pane steps through the other images
// in the same folder with the preview's previous/next buttons and arrow keys,
// wrapping at both ends, instead of having to close and reopen each figure.
import { test, expect, type Page } from "@playwright/test";
import { tauriMock } from "./mock-tauri";
import { openWorkspaceFiles } from "./sidebar-nav";

const PIXEL = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAusB9Y9Z0mAAAAAASUVORK5CYII=";

async function openFolder(page: Page) {
  await page.addInitScript(tauriMock);
  await page.goto("/");
  await expect(page.locator(".proj-card-main").first()).toBeVisible();
  await page.evaluate((pixel) => {
    const w = window as any, original = w.__TAURI__.core.invoke;
    const fromJs = (value: any): any => value instanceof Map
      ? Object.fromEntries([...value].map(([key, item]) => [key, fromJs(item)])) : value;
    w.__TAURI__.core.invoke = async (cmd: string, input: any) => {
      const args = fromJs(input);
      if (cmd === "list_dir") {
        return [
          { name: "plots", is_dir: true, size: 0, modified_unix_millis: 0 },
          { name: "c.png", is_dir: false, size: 30, modified_unix_millis: 0 },
          { name: "notes.md", is_dir: false, size: 12, modified_unix_millis: 0 },
          { name: "a.png", is_dir: false, size: 10, modified_unix_millis: 0 },
          { name: "b.svg", is_dir: false, size: 20, modified_unix_millis: 0 },
        ];
      }
      if (cmd === "read_file" && /\.(png|svg)$/.test(String(args?.path))) {
        return { path: args.path, mime: "image/png", text: null, base64: pixel };
      }
      return original(cmd, input);
    };
  }, PIXEL);
  await page.locator(".proj-card-main").first().click();
  await openWorkspaceFiles(page);
  await expect(page.locator('[data-workspace-path="a.png"]')).toBeVisible();
}

test("an image opened from Files steps through its folder and wraps", async ({ page }) => {
  await openFolder(page);
  await page.locator('[data-workspace-path="b.svg"]').click();
  const modal = page.locator(".artifact-modal");
  await expect(modal.locator(".am-name")).toHaveText("b.svg");
  const prev = modal.getByRole("button", { name: "Previous image" });
  const next = modal.getByRole("button", { name: "Next image" });
  await expect(prev).toBeEnabled();
  await expect(next).toBeEnabled();

  await page.keyboard.press("ArrowRight");
  await expect(modal.locator(".am-name")).toHaveText("c.png");
  // The last image wraps to the first, like a desktop photo viewer.
  await expect(next).toBeEnabled();
  await next.click();
  await expect(modal.locator(".am-name")).toHaveText("a.png");
  await page.keyboard.press("ArrowLeft");
  await expect(modal.locator(".am-name")).toHaveText("c.png");
  await prev.click();
  await expect(modal.locator(".am-name")).toHaveText("b.svg");

  await page.keyboard.press("Escape");
  await expect(modal).toHaveCount(0);
});

test("a non-image file from Files shows no image navigation", async ({ page }) => {
  await openFolder(page);
  await page.locator('[data-workspace-path="a.png"]').click();
  const modal = page.locator(".artifact-modal");
  await expect(modal.locator(".am-name")).toHaveText("a.png");
  await expect(modal.locator(".am-nav")).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(modal).toHaveCount(0);

  await page.locator('[data-workspace-path="notes.md"]').click();
  await expect(modal.locator(".am-name")).toHaveText("notes.md");
  await expect(modal.locator(".am-nav")).toHaveCount(0);
  await page.keyboard.press("ArrowRight");
  await expect(modal.locator(".am-name")).toHaveText("notes.md");
});
