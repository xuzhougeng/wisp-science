import { test, expect, type Page } from "@playwright/test";
import { tauriMock } from "./mock-tauri";
import { openSidebarEntry } from "./sidebar-nav";

const dialog = (page: Page) => page.getByTestId("uploads-modal");
const rows = (page: Page) => dialog(page).locator(".uploads-row");

test.beforeEach(async ({ page }) => {
  await page.addInitScript(tauriMock);
});

async function openUploads(page: Page) {
  await page.goto("/");
  await page.locator(".proj-card-main").first().click();
  await expect(page.locator(".sidebar").getByRole("button", { name: "New session" })).toBeVisible();
  await openSidebarEntry(page, "Uploads");
  await expect(dialog(page)).toBeVisible();
}

test("sidebar Uploads replaces Files and lists attached files and pasted images", async ({ page }) => {
  await openUploads(page);
  const nav = page.locator(".sidebar .nav");
  await expect(nav.getByRole("button", { name: "Files", exact: true })).toHaveCount(0);

  await expect(rows(page)).toHaveCount(2);
  await expect(rows(page).nth(0)).toContainText("pasted_image_20261207_1.png");
  await expect(rows(page).nth(0)).toContainText("Current analysis");
  await expect(rows(page).nth(1)).toContainText("raw_counts.csv");
  await expect(rows(page).nth(1)).toContainText("4.0 KB");
  await expect(dialog(page).getByRole("searchbox")).toBeFocused();

  const filters = dialog(page).locator(".uploads-filters");
  await filters.getByRole("button", { name: "Images", exact: true }).click();
  await expect(rows(page)).toHaveCount(1);
  await expect(rows(page)).toContainText("pasted_image_20261207_1.png");
  await filters.getByRole("button", { name: "Files", exact: true }).click();
  await expect(rows(page)).toHaveCount(1);
  await expect(rows(page)).toContainText("raw_counts.csv");
  await filters.getByRole("button", { name: "All", exact: true }).click();
  await expect(rows(page)).toHaveCount(2);
});

test("uploads search matches file names and conversation titles", async ({ page }) => {
  await openUploads(page);
  const search = dialog(page).getByRole("searchbox");

  await search.fill("counts");
  await expect(rows(page)).toHaveCount(1);
  await expect(rows(page)).toContainText("raw_counts.csv");

  await search.fill("current analysis");
  await expect(rows(page)).toHaveCount(1);
  await expect(rows(page)).toContainText("pasted_image_20261207_1.png");

  await search.fill("nothing like this");
  await expect(rows(page)).toHaveCount(0);
  await expect(dialog(page).locator(".uploads-status")).toHaveText("No uploads match.");
});

test("Escape right after opening closes the uploads browser", async ({ page }) => {
  await openUploads(page);
  await page.keyboard.press("Escape");
  await expect(dialog(page)).toHaveCount(0);
});

test("an opened upload previews above the browser and Escape closes only the preview", async ({ page }) => {
  await openUploads(page);
  await rows(page).filter({ hasText: "raw_counts.csv" }).click();
  const preview = page.locator(".artifact-modal");
  await expect(preview).toBeVisible();
  await expect(preview.locator(".am-name")).toHaveText("raw_counts.csv");

  await page.keyboard.press("Escape");
  await expect(preview).toHaveCount(0);
  await expect(dialog(page)).toBeVisible();

  await page.keyboard.press("Escape");
  await expect(dialog(page)).toHaveCount(0);
});

test("keyboard Enter opens the highlighted upload", async ({ page }) => {
  await openUploads(page);
  const search = dialog(page).getByRole("searchbox");
  await expect(rows(page)).toHaveCount(2);
  await search.press("ArrowDown");
  await expect(rows(page).nth(1)).toHaveClass(/active/);
  await search.press("Enter");
  await expect(page.locator(".artifact-modal .am-name")).toHaveText("raw_counts.csv");
});

test("empty project explains where uploads come from", async ({ page }) => {
  await page.addInitScript(() => {
    const w = window as any;
    const invoke = w.__TAURI__.core.invoke;
    w.__TAURI__.core.invoke = async (cmd: string, args: any) =>
      cmd === "list_uploads" ? [] : invoke(cmd, args);
  });
  await openUploads(page);
  await expect(rows(page)).toHaveCount(0);
  await expect(dialog(page).locator(".uploads-status")).toContainText("Nothing uploaded yet");
});
