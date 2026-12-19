import test from "node:test";
import assert from "node:assert/strict";
import { mergeDiagrams, rebaseHistory } from "../src/pages-runtime/diagram/merge.ts";
import * as E from "../src/pages-runtime/diagram/edit.ts";
import { validateDiagram, type DiagramDoc } from "../src/pages-runtime/diagram/format.ts";

const node = (id: string, label = id, x = 0): DiagramDoc["nodes"][number] => ({ id, kind: "service", label, x, y: 0 });
const mk = (nodes: DiagramDoc["nodes"], edges: DiagramDoc["edges"] = [], groups: DiagramDoc["groups"] = []): DiagramDoc => ({ format: "forge.diagram", version: 1, nodes, edges, groups });
const base = () => mk([node("a", "A", 0), node("b", "B", 100)], [{ id: "e1", from: "a", to: "b" }]);
const lab = (d: DiagramDoc, id: string) => d.nodes.find((n) => n.id === id)?.label;

test("merge table: each row", () => {
  const rows: [string, DiagramDoc, DiagramDoc, (r: ReturnType<typeof mergeDiagrams>) => void][] = [
    ["a|a|b", base(), mk([node("a", "A2"), node("b")], base().edges), (r) => assert.deepEqual([lab(r.doc, "a"), r.conflicts], ["A2", 0])],
    ["a|b|a", mk([node("a", "A2"), node("b")], base().edges), base(), (r) => assert.deepEqual([lab(r.doc, "a"), r.conflicts], ["A2", 0])],
    ["a|b|c", mk([node("a", "mine"), node("b")], base().edges), mk([node("a", "theirs"), node("b")], base().edges), (r) => assert.deepEqual([lab(r.doc, "a"), r.conflicts], ["mine", 1])],
    ["a|deleted|a", mk([node("b")], []), base(), (r) => assert.deepEqual([r.doc.nodes.map((n) => n.id), r.conflicts], [["b"], 0])],
    ["a|deleted|c", mk([node("b")], []), mk([node("a", "theirs"), node("b")], base().edges), (r) => assert.deepEqual([lab(r.doc, "a"), r.conflicts], ["theirs", 1])],
    ["a|b|deleted", mk([node("a", "mine"), node("b")], base().edges), mk([node("b")], []), (r) => assert.deepEqual([lab(r.doc, "a"), r.conflicts], ["mine", 1])],
    ["new mine", mk([node("a"), node("b"), node("m", "M")], base().edges), base(), (r) => assert.deepEqual([r.doc.nodes.map((n) => n.id), r.conflicts], [["a", "b", "m"], 0])],
    ["new theirs", base(), mk([node("a"), node("b"), node("t", "T")], base().edges), (r) => assert.deepEqual([r.doc.nodes.map((n) => n.id), r.conflicts], [["a", "b", "t"], 0])],
  ];
  for (const [name, mine, theirs, check] of rows) {
    const r = mergeDiagrams(base(), mine, theirs);
    try {
      check(r);
    } catch (e) {
      throw new Error(`${name}: ${(e as Error).message}`);
    }
    assert.deepEqual(validateDiagram(r.doc).errors, [], name);
  }
});

test("order is theirs' order, then the user's new elements", () => {
  const mine = mk([node("a"), node("b"), node("m")], base().edges);
  const theirs = mk([node("t"), node("a"), node("b")], base().edges);
  assert.deepEqual(mergeDiagrams(base(), mine, theirs).doc.nodes.map((n) => n.id), ["t", "a", "b", "m"]);
});

test("an id clash between two different new elements renames theirs and keeps its references", () => {
  const mine = mk([node("a"), node("b"), node("x", "mine X")], base().edges);
  const theirs = mk([node("a"), node("b"), node("x", "their X")], [...base().edges, { id: "e2", from: "x", to: "a" }], [{ id: "g1", label: "G", members: ["x"] }]);
  const r = mergeDiagrams(base(), mine, theirs);
  assert.equal(lab(r.doc, "x"), "mine X");
  assert.equal(lab(r.doc, "x-2"), "their X");
  assert.deepEqual(r.doc.edges.find((e) => e.id === "e2"), { id: "e2", from: "x-2", to: "a" });
  assert.deepEqual(r.doc.groups[0].members, ["x-2"]);
  assert.equal(r.conflicts, 0);
  assert.deepEqual(validateDiagram(r.doc).errors, []);
});

test("normalization drops dangling edges, missing members, empty groups and a node in two groups", () => {
  // The user deletes b; the agent adds an edge to b and a group around it.
  const mine = mk([node("a", "A", 0)], []);
  const theirs = mk([node("a", "A", 0), node("b", "B", 100)], [...base().edges, { id: "e2", from: "b", to: "a" }], [{ id: "g1", label: "G", members: ["b"] }]);
  const r = mergeDiagrams(base(), mine, theirs);
  assert.deepEqual(r.doc.nodes.map((n) => n.id), ["a"]);
  assert.deepEqual([r.doc.edges, r.doc.groups], [[], []]);
  assert.deepEqual(validateDiagram(r.doc).errors, []);
  // Two groups claim a node: the user's group keeps it.
  const m2 = mk([node("a"), node("b")], [], [{ id: "mine", label: "M", members: ["a"] }]);
  const t2 = mk([node("a"), node("b")], [], [{ id: "theirs", label: "T", members: ["a", "b"] }]);
  const r2 = mergeDiagrams(mk([node("a"), node("b")]), m2, t2);
  assert.deepEqual(r2.doc.groups.map((g) => [g.id, g.members]), [["theirs", ["b"]], ["mine", ["a"]]]);
  assert.deepEqual(validateDiagram(r2.doc).errors, []);
});

test("scalars follow the same rule", () => {
  const b = { ...base(), title: "T" };
  assert.equal(mergeDiagrams(b, b, { ...b, title: "Agent" }).doc.title, "Agent");
  assert.equal(mergeDiagrams(b, { ...b, title: "User" }, b).doc.title, "User");
  const both = mergeDiagrams(b, { ...b, title: "User" }, { ...b, title: "Agent" });
  assert.deepEqual([both.doc.title, both.conflicts], ["User", 1]);
});

test("rebaseHistory: undo after an agent change keeps the agent's node", () => {
  const b = base();
  let h = E.newHistory(b);
  const mine = (E.moveNodes(b, ["a"], 16, 0) as { doc: DiagramDoc }).doc;
  h = E.pushHistory(h, mine);
  const theirs = mk([node("a", "A", 0), node("b", "B", 100), node("agent", "Agent")], b.edges);
  const merged = mergeDiagrams(b, mine, theirs).doc;
  const rebased = rebaseHistory(h, b, theirs, merged);
  assert.ok(rebased.present.nodes.some((n) => n.id === "agent"));
  const undone = E.undo(rebased)!;
  assert.ok(undone.present.nodes.some((n) => n.id === "agent"), "the agent's node survives the undo");
  assert.equal(undone.present.nodes.find((n) => n.id === "a")!.x, 0, "the user's move is undone");
});
