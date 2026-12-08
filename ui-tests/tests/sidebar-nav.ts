import { expect, type Page } from "@playwright/test";

// Short windows fold the tail of the sidebar nav into "More" (height tiers in
// ui/src/styles/sidebar.css). Open an entry wherever this viewport puts it.
export async function openSidebarEntry(page: Page, name: string | RegExp) {
  const nav = page.locator(".sidebar .nav");
  await nav.waitFor();
  const inline = nav.getByRole("button", { name, exact: true });
  if (await inline.isVisible()) {
    await inline.click();
    return;
  }
  await nav.locator(".nav-more").click();
  await page.getByTestId("sidebar-more-menu").getByRole("button", { name, exact: true }).click();
}

// The workspace Files tab opens from the composer's Add menu ("Your files");
// the sidebar's slot for it now opens the Uploads browser. A file open in the
// center hides the composer, so then re-select the Files tab already open.
export async function openWorkspaceFiles(page: Page) {
  const plus = page.locator(".composer-plus");
  const filesTab = page.locator(".rightpane .rp-tab").filter({ hasText: /^Files$/ });
  // `or().first()` would pick the hidden composer button in DOM order and
  // wait on it, so wait until either control is actually visible.
  await expect.poll(async () => (await plus.isVisible()) || (await filesTab.isVisible())).toBe(true);
  if (await plus.isVisible()) {
    await plus.click();
    await page.locator(".compose-menu").getByRole("button", { name: /^Your files/ }).click();
  } else {
    await filesTab.click();
  }
}
