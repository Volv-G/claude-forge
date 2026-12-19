import test from "node:test";
import assert from "node:assert/strict";
import { validateDiagram, LIMITS, formatIssue, type DiagramDoc } from "../src/pages-runtime/diagram/format.ts";

const base = (): any => ({
  format: "forge.diagram",
  version: 1,
  title: "Checkout",
  direction: "LR",
  nodes: [
    { id: "web", kind: "client", label: "Web app", x: 80, y: 60 },
    { id: "api", kind: "api", label: "Orders API", x: 280, y: 60, w: 140, h: 48 },
    { id: "db", kind: "database", label: "Orders DB", x: 480, y: 60, data: { tech: "Postgres" } },
  ],
  edges: [
    { id: "e1", from: "web", to: "api", label: "HTTPS" },
    { id: "e2", from: "api", to: "db", kind: "async", fromPort: "r", toPort: "l" },
  ],
  groups: [{ id: "backend", label: "Backend", members: ["api", "db"] }],
  meta: { source: "agent" },
});
const errs = (input: unknown) => validateDiagram(input).errors.map(formatIssue);

test("a valid document passes unchanged", () => {
  const r = validateDiagram(base());
  assert.deepEqual(r.errors, []);
  assert.deepEqual(r.warnings, []);
  assert.equal(r.ok, true);
  assert.deepEqual(r.doc, base() as DiagramDoc);
});

test("format and version", () => {
  const noFormat = base();
  delete noFormat.format;
  assert.equal(validateDiagram(noFormat).ok, true, "a missing format is accepted when nodes is an array");
  assert.match(errs({ nodes: "x" }).join("\n"), /missing "format"/);
  assert.match(errs({ ...base(), format: "other" }).join("\n"), /format must be/);
  const v2 = validateDiagram({ ...base(), version: 2 });
  assert.equal(v2.newer, true);
  assert.match(v2.errors[0].message, /newer Forge/);
  assert.equal(v2.doc.nodes.length, 3, "still renders what it understands");
  assert.equal(validateDiagram(null).ok, false);
  assert.equal(validateDiagram([]).ok, false);
});

test("each rule fails with a path and a clear message", () => {
  const cases: [string, (d: any) => void, RegExp][] = [
    ["duplicate id across collections", (d) => (d.edges[0].id = "web"), /edges\[0\]\.id: duplicate id `web`/],
    ["bad id", (d) => (d.nodes[0].id = "a--b"), /nodes\[0\]\.id: .*not a valid id/],
    ["trailing hyphen", (d) => (d.nodes[0].id = "a-"), /not a valid id/],
    ["unknown endpoint", (d) => (d.edges[0].to = "cache"), /edges\[0\]\.to: unknown node `cache`/],
    ["self loop", (d) => (d.edges[0].to = "web"), /edges\[0\]\.to: .*itself/],
    ["duplicate edge", (d) => d.edges.push({ id: "e3", from: "web", to: "api" }), /edges\[2\]: duplicate edge web -> api/],
    ["node in two groups", (d) => d.groups.push({ id: "g2", label: "B", members: ["api"] }), /groups\[1\]\.members\[0\]: .*already in group `backend`/],
    ["empty group", (d) => (d.groups[0].members = []), /groups\[0\]\.members: .*at least one/],
    ["label too long", (d) => (d.nodes[0].label = "x".repeat(LIMITS.nodeLabel + 1)), /nodes\[0\]\.label: .*longer than 200/],
    ["edge label too long", (d) => (d.edges[0].label = "x".repeat(LIMITS.edgeLabel + 1)), /edges\[0\]\.label/],
    ["data too large", (d) => (d.nodes[0].data = { a: "x".repeat(3000) }), /nodes\[0\]\.data: .*larger than 2 KB/],
    ["non-finite coordinate", (d) => (d.nodes[0].x = Infinity), /nodes\[0\]\.x/],
    ["coordinate out of range", (d) => (d.nodes[0].y = 1e6), /nodes\[0\]\.y/],
    ["x without y", (d) => delete d.nodes[0].y, /nodes\[0\]\.y: .*go together/],
    ["size too small", (d) => (d.nodes[1].w = 5), /nodes\[1\]\.w/],
    ["bad edge kind", (d) => (d.edges[0].kind = "thick"), /edges\[0\]\.kind: .*one of flow/],
    ["bad direction", (d) => (d.direction = "RL"), /direction/],
    ["meta too large", (d) => (d.meta = { a: "x".repeat(5000) }), /meta is larger/],
    ["too many nodes", (d) => (d.nodes = Array.from({ length: 301 }, (_, i) => ({ id: `n${i}` }))), /at most 300 nodes/],
  ];
  for (const [name, mutate, re] of cases) {
    const d = base();
    mutate(d);
    assert.match(errs(d).join("\n"), re, name);
  }
});

test("the best-effort doc drops only the offenders", () => {
  const d = base();
  d.edges[0].to = "cache";
  d.nodes[2].label = 5;
  const r = validateDiagram(d);
  assert.equal(r.ok, false);
  assert.deepEqual(r.doc.nodes.map((n) => n.id), ["web", "api"]);
  assert.deepEqual(r.doc.edges, [], "e1 is bad, e2 lost its endpoint db");
  assert.deepEqual(r.doc.groups[0].members, ["api"]);
});

test("unknown kind and unknown fields are warnings and are kept or dropped as documented", () => {
  const d = base();
  d.nodes[0].kind = "hexagon-x";
  d.nodes[1].colour = "red";
  d.extra = 1;
  const r = validateDiagram(d);
  assert.equal(r.ok, true);
  assert.equal(r.doc.nodes[0].kind, "hexagon-x");
  assert.equal("colour" in r.doc.nodes[1], false);
  assert.equal("extra" in r.doc, false);
  assert.equal(r.warnings.length, 3);
  assert.equal(validateDiagram(d, { kinds: ["hexagon-x", "api", "service"] }).warnings.filter((w) => w.path === "nodes[0].kind").length, 0, "a registered kind is fine");
});

test("defaults: kind service, label empty, coordinates rounded, size limit", () => {
  const r = validateDiagram({ nodes: [{ id: "a", x: 1.4, y: 2.6 }] });
  assert.deepEqual(r.doc.nodes[0], { id: "a", kind: "service", label: "", x: 1, y: 3 });
  const big = { nodes: Array.from({ length: 300 }, (_, i) => ({ id: `n${i}`, label: "x".repeat(200), data: { a: "y".repeat(1500) } })) };
  assert.match(errs(big).join("\n"), /too large/);
});
