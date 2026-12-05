import assert from "node:assert/strict";
import fs from "node:fs";
import test from "node:test";
import vm from "node:vm";

const source = fs.readFileSync(new URL("./downloads.js", import.meta.url), "utf8");

function fixture(state, nativeFallback = false) {
  const root = {};
  const calls = [];
  let timeout;
  vm.runInNewContext(source, {
    self: root, Blob,
    URL: { createObjectURL: () => "blob:offline", revokeObjectURL() {} },
    setTimeout(callback, delay) {
      if (delay === 20000) timeout = callback;
      return 1;
    },
    clearTimeout() {},
    fetch: async (url, options) => {
      calls.push({ url, options });
      if (nativeFallback) throw new Error("fixture fallback");
      return {
        ok: true, url, headers: { get: () => "application/pdf" },
        arrayBuffer: async () => new Uint8Array([1, 2, 3]).buffer,
      };
    },
    chrome: { downloads: {
      async download(spec) { calls.push(spec); return 11; },
      onChanged: {
        addListener(listener) {
          queueMicrotask(() => state === "in_progress"
            ? timeout()
            : listener({ id: 11, state: { current: state } }));
        },
        removeListener() {},
      },
      async search() {
        return [{ filename: "/custom-downloads/WispBrowserStaging/request-paper.pdf", state,
          fileSize: state === "complete" ? 3 : -1,
          error: state === "interrupted" ? "NETWORK_FAILED" : undefined }];
      },
    } },
  });
  return { download: root.downloadAsset, calls };
}

for (const [state, fallback] of [["complete", false], ["complete", true], ["interrupted", true], ["in_progress", true]]) {
  test(`reports actual download state ${state} (${fallback ? "Chrome" : "extension fetch"})`, async () => {
    const fake = fixture(state, fallback);
    const result = await fake.download({ url: "https://example.invalid/paper.pdf", filename: "request-paper.pdf", referrer: "https://example.invalid/article" });
    assert.equal(result.state, state);
    assert.equal(result.ok, state !== "interrupted");
    assert.equal(result.absolute_path, "/custom-downloads/WispBrowserStaging/request-paper.pdf");
    assert.equal(fake.calls[1].filename, "WispBrowserStaging/request-paper.pdf");
    assert.equal(fake.calls[0].options.credentials, "include");
    assert.equal(fake.calls[0].options.headers.Referer, "https://example.invalid/article");
  });
}
