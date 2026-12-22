import test from "node:test";
import assert from "node:assert/strict";
import * as E from "../src/pages-runtime/diagram/edit.ts";
import { parseDiagram } from "../src/pages-runtime/diagram/parse.ts";
import { layoutDiagram } from "../src/pages-runtime/diagram/layout.ts";
import type { DiagramDoc } from "../src/pages-runtime/diagram/format.ts";
import { validateDiagram } from "../src/pages-runtime/diagram/format.ts";

const doc = (text = "a --> b --> c"): DiagramDoc => layoutDiagram(parseDiagram(text).doc);
const ok = (r: E.Edit): DiagramDoc => {
  assert.ok("doc" in r, "error" in r ? r.error : "");
  return (r as { doc: DiagramDoc }).doc;
};
const err = (r: E.Edit): string => {
  assert.ok("error" in r);
  return (r as { error: string }).error;
};
const valid = (d: DiagramDoc) => assert.deepEqual(validateDiagram(d).errors, []);

test("addNode: ids are the first free across collections; label defaults to the kind's", () => {
  const d = doc("a --> b");
  const r = ok(E.addNode(d, "database"));
  assert.deepEqual([r.nodes.at(-1)!.id, r.nodes.at(-1)!.label, r.nodes.at(-1)!.kind], ["n1", "Database", "database"]);
  valid(r);
  // A group named n1 makes the new node n2.
  const g = ok(E.group(d, ["a"], "G"));
  g.groups[0].id = "n1";
  assert.equal(ok(E.addNode(g, "service")).nodes.at(-1)!.id, "n2");
  assert.deepEqual(ok(E.addNode(d, "service", { x: 500.4, y: 20.6 }, "Hi")).nodes.at(-1), { id: "n1", kind: "service", label: "Hi", x: 500, y: 21 });
  assert.equal(ok(E.addNode(d, "no-such-kind")).nodes.at(-1)!.kind, "service");
  assert.equal(d.nodes.length, 2, "the input is not changed");
  // The new node doesn't land on an existing one.
  const p = r.nodes.at(-1)!;
  assert.ok(d.nodes.every((n) => Math.abs(n.x! - p.x!) >= 60 || Math.abs(n.y! - p.y!) >= 24));
  const full: DiagramDoc = { ...d, nodes: Array.from({ length: 300 }, (_, i) => ({ id: `x${i}`, kind: "service", label: "", x: i, y: i })) };
  assert.equal(err(E.addNode(full, "service")), "At most 300 nodes");
});

test("addConnectedNode: beside the port, an edge from the source, and the source's group", () => {
  const d = ok(E.group(doc("a --> b"), ["a"], "G"));
  const r = ok(E.addConnectedNode(d, "a", "b"));
  const a = r.nodes[0];
  const n = r.nodes.at(-1)!;
  assert.ok(n.y! > a.y!, "below the bottom port");
  assert.deepEqual(r.edges.at(-1), { id: "e2", from: "a", to: n.id, fromPort: "b" });
  assert.ok(r.groups[0].members.includes(n.id));
  assert.equal(n.kind, a.kind);
  valid(r);
  const right = ok(E.addConnectedNode(doc("a --> b"), "b", "r"));
  assert.ok(right.nodes.at(-1)!.x! > right.nodes[1].x!);
  assert.match(err(E.addConnectedNode(d, "zz", "r")), /gone/);
});

test("moveNodes rounds, and a single node joins or leaves a group by where it is dropped", () => {
  const d0 = doc("a --> b\nc --> d");
  const d = ok(E.group(ok(E.group(d0, ["a", "b"], "G1")), ["c", "d"], "G2"));
  const moved = ok(E.moveNodes(d, ["a", "b"], 10.4, -3.6));
  assert.deepEqual([moved.nodes[0].x! - d.nodes[0].x!, moved.nodes[0].y! - d.nodes[0].y!], [10, -4]);
  const c = d.nodes.find((n) => n.id === "c")!;
  const a = d.nodes.find((n) => n.id === "a")!;
  // Drop a onto d's neighbourhood: it joins c's group and leaves its own.
  const joined = ok(E.moveNodes(d, ["a"], c.x! - a.x! + 5, c.y! - a.y! + 5));
  assert.ok(joined.groups.find((g) => g.label === "G2")!.members.includes("a"));
  assert.ok(!joined.groups.find((g) => g.label === "G1")!.members.includes("a"));
  // Drag b fully out of G1 into empty space: it leaves.
  const left = ok(E.moveNodes(d, ["b"], 2000, 2000));
  assert.ok(!left.groups.find((g) => g.label === "G1")!.members.includes("b"));
  assert.deepEqual(left.groups.find((g) => g.label === "G1")!.members, ["a"]);
  // The only member of a group never leaves.
  const solo = ok(E.group(doc("a --> b"), ["a"], "S"));
  assert.deepEqual(ok(E.moveNodes(solo, ["a"], 3000, 0)).groups[0].members, ["a"]);
  assert.match(err(E.moveNodes(d, ["zz"], 1, 1)), /Nothing/);
});

test("resizeNode keeps the opposite corner fixed and clamps to the minimum", () => {
  const d = doc("a --> b");
  const n = d.nodes[0];
  const left = n.x! - 60;
  const top = n.y! - 24;
  const r = ok(E.resizeNode(d, "a", 200, 100, "se")).nodes[0];
  assert.deepEqual([r.w, r.h, r.x! - r.w! / 2, r.y! - r.h! / 2], [200, 100, left, top]);
  const nw = ok(E.resizeNode(d, "a", 200, 100, "nw")).nodes[0];
  assert.deepEqual([nw.x! + nw.w! / 2, nw.y! + nw.h! / 2], [n.x! + 60, n.y! + 24]);
  const tiny = ok(E.resizeNode(d, "a", 5, 5, "se")).nodes[0];
  assert.ok(tiny.w! >= 20 && tiny.h! >= 20);
  assert.ok(ok(E.resizeNode(d, "a", 99999, 99999, "se")).nodes[0].w! <= 2000);
  valid(ok(E.resizeNode(d, "a", 200, 100, "se")));
});

test("connect: first free id across collections, refuses self-loops and duplicates", () => {
  const d = doc("a --> b");
  const r = ok(E.connect(d, "b", "a", "l", "r"));
  assert.deepEqual(r.edges.at(-1), { id: "e2", from: "b", to: "a", fromPort: "l", toPort: "r" });
  assert.match(err(E.connect(d, "a", "a")), /itself/);
  assert.match(err(E.connect(d, "a", "b")), /already connected/);
  // A node named e1 makes the new edge e2 even in a fresh doc.
  const e1 = doc("e1 --> b");
  assert.equal(ok(E.connect(e1, "b", "e1")).edges.at(-1)!.id, "e3");
  assert.match(err(E.connect(d, "a", "ghost")), /gone/);
  valid(r);
});

test("setLabel trims and cuts; setKind, setEdgeKind and reverseEdge", () => {
  const d = ok(E.group(doc("a --> b"), ["a"], "G"));
  assert.equal(ok(E.setLabel(d, { type: "node", id: "a" }, "  Hello\nWorld ")).nodes[0].label, "Hello\nWorld");
  assert.equal(ok(E.setLabel(d, { type: "node", id: "a" }, "x".repeat(500))).nodes[0].label.length, 200);
  assert.equal(ok(E.setLabel(d, { type: "node", id: "a" }, "")).nodes[0].label, d.nodes[0].label, "empty keeps the old label");
  assert.equal(ok(E.setLabel(d, { type: "group", id: "g1" }, " ")).groups[0].label, d.groups[0].label);
  assert.equal(ok(E.setLabel(d, { type: "group", id: "g1" }, "y".repeat(300))).groups[0].label.length, 120);
  assert.equal(ok(E.setLabel(d, { type: "group", id: "g1" }, " Core ")).groups[0].label, "Core");
  assert.equal(ok(E.setLabel(d, { type: "edge", id: "e1" }, "HTTPS")).edges[0].label, "HTTPS");
  assert.equal("label" in ok(E.setLabel(ok(E.setLabel(d, { type: "edge", id: "e1" }, "x")), { type: "edge", id: "e1" }, "")).edges[0], false);
  assert.match(err(E.setLabel(d, { type: "node", id: "zz" }, "x")), /gone/);
  assert.equal(ok(E.setKind(d, ["a", "b"], "database")).nodes.every((n) => n.kind === "database"), true);
  assert.equal(ok(E.setEdgeKind(d, "e1", "async")).edges[0].kind, "async");
  assert.equal("kind" in ok(E.setEdgeKind(ok(E.setEdgeKind(d, "e1", "async")), "e1", "flow")).edges[0], false);
  const rev = ok(E.reverseEdge(d, "e1"));
  assert.deepEqual([rev.edges[0].from, rev.edges[0].to], ["b", "a"]);
  // Reversing into an existing edge is refused.
  const two = ok(E.connect(d, "b", "a"));
  assert.match(err(E.reverseEdge(two, "e1")), /already connected/);
});

test("deleteItems cascades and keeps group members when only the group goes", () => {
  const d = ok(E.group(doc("a --> b --> c"), ["b", "c"], "G"));
  const r = ok(E.deleteItems(d, { nodes: ["b"] }));
  assert.deepEqual(r.nodes.map((n) => n.id), ["a", "c"]);
  assert.deepEqual(r.edges, [], "both edges of b go");
  assert.deepEqual(r.groups[0].members, ["c"]);
  const both = ok(E.deleteItems(d, { nodes: ["b", "c"] }));
  assert.deepEqual(both.groups, [], "an emptied group is removed");
  const g = ok(E.deleteItems(d, { groups: ["g1"] }));
  assert.equal(g.nodes.length, 3);
  assert.deepEqual(g.groups, []);
  assert.equal(ok(E.deleteItems(d, { groups: ["g1"] }, true)).nodes.length, 1);
  assert.deepEqual(ok(E.deleteItems(d, { edges: ["e1"] })).edges.map((e) => e.id), ["e2"]);
  assert.match(err(E.deleteItems(d, { nodes: ["zz"] })), /Nothing/);
  valid(r);
});

test("group, ungroup, removeFromGroup and duplicate", () => {
  const d = doc("a --> b --> c");
  const g = ok(E.group(d, ["a", "b"], "Back end"));
  assert.deepEqual(g.groups[0], { id: "g1", label: "Back end", members: ["a", "b"] });
  assert.match(err(E.group(g, ["b", "c"])), /b is already in group Back end/);
  assert.match(err(E.group(d, [])), /Select/);
  assert.deepEqual(ok(E.ungroup(g, "g1")).groups, []);
  assert.deepEqual(ok(E.removeFromGroup(g, ["a"])).groups[0].members, ["b"]);
  assert.deepEqual(ok(E.removeFromGroup(g, ["a", "b"])).groups, []);
  assert.match(err(E.removeFromGroup(g, ["c"])), /aren't in a group/);
  const dup = E.duplicate(d, ["a", "b"]);
  const r = ok(dup);
  assert.deepEqual((dup as { ids: string[] }).ids, ["n1", "n2"]);
  assert.deepEqual([r.nodes[3].x! - r.nodes[0].x!, r.nodes[3].y! - r.nodes[0].y!], [24, 24]);
  assert.equal(r.edges.length, 3, "the edge between the copies is copied, the one to c is not");
  assert.deepEqual([r.edges[2].from, r.edges[2].to], ["n1", "n2"]);
  valid(r);
});

test("history: push, undo, redo, a deep-equal push is ignored and the cap is 100", () => {
  const d = doc("a --> b");
  let h = E.newHistory(d);
  assert.equal(E.undo(h), null);
  const e = ok(E.addNode(d, "service"));
  h = E.pushHistory(h, e);
  assert.equal(E.pushHistory(h, structuredClone(e)), h, "deep-equal push is ignored");
  const u = E.undo(h)!;
  assert.deepEqual(u.present, d);
  assert.deepEqual(E.redo(u)!.present, e);
  assert.equal(E.redo(h), null);
  const e2 = E.pushHistory(u, ok(E.addNode(d, "queue")));
  assert.deepEqual(e2.future, [], "a new edit clears redo");
  let big = E.newHistory(d);
  for (let i = 0; i < 150; i++) big = E.pushHistory(big, ok(E.moveNodes(big.present, ["a"], 8, 0)));
  assert.equal(big.past.length, E.HISTORY_LIMIT);
});
