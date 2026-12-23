import test from "node:test";
import assert from "node:assert/strict";
import { fitView, initialUi, pruneSelection, step, zoomAt, type Ctx, type Ev, type Hit, type Out, type Ui } from "../src/pages-runtime/diagram/gesture.ts";
import { estimateMeasure, resolveKinds } from "../src/pages-runtime/diagram/kinds.ts";
import type { DiagramDoc } from "../src/pages-runtime/diagram/format.ts";

const doc = (): DiagramDoc => ({
  format: "forge.diagram",
  version: 1,
  nodes: [
    { id: "a", kind: "service", label: "A", x: 100, y: 100 },
    { id: "b", kind: "service", label: "B", x: 400, y: 100 },
    { id: "c", kind: "database", label: "C", x: 100, y: 300 },
  ],
  edges: [{ id: "e1", from: "a", to: "b" }],
  groups: [],
});
const ctx = (d: DiagramDoc = doc(), readOnly = false): Ctx => ({ doc: d, kinds: resolveKinds(), measure: estimateMeasure, readOnly });
const BG: Hit = { type: "bg" };
const node = (id: string): Hit => ({ type: "node", id });
const pe = (type: "down" | "move" | "up" | "dblclick", hit: Hit, x: number, y: number, mods: { shift?: boolean; ctrl?: boolean; alt?: boolean } = {}): Ev => ({ type, hit, world: { x, y }, screen: { x, y }, shift: !!mods.shift, ctrl: !!mods.ctrl, alt: !!mods.alt });
const key = (k: string, mods: { shift?: boolean; ctrl?: boolean } = {}): Ev => ({ type: "key", key: k, shift: !!mods.shift, ctrl: !!mods.ctrl, alt: false });
function run(evs: Ev[], c: Ctx = ctx(), ui: Ui = initialUi()): { ui: Ui; outs: Out[] } {
  const outs: Out[] = [];
  for (const ev of evs) {
    const o = step(ui, ev, c);
    outs.push(o);
    ui = o.ui;
  }
  return { ui, outs };
}
const commits = (outs: Out[]) => outs.filter((o) => o.commit);

test("click selects, shift-click toggles, a background click clears", () => {
  let r = run([pe("down", node("a"), 100, 100), pe("up", node("a"), 100, 100)]);
  assert.deepEqual(r.ui.sel.nodes, ["a"]);
  r = run([pe("down", node("b"), 400, 100, { shift: true }), pe("up", node("b"), 400, 100)], ctx(), r.ui);
  assert.deepEqual(r.ui.sel.nodes, ["a", "b"]);
  r = run([pe("down", node("a"), 100, 100, { ctrl: true }), pe("up", node("a"), 100, 100)], ctx(), r.ui);
  assert.deepEqual(r.ui.sel.nodes, ["b"]);
  r = run([pe("down", BG, 700, 700), pe("up", BG, 700, 700)], ctx(), r.ui);
  assert.deepEqual(r.ui.sel.nodes, []);
  assert.equal(commits(r.outs).length, 0);
  r = run([pe("down", { type: "edge", id: "e1" }, 250, 100), pe("up", BG, 250, 100)]);
  assert.deepEqual(r.ui.sel.edges, ["e1"]);
});

test("a node drag previews, snaps to the 8 px grid and commits once on pointer up", () => {
  const r = run([pe("down", node("a"), 100, 100), pe("move", node("a"), 120, 100), pe("move", node("a"), 144, 100), pe("up", node("a"), 144, 100)]);
  assert.equal(r.outs.filter((o) => o.preview).length, 2);
  const c = commits(r.outs);
  assert.equal(c.length, 1);
  assert.equal(c[0].now, true);
  assert.equal(c[0].commit!.nodes.find((n) => n.id === "a")!.x, 144);
  assert.equal(r.ui.drag, null);
  // Alt turns the snapping off.
  const alt = run([pe("down", node("a"), 100, 100), pe("move", node("a"), 143, 100, { alt: true }), pe("up", node("a"), 143, 100)]);
  assert.equal(commits(alt.outs)[0].commit!.nodes[0].x, 143);
  // A click without moving changes nothing.
  assert.equal(commits(run([pe("down", node("a"), 100, 100), pe("move", node("a"), 101, 100), pe("up", node("a"), 101, 100)]).outs).length, 0);
});

test("dragging a selected node moves the whole selection", () => {
  const start = run([pe("down", node("a"), 100, 100), pe("up", node("a"), 100, 100), pe("down", node("c"), 100, 300, { shift: true }), pe("up", node("c"), 100, 300)]);
  const r = run([pe("down", node("a"), 100, 100), pe("move", node("a"), 100, 164), pe("up", node("a"), 100, 164)], ctx(), start.ui);
  const d = commits(r.outs)[0].commit!;
  assert.deepEqual([d.nodes[0].y, d.nodes[2].y], [168, 368]);
});

test("a port dragged onto a node connects; click adds a connected node; dropped on empty space creates one", () => {
  const port: Hit = { type: "port", id: "a", port: "r" };
  let r = run([pe("down", port, 160, 100), pe("move", BG, 300, 100), pe("up", node("c"), 100, 300)]);
  let c = commits(r.outs)[0].commit!;
  assert.deepEqual(c.edges.at(-1), { id: "e2", from: "a", to: "c", fromPort: "r" });
  r = run([pe("down", port, 160, 100), pe("move", BG, 300, 100), pe("up", { type: "port", id: "c", port: "t" }, 100, 270)]);
  assert.deepEqual(commits(r.outs)[0].commit!.edges.at(-1), { id: "e2", from: "a", to: "c", fromPort: "r", toPort: "t" });
  // click
  r = run([pe("down", port, 160, 100), pe("up", port, 160, 100)]);
  c = commits(r.outs)[0].commit!;
  assert.equal(c.nodes.length, 4);
  assert.equal(c.edges.at(-1)!.from, "a");
  // empty space
  r = run([pe("down", port, 160, 100), pe("move", BG, 600, 500), pe("up", BG, 600, 500)]);
  c = commits(r.outs)[0].commit!;
  assert.deepEqual([c.nodes.length, c.nodes.at(-1)!.x, c.nodes.at(-1)!.y, c.edges.at(-1)!.to], [4, 600, 500, "n1"]);
  assert.deepEqual(r.ui.sel.nodes, ["n1"]);
  // dropped on itself: nothing; onto an already connected node: an error
  assert.equal(commits(run([pe("down", port, 160, 100), pe("move", BG, 200, 100), pe("up", node("a"), 100, 100)]).outs).length, 0);
  const dup = run([pe("down", port, 160, 100), pe("move", BG, 300, 100), pe("up", node("b"), 400, 100)]);
  assert.match(dup.outs.at(-1)!.error ?? "", /already connected/);
});

test("a shift-drag on the background draws a marquee", () => {
  const r = run([pe("down", BG, 20, 20, { shift: true }), pe("move", BG, 250, 200), pe("up", BG, 250, 200)]);
  assert.deepEqual(r.ui.sel.nodes, ["a"]);
  const all = run([pe("down", BG, 20, 20, { shift: true }), pe("move", BG, 800, 500), pe("up", BG, 800, 500)]);
  assert.deepEqual(all.ui.sel.nodes, ["a", "b", "c"]);
});

test("the background pans; the wheel zoom and fit are pure helpers", () => {
  const r = run([pe("down", BG, 10, 10), pe("move", BG, 40, 25), pe("up", BG, 40, 25)]);
  assert.deepEqual([r.ui.view.x, r.ui.view.y], [30, 15]);
  const z = zoomAt({ x: 0, y: 0, k: 1 }, 2, { x: 100, y: 100 });
  assert.deepEqual(z, { k: 2, x: -100, y: -100 });
  assert.equal(zoomAt({ x: 0, y: 0, k: 1 }, 100, { x: 0, y: 0 }).k, 4);
  const f = fitView({ x: 0, y: 0, w: 1000, h: 500 }, { w: 500, h: 400 });
  assert.ok(f.k < 0.5 && f.k > 0.4);
  assert.equal(fitView({ x: 0, y: 0, w: 10, h: 10 }, { w: 500, h: 400 }).k, 1, "never zoomed in past 1:1");
});

test("double-click: on the background adds a node and opens its label; on a node, edge or group it edits the label", () => {
  const r = run([pe("dblclick", BG, 600, 400)]);
  assert.equal(r.outs[0].commit!.nodes.length, 4);
  assert.deepEqual(r.ui.editing, { type: "node", id: "n1" });
  assert.deepEqual(run([pe("dblclick", node("a"), 100, 100)]).ui.editing, { type: "node", id: "a" });
  assert.deepEqual(run([pe("dblclick", { type: "edge", id: "e1" }, 250, 100)]).ui.editing, { type: "edge", id: "e1" });
  assert.deepEqual(run([pe("dblclick", { type: "group", id: "g1" }, 0, 0)]).ui.editing, { type: "group", id: "g1" });
  // The last used kind is what the background adds.
  const ui = { ...initialUi(), lastKind: "database" };
  assert.equal(run([pe("dblclick", BG, 600, 400)], ctx(), ui).outs[0].commit!.nodes.at(-1)!.kind, "database");
  // While the editor is open the keys are the editor's.
  const editing = run([pe("dblclick", node("a"), 100, 100)]).ui;
  assert.equal(run([key("Delete")], ctx(), editing).outs[0].commit, undefined);
});

test("rename: Enter and F2 open the editor for a selected node, edge or group; read-only opens nothing", () => {
  const d: DiagramDoc = { ...doc(), groups: [{ id: "g1", label: "G", members: ["a"] }] };
  const grp = run([pe("down", { type: "group", id: "g1" }, 0, 0), pe("up", { type: "group", id: "g1" }, 0, 0)], ctx(d)).ui;
  assert.deepEqual(grp.sel.groups, ["g1"]);
  for (const k of ["Enter", "F2"]) assert.deepEqual(run([key(k)], ctx(d), grp).ui.editing, { type: "group", id: "g1" });
  const ed = run([pe("down", { type: "edge", id: "e1" }, 250, 100), pe("up", BG, 250, 100), key("F2")], ctx(d)).ui;
  assert.deepEqual(ed.editing, { type: "edge", id: "e1" });
  assert.equal(run([key("F2")], ctx(d, true), grp).ui.editing, null);
  assert.equal(run([pe("dblclick", { type: "group", id: "g1" }, 0, 0)], ctx(d, true)).ui.editing, null);
});

test("keys: Delete, undo/redo, arrows, select all, duplicate, group, tab, escape, enter", () => {
  const sel = run([pe("down", node("a"), 100, 100), pe("up", node("a"), 100, 100)]).ui;
  const del = run([key("Delete")], ctx(), sel);
  assert.deepEqual(del.outs[0].commit!.nodes.map((n) => n.id), ["b", "c"]);
  assert.deepEqual(del.outs[0].commit!.edges, []);
  assert.deepEqual(del.ui.sel.nodes, []);
  assert.equal(run([key("Backspace")], ctx(), sel).outs[0].commit!.nodes.length, 2);
  assert.equal(run([key("z", { ctrl: true })], ctx(), sel).outs[0].undo, true);
  assert.equal(run([key("z", { ctrl: true, shift: true })], ctx(), sel).outs[0].redo, true);
  assert.equal(run([key("y", { ctrl: true })], ctx(), sel).outs[0].redo, true);
  assert.equal(run([key("ArrowRight")], ctx(), sel).outs[0].commit!.nodes[0].x, 108);
  assert.equal(run([key("ArrowLeft", { shift: true })], ctx(), sel).outs[0].commit!.nodes[0].x, 99);
  assert.deepEqual(run([key("a", { ctrl: true })]).ui.sel.nodes, ["a", "b", "c"]);
  const dup = run([key("d", { ctrl: true })], ctx(), sel);
  assert.equal(dup.outs[0].commit!.nodes.length, 4);
  assert.deepEqual(dup.ui.sel.nodes, ["n1"]);
  const grp = run([key("g", { ctrl: true })], ctx(), sel);
  assert.deepEqual(grp.outs[0].commit!.groups[0].members, ["a"]);
  const ungrp = run([key("g", { ctrl: true, shift: true })], ctx(grp.outs[0].commit!), grp.ui);
  assert.deepEqual(ungrp.outs[0].commit!.groups, []);
  assert.deepEqual(run([key("Tab")]).ui.sel.nodes, ["a"]);
  assert.deepEqual(run([key("Tab")], ctx(), sel).ui.sel.nodes, ["b"]);
  assert.deepEqual(run([key("Tab", { shift: true })], ctx(), sel).ui.sel.nodes, ["c"]);
  assert.deepEqual(run([key("Escape")], ctx(), sel).ui.sel.nodes, []);
  assert.deepEqual(run([key("Enter")], ctx(), sel).ui.editing, { type: "node", id: "a" });
  assert.deepEqual(run([key("F2")], ctx(), sel).ui.editing, { type: "node", id: "a" });
  assert.deepEqual(run([key("Delete")]).outs[0].commit, undefined, "nothing selected");
});

test("Escape during a drag cancels the preview", () => {
  const r = run([pe("down", node("a"), 100, 100), pe("move", node("a"), 200, 100), key("Escape")]);
  assert.equal(r.outs[2].cancel, true);
  assert.equal(r.ui.drag, null);
});

test("a resize handle drag commits one resize", () => {
  const h: Hit = { type: "handle", id: "a", anchor: "se" };
  const r = run([pe("down", h, 160, 124), pe("move", h, 200, 150), pe("up", h, 200, 150)]);
  const n = commits(r.outs)[0].commit!.nodes[0];
  assert.deepEqual([n.w, n.h], [160, 72]);
  assert.equal(commits(r.outs).length, 1);
});

test("read-only: selection, pan and Tab work; edits are ignored", () => {
  const c = ctx(doc(), true);
  let r = run([pe("down", node("a"), 100, 100), pe("move", node("a"), 200, 100), pe("up", node("a"), 200, 100)], c);
  assert.deepEqual(r.ui.sel.nodes, ["a"]);
  assert.equal(r.outs.some((o) => o.preview || o.commit), false, "no drag");
  assert.equal(run([pe("down", { type: "port", id: "a", port: "r" }, 160, 100), pe("up", node("b"), 400, 100)], c).outs.some((o) => o.commit), false);
  assert.equal(run([pe("dblclick", BG, 600, 400)], c).outs[0].commit, undefined);
  assert.equal(run([pe("dblclick", node("a"), 100, 100)], c).ui.editing, null);
  r = run([key("Delete"), key("z", { ctrl: true }), key("ArrowRight"), key("d", { ctrl: true }), key("g", { ctrl: true })], c, r.ui);
  assert.equal(r.outs.some((o) => o.commit || o.undo || o.redo), false);
  assert.deepEqual(run([key("Tab")], c).ui.sel.nodes, ["a"]);
  assert.deepEqual(run([key("a", { ctrl: true })], c).ui.sel.nodes.length, 3);
});

test("pruneSelection drops ids that are gone", () => {
  const s = { nodes: ["a", "zz"], edges: ["e1"], groups: [] };
  assert.deepEqual(pruneSelection(s, doc()), { nodes: ["a"], edges: ["e1"], groups: [] });
  const ok = { nodes: ["a"], edges: [], groups: [] };
  assert.equal(pruneSelection(ok, doc()), ok);
});

test("dblclick on a group's caption renames it (no node added); on empty space in its body adds a member node; on the canvas adds a node", () => {
  const d = { ...doc(), groups: [{ id: "g1", label: "G", members: ["a"] }] };
  const c = ctx(d);
  const r = run([pe("dblclick", { type: "group", id: "g1" }, 90, 60)], c);
  assert.deepEqual(r.ui.editing, { type: "group", id: "g1" });
  assert.equal(commits(r.outs).length, 0);
  const body = run([pe("dblclick", { type: "gbody", id: "g1" }, 120, 160)], c);
  const out = body.outs[0].commit!;
  assert.equal(out.nodes.length, d.nodes.length + 1);
  const added = out.nodes.at(-1)!;
  assert.deepEqual(out.groups[0].members, ["a", added.id]);
  assert.deepEqual(body.ui.editing, { type: "node", id: added.id });
  const bg = run([pe("dblclick", BG, 600, 400)], c);
  assert.equal(bg.outs[0].commit!.nodes.length, d.nodes.length + 1);
  assert.deepEqual(bg.outs[0].commit!.groups[0].members, ["a"]);
});
