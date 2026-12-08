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
  await rows(page).filter({ hasText: "raw_counts.csv" }).locator(".uploads-open").click();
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

test("Add to message attaches uploads to the composer and sends their paths", async ({ page }) => {
  await openUploads(page);
  const counts = rows(page).filter({ hasText: "raw_counts.csv" });
  const pasted = rows(page).filter({ hasText: "pasted_image_20261207_1.png" });
  const addCounts = counts.getByRole("button", { name: "Add to message: raw_counts.csv" });
  await expect(addCounts).toHaveText("Add to message");
  await addCounts.click();
  await expect(counts.locator(".uploads-attach")).toHaveText("Added");
  await expect(counts.locator(".uploads-attach")).toBeDisabled();
  // Attaching keeps the browser open so several uploads can be added.
  await expect(dialog(page)).toBeVisible();
  await pasted.locator(".uploads-attach").click();
  await expect(pasted.locator(".uploads-attach")).toHaveText("Added");

  await page.keyboard.press("Escape");
  await expect(dialog(page)).toHaveCount(0);
  await expect(page.locator(".composer-attachment.ready")).toHaveText(["raw_counts.csv", "pasted_image_20261207_1.png"]);

  await page.getByRole("button", { name: "Send" }).click();
  await expect.poll(async () => page.evaluate(() => {
    const calls = ((window as any).__skillInvokeLog ?? []).filter((c: any) => c.cmd === "send_message");
    const args = calls.at(-1)?.args;
    const plain = args instanceof Map ? Object.fromEntries(args) : args;
    return plain?.attachments ?? null;
  })).toEqual(["uploads/raw_counts.csv", "uploads/pasted_image_20261207_1.png"]);
});

test("removing an attached upload from the composer re-enables Add to message", async ({ page }) => {
  await openUploads(page);
  const counts = rows(page).filter({ hasText: "raw_counts.csv" });
  await counts.locator(".uploads-attach").click();
  await expect(counts.locator(".uploads-attach")).toBeDisabled();
  await page.keyboard.press("Escape");

  const chip = page.locator(".composer-attachment-row").filter({ hasText: "raw_counts.csv" });
  await expect(chip).toBeVisible();
  await chip.locator(".composer-attachment-remove").click();
  await expect(chip).toHaveCount(0);

  await openSidebarEntry(page, "Uploads");
  await expect(counts.locator(".uploads-attach")).toBeEnabled();
  await expect(counts.locator(".uploads-attach")).toHaveText("Add to message");
});
