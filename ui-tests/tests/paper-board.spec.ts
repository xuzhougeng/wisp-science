import { test, expect, type Page } from "@playwright/test";
import { tauriMock } from "./mock-tauri";
import { openSidebarEntry } from "./sidebar-nav";

test.beforeEach(async ({ page }) => { await page.addInitScript(tauriMock); });

async function open(page: Page, query = "mockPublication=draft") {
  await page.goto(`/?${query}&mockLocale=en`);
  await page.locator(".proj-card-main").first().click();
  await openSidebarEntry(page, "Publication");
  await expect(page.getByTestId("paper-board")).toBeVisible();
}

const card = (page: Page, title: string) =>
  page.getByTestId("paper-card").filter({ has: page.getByRole("heading", { name: title, exact: true }) });
const row = (page: Page, name: string) => page.locator(`[data-testid="paper-pool-row"][data-name="${name}"]`);

/** The arguments of every call to `command`, with what was left out as null. */
async function calls(page: Page, command: string) {
  return page.evaluate((command) => {
    const plain = (value: any): any => {
      if (value instanceof Map) return Object.fromEntries([...value].map(([k, v]) => [k, plain(v)]));
      if (Array.isArray(value)) return value.map(plain);
      if (value && typeof value === "object") return Object.fromEntries(Object.entries(value).map(([k, v]) => [k, plain(v)]));
      return value ?? null;
    };
    return ((window as any).__skillInvokeLog ?? [])
      .filter((call: any) => call.cmd === command)
      .map((call: any) => plain(call.args));
  }, command);
}

test("the page opens on the paper's figures with the project's results below", async ({ page }) => {
  await open(page);
  await expect(page.locator(".publication-page-tabs button.active")).toHaveText("Figures & tables");
  // The outline's claim and section are not figures.
  await expect(page.getByTestId("paper-card")).toHaveCount(1);
  await expect(card(page, "Figure 2B")).toHaveAttribute("data-standing", "empty");
  await expect(page.getByTestId("paper-board-summary")).toHaveText("1 figures and tables, 1 need attention");
  await expect(page.getByTestId("paper-pool-row")).toHaveCount(3);
  await expect(row(page, "survival.png")).toContainText("Survival by treatment group");
  await expect(row(page, "survival.png")).toContainText("also PDF");
  await expect(page.getByTestId("export-paper")).toBeDisabled();
});

test("one click puts a result into the paper and takes it off the list", async ({ page }) => {
  await open(page);
  await page.getByRole("button", { name: "Add survival.png to the paper" }).click();
  await expect.poll(() => calls(page, "place_paper_result")).toEqual([{ input: {
    revisionId: "publication-revision-1",
    paths: ["figures/survival.png", "figures/survival.pdf"],
    artifactId: null, itemId: null, kind: null, title: null,
  } }]);
  const placed = card(page, "Figure 2");
  await expect(placed).toHaveAttribute("data-standing", "exact");
  await expect(placed).toContainText("survival.png");
  await expect(placed).toContainText("+1 more");
  await expect(placed).toContainText("Survival by treatment group");
  await expect(row(page, "survival.png")).toHaveCount(0);

  // A result can also go into a figure the paper already has.
  await row(page, "umap.png").locator("select").selectOption({ label: "Add to Figure 2B" });
  await page.getByRole("button", { name: "Add umap.png to the paper" }).click();
  await expect(card(page, "Figure 2B")).toHaveAttribute("data-standing", "exact");
  await expect(page.getByTestId("paper-board-summary")).toHaveText("2 figures and tables, none need attention");

  await placed.getByRole("button", { name: /Show where it came from/ }).click();
  await expect(page.locator(".publication-page-tabs button.active")).toHaveText("Evidence");
  await expect(page.getByTestId("publication-evidence-card")).toHaveCount(2);
  await expect(page.getByTestId("publication-evidence-card").first()).toContainText("Survival by treatment group");
});

test("a figure made again since says so until it is updated", async ({ page }) => {
  await open(page);
  await page.getByRole("button", { name: "Add umap.png to the paper" }).click();
  await expect(card(page, "Figure 2")).toHaveAttribute("data-standing", "exact");
  await page.evaluate(() => (window as any).__changePaperFile("figures/umap.png"));
  await page.locator(".publication-workspace-head").getByRole("button", { name: "Refresh" }).click();
  await expect(card(page, "Figure 2")).toHaveAttribute("data-standing", "changed");
  await page.getByTestId("paper-refresh").click();
  await expect.poll(() => calls(page, "change_paper_evidence"))
    .toEqual([{ bindingId: "paper-binding-figures/umap.png", change: "refresh" }]);
  await expect(card(page, "Figure 2")).toHaveAttribute("data-standing", "exact");
});

test("a figure whose input changed says it may need redoing", async ({ page }) => {
  await open(page);
  await page.getByRole("button", { name: "Add umap.png to the paper" }).click();
  const figure = card(page, "Figure 2");
  await expect(figure).toHaveAttribute("data-standing", "exact");
  await page.evaluate(() => (window as any).__changePaperInputs("figures/umap.png", ["data/counts.csv", "plot.R"]));
  await page.locator(".publication-workspace-head").getByRole("button", { name: "Refresh" }).click();
  await expect(figure).toHaveAttribute("data-standing", "outdated");
  await expect(figure).toContainText("May need redoing. Input changed: counts.csv +1 more");
  await expect(figure.locator(".paper-standing")).toHaveAttribute("title", /data\/counts\.csv, plot\.R/);
  // It and the empty Figure 2B. There is no newer file to take.
  await expect(page.getByTestId("paper-board-summary")).toHaveText("2 figures and tables, 2 need attention");
  await expect(page.getByTestId("paper-refresh")).toHaveCount(0);
});

test("a card shows how far its figure is derived and what is missing", async ({ page }) => {
  await open(page);
  await page.getByRole("button", { name: "Add survival.png to the paper" }).click();
  const figure = card(page, "Figure 2");
  const derivation = figure.getByTestId("paper-derivation");
  const checks = () => calls(page, "check_paper_derivations");
  // Nobody asked how it came about: added to the paper, it is checked against
  // the records by itself.
  await expect(derivation).toHaveAttribute("data-level", "last_step");
  await expect(figure.getByTestId("paper-derivation-count")).toHaveText("1 missing");
  expect((await checks()).map((call: any) => call.itemIds.length)).toEqual([1]);
  // A figure without a file has nothing to derive.
  await expect(card(page, "Figure 2B").getByTestId("paper-derivation")).toHaveCount(0);

  const checked = {
    level: "last_step", stale: false, checked_at: 1,
    steps: [
      { produces: "figures/survival.png", proof: "verified", made_by: "Survival by treatment group · python #4",
        does: "Kaplan-Meier curves by arm", reads: ["scripts/plot.py", "results/fit.csv"], takes: ["cells"] },
      { produces: "results/fit.csv", proof: "asserted", made_by: null, does: "", reads: ["data/counts.csv"] },
      // An object another call loaded into the session and this figure was drawn from.
      { produces: "cells", proof: "session", made_by: "Survival by treatment group · python #2",
        does: "", reads: ["data/cells.h5ad"], memory: true },
    ],
    premises: [{ path: "scripts/plot.py", kind: "code", what: "" }],
    gaps: [
      { code: "input_unexplained", subject: "data/counts.csv", by: "checker" },
      { code: "open_point", subject: "The 0.05 threshold is not in the code", by: "assistant" },
      { code: "environment_missing", subject: "figures/survival.png", by: "checker" },
    ],
  };
  const refresh = page.locator(".publication-workspace-head").getByRole("button", { name: "Refresh" });
  await page.evaluate((checked) => {
    (window as any).__derivePaperItem("Figure 2", checked);
    // The project's scripts have something to say about one of the gaps.
    (window as any).__hintPaperItem("Figure 2", {
      code: "input_unexplained", subject: "data/counts.csv", kind: "written_by",
      script: "scripts/count.py", line: 12, files: ["data/raw.csv"],
    });
  }, checked);
  await refresh.click();
  await expect(derivation).toHaveAttribute("data-level", "last_step");
  await expect(derivation.locator("summary")).toContainText("Last step verified");
  // What the assistant is unsure of is not counted as missing on record.
  await expect(figure.getByTestId("paper-derivation-count")).toHaveText("2 missing");
  await expect(figure.getByTestId("paper-derivation-missing")).toBeHidden();

  await derivation.locator("summary").click();
  const missing = figure.getByTestId("paper-derivation-missing").locator("li");
  await expect(missing).toHaveCount(2);
  await expect(missing.first()).toContainText("data/counts.csv: read by a step, origin unknown");
  await expect(missing.last()).toHaveText("figures/survival.png: the environment was not recorded");
  // Beside the gap, marked as inferred, and not counted: still two missing.
  const hint = missing.first().getByTestId("paper-derivation-hint");
  await expect(hint).toHaveText("Inferredscripts/count.py writes it at line 12, after reading data/raw.csv");
  await expect(hint).toHaveAttribute("title", /Not a record/);
  await expect(missing.last().getByTestId("paper-derivation-hint")).toHaveCount(0);
  await expect(figure.getByTestId("paper-derivation-count")).toHaveText("2 missing");
  await expect(figure.getByTestId("paper-derivation-open").locator("li")).toContainText(["The 0.05 threshold is not in the code"]);
  const steps = figure.getByTestId("paper-derivation-steps").locator("li");
  await expect(steps).toHaveCount(3);
  await expect(steps.first()).toContainText("verified · Survival by treatment group · python #4");
  await expect(steps.first()).toContainText("reads scripts/plot.py, results/fit.csv");
  await expect(steps.first()).toContainText("takes from the session's memory: cells");
  await expect(steps.nth(1)).toContainText("stated only");
  await expect(steps.last()).toHaveAttribute("data-memory", "true");
  await expect(steps.last()).toContainText("in the session's memory");
  await expect(steps.last()).toContainText("named by the session · Survival by treatment group · python #2");
  await expect(steps.last()).toContainText("reads data/cells.h5ad");
  await expect(figure.getByTestId("paper-derivation-premises")).toContainText("scripts/plot.py");
  await expect(figure.getByTestId("paper-derivation-stale")).toHaveCount(0);
  await expect(figure.getByTestId("paper-derivation-checked")).toContainText("Checked");
  // It was checked for the files it has, so nothing was asked again.
  expect(await checks()).toHaveLength(1);

  // Once the figure was made again, the check is for other files. Here the
  // records cannot be read, so it stays as it is.
  await page.evaluate((checked) => {
    (window as any).__failPaperDerivationCheck = true;
    (window as any).__derivePaperItem("Figure 2", {
      ...checked, level: "closed", stale: true, gaps: [],
      premises: [{ path: "figures/survival.png", kind: "no_input", what: "Simulated with seed 1" }],
    });
  }, checked);
  await refresh.click();
  await expect(derivation).toHaveAttribute("data-stale", "true");
  await expect(figure.getByTestId("paper-derivation-count")).toHaveText("Nothing missing");
  // It stays unfolded while the board is drawn again.
  await expect(figure.getByTestId("paper-derivation-stale")).toBeVisible();
  // A check nobody asked for fails without a word, and once.
  await expect.poll(async () => (await checks()).length).toBe(2);
  await refresh.click();
  await expect(figure.getByTestId("paper-derivation-stale")).toBeVisible();
  await expect(page.locator(".publication-error")).toHaveCount(0);
  expect(await checks()).toHaveLength(2);

  // Asked for, a failure is told.
  const again = figure.getByTestId("paper-derivation-check");
  await expect(again).toHaveText("Check again");
  await again.click();
  await expect(page.locator(".publication-error")).toContainText("The project's records could not be read");
  await expect(derivation).toHaveAttribute("data-stale", "true");

  // Checked again, it is about the files the figure has now, and what was
  // stated before stands.
  await page.evaluate(() => { (window as any).__failPaperDerivationCheck = false; });
  await again.click();
  await expect(derivation).toHaveAttribute("data-stale", "false");
  await expect(page.locator(".publication-error")).toHaveCount(0);
  await expect(figure.getByTestId("paper-derivation-stale")).toHaveCount(0);
  await expect(derivation).toHaveAttribute("data-level", "closed");
  const asked = await checks();
  expect(asked).toHaveLength(4);
  expect(asked[3].itemIds).toEqual(asked[0].itemIds);
  // A step without inputs is shown as declared, with the reason given.
  await expect(figure.getByTestId("paper-derivation-premises")).toContainText("declared to read no data · Simulated with seed 1");
});

test("the researcher confirms a starting point and a point the assistant raised", async ({ page }) => {
  await open(page);
  await page.getByRole("button", { name: "Add survival.png to the paper" }).click();
  const figure = card(page, "Figure 2");
  const derivation = figure.getByTestId("paper-derivation");
  await expect(derivation).toHaveAttribute("data-level", "last_step");
  // Nothing to confirm yet: no count.
  await expect(figure.getByTestId("paper-derivation-confirmed-count")).toHaveCount(0);

  const checked = {
    level: "closed", stale: false, checked_at: 1,
    steps: [{ produces: "figures/survival.png", proof: "verified", made_by: "Survival · python #4", does: "", reads: ["data/counts.csv"] }],
    premises: [
      { path: "data/counts.csv", kind: "data", what: "From the core", sha256: "a".repeat(64) },
      { path: "scripts/plot.py", kind: "code", what: "" },
    ],
    gaps: [{ code: "open_point", subject: "The 0.05 threshold is not in the code", by: "assistant" }],
  };
  await page.evaluate((checked) => { (window as any).__derivePaperItem("Figure 2", checked); }, checked);
  await page.locator(".publication-workspace-head").getByRole("button", { name: "Refresh" }).click();
  const count = figure.getByTestId("paper-derivation-confirmed-count");
  await expect(count).toHaveText("0 of 3 confirmed");
  await expect(count).toHaveAttribute("title", /Only you confirm/);

  await derivation.locator("summary").click();
  const premises = figure.getByTestId("paper-derivation-premises").locator("li");
  const data = premises.first().getByTestId("paper-derivation-confirm");
  await expect(data).toHaveAttribute("data-confirmed", "false");
  await data.getByRole("button", { name: "Confirm" }).click();
  await expect(data).toHaveAttribute("data-confirmed", "true");
  await expect(data).toContainText("Confirmed");
  await expect(count).toHaveText("1 of 3 confirmed");
  // The point is named by its file, kind and content, so that another
  // content of the same file is not confirmed with it.
  expect(await calls(page, "confirm_paper_derivation_point")).toMatchObject([{
    point: { point: "premise", path: "data/counts.csv", kind: "data", sha256: "a".repeat(64) },
    confirmed: true,
  }]);
  // The level is the checker's: it stays, and the derivation stays unfolded.
  await expect(derivation).toHaveAttribute("data-level", "closed");
  await expect(figure.getByTestId("paper-derivation-count")).toHaveText("Nothing missing");

  const raised = figure.getByTestId("paper-derivation-open").locator("li").getByTestId("paper-derivation-confirm");
  await raised.getByRole("button", { name: "Confirm" }).click();
  await expect(raised).toHaveAttribute("data-confirmed", "true");
  await expect(count).toHaveText("2 of 3 confirmed");
  expect((await calls(page, "confirm_paper_derivation_point"))[1]).toMatchObject({
    point: { point: "open_point", subject: "The 0.05 threshold is not in the code" }, confirmed: true,
  });

  // A check keeps what was confirmed.
  await figure.getByTestId("paper-derivation-check").click();
  await expect(figure.getByTestId("paper-derivation-checked")).toContainText("Checked");
  await expect(count).toHaveText("2 of 3 confirmed");

  // Taken back.
  await data.getByRole("button", { name: "Take back" }).click();
  await expect(data).toHaveAttribute("data-confirmed", "false");
  await expect(count).toHaveText("1 of 3 confirmed");

  // The derivation changed under the page: said, and nothing is marked.
  await page.evaluate(() => { (window as any).__failPaperConfirmation = true; });
  await data.getByRole("button", { name: "Confirm" }).click();
  await expect(page.locator(".publication-error")).toContainText("no longer has that point");
  await expect(data).toHaveAttribute("data-confirmed", "false");
});

test("a confirmation or a check leaves the page where it was scrolled to", async ({ page }) => {
  await page.setViewportSize({ width: 1100, height: 520 });
  await open(page);
  await page.getByRole("button", { name: "Add survival.png to the paper" }).click();
  const figure = card(page, "Figure 2");
  await expect(figure.getByTestId("paper-derivation")).toHaveAttribute("data-level", "last_step");
  await page.evaluate(() => {
    (window as any).__derivePaperItem("Figure 2", {
      level: "closed", stale: false, checked_at: 1,
      steps: Array.from({ length: 12 }, (_, at) => ({
        produces: `results/step${at}.csv`, proof: "verified", made_by: `Survival · python #${at}`, does: "", reads: [`results/step${at + 1}.csv`],
      })),
      premises: [{ path: "data/counts.csv", kind: "data", what: "From the core" }],
      gaps: [],
    });
  });
  await page.locator(".publication-workspace-head").getByRole("button", { name: "Refresh" }).click();
  await figure.getByTestId("paper-derivation").locator("summary").click();
  // The starting points come last, far down a long derivation.
  const mark = figure.getByTestId("paper-derivation-premises").getByTestId("paper-derivation-confirm");
  await mark.scrollIntoViewIfNeeded();
  const scroller = page.locator(".publication-page");
  const top = () => scroller.evaluate((el) => el.scrollTop);
  const before = await top();
  expect(before).toBeGreaterThan(100);

  await mark.getByRole("button", { name: "Confirm" }).click();
  await expect(mark).toHaveAttribute("data-confirmed", "true");
  expect(Math.abs(await top() - before)).toBeLessThanOrEqual(2);

  // Check again stands at the head of the derivation: the page is brought
  // there first, and stays there.
  const again = figure.getByTestId("paper-derivation-check");
  await again.scrollIntoViewIfNeeded();
  const head = await top();
  expect(head).toBeGreaterThan(50);
  await again.click();
  await expect(figure.getByTestId("paper-derivation-checked")).toContainText("Checked just now");
  await page.evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))));
  expect(Math.abs(await top() - head)).toBeLessThanOrEqual(2);
});

test("a chain whose steps ran in another environment says so beside its level", async ({ page }) => {
  await open(page);
  await page.getByRole("button", { name: "Add survival.png to the paper" }).click();
  const figure = card(page, "Figure 2");
  const derivation = figure.getByTestId("paper-derivation");
  await expect(derivation).toHaveAttribute("data-level", "last_step");
  // As far as the records tell, one environment: nothing is said.
  await expect(figure.getByTestId("paper-derivation-environment")).toHaveCount(0);

  const checked = {
    level: "closed", stale: false, checked_at: 1,
    steps: [
      { produces: "figures/survival.png", proof: "verified", made_by: "Survival · python #4", does: "", reads: ["results/fit.csv"] },
      { produces: "results/fit.csv", proof: "verified", made_by: "Fit on the server", does: "", reads: ["data/counts.csv"] },
    ],
    premises: [{ path: "data/counts.csv", kind: "data", what: "From the core" }],
    gaps: [],
    environments: {
      environments: [
        { language: "python", version: "3.12.2", platform: "macosx-14.0-arm64", steps: ["figures/survival.png"] },
        { language: "python", version: "3.10.12", platform: "linux-x86_64", steps: ["results/fit.csv"], more_steps: 2 },
      ],
      differences: [
        { language: "python", part: "interpreter", name: "", values: ["3.12.2", "3.10.12"] },
        { language: "python", part: "platform", name: "", values: ["macosx-14.0-arm64", "linux-x86_64"] },
        { language: "python", part: "package", name: "lifelines", values: ["0.28.0", "0.27.8"] },
        { language: "python", part: "package", name: "seaborn", values: ["0.13.0", ""] },
      ],
      more: 7,
    },
  };
  await page.evaluate((checked) => { (window as any).__derivePaperItem("Figure 2", checked); }, checked);
  await page.locator(".publication-workspace-head").getByRole("button", { name: "Refresh" }).click();
  // The chain is closed and nothing is missing: the change is told beside that.
  await expect(derivation).toHaveAttribute("data-level", "closed");
  await expect(figure.getByTestId("paper-derivation-count")).toHaveText("Nothing missing");
  const flag = figure.getByTestId("paper-derivation-environment");
  await expect(flag).toHaveText("Environment changed");
  await expect(flag).toHaveAttribute("title", /no gap/);
  await expect(figure.getByTestId("paper-derivation-environments")).toBeHidden();

  await derivation.locator("summary").click();
  const ran = figure.getByTestId("paper-derivation-environments").locator("ol > li");
  await expect(ran).toHaveText([
    "Python 3.12.2 · macosx-14.0-arm64figures/survival.png",
    "Python 3.10.12 · linux-x86_64results/fit.csv and 2 more",
  ]);
  await expect(figure.getByTestId("paper-derivation-differences").locator("li")).toHaveText([
    "Python 3.12.2 / 3.10.12",
    "Python platform macosx-14.0-arm64 / linux-x86_64",
    "Python lifelines 0.28.0 / 0.27.8",
    "Python seaborn 0.13.0 / \u2014",
    "and 7 more",
  ]);
  // The note is read whole, also in a narrow card.
  const note = figure.getByTestId("paper-derivation-environments").locator("p");
  await expect(note).toContainText("Not a gap");
  expect(await note.evaluate((p) => p.scrollWidth <= p.clientWidth)).toBe(true);
  await expect(figure.getByTestId("paper-derivation-missing")).toHaveCount(0);
});

test("a card leads to its file in the relationship view", async ({ page }) => {
  await open(page);
  await page.getByRole("button", { name: "Add survival.png to the paper" }).click();
  const figure = card(page, "Figure 2");
  await figure.getByTestId("paper-derivation").locator("summary").click();
  await figure.getByTestId("paper-derivation-relationships").click();
  // The paper's page gives way to the research journey, on its relationships.
  await expect(page.getByTestId("paper-board")).toHaveCount(0);
  await expect(page.getByRole("tab", { name: "Relationships" })).toHaveAttribute("aria-selected", "true");
  // The mocked project has no record of this file, so its name is searched for.
  await expect(page.getByRole("searchbox", { name: "Search research records" })).toHaveValue("survival.png");
  expect(await calls(page, "get_research_graph")).toContainEqual({ includeLineage: true });
});

test("the relationship view shows what the card found and leads back to it", async ({ page }) => {
  await open(page, "mockPublication=draft&mockGraph=paper");
  await page.getByRole("button", { name: "Add survival.png to the paper" }).click();
  const figure = card(page, "Figure 2");
  await expect(figure.getByTestId("paper-derivation")).toHaveAttribute("data-level", "last_step");
  await figure.getByTestId("paper-derivation").locator("summary").click();
  await figure.getByTestId("paper-derivation-relationships").click();

  // The file is chosen, on the right and in the index beside it.
  const journey = page.getByTestId("research-journey");
  const focus = journey.getByTestId("graph-focus");
  await expect(focus.locator("h2")).toHaveText("survival.png");
  const list = journey.getByTestId("research-graph-list");
  await expect(list.locator(".graph-node.selected")).toContainText("survival.png");
  // The level the card has, in the index and on the record.
  await expect(list.locator(".graph-node.selected .graph-level")).toHaveText("Last step verified");
  const used = focus.getByTestId("graph-paper-use");
  await expect(used).toContainText("Used by paper · T-cell treatment response");
  await expect(used).toContainText("Last step verified");
  await expect(used).toContainText("1 missing");
  // What the scripts suggest is drawn apart and said not to count.
  await expect(used).toContainText("Relationships inferred here do not count towards it.");
  await expect(focus.locator('[data-direction="graph.up"] .graph-link-line'))
    .toHaveAttribute("data-origin", "graph.origin.inferred");

  // The questions the index answers at once.
  const filters = journey.getByTestId("graph-filters");
  await expect(filters.getByRole("button")).toHaveText(
    ["All6", "Used by the paper2", "Derivation not closed2", "No source recorded1"]);
  // The figure's two files, and nothing else.
  await filters.getByRole("button", { name: /Derivation not closed/ }).click();
  await expect(list.locator(".graph-node")).toHaveText(
    ["survival.pngLast step verified", "survival.pdfLast step verified"]);
  await filters.getByRole("button", { name: /No source recorded/ }).click();
  await expect(list.locator(".graph-node")).toHaveText(["scratch.pngNo source"]);
  // A filter leaves the chosen record where it is.
  await expect(focus.locator("h2")).toHaveText("survival.png");

  // Back to the card, with its derivation unfolded.
  await used.getByTestId("graph-open-derivation").click();
  await expect(journey).toHaveCount(0);
  await expect(page.getByTestId("paper-board")).toBeVisible();
  await expect(card(page, "Figure 2").getByTestId("paper-derivation")).toHaveJSProperty("open", true);
  expect((await calls(page, "get_publication_workspace")).at(-1))
    .toEqual({ publicationId: "publication-paper-1", revisionId: "publication-revision-1" });
});

test("a check that comes back does not interrupt a title being typed", async ({ page }) => {
  await open(page);
  await page.evaluate(() => {
    (window as any).__holdPaperDerivationCheck = new Promise<void>((release) => {
      (window as any).__releasePaperDerivationCheck = release;
    });
  });
  await page.getByRole("button", { name: "Add survival.png to the paper" }).click();
  const figure = card(page, "Figure 2");
  // The only figure with a file; its heading is gone while it is renamed.
  const derivation = page.getByTestId("paper-derivation");
  await expect(derivation).toHaveText("Checking…");
  // The board stays usable while the records are read.
  await figure.getByRole("button", { name: "Rename" }).click();
  const title = page.locator(".paper-card-rename input");
  await title.fill("Figure 2. Surv");

  await page.evaluate(() => (window as any).__releasePaperDerivationCheck());
  await expect(derivation).toHaveText("Derivation not checked");
  // Showing the answer would draw the card again and select the whole title.
  await title.pressSequentially("ival");
  await expect(title).toBeFocused();
  await expect(title).toHaveValue("Figure 2. Survival");

  // Once the title is left, the answer is shown without asking again.
  await page.keyboard.press("Escape");
  await expect(page.locator(".paper-card-rename")).toHaveCount(0);
  await expect(derivation).toHaveAttribute("data-level", "last_step");
  expect(await calls(page, "check_paper_derivations")).toHaveLength(1);
});

test("Escape right after opening closes renaming or removal alone", async ({ page }) => {
  await open(page);
  const figure = card(page, "Figure 2B");
  await figure.getByRole("button", { name: "Rename" }).click();
  await page.keyboard.press("Escape");
  await expect(page.locator(".paper-card-rename")).toHaveCount(0);
  await expect(figure).toBeVisible();

  await figure.getByRole("button", { name: "Remove from the paper" }).click();
  await expect(page.getByTestId("paper-remove-confirm")).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.getByTestId("paper-remove-confirm")).toHaveCount(0);
  await expect(page.getByTestId("publication-workspace")).toBeVisible();
  expect(await calls(page, "change_paper_item")).toEqual([]);

  await figure.getByRole("button", { name: "Rename" }).click();
  await page.locator(".paper-card-rename input").fill("Figure 1. Survival");
  await page.keyboard.press("Enter");
  await expect(card(page, "Figure 1. Survival")).toBeVisible();
  await card(page, "Figure 1. Survival").getByRole("button", { name: "Remove from the paper" }).click();
  await page.getByTestId("paper-remove-confirm").click();
  await expect(page.getByTestId("paper-card")).toHaveCount(0);
  expect((await calls(page, "change_paper_item")).map((call: any) => call.input.change)).toEqual(["rename", "remove"]);
});

test("figures move within their kind and stop at the ends", async ({ page }) => {
  await open(page);
  await page.getByRole("button", { name: "Add survival.png to the paper" }).click();
  await page.getByRole("button", { name: "Add umap.png to the paper" }).click();
  const third = card(page, "Figure 3");
  await expect(third.getByRole("button", { name: "Move later" })).toBeDisabled();
  await third.getByRole("button", { name: "Move earlier" }).click();
  await expect(third.getByRole("button", { name: "Move later" })).toBeEnabled();
  await expect.poll(() => calls(page, "change_paper_item")).toHaveLength(1);
  // The only table has nowhere to go.
  await page.getByRole("button", { name: "Add deg_table.csv to the paper" }).click();
  const table = card(page, "Table 1");
  await expect(table.getByRole("button", { name: "Move earlier" })).toBeDisabled();
  await expect(table.getByRole("button", { name: "Move later" })).toBeDisabled();
});

test("a draft exports for submission and lists what to check", async ({ page }) => {
  await open(page);
  await page.getByRole("button", { name: "Add survival.png to the paper" }).click();
  await page.evaluate(() => { (window as any).__cancelPaperExport = true; });
  await page.getByTestId("export-paper").click();
  await expect.poll(() => calls(page, "export_paper")).toEqual([{ revisionId: "publication-revision-1", chinese: false }]);
  // Picking no folder is not an error.
  await expect(page.getByTestId("export-paper")).toBeEnabled();
  await expect(page.locator(".publication-error")).toHaveCount(0);
  await expect(page.getByTestId("paper-export-result")).toHaveCount(0);

  await page.evaluate(() => { (window as any).__cancelPaperExport = false; });
  await page.getByTestId("export-paper").click();
  const result = page.getByTestId("paper-export-result");
  await expect(result).toContainText("Exported 1 figures and tables (7 files)");
  await expect(result).toContainText("/mock/Desktop/T-cell treatment response - Submission");
  await expect(result).toContainText("Figure 2B has no file yet.");
  await result.getByRole("button", { name: "Hide the export result" }).click();
  await expect(result).toHaveCount(0);
});

test("a finalized version shows its figures without ways to change them", async ({ page }) => {
  await open(page, "mockPublication=frozen");
  await expect(card(page, "Figure 2B")).toContainText("plddt_profile.png");
  await expect(page.locator(".paper-card-tools")).toHaveCount(0);
  await expect(page.getByTestId("paper-pool")).toHaveCount(0);
  await expect(page.getByTestId("export-paper")).toBeEnabled();
  expect(await calls(page, "list_paper_results")).toEqual([]);
  // It keeps the derivations it was finalized with: none is checked now.
  await expect(card(page, "Figure 2B").getByTestId("paper-derivation")).toHaveText("Derivation not checked");
  await expect(page.getByTestId("paper-derivation-check")).toHaveCount(0);
  expect(await calls(page, "check_paper_derivations")).toEqual([]);
});

test("a finalized version shows what was confirmed and lets nothing be confirmed", async ({ page }) => {
  await open(page, "mockPublication=frozen");
  await page.evaluate(() => {
    (window as any).__derivePaperItem("Figure 2B", {
      level: "closed", stale: false, checked_at: 1,
      steps: [{ produces: "plddt_profile.png", proof: "verified", made_by: null, does: "", reads: ["data/a.csv"] }],
      premises: [
        { path: "data/a.csv", kind: "data", what: "From the core", confirmed_at: 1785480000 },
        { path: "data/b.csv", kind: "data", what: "" },
      ],
      gaps: [],
    });
  });
  await page.locator(".publication-workspace-head").getByRole("button", { name: "Refresh" }).click();
  const figure = card(page, "Figure 2B");
  await expect(figure.getByTestId("paper-derivation-confirmed-count")).toHaveText("1 of 2 confirmed");
  await figure.getByTestId("paper-derivation").locator("summary").click();
  const marks = figure.getByTestId("paper-derivation-confirm");
  await expect(marks.first()).toContainText("Confirmed");
  await expect(marks.last()).toHaveText("Not confirmed");
  await expect(figure.getByRole("button", { name: "Confirm" })).toHaveCount(0);
  await expect(figure.getByRole("button", { name: "Take back" })).toHaveCount(0);
});

test("an enlarged image goes into the paper as a figure of its own", async ({ page }) => {
  await page.goto("/?mockPublication=draft&mockLocale=en");
  await page.locator(".proj-card-main").first().click();
  await page.locator(".composer-inner textarea").first().fill("ARTIFACTATTRIBUTION");
  await page.getByRole("button", { name: "Send" }).click();
  await page.locator('.message-artifact-image[data-artifact-name="new.png"]').click();
  await page.locator(".artifact-modal").getByRole("button", { name: "Use in publication" }).click();
  await expect(page.locator(".artifact-modal")).toHaveCount(0);
  const binding = page.getByTestId("publication-binding-dialog");
  await expect(binding).toContainText("new.png");
  await binding.getByRole("button", { name: "Add to paper" }).click();
  await expect.poll(() => calls(page, "bind_publication_evidence")).toMatchObject([
    { input: { sourceKind: "file", sourceId: "/mock/root/results/new.png", newItem: true, itemId: null } },
  ]);
  await expect(page.getByTestId("paper-card")).toHaveCount(2);
});

/** The sidebar folds just after the window narrows, so measure until it has. */
async function fits(page: Page, pane: string) {
  await expect.poll(() => page.locator(pane).evaluate((el) => el.scrollWidth - el.clientWidth)).toBeLessThanOrEqual(1);
}

test("the board fits narrow and wide panes", async ({ page }) => {
  await open(page);
  await page.getByRole("button", { name: "Add survival.png to the paper" }).click();
  for (const width of [2560, 1280, 900, 600]) {
    await page.setViewportSize({ width, height: 900 });
    await fits(page, ".publication-page");
    await expect(page.getByRole("button", { name: "Add umap.png to the paper" })).toBeVisible();
  }
});

const chatToggle = (page: Page) => page.getByTestId("paper-chat-toggle");
const composer = (page: Page) => page.locator(".composer-inner textarea").first();

test("the assistant opens beside the paper in a conversation of its own", async ({ page }) => {
  await open(page);
  await expect(composer(page)).toBeHidden();
  await chatToggle(page).click();
  await expect(page.getByTestId("paper-chat-head")).toBeVisible();
  await expect(page.getByTestId("paper-board")).toBeVisible();
  await expect.poll(() => calls(page, "paper_conversation")).toEqual([{ fresh: false }]);

  // A first question is offered, not sent.
  await page.getByTestId("paper-chat-start").getByRole("button", { name: "Pick the figures for the paper" }).click();
  await expect(composer(page)).toHaveValue(/not in the paper yet/);
  expect(await calls(page, "send_message")).toEqual([]);

  await composer(page).fill("Which one is clearest?");
  await page.keyboard.press("Enter");
  await expect.poll(() => calls(page, "send_message")).toMatchObject([{
    sessionId: "paper-chat-1",
    references: [{ kind: "publication", revision_id: "publication-revision-1" }],
  }]);
  await expect(page.getByTestId("publication-workspace")).toBeVisible();
  await expect(page.getByTestId("paper-chat-start")).toHaveCount(0);
});

test("what the assistant puts into the paper shows on the board at once", async ({ page }) => {
  await open(page);
  await chatToggle(page).click();
  await expect(page.getByTestId("paper-chat-start")).toBeVisible();
  await composer(page).fill("PAPERPLACE");
  await page.keyboard.press("Enter");
  // While the turn still runs.
  await expect(card(page, "Figure 2")).toContainText("survival.png");
  await expect(row(page, "survival.png")).toHaveCount(0);

  // A title being typed is not taken away when the turn ends.
  await card(page, "Figure 2").getByRole("button", { name: "Rename" }).click();
  await page.locator(".paper-card-rename input").fill("Figure 2. Surv");
  await page.evaluate(() => (window as any).__finishPaperTurn());
  await expect(page.locator(".thread")).toContainText("Added the survival curve.");
  await expect(page.locator(".paper-card-rename input")).toHaveValue("Figure 2. Surv");
});

test("a result is attached to the question from its own button", async ({ page }) => {
  await open(page);
  await page.getByRole("button", { name: "Ask the assistant about umap.png" }).click();
  const chips = page.locator(".composer-reference-chips");
  await expect(chips).toContainText("umap.png");
  await expect(composer(page)).toBeFocused();
  await page.getByRole("button", { name: "Ask the assistant about survival.png" }).click();
  await expect(chips).toContainText("survival.png");
  await composer(page).fill("Compare these two");
  await page.keyboard.press("Enter");
  await expect.poll(async () => (await calls(page, "send_message"))[0]?.message)
    .toMatch(/Compare these two[\s\S]*figures\/umap\.png[\s\S]*figures\/survival\.png/);
  expect(await calls(page, "paper_conversation")).toHaveLength(1);
});

test("the assistant can start over, be put away, and stays open next time", async ({ page }) => {
  await open(page);
  await chatToggle(page).click();
  await expect(page.getByTestId("paper-chat-start")).toBeVisible();
  const head = page.getByTestId("paper-chat-head");
  await head.getByRole("button", { name: "New conversation" }).click();
  await expect.poll(() => calls(page, "paper_conversation")).toEqual([{ fresh: false }, { fresh: true }]);
  await expect.poll(async () => (await calls(page, "load_session")).at(-1)?.id).toBe("paper-chat-2");
  await expect(page.getByTestId("publication-workspace")).toBeVisible();

  await head.getByRole("button", { name: "Close the assistant" }).click();
  await expect(head).toHaveCount(0);
  await expect(composer(page)).toBeHidden();
  await expect(page.getByTestId("paper-board")).toBeVisible();

  await chatToggle(page).click();
  await expect(head).toBeVisible();
  await page.getByTestId("publication-close").click();
  await expect(head).toHaveCount(0);
  await openSidebarEntry(page, "Publication");
  await expect(head).toBeVisible();

  // The conversation goes on in the full window.
  await head.getByRole("button", { name: "Continue in the full window" }).click();
  await expect(page.getByTestId("publication-workspace")).toHaveCount(0);
  await expect(composer(page)).toBeVisible();
});

test("closing the page goes back to the conversation it was opened from", async ({ page }) => {
  await page.goto("/?mockPublication=draft&mockLocale=en");
  await page.locator(".proj-card-main").first().click();
  await composer(page).fill("Before the paper");
  await page.keyboard.press("Enter");
  await expect(page.locator(".thread")).toContainText("Before the paper");
  const before = (await calls(page, "send_message"))[0].sessionId;
  await openSidebarEntry(page, "Publication");
  await chatToggle(page).click();
  await expect(page.getByTestId("paper-chat-start")).toBeVisible();
  await page.getByTestId("publication-close").click();
  await expect.poll(async () => (await calls(page, "load_session")).at(-1)?.id).toBe(before);
  await expect(page.getByTestId("publication-workspace")).toHaveCount(0);
});

test("an assistant that cannot be opened leaves the paper usable", async ({ page }) => {
  await open(page);
  await page.evaluate(() => { (window as any).__paperConversationError = "database is locked"; });
  await chatToggle(page).click();
  await expect(page.getByTestId("paper-chat-head")).toHaveCount(0);
  await expect(page.getByTestId("paper-board")).toBeVisible();
  await expect(page.getByRole("button", { name: "Add umap.png to the paper" })).toBeEnabled();
});

test("the paper and the assistant both fit narrow and wide windows", async ({ page }) => {
  await open(page);
  await chatToggle(page).click();
  await expect(page.getByTestId("paper-chat-start")).toBeVisible();
  for (const width of [2560, 1440, 1100, 900, 640]) {
    await page.setViewportSize({ width, height: 900 });
    for (const pane of [".publication-page", ".workspace-main > .center"]) {
      await fits(page, pane);
    }
    await expect(composer(page)).toBeInViewport();
    await expect(chatToggle(page)).toBeInViewport();
  }
});

const preview = (page: Page) => page.locator(".artifact-modal");

test("figures open large, one after another, and Escape goes back to the page", async ({ page }) => {
  await open(page);
  await page.getByRole("button", { name: "Add survival.png to the paper" }).click();
  await page.getByRole("button", { name: "Add umap.png to the paper" }).click();
  await card(page, "Figure 2").getByRole("button", { name: "Preview Figure 2" }).click();
  await expect(preview(page).locator(".am-name")).toHaveText("survival.png");
  await expect(preview(page).locator(".am-figure img")).toBeVisible();
  // At the content the paper keeps, not the file as it is now.
  expect((await calls(page, "read_artifact_version")).map((call: any) => call.versionId))
    .toContain("version-of-figures/survival.png");
  await expect(preview(page)).toContainText("plt.savefig");

  await preview(page).getByRole("button", { name: "Next image" }).click();
  await expect(preview(page).locator(".am-name")).toHaveText("umap.png");
  await page.keyboard.press("ArrowLeft");
  await expect(preview(page).locator(".am-name")).toHaveText("survival.png");
  await page.keyboard.press("Escape");
  await expect(preview(page)).toHaveCount(0);
  await expect(page.getByTestId("paper-board")).toBeVisible();

  // The preview is above a title being typed, so it closes first.
  await card(page, "Figure 2").getByRole("button", { name: "Rename" }).click();
  await card(page, "Figure 3").getByRole("button", { name: "Preview Figure 3" }).click();
  await expect(preview(page)).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(preview(page)).toHaveCount(0);
  await expect(page.locator(".paper-card-rename")).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.locator(".paper-card-rename")).toHaveCount(0);
});

test("a table shows its first rows on the card and all of it when opened", async ({ page }) => {
  await open(page);
  await page.getByRole("button", { name: "Add deg_table.csv to the paper" }).click();
  const table = card(page, "Table 1");
  await expect(table.locator(".paper-thumb-table tr")).toHaveCount(4);
  await expect(table.locator(".paper-thumb-table")).toContainText("GZMB");
  // A card has room for four columns.
  await expect(table.locator(".paper-thumb-table")).not.toContainText("note");
  await table.getByRole("button", { name: "Preview Table 1" }).click();
  await expect(preview(page).locator(".am-figure")).toContainText("note");
  await expect(preview(page).locator(".am-figure")).toContainText("TCF7");
});

test("a result is looked at before it goes into the paper, and from its evidence", async ({ page }) => {
  await open(page);
  await page.getByRole("button", { name: "Preview umap.png" }).click();
  await expect(preview(page).locator(".am-name")).toHaveText("umap.png");
  await expect(preview(page).locator(".am-figure img")).toBeVisible();
  expect(await calls(page, "place_paper_result")).toEqual([]);
  await page.keyboard.press("Escape");
  await page.getByRole("button", { name: "Preview deg_table.csv" }).click();
  await expect(preview(page).locator(".am-name")).toHaveText("deg_table.csv");
  await page.keyboard.press("Escape");

  await page.getByRole("button", { name: "Add umap.png to the paper" }).click();
  await card(page, "Figure 2").getByRole("button", { name: /Show where it came from/ }).click();
  await page.getByRole("button", { name: "Preview umap.png" }).click();
  await expect(preview(page).locator(".am-name")).toHaveText("umap.png");
});

test("a preview continued in the center is not left behind the page", async ({ page }) => {
  await open(page);
  await page.getByRole("button", { name: "Preview umap.png" }).click();
  await preview(page).getByRole("button", { name: "Open in center" }).click();
  await expect(preview(page)).toHaveCount(0);
  await expect(page.getByTestId("publication-workspace")).toHaveCount(0);
  await expect(page.locator(".workspace-main")).toContainText("umap.png");
});

test("a figure kept only as PDF shows its first page", async ({ page }) => {
  await page.goto("/?mockPublication=draft&mockLocale=en");
  await page.locator(".proj-card-main").first().click();
  await page.evaluate(() => {
    const core = (window as any).__TAURI__.core;
    const invoke = core.invoke;
    core.invoke = async (cmd: string, args: any) => {
      const value = await invoke(cmd, args);
      if (cmd !== "list_paper_results") return value;
      return { ...value, results: [{ ...value.results[0], name: "volcano.pdf", paths: ["figures/volcano.pdf"] }] };
    };
  });
  await openSidebarEntry(page, "Publication");
  const image = row(page, "volcano.pdf").locator(".paper-thumb img");
  await expect(image).toBeVisible();
  await expect.poll(() => image.evaluate((el: HTMLImageElement) => el.naturalHeight)).toBeGreaterThan(100);
  await page.getByRole("button", { name: "Preview volcano.pdf" }).click();
  await expect(preview(page).locator(".rp-pdf canvas")).toBeVisible();
});
