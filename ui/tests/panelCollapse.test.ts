import test from "node:test";
import assert from "node:assert/strict";
import {
  COLLAPSE_BELOW,
  collapsedKey,
  isCollapseShortcut,
  loadPanelState,
  savePanelState,
  shouldSnapCollapse,
  toggleCollapse,
  withWidth,
  type PanelState,
} from "../src/util/panel.ts";

const mem = () => {
  const m = new Map<string, string>();
  return {
    m,
    getItem: (k: string) => m.get(k) ?? null,
    setItem: (k: string, v: string) => void m.set(k, v),
    removeItem: (k: string) => void m.delete(k),
  };
};

test("toggle collapses and expands, keeping the width", () => {
  const open: PanelState = { width: 400, collapsed: false };
  const closed = toggleCollapse(open);
  assert.deepEqual(closed, { width: 400, collapsed: true });
  assert.deepEqual(toggleCollapse(closed), open);
});

test("resizing reopens a collapsed panel", () => {
  assert.deepEqual(withWidth({ width: 400, collapsed: true }, 350), { width: 350, collapsed: false });
  assert.deepEqual(withWidth({ width: 400, collapsed: true }, null), { width: null, collapsed: false });
});

test("snap-to-collapse threshold", () => {
  assert.equal(shouldSnapCollapse(COLLAPSE_BELOW - 1), true);
  assert.equal(shouldSnapCollapse(COLLAPSE_BELOW), false);
  assert.equal(shouldSnapCollapse(320), false);
  assert.equal(shouldSnapCollapse(0), true);
});

test("width and collapsed flag persist and the width is restored on reopen", () => {
  const s = mem();
  savePanelState(s, "w", { width: 420, collapsed: true });
  assert.equal(s.m.get(collapsedKey("w")), "1");
  const loaded = loadPanelState(s, "w");
  assert.deepEqual(loaded, { width: 420, collapsed: true });
  savePanelState(s, "w", toggleCollapse(loaded));
  assert.deepEqual(loadPanelState(s, "w"), { width: 420, collapsed: false });
  assert.equal(s.m.has(collapsedKey("w")), false);
});

test("defaults and default width", () => {
  const s = mem();
  assert.deepEqual(loadPanelState(s, "w"), { width: null, collapsed: false });
  savePanelState(s, "w", { width: null, collapsed: false });
  assert.equal(s.m.size, 0);
  s.setItem("wCollapsed", "garbage");
  assert.equal(loadPanelState(s, "w").collapsed, false);
});

test("keyboard shortcut is Ctrl+\ only", () => {
  assert.equal(isCollapseShortcut({ key: "\\", ctrlKey: true }), true);
  assert.equal(isCollapseShortcut({ key: "\\", metaKey: true }), true);
  assert.equal(isCollapseShortcut({ key: "\\" }), false);
  assert.equal(isCollapseShortcut({ key: "\\", ctrlKey: true, shiftKey: true }), false);
  assert.equal(isCollapseShortcut({ key: "b", ctrlKey: true }), false);
});
