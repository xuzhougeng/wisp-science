import { test, expect, type Locator, type Page } from "@playwright/test";
import { tauriMock } from "./mock-tauri";

// Arrival is instant: a page, pane, or tab the user navigated to is complete on
// its first frame. Entrance fades held that content at partial opacity for a
// few hundred milliseconds and read as slow loading. Motion is kept for
// surfaces that float above the page and for live status.

test.beforeEach(async ({ page }) => {
  await page.emulateMedia({ reducedMotion: "no-preference" });
  await page.addInitScript(tauriMock);
});

async function enterApp(page: Page) {
  await page.goto("/");
  await page.locator(".proj-card-main").first().click();
  await expect(page.locator(".composer-inner").first()).toBeVisible();
}

// The declared animation, which stays readable after it would have finished,
// so the check does not race the frames it is about.
async function expectNoEntrance(target: Locator) {
  for (const element of await target.all()) {
    await expect(element).toHaveCSS("animation-name", "none");
    await expect(element).toHaveCSS("opacity", "1");
  }
}

test("the home screen is drawn without an entrance animation", async ({ page }) => {
  await page.goto("/");
  await expect(page.locator(".proj-card-main").first()).toBeVisible();
  await expectNoEntrance(page.locator(".projects-screen"));
  await expectNoEntrance(page.locator(".projects-head"));
  await expect(page.locator(".projects-col")).not.toHaveCount(0);
  await expectNoEntrance(page.locator(".projects-col"));
});

test("entering a project shows the whole workspace at once", async ({ page }) => {
  await enterApp(page);
  await expectNoEntrance(page.locator(".sidebar"));
  await expectNoEntrance(page.locator(".center").first());
  await expectNoEntrance(page.locator(".chat-stage").first());
  // No entering state is left on the shell for a later open to restart.
  await expect(page.locator(".app-entering")).toHaveCount(0);
});

test("project pages and settings open without an entrance animation", async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 900 });
  await enterApp(page);
  await page.locator(".sidebar .nav").getByRole("button", { name: "Library", exact: true }).click();
  await expect(page.getByTestId("library-screen")).toBeVisible();
  await expectNoEntrance(page.getByTestId("library-screen"));
  await page.getByTestId("library-close").click();

  await page.getByRole("button", { name: "Settings", exact: true }).click();
  await expect(page.locator(".settings-page")).toBeVisible();
  await expectNoEntrance(page.locator(".settings-page"));
});

test("the docked right pane and an opened preview appear with the layout", async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  await enterApp(page);
  await page.getByRole("button", { name: "Toggle panel" }).click();
  await expect(page.locator(".rightpane")).toBeVisible();
  await expectNoEntrance(page.locator(".rightpane"));

  await page.locator(".composer-inner textarea").first().fill("MDTABLE");
  await page.getByRole("button", { name: "Send" }).click();
  await page.locator('.message-artifact-card[data-artifact-name="Table 1"]').click();
  const preview = page.locator('.rp-view[data-preview-kind="table"]');
  await expect(preview).toBeVisible();
  await expectNoEntrance(preview);
  await expect(preview).not.toHaveClass(/entering/);
});

test("the right pane slides in only as a narrow-window drawer", async ({ page }) => {
  // Below 960px the right pane is a drawer over the conversation, not a column.
  await page.setViewportSize({ width: 900, height: 700 });
  await enterApp(page);
  await page.getByRole("button", { name: "Toggle panel" }).click();
  await expect(page.locator(".rightpane")).toBeVisible();
  await expect(page.locator(".rightpane")).toHaveCSS("animation-name", "motion-drawer-in");
});

test("menus that float above the page keep their motion", async ({ page }) => {
  await enterApp(page);
  await page.locator(".composer-plus").click();
  await expect(page.locator(".compose-menu")).toHaveCSS("animation-name", "motion-surface-in-soft");
});
