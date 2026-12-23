import test from "node:test";
import assert from "node:assert/strict";
import * as React from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { makeDiagram, type DiagramStore } from "../src/pages-runtime/diagram/component.ts";

const doc = (over: object = {}) => ({
  format: "forge.diagram",
  version: 1,
  nodes: [
    { id: "web", kind: "client", label: "Web app", x: 80, y: 60 },
    { id: "api", kind: "api", label: "Orders API", x: 280, y: 60 },
    { id: "db", kind: "database", label: "Orders DB", x: 480, y: 60 },
  ],
  edges: [{ id: "e1", from: "web", to: "api", label: "HTTPS" }, { id: "e2", from: "api", to: "db" }],
  groups: [{ id: "backend", label: "Backend", members: ["api", "db"] }],
  ...over,
});
function fake(value: unknown, caps: { enabled: boolean; reason?: string } = { enabled: true }): DiagramStore {
  return { useValue: () => value, useCaps: () => caps, patch: async () => {} };
}
const render = (store: DiagramStore, props: object = {}) => {
  const { Diagram } = makeDiagram(store);
  return renderToStaticMarkup(React.createElement(Diagram, { path: "diagram", ...props } as never));
};

test("edit mode: nodes, labels, edges, group caption, toolbar and the saved status", () => {
  const html = render(fake(doc()));
  for (const text of ["Web app", "Orders API", "Orders DB", "HTTPS", "Backend"]) assert.ok(html.includes(text), text);
  assert.equal((html.match(/data-hit="node\|/g) ?? []).length, 3);
  assert.equal((html.match(/data-hit="edge\|/g) ?? []).length >= 2, true);
  assert.ok(html.includes("data-hit=\"group|backend\""));
  assert.ok(html.includes("+ Service") && html.includes("+ Database") && html.includes("+ API") && html.includes("+ Layer"));
  assert.ok(html.includes("Undo") && html.includes("Auto layout") && html.includes("Export"));
  assert.ok(html.includes(">Saved<"));
  assert.ok(html.includes('class="forge-diagram"'));
});

test("read-only: no edit buttons, but zoom, fit and export stay", () => {
  const html = render(fake(doc()), { readOnly: true });
  assert.ok(html.includes("Web app"));
  assert.ok(!html.includes("+ Service") && !html.includes("Undo") && !html.includes("Delete"));
  assert.ok(html.includes("Fit") && html.includes("Export"));
  assert.ok(html.includes("Read-only"));
});

test("the toolbar can be switched off or narrowed, and share adds a button", () => {
  assert.ok(!render(fake(doc()), { toolbar: false }).includes("forge-diagram-bar"));
  const narrow = render(fake(doc()), { toolbar: { kinds: ["service"], export: false, share: { event: "shared", label: "Send to agent" } } });
  assert.ok(narrow.includes("+ Service") && !narrow.includes("+ Database"));
  assert.ok(!narrow.includes(">Export<"));
  assert.ok(narrow.includes("Send to agent"));
});

test("theme: dark and light palettes, and registered kinds with their own renderer", () => {
  assert.ok(render(fake(doc()), { theme: "dark" }).includes("#0f1115"));
  const light = render(fake(doc()), { theme: "light" });
  assert.ok(light.includes("#ffffff") && !light.includes("#0f1115"));
  const custom = render(fake(doc({ nodes: [{ id: "w", kind: "widget", label: "Hidden", x: 0, y: 0 }], edges: [], groups: [] })), {
    kinds: { widget: { label: "Widget", shape: "rect", render: (p: { node: { label: string } }) => React.createElement("text", null, `custom:${p.node.label}`) } },
  });
  assert.ok(custom.includes("custom:Hidden") && custom.includes("+ Widget"));
});

test("a bad stored value shows the problems; the diagram still renders what is valid", () => {
  const bad = doc({ edges: [{ id: "e1", from: "web", to: "cache" }] });
  const html = render(fake(bad));
  assert.ok(html.includes("Web app"));
  assert.ok(html.includes("1 problem in the diagram"));
  assert.ok(html.includes("unknown node"));
  assert.ok(html.includes("edges[0].to"));
});

test("saving disabled (share link): the status line says why", () => {
  const html = render(fake(doc(), { enabled: false, reason: "Saving needs Forge: open this page in Forge while signed in." }));
  assert.ok(html.includes("Not saved: Saving needs Forge"));
});

test("an empty or missing value renders an empty canvas; value and defaultValue modes need no store value", () => {
  assert.ok(render(fake(undefined)).includes("forge-diagram-canvas"));
  const { Diagram } = makeDiagram(fake("ignored"));
  const html = renderToStaticMarkup(React.createElement(Diagram, { defaultValue: "flow LR\nweb[Web app] --> api" } as never));
  assert.ok(html.includes("Web app") && html.includes("api"));
  assert.ok(html.includes(">Saved<"));
  const ro = renderToStaticMarkup(React.createElement(Diagram, { value: doc(), readOnly: true } as never));
  assert.ok(ro.includes("Orders DB"));
});

test("a legacy short-key value is converted for display", () => {
  const html = render(fake({ v: 1, n: [{ i: "a", t: "Legacy A", s: "svc" }, { i: "b", t: "Legacy B", s: "store" }], e: [{ i: "e1", a: "a", b: "b" }] }));
  assert.ok(html.includes("Legacy A") && html.includes("Legacy B"));
});

test("useDiagram returns the doc, status and issues", () => {
  const { useDiagram } = makeDiagram(fake(doc()));
  let seen: ReturnType<typeof useDiagram> | undefined;
  function Probe() {
    seen = useDiagram("diagram");
    return null;
  }
  renderToStaticMarkup(React.createElement(Probe));
  assert.equal(seen!.doc.nodes.length, 3);
  assert.equal(seen!.status, "saved");
  assert.deepEqual(seen!.issues.errors, []);
  assert.equal(typeof seen!.setDoc, "function");
});

test("group caption text, header row and body carry hit data and receive pointer events; the hit parse feeds the gesture", async () => {
  const html = render(fake(doc()));
  const text = html.match(/<text[^>]*data-hit="group\|backend"[^>]*>/)?.[0] ?? "";
  assert.ok(text, "caption text is a group hit");
  assert.ok(!text.includes('pointer-events="none"'));
  const header = html.match(/<rect[^>]*data-hit="group\|backend"[^>]*>/)?.[0] ?? "";
  assert.ok(header && !header.includes('pointer-events="none"'));
  assert.ok(/<rect[^>]*data-hit="gbody\|backend"[^>]*pointer-events="all"/.test(html) || /<rect[^>]*pointer-events="all"[^>]*data-hit="gbody\|backend"/.test(html));
  const { parseHit } = await import("../src/pages-runtime/diagram/view.ts");
  const { step, initialUi } = await import("../src/pages-runtime/diagram/gesture.ts");
  const { estimateMeasure, resolveKinds } = await import("../src/pages-runtime/diagram/kinds.ts");
  const el = (raw: string) => ({ closest: () => ({ getAttribute: () => raw }) }) as unknown as Element;
  assert.deepEqual(parseHit(el("group|backend")), { type: "group", id: "backend" });
  assert.deepEqual(parseHit(el("gbody|backend")), { type: "gbody", id: "backend" });
  assert.deepEqual(parseHit(null), { type: "bg" });
  const ev = { type: "dblclick" as const, hit: parseHit(el("group|backend")), world: { x: 0, y: 0 }, screen: { x: 0, y: 0 }, shift: false, ctrl: false, alt: false };
  const o = step(initialUi(), ev, { doc: doc() as never, kinds: resolveKinds(), measure: estimateMeasure, readOnly: false });
  assert.deepEqual(o.ui.editing, { type: "group", id: "backend" });
  assert.equal(o.commit, undefined);
});

test("group header has a keyboard-reachable rename button with an aria-label; read-only has none", () => {
  const html = render(fake(doc()));
  const btn = html.match(/<g[^>]*class="forge-diagram-rename"[^>]*>/)?.[0] ?? "";
  assert.ok(btn, "rename button rendered");
  assert.ok(/role="button"/.test(btn) && /tabindex="0"/i.test(btn));
  assert.ok(/aria-label="Rename group /.test(btn));
  assert.ok(/data-hit="group\|backend"/.test(btn));
  const ro = render(fake(doc()), { readOnly: true });
  assert.ok(!ro.includes("forge-diagram-rename"));
});
