import { defineConfig } from "@playwright/test";

// Browser tests of the relay's remote web access page. The spec answers every
// request itself (page, script and the sealed-frame WebSocket), so no server
// runs: the origin only gives the page a secure localhost context.
export default defineConfig({
  testDir: ".",
  outputDir: "./test-results",
  timeout: 30_000,
  expect: { timeout: 10_000 },
  fullyParallel: true,
  use: { baseURL: "http://localhost:1424", browserName: "chromium" },
});
