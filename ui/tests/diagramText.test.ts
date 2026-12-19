import test from "node:test";
import assert from "node:assert/strict";
import { diagramFromText, diagramToText, shareData } from "../src/pages-runtime/diagram/text.ts";
import { parseDiagram } from "../src/pages-runtime/diagram/parse.ts";
import { validateDiagram, type DiagramDoc } from "../src/pages-runtime/diagram/format.ts";

const parse = (t: string) => diagramFromText(t);
const msgs = (xs: { path: string; message: string }[]) => xs.map((x) => `${x.path}: ${x.message}`);

test("nodes, inline declarations, chains, both label syntaxes, shortcuts and comments", () => {
  const r = parse(`flow TB
title Checkout   %% a comment
# a whole-line comment
web[Web app]:client
api["Orders API"]:api
db[(Orders DB)]
d{Ok?}
web --> api --> db
api -->|HTTPS| web
api -.-> q[Events]:queue : async
api <--> cache
cache --- d`);
  assert.deepEqual(r.errors, []);
  assert.equal(r.doc.direction, "TB");
  assert.equal(r.doc.title, "Checkout");
  assert.deepEqual(r.doc.nodes.map((n) => [n.id, n.kind, n.label]), [
    ["web", "client", "Web app"],
    ["api", "api", "Orders API"],
    ["db", "database", "Orders DB"],
    ["d", "decision", "Ok?"],
    ["q", "queue", "Events"],
    ["cache", "service", "cache"],
  ]);
  assert.deepEqual(r.doc.edges.map((e) => [e.id, e.from, e.to, e.kind ?? "flow", e.label ?? ""]), [
    ["e1", "web", "api", "flow", ""],
    ["e2", "api", "db", "flow", ""],
    ["e3", "api", "web", "flow", "HTTPS"],
    ["e4", "api", "q", "async", "async"],
    ["e5", "api", "cache", "both", ""],
    ["e6", "cache", "d", "line", ""],
  ]);
});

test("kind versus label", () => {
  const a = parse("a --> b:api : HTTPS");
  assert.deepEqual([a.doc.nodes[1].kind, a.doc.edges[0].label, a.errors.length, a.warnings.length], ["api", "HTTPS", 0, 0]);
  const b = parse("a --> b : x");
  assert.deepEqual([b.doc.nodes[1].kind, b.doc.edges[0].label, b.warnings.length], ["service", "x", 0]);
  const c = parse("a --> b: api");
  assert.equal(c.doc.nodes[1].kind, "api");
  assert.equal(c.doc.edges[0].label, undefined);
  assert.match(msgs(c.warnings)[0], /line 1: "b: api" read as kind api; write "b:api" for a kind or "b : api" for a label/);
  const d = parse("a --> b: slow");
  assert.equal(d.doc.edges[0].label, "slow");
  assert.match(msgs(d.warnings)[0], /line 1: read "slow" as the edge label; write "b : slow"/);
  const e = parse("a --> b:xyz");
  assert.equal(e.doc.nodes[1].kind, "xyz");
  assert.match(msgs(e.warnings)[0], /unknown kind "xyz"/);
  const f = parse('a --> b : "ratio 1 : 2"');
  assert.equal(f.doc.edges[0].label, "ratio 1 : 2");
});

test("subgraph, errors with line numbers", () => {
  const r = parse("subgraph backend [Backend]\n  api\n  db\nend\nweb --> api");
  assert.deepEqual(r.doc.groups, [{ id: "backend", label: "Backend", members: ["api", "db"] }]);
  assert.match(msgs(parse("a -> b").errors)[0], /^line 1: unknown arrow "->"; use -->, -\.->, <--> or ---$/);
  assert.match(msgs(parse("a --> b\nsubgraph x\nsubgraph y\nend\nend").errors)[0], /^line 3: nested subgraph is not supported$/);
  assert.match(msgs(parse("a --> b\nend").errors)[0], /^line 2: "end" without "subgraph"$/);
  assert.match(msgs(parse("subgraph x\na").errors)[0], /subgraph without "end"/);
  assert.match(msgs(parse("a --> a").errors)[0], /itself/);
  assert.match(msgs(parse("a[x] --> b\na[y]").warnings)[0], /line 2: label of "a" given twice/);
});

test("edge ids skip taken ids; a node named e1 makes the first edge e2", () => {
  const r = parse("e1 --> b\nb --> e1");
  assert.deepEqual(r.doc.edges.map((e) => e.id), ["e2", "e3"]);
  assert.equal(validateDiagram(r.doc).ok, true);
  assert.deepEqual(parse("a-->b").doc.edges.map((e) => [e.from, e.to]), [["a", "b"]], "arrows glued to ids");
});

const rich = (): DiagramDoc => ({
  format: "forge.diagram",
  version: 1,
  title: "Checkout",
  direction: "TB",
  nodes: [
    { id: "web", kind: "client", label: "Web app", x: 1, y: 2 },
    { id: "api", kind: "api", label: 'Orders "API" ] | x\nsecond' },
    { id: "db", kind: "database", label: "Orders DB", data: { tech: "pg" } },
    { id: "plain", kind: "service", label: "" },
  ],
  edges: [
    { id: "e1", from: "web", to: "api", label: "HTTPS" },
    { id: "e2", from: "api", to: "db", kind: "async", label: "a | b" },
    { id: "e3", from: "db", to: "plain", kind: "both" },
    { id: "e4", from: "plain", to: "web", kind: "line" },
  ],
  groups: [{ id: "backend", label: "Back [end]", members: ["api", "db"] }],
});

test("canonical text -> doc -> text is the identity; doc -> text -> doc keeps the structure", () => {
  const text = diagramToText(rich());
  assert.equal(text.split("\n")[0], "flow TB");
  const again = parse(text);
  assert.deepEqual(again.errors, []);
  assert.equal(diagramToText(again.doc), text);
  const strip = (d: DiagramDoc) => ({
    nodes: d.nodes.map((n) => [n.id, n.kind, n.label]),
    edges: d.edges.map((e) => [e.from, e.to, e.kind ?? "flow", e.label ?? ""]),
    groups: d.groups,
    title: d.title,
    direction: d.direction,
  });
  assert.deepEqual(strip(again.doc), strip(rich()));
  assert.equal(again.doc.nodes[0].x, undefined, "positions are lost");
  assert.equal(again.doc.nodes[2].data, undefined, "data is lost");
});

test("escaping of ], | and newlines; the data option", () => {
  const text = diagramToText(rich());
  assert.ok(text.includes('api["Orders \\"API\\" ] | x\\nsecond"]:api'), text);
  assert.ok(text.includes('api -.-> db : "a | b"'), text);
  assert.ok(text.includes("web -->|HTTPS| api"));
  assert.ok(!diagramToText(rich()).includes("tech"));
  assert.ok(diagramToText(rich(), { data: true }).includes('%% db: {"tech":"pg"}'));
  assert.deepEqual(parse(diagramToText(rich(), { data: true })).errors, []);
});

test("maxChars cuts on a unit boundary and says what was left out", () => {
  const doc = parseDiagram("flow LR\n" + Array.from({ length: 30 }, (_, i) => `n${i} --> n${i + 1}`).join("\n")).doc;
  const full = diagramToText(doc);
  const cut = diagramToText(doc, { maxChars: 300 });
  assert.ok(cut.length <= 300, String(cut.length));
  const lines = cut.split("\n");
  assert.match(lines.at(-1)!, /^%% … \d+ more (nodes|edges)/);
  assert.ok(full.startsWith(lines.slice(0, -1).join("\n")));
  assert.equal(diagramToText(doc, { maxChars: 100_000 }), full);
});

test("shareData cuts by bytes, not characters, and refuses when nothing fits", () => {
  const nodes = Array.from({ length: 100 }, (_, i) => ({ id: `n${i}`, kind: "service", label: `${'"'.repeat(20)}
${"漢".repeat(30)} ${i}` }));
  const doc: DiagramDoc = { format: "forge.diagram", version: 1, nodes, edges: [], groups: [] };
  const text = diagramToText(doc);
  assert.ok(text.length < 12_000 && new TextEncoder().encode(JSON.stringify({ text })).length > 16 * 1024 - 512, "text is under 12000 chars but over the budget as JSON bytes");
  const r = shareData(doc, "diagram", { who: "me" });
  assert.ok(!("error" in r));
  if ("error" in r) return;
  assert.equal(r.truncated, true);
  assert.equal(r.data.truncated, true);
  assert.ok(new TextEncoder().encode(JSON.stringify(r.data)).length <= 16 * 1024 - 512);
  assert.match(String(r.data.text), /\n%% … \d+ more nodes$/);
  assert.equal(r.data.who, "me");
  assert.equal(r.data.nodes, 100);
  const small = shareData(parseDiagram("a --> b").doc, "d");
  assert.ok(!("error" in small) && small.truncated === false);
  assert.deepEqual(shareData(doc, "d", { pad: "x".repeat(20_000) }), { error: "Share data is too large" });
});
