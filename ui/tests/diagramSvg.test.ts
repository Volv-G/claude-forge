import test from "node:test";
import assert from "node:assert/strict";
import { diagramToSvg, xmlEscape } from "../src/pages-runtime/diagram/svg.ts";
import { parseDiagram } from "../src/pages-runtime/diagram/parse.ts";
import { renderModel, DARK, LIGHT } from "../src/pages-runtime/diagram/model.ts";
import { resolveKinds } from "../src/pages-runtime/diagram/kinds.ts";
import { layoutDiagram } from "../src/pages-runtime/diagram/layout.ts";

const d = () => parseDiagram('flow LR\nweb[Web app]:client --> api[Orders API]:api -->|HTTPS| db[(Orders DB)]\napi --> db\ndb --> api\nsubgraph b [Backend]\n api\n db\nend').doc;

test("the SVG is well formed with one root, a namespace and a viewBox around the content", () => {
  const svg = diagramToSvg(d());
  assert.ok(svg.startsWith("<svg xmlns=\"http://www.w3.org/2000/svg\""));
  assert.equal(svg.match(/<svg\b/g)!.length, 1);
  assert.ok(svg.trimEnd().endsWith("</svg>"));
  // Balanced tags (void elements are self-closed).
  const tags = [...svg.matchAll(/<(\/?)([a-zA-Z]+)([^>]*?)(\/?)>/g)];
  const stack: string[] = [];
  for (const [, close, name, , self] of tags) {
    if (self) continue;
    if (close) assert.equal(stack.pop(), name);
    else stack.push(name);
  }
  assert.deepEqual(stack, []);
  const model = renderModel(layoutDiagram(d()), resolveKinds(), LIGHT);
  const m = /viewBox="(-?\d+) (-?\d+) (\d+) (\d+)"/.exec(svg)!;
  const [vx, vy, vw, vh] = m.slice(1).map(Number);
  assert.ok(vx <= model.bounds.x - 24 + 1 && vy <= model.bounds.y - 24 + 1);
  assert.ok(vx + vw >= model.bounds.x + model.bounds.w + 24 - 1 && vy + vh >= model.bounds.y + model.bounds.h + 24 - 1);
});

test("labels are escaped; no script, event handlers or foreignObject", () => {
  const doc = parseDiagram('a["<script>alert(1)</script> & \\"q\\""] --> b\nb --> a : "x<y"').doc;
  const svg = diagramToSvg(doc);
  assert.ok(svg.includes("&lt;script&gt;alert(1)&lt;/script&gt; &amp; &quot;q&quot;"));
  assert.ok(!/<script/i.test(svg));
  assert.ok(!/\son\w+=/i.test(svg));
  assert.ok(!/foreignObject/i.test(svg));
  assert.ok(svg.includes("x&lt;y"));
  assert.equal(xmlEscape(`<&>"'`), "&lt;&amp;&gt;&quot;&#39;");
});

test("theme colours, transparent background and the title", () => {
  const dark = diagramToSvg(d(), { theme: "dark" });
  assert.ok(dark.includes(DARK.nodeFill) && dark.includes(DARK.canvas));
  assert.ok(!dark.includes(LIGHT.nodeFill));
  const light = diagramToSvg(d(), { theme: "light", background: "transparent" });
  assert.ok(light.includes(LIGHT.nodeFill) && !light.includes(`fill="${LIGHT.canvas}"/>`));
  assert.ok(diagramToSvg({ ...d(), title: "A & B" }).includes("<title>A &amp; B</title>"));
  assert.ok(diagramToSvg(d()).includes("rgba") === true, "group fill is explicit");
});

test("render model: parallel edges bow apart, heads follow the edge kind, empty doc has bounds", () => {
  const doc = layoutDiagram(parseDiagram("a --> b\nb --> a\na -.-> c\nc <--> b\nc --- a").doc);
  const m = renderModel(doc, resolveKinds(), LIGHT);
  assert.ok(m.edges[0].d.includes("Q") && m.edges[1].d.includes("Q"), "a pair with two edges is curved");
  assert.notEqual(m.edges[0].mid.y, m.edges[1].mid.y);
  assert.deepEqual(m.edges.map((e) => e.heads.length), [1, 1, 1, 2, 0]);
  assert.equal(m.edges[2].dashed, true);
  const empty = renderModel(parseDiagram(null).doc, resolveKinds(), LIGHT);
  assert.deepEqual(empty.bounds, { x: 0, y: 0, w: 0, h: 0 });
  assert.ok(diagramToSvg(parseDiagram(null).doc).includes("<svg"));
});
