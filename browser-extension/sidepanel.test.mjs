import assert from "node:assert/strict";
import fs from "node:fs";
import test from "node:test";
import vm from "node:vm";

const source = fs.readFileSync(new URL("sidepanel.js", import.meta.url), "utf8");

function panel() {
  const node = () => ({
    children: [], textContent: "", value: "", classList: { add() {} },
    append(...items) { this.children.push(...items); },
    replaceChildren(...items) { this.children = items; },
    addEventListener() {}, focus() {}, remove() {}, querySelector() { return null; },
  });
  const nodes = new Map(["log", "page", "question", "send", "stop", "new", "form"].map(id => [id, node()]));
  const sent = [];
  const context = vm.createContext({
    navigator: { language: "en" },
    document: { getElementById: id => nodes.get(id), createElement: node, documentElement: {} },
    chrome: {
      runtime: { connect: () => ({ postMessage: value => sent.push(value), onMessage: { addListener() {} }, onDisconnect: { addListener() {} } }) },
      tabs: { query: async () => [], onActivated: { addListener() {} }, onUpdated: { addListener() {} } },
      windows: { getCurrent: () => new Promise(() => {}) },
    },
    setTimeout: () => 1, clearTimeout() {},
    renderMarkdown: (target, text) => { target.textContent = text; },
  });
  vm.runInContext(source, context);
  vm.runInContext('windowId = 1; input.value = "question"; submit();', context);
  return { context, sent, nodes, receive(message) {
    context.incoming = { ...message, id: sent[0].id };
    vm.runInContext('onMessage(incoming)', context);
  } };
}

test("side panel replaces a failed streaming attempt instead of appending its retry", () => {
  const ui = panel();
  ui.receive({ type: "side_started", session_id: "s1" });
  ui.receive({ type: "side_delta", text: "Kept. Failed attempt" });
  ui.receive({ type: "side_replace", text: "Kept. " });
  ui.receive({ type: "side_delta", text: "Retry answer" });
  assert.equal(vm.runInContext('pending.text', ui.context), "Kept. Retry answer");
  assert.equal(vm.runInContext('pending.answer.textContent', ui.context), "Kept. Retry answer");
  ui.receive({ type: "side_done", answer: "Final answer" });
  assert.equal(vm.runInContext('pending', ui.context), null);
  assert.equal(ui.nodes.get("log").children[0].children[2].textContent, "Final answer");
});

test("a stopped turn uses only its partial text or a stopped label", () => {
  for (const partial of ["", "This turn's partial answer"]) {
    const ui = panel();
    ui.receive({ type: "side_started", session_id: "s1" });
    if (partial) ui.receive({ type: "side_delta", text: partial });
    ui.receive({ type: "side_done", stopped: true, answer: "" });
    assert.equal(ui.nodes.get("log").children[0].children[2].textContent, partial || "Stopped");
    assert.equal(vm.runInContext('pending', ui.context), null);
  }
});

test("bridge disconnection ends a started panel wait even while its extension port is open", () => {
  const ui = panel();
  ui.receive({ type: "side_started", session_id: "s1" });
  ui.receive({ type: "side_disconnected" });
  assert.equal(vm.runInContext('pending', ui.context), null);
  assert.equal(ui.nodes.get("send").disabled, false);
  assert.equal(ui.nodes.get("new").disabled, false);
  assert.match(ui.nodes.get("log").children[0].children[3].textContent, /continues.*Wisp app/);
});
