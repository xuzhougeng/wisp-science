import { test, expect, type Page } from "@playwright/test";
import { tauriMock } from "./mock-tauri";

// Risk hints: the Risk Advisor's notes arrive after a turn has ended and are
// drawn on the step, script or reply they are about.

test.beforeEach(async ({ page }) => {
  await page.addInitScript(tauriMock);
});

async function enterApp(page: Page) {
  await page.goto("/");
  await page.locator(".proj-card-main").first().click();
}

const composer = (page: Page) => page.locator("#composer-input");

async function runAnalysisTurn(page: Page) {
  await composer(page).fill("RISKHINTS run a paired t-test on before/after");
  await page.getByRole("button", { name: "Send", exact: true }).click();
  await expect(page.locator(".msg.assistant")).toContainText("The paired test gives p = 0.031.");
}

test("notes arrive after the turn and mark the step and the reply they are about", async ({ page }) => {
  await enterApp(page);
  await runAnalysisTurn(page);

  // The turn is over and nothing is marked: the advisor never holds it back.
  await expect(page.getByTestId("risk-hints")).toHaveCount(0);
  await expect(page.getByTestId("steps-risk")).toHaveCount(0);
  await expect(page.locator(".review-transition")).toHaveCount(0);

  await page.evaluate(() => (window as any).__emitRiskHints());

  const card = page.getByTestId("risk-hints");
  await expect(card).toContainText("Risk hints");
  await expect(card).toContainText("3 to check");
  await expect(card.locator(".risk-model")).toHaveText("advisor-model");
  await expect(card.locator(".risk-note")).toHaveCount(3);
  await expect(card).toContainText("Advice only. Nothing was changed or rerun.");

  // The reply carries its own note; the folded steps say one of them has one.
  const reply = page.locator('[data-testid="transcript-item"]', { has: page.locator(".msg-body, .body") })
    .filter({ hasText: "The paired test gives p = 0.031." });
  await expect(reply.getByTestId("risk-mark")).toContainText("The reply calls the test paired");
  const steps = page.locator(".steps.activity-summary");
  await expect(steps).not.toHaveClass(/open/);
  await expect(steps.getByTestId("steps-risk")).toHaveText("1");

  // "Go to step" opens the group on the step the note is about.
  await card.locator(".risk-note", { hasText: "Unpaired test" })
    .getByRole("button", { name: "Go to step" }).click();
  await expect(steps).toHaveClass(/open/);
  const marked = steps.locator(".step", { has: page.getByTestId("risk-mark") });
  await expect(marked).toHaveCount(1);
  await expect(marked).toContainText("scipy.stats.ttest_ind(before, after)");
  const mark = marked.getByTestId("risk-mark");
  await expect(mark).toHaveAttribute("data-severity", "high");
  await expect(mark).toContainText("Request");
  await mark.locator("summary").click();
  await expect(mark).toContainText("`ttest_ind` is the independent-samples test.");
  await expect(mark).toContainText("Check: Confirm whether `ttest_rel` was intended.");
});

test("a note the transcript cannot place stays in the report and marks nothing", async ({ page }) => {
  await enterApp(page);
  await runAnalysisTurn(page);
  await page.evaluate(() => (window as any).__emitRiskHints());

  const card = page.getByTestId("risk-hints");
  // The first python step is the turn's first tool, not a `shell` call.
  await card.locator(".risk-note", { hasText: "A note this window cannot place" })
    .getByRole("button", { name: "Go to step" }).click();
  await expect(page.locator(".steps.activity-summary")).not.toHaveClass(/open/);
  await expect(page.getByTestId("risk-mark")).toHaveCount(1);
});

test("notes for an earlier turn go under that turn while a later one is on screen", async ({ page }) => {
  await enterApp(page);
  await runAnalysisTurn(page);
  await composer(page).fill("thanks, what next?");
  await page.getByRole("button", { name: "Send", exact: true }).click();
  await expect(page.locator(".msg.user")).toHaveCount(2);

  await page.evaluate(() => (window as any).__emitRiskHints());

  const rows = page.getByTestId("transcript-item");
  const cardRow = rows.filter({ has: page.getByTestId("risk-hints") });
  await expect(cardRow).toHaveCount(1);
  const order = await rows.evaluateAll((elements) => elements.map((element) =>
    element.querySelector('[data-testid="risk-hints"]') ? "risk"
      : element.classList.contains("user") ? "user" : "other"));
  expect(order.indexOf("risk")).toBeGreaterThan(order.indexOf("user"));
  expect(order.indexOf("risk")).toBeLessThan(order.lastIndexOf("user"));
});
