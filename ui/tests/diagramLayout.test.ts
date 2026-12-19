import test from "node:test";
import assert from "node:assert/strict";
import { layoutDiagram, nodeBoxes, hasPosition } from "../src/pages-runtime/diagram/layout.ts";
import { parseDiagram } from "../src/pages-runtime/diagram/parse.ts";
import { resolveKinds, nodeSize, clipToOutline, portPoint, outlinePath, kindOf, SIDE_PORTS } from "../src/pages-runtime/diagram/kinds.ts";
import type { DiagramDoc } from "../src/pages-runtime/diagram/format.ts";

const kinds = resolveKinds();
const doc = (text: string) => parseDiagram(text).doc;
const boxes = (d: DiagramDoc) => nodeBoxes(d, kinds);
const overlapCount = (d: DiagramDoc) => {
  const b = [...boxes(d).values()];
  let c = 0;
  for (let i = 0; i < b.length; i++)
    for (let j = i + 1; j < b.length; j++) if (Math.abs(b[i].x - b[j].x) < (b[i].w + b[j].w) / 2 && Math.abs(b[i].y - b[j].y) < (b[i].h + b[j].h) / 2) c++;
  return c;
};
const crossings = (d: DiagramDoc) => {
  const p = new Map(d.nodes.map((n) => [n.id, { x: n.x!, y: n.y! }]));
  const ccw = (a: any, b: any, c: any) => (c.y - a.y) * (b.x - a.x) > (b.y - a.y) * (c.x - a.x);
  let c = 0;
  for (let i = 0; i < d.edges.length; i++)
    for (let j = i + 1; j < d.edges.length; j++) {
      const [e, f] = [d.edges[i], d.edges[j]];
      if (new Set([e.from, e.to, f.from, f.to]).size < 4) continue;
      const [a, b, x, y] = [p.get(e.from), p.get(e.to), p.get(f.from), p.get(f.to)];
      if (ccw(a, x, y) !== ccw(b, x, y) && ccw(a, b, x) !== ccw(a, b, y)) c++;
    }
  return c;
};

test("layout is deterministic and positions every node along the direction", () => {
  const d = doc("flow LR\na --> b --> c\na --> d --> c\nx");
  const one = layoutDiagram(d, { mode: "all" });
  const two = layoutDiagram(d, { mode: "all" });
  assert.deepEqual(one, two);
  assert.ok(one.nodes.every(hasPosition));
  const x = (id: string) => one.nodes.find((n) => n.id === id)!.x!;
  assert.ok(x("a") < x("b") && x("b") < x("c") && x("a") < x("d") && x("d") < x("c"));
  assert.equal(x("x"), x("a"), "an isolated node goes to rank 0");
  assert.equal(d.nodes.some(hasPosition), false, "the input is not changed");
  const tb = layoutDiagram(d, { mode: "all", direction: "TB" });
  const y = (id: string) => tb.nodes.find((n) => n.id === id)!.y!;
  assert.ok(y("a") < y("b") && y("b") < y("c"));
});

test("a cycle does not break ranking: only the back edge points backwards", () => {
  const l = layoutDiagram(doc("a --> b --> c --> a"), { mode: "all" });
  const x = (id: string) => l.nodes.find((n) => n.id === id)!.x!;
  assert.ok(x("a") < x("b") && x("b") < x("c"));
});

test("no node boxes overlap, also with groups and a synthetic 50 node graph", () => {
  const lines = ["flow LR"];
  for (let i = 1; i < 50; i++) lines.push(`n${i} --> n${Math.floor(i / 2)}`, `n${i} --> n${(i * 7) % 50}`);
  lines.push("n3 --> n40", "n40 --> n3");
  for (let g = 0; g < 4; g++) lines.push(`subgraph g${g} [Group ${g}]`, ...Array.from({ length: 5 }, (_, k) => `  n${g * 10 + k + 2}`), "end");
  const d = parseDiagram(lines.join("\n")).doc;
  assert.equal(d.nodes.length, 50);
  const l = layoutDiagram(d, { mode: "all" });
  assert.equal(overlapCount(l), 0);
  // Reported in the step summary (the layout quality decision between our layout and dagre).
  console.log(`layout 50 nodes / ${l.edges.length} edges: ${crossings(l)} edge crossings, ${overlapCount(l)} overlaps`);
});

test("group members are contiguous in a simple case and the group box holds no non-member", () => {
  const d = doc("flow LR\nr --> a\nr --> b\nr --> c\nr --> d\nsubgraph g [G]\n a\n c\nend");
  const l = layoutDiagram(d, { mode: "all" });
  const y = (id: string) => l.nodes.find((n) => n.id === id)!.y!;
  const ys = ["a", "b", "c", "d"].sort((p, q) => y(p) - y(q));
  const idx = (id: string) => ys.indexOf(id);
  assert.equal(Math.abs(idx("a") - idx("c")), 1, ys.join(","));
  const bs = boxes(l);
  const g = ["a", "c"].map((i) => bs.get(i)!);
  const top = Math.min(...g.map((b) => b.y - b.h / 2));
  const bottom = Math.max(...g.map((b) => b.y + b.h / 2));
  for (const other of ["b", "d"]) assert.ok(bs.get(other)!.y < top || bs.get(other)!.y > bottom, other);
});

test("missing mode keeps positioned nodes and places a new node next to its neighbour without overlap", () => {
  const base = layoutDiagram(doc("a --> b"), { mode: "all" });
  const grown: DiagramDoc = { ...base, nodes: [...base.nodes, { id: "c", kind: "service", label: "C" }], edges: [...base.edges, { id: "e9", from: "b", to: "c" }] };
  const l = layoutDiagram(grown);
  assert.deepEqual(l.nodes.slice(0, 2), base.nodes, "positioned nodes stay");
  const b = l.nodes[1];
  const c = l.nodes[2];
  assert.ok(c.x! > b.x! && c.y === b.y, "to the right of its predecessor");
  assert.equal(overlapCount(l), 0);
  // A new node that precedes a neighbour goes before it; the same spot twice does not overlap.
  const two: DiagramDoc = { ...grown, nodes: [...grown.nodes, { id: "d", kind: "service", label: "D" }, { id: "z", kind: "service", label: "Z" }], edges: [...grown.edges, { id: "e8", from: "d", to: "a" }, { id: "e7", from: "b", to: "z" }] };
  const l2 = layoutDiagram(two);
  assert.ok(l2.nodes.find((n) => n.id === "d")!.x! < l2.nodes.find((n) => n.id === "a")!.x!);
  assert.equal(overlapCount(l2), 0);
  // No neighbour: below the content.
  const lone = layoutDiagram({ ...base, nodes: [...base.nodes, { id: "q", kind: "service", label: "Q" }] });
  assert.ok(lone.nodes[2].y! > Math.max(base.nodes[0].y!, base.nodes[1].y!));
  // Nothing missing: the same object back; nothing positioned: a full layout.
  assert.equal(layoutDiagram(base), base);
  assert.ok(layoutDiagram(doc("a --> b")).nodes.every(hasPosition));
});

test("sizes: kind default grown to fit the label; explicit size wins; unknown kinds fall back", () => {
  const svc = kindOf(kinds, "service");
  assert.deepEqual(nodeSize({ label: "Web" }, svc), { w: 120, h: 48 });
  const wide = nodeSize({ label: "A very long label that needs room to grow" }, svc);
  assert.ok(wide.w > 120);
  assert.ok(nodeSize({ label: "a\nb\nc\nd" }, svc).h > 48);
  assert.deepEqual(nodeSize({ label: "x", w: 200, h: 100 }, svc), { w: 200, h: 100 });
  assert.equal(kindOf(kinds, "nope").id, "service");
  const custom = resolveKinds({ hex: { label: "Hex", shape: "hexagon", size: { w: 80, h: 80 }, inToolbar: false } });
  assert.deepEqual([custom.hex.size, custom.hex.inToolbar, custom.hex.ports.length], [{ w: 80, h: 80 }, false, 4]);
  assert.equal(custom.service.label, "Service");
});

test("outline geometry: clipping lands on the outline, ports are side midpoints", () => {
  const box = { x: 100, y: 50, w: 120, h: 48 };
  const near = (p: { x: number; y: number }, x: number, y: number) => assert.ok(Math.abs(p.x - x) < 1e-6 && Math.abs(p.y - y) < 1e-6, JSON.stringify(p));
  near(clipToOutline(box, "round", { x: 300, y: 50 }), 160, 50);
  near(clipToOutline(box, "round", { x: 100, y: -100 }), 100, 26);
  near(clipToOutline(box, "ellipse", { x: 300, y: 50 }), 160, 50);
  const dia = clipToOutline({ x: 0, y: 0, w: 100, h: 60 }, "diamond", { x: 100, y: 0 });
  assert.ok(Math.abs(dia.x - 50) < 1e-6 && Math.abs(dia.y) < 1e-6);
  const hex = clipToOutline({ x: 0, y: 0, w: 100, h: 60 }, "hexagon", { x: 100, y: 0 });
  assert.ok(Math.abs(hex.x - 50) < 1e-6);
  assert.deepEqual(portPoint(box, SIDE_PORTS, "t"), { x: 100, y: 26 });
  assert.deepEqual(portPoint(box, SIDE_PORTS, "l"), { x: 40, y: 50 });
  assert.equal(portPoint(box, SIDE_PORTS, "zz"), null);
  for (const s of ["rect", "round", "cylinder", "ellipse", "diamond", "hexagon", "bar", "note", "dashed", "queue"] as const) assert.match(outlinePath(s, 100, 40).d, /^M.*Z$/, s);
});
