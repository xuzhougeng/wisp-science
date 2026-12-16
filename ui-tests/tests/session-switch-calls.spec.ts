import { test, expect, type Page } from "@playwright/test";
import { tauriMock } from "./mock-tauri";

// Single-setting getters a conversation switch used to send one by one. The
// switch now reads all of them in one `get_session_controls` call; the getters
// remain for refreshes after a change.
const REPLACED_ON_SWITCH = [
  "get_session_model",
  "get_session_service_tier",
  "get_session_reasoning_effort",
  "get_session_subagent_model",
  "get_session_plan_mode",
  "get_session_specialist",
  "get_session_full_permission",
  "get_session_default_execution_context",
  "list_session_execution_context_ids",
  "get_acp_session_agent",
  "get_acp_session_state",
  "get_swarm_progress",
  "get_research_archive",
  "list_schedules",
  "get_auto_review_enabled",
];

async function setup(page: Page) {
  await page.addInitScript(tauriMock);
  await page.addInitScript(() => {
    const w = window as any;
    const invoke = w.__TAURI__.core.invoke;
    w.switchTest = {
      fullPermission: { "switch-a": true } as Record<string, boolean>,
      gates: {} as Record<string, Promise<void>>,
      controlsResolved: [] as string[],
    };
    w.__TAURI__.core.invoke = async (cmd: string, args: any) => {
      const arg = (key: string) => args instanceof Map ? args.get(key) : args?.[key];
      if (cmd === "list_sessions_page") return {
        items: [
          { id: "switch-a", title: "Alpha analysis", ts: 2, folder_id: null },
          { id: "switch-b", title: "Beta analysis", ts: 1, folder_id: null },
        ],
        next_cursor: null,
        running_ids: [],
      };
      if (cmd === "load_session" && String(arg("id")).startsWith("switch-")) return {
        items: [
          { role: "user", text: `Question for ${arg("id")}` },
          { role: "assistant", text: `Answer for ${arg("id")}` },
        ],
        next_before_seq: null,
        user_offset: 0,
      };
      // Reached through `get_session_controls`, which composes the single getters.
      if (cmd === "get_session_full_permission") {
        return Boolean(w.switchTest.fullPermission[String(arg("sessionId"))]);
      }
      if (cmd === "get_session_controls") {
        const sessionId = String(arg("sessionId"));
        const gate = w.switchTest.gates[sessionId];
        if (gate) await gate;
        try {
          return await invoke(cmd, args);
        } finally {
          w.switchTest.controlsResolved.push(sessionId);
        }
      }
      return invoke(cmd, args);
    };
  });
  await page.goto("/");
  await page.locator(".proj-card-main").first().click();
  await expect(page.locator('[data-session-id="switch-a"]')).toBeVisible();
}

async function openSession(page: Page, id: string) {
  await page.locator(`[data-session-id="${id}"]`).click();
  await expect(page.getByText(`Answer for ${id}`, { exact: true })).toBeVisible();
}

async function calls(page: Page, cmd: string, sessionId?: string) {
  return page.evaluate(({ cmd, sessionId }) => {
    const arg = (args: any, key: string) => args instanceof Map ? args.get(key) : args?.[key];
    return ((window as any).__skillInvokeLog ?? []).filter((call: any) =>
      call.cmd === cmd && (sessionId === undefined || arg(call.args, "sessionId") === sessionId)).length;
  }, { cmd, sessionId });
}

async function fullPermissionChecked(page: Page) {
  await page.getByRole("button", { name: "Agent options" }).click();
  const menu = page.getByRole("menu", { name: "Agent options" });
  // The checkbox itself is a zero-size input behind the drawn switch, so wait
  // for the row that shows it.
  await expect(menu.locator("label.agent-menu-row", { hasText: "Full Permission" })).toBeVisible();
  const toggle = menu.getByTestId("full-permission-toggle");
  const checked = await toggle.isChecked();
  await page.keyboard.press("Escape");
  await expect(menu).toHaveCount(0);
  return checked;
}

test("switching conversations reads per-conversation settings in one call", async ({ page }) => {
  await setup(page);
  await openSession(page, "switch-a");
  await expect.poll(() => fullPermissionChecked(page)).toBe(true);

  await page.evaluate(() => { (window as any).__skillInvokeLog = []; });
  await openSession(page, "switch-b");
  await expect.poll(() => page.evaluate(() => (window as any).switchTest.controlsResolved.at(-1)))
    .toBe("switch-b");
  await expect.poll(() => fullPermissionChecked(page)).toBe(false);

  expect(await calls(page, "get_session_controls", "switch-b")).toBe(1);
  for (const cmd of REPLACED_ON_SWITCH) {
    expect(await calls(page, cmd), `${cmd} on a switch`).toBe(0);
  }
});

test("a late settings reply for a conversation the user left is not applied", async ({ page }) => {
  await setup(page);
  await openSession(page, "switch-b");
  await page.evaluate(() => {
    const state = (window as any).switchTest;
    state.gates["switch-a"] = new Promise<void>((resolve) => { state.releaseA = resolve; });
  });
  await openSession(page, "switch-a");
  await openSession(page, "switch-b");
  await expect.poll(() => page.evaluate(() => (window as any).switchTest.controlsResolved.at(-1)))
    .toBe("switch-b");

  await page.evaluate(() => (window as any).switchTest.releaseA());
  await expect.poll(() => page.evaluate(() => (window as any).switchTest.controlsResolved.at(-1)))
    .toBe("switch-a");
  // Conversation A has Full Permission; its late reply must not show it on B.
  expect(await fullPermissionChecked(page)).toBe(false);
});

test("a failed settings read applies the old fallbacks instead of the previous conversation's", async ({ page }) => {
  await setup(page);
  await openSession(page, "switch-a");
  await expect.poll(() => fullPermissionChecked(page)).toBe(true);

  await page.evaluate(() => {
    const w = window as any;
    w.switchTest.fullPermission["switch-b"] = true;
    w.__failSessionControls = true;
  });
  await openSession(page, "switch-b");
  await expect.poll(() => page.evaluate(() => (window as any).switchTest.controlsResolved.at(-1)))
    .toBe("switch-b");
  // A failed read leaves Full Permission off, as a failed single getter did.
  expect(await fullPermissionChecked(page)).toBe(false);
  await expect(page.getByText("Answer for switch-b", { exact: true })).toBeVisible();
});
