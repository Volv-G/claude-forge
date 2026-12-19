import test from "node:test";
import assert from "node:assert/strict";
import { fromLegacy, isLegacyDiagram } from "../src/pages-runtime/diagram/legacy.ts";
import { parseDiagram } from "../src/pages-runtime/diagram/parse.ts";
import { validateDiagram } from "../src/pages-runtime/diagram/format.ts";

const legacy = () => ({
  v: 1,
  n: [
    { i: "web", t: "Web app", s: "client", x: 120, y: 80 },
    { i: "api", t: "Orders API", s: "api", x: 300, y: 80 },
    { i: "db", t: "Orders DB", s: "store" },
    { i: "q", t: "Events", s: "queue" },
  ],
  e: [
    { i: "e1", a: "web", b: "api", l: "HTTPS" },
    { i: "e2", a: "api", b: "db" },
  ],
  g: [{ i: "g1", t: "Backend", m: ["api", "db"] }],
});

test("a synthetic legacy diagram converts to the expected v1 doc", () => {
  const r = parseDiagram(legacy());
  assert.equal(r.source, "legacy");
  assert.deepEqual(r.errors, []);
  assert.deepEqual(r.doc, {
    format: "forge.diagram",
    version: 1,
    nodes: [
      { id: "web", kind: "client", label: "Web app", x: 120, y: 80 },
      { id: "api", kind: "api", label: "Orders API", x: 300, y: 80 },
      { id: "db", kind: "database", label: "Orders DB" },
      { id: "q", kind: "queue", label: "Events" },
    ],
    edges: [
      { id: "e1", from: "web", to: "api", label: "HTTPS" },
      { id: "e2", from: "api", to: "db" },
    ],
    groups: [{ id: "g1", label: "Backend", members: ["api", "db"] }],
  });
});

test("every legacy shape maps to its kind", () => {
  const shapes = { svc: "service", store: "database", queue: "queue", client: "client", decision: "decision", ext: "external", api: "api", layer: "layer" };
  const r = parseDiagram({ v: 1, n: Object.keys(shapes).map((s, i) => ({ i: `n${i}`, t: s, s })), e: [] });
  assert.deepEqual(r.doc.nodes.map((n) => n.kind), Object.values(shapes));
  const unknown = parseDiagram({ v: 1, n: [{ i: "a", t: "x", s: "weird" }, { i: "b", t: "y" }], e: [] });
  assert.deepEqual(unknown.doc.nodes.map((n) => n.kind), ["service", "service"]);
  assert.equal(unknown.warnings.length, 2);
});

test("bad pieces are dropped with warnings", () => {
  const r = parseDiagram({ v: 1, n: [{ i: "a", t: "A", s: "svc" }, { t: "no id" }, { i: "a", t: "dup" }], e: [{ i: "x", a: "a", b: "ghost" }, { a: "a" }], g: [{ i: "g", t: "G", m: ["ghost"] }] });
  assert.deepEqual(r.doc.nodes.map((n) => n.id), ["a"]);
  assert.deepEqual([r.doc.edges.length, r.doc.groups.length], [0, 0]);
  assert.ok(r.warnings.length >= 5);
  assert.equal(r.ok, true);
});

test("a node e1 and an edge e1: the edge is renamed and references follow", () => {
  const r = parseDiagram({ v: 1, n: [{ i: "e1", t: "A" }, { i: "b", t: "B" }], e: [{ i: "e1", a: "e1", b: "b", l: "x" }], g: [{ i: "b", t: "G", m: ["e1", "b"] }] });
  assert.deepEqual(r.errors, []);
  assert.deepEqual(r.doc.edges, [{ id: "e2", from: "e1", to: "b", label: "x" }]);
  assert.match(r.warnings.map((w) => `${w.path}: ${w.message}`).join("\n"), /edges\[0\]\.id: renamed e1 → e2 \(clashes with node e1\)/);
  assert.equal(r.doc.groups[0].id, "g1", "a group id clashing with a node is renamed");
  assert.deepEqual(r.doc.groups[0].members, ["e1", "b"]);
});

test("ids with -- or a trailing - are rewritten and references follow", () => {
  const r = parseDiagram({ v: 1, n: [{ i: "a--b", t: "A" }, { i: "c-", t: "C" }, { i: "d-e", t: "D" }], e: [{ i: "x-", a: "a--b", b: "c-" }], g: [{ i: "g", t: "G", m: ["c-"] }] });
  assert.deepEqual(r.doc.nodes.map((n) => n.id), ["a_b", "c_", "d-e"]);
  assert.deepEqual(r.doc.edges[0], { id: "x_", from: "a_b", to: "c_" });
  assert.deepEqual(r.doc.groups[0].members, ["c_"]);
  assert.equal(r.errors.length, 0);
});

test("conversion is idempotent and v1 passes through unchanged", () => {
  const once = parseDiagram(legacy());
  const twice = parseDiagram(once.doc);
  assert.equal(twice.source, "doc");
  assert.deepEqual(twice.doc, once.doc);
  assert.deepEqual(twice.warnings, []);
  assert.equal(isLegacyDiagram(once.doc), false);
  assert.equal(isLegacyDiagram(legacy()), true);
  assert.equal(fromLegacy(legacy()).warnings.length, 0);
});

test("parseDiagram dispatch: doc, legacy, text, JSON text, null and garbage", () => {
  assert.equal(parseDiagram(null).source, "empty");
  assert.deepEqual(parseDiagram(undefined).doc.nodes, []);
  assert.equal(parseDiagram("flow LR\na --> b").source, "text");
  assert.equal(parseDiagram("flow LR\na --> b").doc.edges.length, 1);
  const json = parseDiagram(JSON.stringify(validateDiagram({ nodes: [{ id: "a" }] }).doc));
  assert.equal(json.source, "doc");
  assert.equal(json.doc.nodes.length, 1);
  for (const garbage of [42, true, [], "a -> b", { foo: 1 }]) {
    const r = parseDiagram(garbage);
    assert.equal(r.ok, false, JSON.stringify(garbage));
    assert.ok(Array.isArray(r.doc.nodes));
  }
});
