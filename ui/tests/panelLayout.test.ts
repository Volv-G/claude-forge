import test from "node:test";
import { readFileSync } from "node:fs";
import assert from "node:assert/strict";
import {
  OVERSEER_PANEL_KEY,
  PROJECT_PANEL_KEY,
  dropOn,
  emptyLayout,
  loadLayout,
  moveBy,
  orderedIds,
  resetLayout,
  saveLayout,
  toggleCollapsed,
} from "../src/util/panelLayout.ts";

const mem = () => {
  const m = new Map<string, string>();
  return {
    getItem: (k: string) => m.get(k) ?? null,
    setItem: (k: string, v: string) => void m.set(k, v),
    removeItem: (k: string) => void m.delete(k),
    m,
  };
};
const ids = ["a", "b", "c", "d"];

test("toggle collapse persists", () => {
  const st = mem();
  const l = toggleCollapsed(emptyLayout(), "b");
  assert.deepEqual(l.collapsed, ["b"]);
  saveLayout(st, PROJECT_PANEL_KEY, l);
  assert.deepEqual(loadLayout(st, PROJECT_PANEL_KEY).collapsed, ["b"]);
  assert.deepEqual(toggleCollapsed(l, "b").collapsed, []);
});

test("menu move up/down persists and clamps at the ends", () => {
  const st = mem();
  let l = moveBy(emptyLayout(), ids, "c", -1);
  assert.deepEqual(orderedIds(ids, l.order), ["a", "c", "b", "d"]);
  l = moveBy(l, ids, "d", 1);
  assert.deepEqual(orderedIds(ids, l.order), ["a", "c", "b", "d"]);
  saveLayout(st, PROJECT_PANEL_KEY, l);
  assert.deepEqual(orderedIds(ids, loadLayout(st, PROJECT_PANEL_KEY).order), ["a", "c", "b", "d"]);
});

test("drag and drop moves a section onto the target's place", () => {
  assert.deepEqual(orderedIds(ids, dropOn(emptyLayout(), ids, "a", "c").order), ["b", "c", "a", "d"]);
  assert.deepEqual(orderedIds(ids, dropOn(emptyLayout(), ids, "d", "b").order), ["a", "d", "b", "c"]);
  assert.deepEqual(dropOn(emptyLayout(), ids, "a", "a"), emptyLayout());
});

test("unknown sections append, removed ones are ignored", () => {
  assert.deepEqual(orderedIds(["a", "b", "n"], ["b", "gone", "a"]), ["b", "a", "n"]);
  assert.deepEqual(orderedIds(["a", "b"], ["b", "b"]), ["b", "a"]);
});

test("project section: default top, old saved layouts get it at the top, collapse and reorder persist", () => {
  const all = ["project", "access", "pins", "runs"];
  assert.deepEqual(orderedIds(all, []), all);
  // a layout saved before the project section existed
  assert.deepEqual(orderedIds(all, ["runs", "access", "pins"]), ["project", "runs", "access", "pins"]);
  // collapse
  const st = mem();
  saveLayout(st, PROJECT_PANEL_KEY, toggleCollapsed(emptyLayout(), "project"));
  assert.deepEqual(loadLayout(st, PROJECT_PANEL_KEY).collapsed, ["project"]);
  // reorder: down, then drop onto the last
  let l = moveBy(emptyLayout(), all, "project", 1);
  assert.deepEqual(orderedIds(all, l.order), ["access", "project", "pins", "runs"]);
  l = dropOn(emptyLayout(), all, "project", "runs");
  assert.deepEqual(orderedIds(all, l.order), ["access", "pins", "runs", "project"]);
  // once saved at a place, it stays there
  assert.deepEqual(orderedIds(all, loadLayout(st, PROJECT_PANEL_KEY).order), all);
});

test("reset clears the stored layout", () => {
  const st = mem();
  saveLayout(st, PROJECT_PANEL_KEY, toggleCollapsed(emptyLayout(), "a"));
  assert.equal(st.m.size, 1);
  saveLayout(st, PROJECT_PANEL_KEY, resetLayout());
  assert.equal(st.m.size, 0);
});

test("corrupt storage falls back to the default", () => {
  const st = mem();
  st.setItem(PROJECT_PANEL_KEY, "{nope");
  assert.deepEqual(loadLayout(st, PROJECT_PANEL_KEY), emptyLayout());
  st.setItem(PROJECT_PANEL_KEY, JSON.stringify({ order: [1, "a"], collapsed: "x" }));
  assert.deepEqual(loadLayout(st, PROJECT_PANEL_KEY), { order: ["a"], collapsed: [] });
});

test("projects section: top by default, collapse, menu move and persistence in both side panes", () => {
  const all = ["projects", "project", "access", "runs"];
  assert.deepEqual(orderedIds(all, []), all);
  // a layout saved before the projects section existed
  assert.deepEqual(orderedIds(all, ["runs", "project", "access"]), ["projects", "runs", "project", "access"]);
  const st = mem();
  saveLayout(st, OVERSEER_PANEL_KEY, toggleCollapsed(emptyLayout(), "projects"));
  assert.deepEqual(loadLayout(st, OVERSEER_PANEL_KEY).collapsed, ["projects"]);
  assert.deepEqual(loadLayout(st, PROJECT_PANEL_KEY), emptyLayout());
  assert.deepEqual(toggleCollapsed(loadLayout(st, OVERSEER_PANEL_KEY), "projects").collapsed, []);
  const l = moveBy(emptyLayout(), all, "projects", 1);
  assert.deepEqual(orderedIds(all, l.order), ["project", "projects", "access", "runs"]);
  saveLayout(st, PROJECT_PANEL_KEY, l);
  assert.deepEqual(orderedIds(all, loadLayout(st, PROJECT_PANEL_KEY).order), ["project", "projects", "access", "runs"]);
});

const src = (p: string) => readFileSync(new URL(p, import.meta.url), "utf8");

test("+ New sits beside the toggle, not inside it, so it never collapses the section", () => {
  const ps = src("../src/components/ui/PanelSections.tsx");
  const toggle = ps.slice(ps.indexOf("<button className=\"psec-toggle\""), ps.indexOf("</button>", ps.indexOf("psec-toggle")));
  assert.ok(!toggle.includes("s.actions"));
  assert.ok(ps.includes("{s.actions}"));
  assert.match(src("../src/components/project/ProjectList.tsx"), /id: "projects"[\s\S]*badge: active[\s\S]*actions: onNew[\s\S]*\+ New/);
});

test("every side pane uses PanelSections, with a count badge on Projects", () => {
  const ov = src("../src/pages/OverseerPage.tsx");
  assert.match(ov, /<PanelSections\s+storageKey=\{OVERSEER_PANEL_KEY\}/);
  assert.match(ov, /id: "projects"[\s\S]*badge:[\s\S]*\+ New/);
  assert.match(src("../src/components/project/ProjectPanel.tsx"), /projectsSection\(/);
  assert.match(src("../src/components/project/ProjectDetails.tsx"), /\[\.\.\.leading, projectSection, \.\.\.sections\]/);
});
