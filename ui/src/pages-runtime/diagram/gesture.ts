// The editor's pointer and keyboard state machine: `(ui, event, ctx) -> {ui, ...}`, pure, so drag, connect, marquee
// and the keys are unit-tested without a DOM (docs/design/page-diagrams.md, section 6).
import * as E from "./edit.ts";
import type { DiagramDoc } from "./format.ts";
import { nodeBoxes } from "./layout.ts";
import type { Box, KindRegistry, Measure, Point } from "./kinds.ts";
import type { Anchor, Selection, Target } from "./edit.ts";

export interface View {
  x: number;
  y: number;
  k: number;
}
export type Hit =
  | { type: "bg" }
  | { type: "node"; id: string }
  | { type: "edge"; id: string }
  | { type: "group"; id: string }
  /** Empty space inside a group's body (below the caption row): a double-click adds a node to that group. */
  | { type: "gbody"; id: string }
  | { type: "port"; id: string; port: string }
  | { type: "handle"; id: string; anchor: Anchor };

export interface PointerEv {
  /** Diagram coordinates and screen (canvas-relative) coordinates. */
  world: Point;
  screen: Point;
  hit: Hit;
  shift: boolean;
  ctrl: boolean;
  alt: boolean;
}
export type Ev =
  | ({ type: "down" | "move" | "up" | "dblclick" } & PointerEv)
  | { type: "key"; key: string; shift: boolean; ctrl: boolean; alt: boolean };

type Drag =
  | { type: "pan"; from: Point; view0: View }
  | { type: "move"; from: Point; doc0: DiagramDoc; ids: string[]; moved: boolean; last?: DiagramDoc }
  | { type: "marquee"; from: Point; to: Point; add: boolean }
  | { type: "connect"; node: string; port: string; to: Point; moved: boolean }
  | { type: "resize"; id: string; anchor: Anchor; doc0: DiagramDoc; last?: DiagramDoc };

export interface Ui {
  sel: Selection;
  drag: Drag | null;
  view: View;
  /** The label editor is open on this target. */
  editing: Target | null;
  /** The kind a double-click on the background adds. */
  lastKind: string;
}
export interface Ctx {
  doc: DiagramDoc;
  kinds: KindRegistry;
  measure: Measure;
  readOnly: boolean;
}
export interface Out {
  ui: Ui;
  /** A live change during a drag: shown but not in history. */
  preview?: DiagramDoc;
  /** A finished edit; `now`: save at once. */
  commit?: DiagramDoc;
  now?: boolean;
  undo?: boolean;
  redo?: boolean;
  /** The drag was cancelled: drop the preview. */
  cancel?: boolean;
  error?: string;
}

export const MIN_ZOOM = 0.2;
export const MAX_ZOOM = 4;
const DRAG_SLOP = 3;
const STEP = 8;

export const initialUi = (): Ui => ({ sel: E.emptySelection(), drag: null, view: { x: 0, y: 0, k: 1 }, editing: null, lastKind: "service" });
const sel = (nodes: string[] = [], edges: string[] = [], groups: string[] = []): Selection => ({ nodes, edges, groups });
export const selectionEmpty = (s: Selection) => !s.nodes.length && !s.edges.length && !s.groups.length;

/** Drop selected ids that no longer exist. */
export function pruneSelection(s: Selection, doc: DiagramDoc): Selection {
  const keep = (ids: string[], have: { id: string }[]) => ids.filter((i) => have.some((h) => h.id === i));
  const r = sel(keep(s.nodes, doc.nodes), keep(s.edges, doc.edges), keep(s.groups, doc.groups));
  return r.nodes.length === s.nodes.length && r.edges.length === s.edges.length && r.groups.length === s.groups.length ? s : r;
}

export function zoomAt(view: View, factor: number, at: Point): View {
  const k = Math.max(MIN_ZOOM, Math.min(MAX_ZOOM, view.k * factor));
  const f = k / view.k;
  return { k, x: at.x - (at.x - view.x) * f, y: at.y - (at.y - view.y) * f };
}

/** A view that shows `bounds` inside a `w` x `h` canvas (never zoomed in past 1:1). */
export function fitView(bounds: { x: number; y: number; w: number; h: number }, size: { w: number; h: number }, pad = 24): View {
  if (!bounds.w && !bounds.h) return { x: size.w / 2, y: size.h / 2, k: 1 };
  const k = Math.max(MIN_ZOOM, Math.min(1, (size.w - pad * 2) / Math.max(bounds.w, 1), (size.h - pad * 2) / Math.max(bounds.h, 1)));
  return { k, x: (size.w - bounds.w * k) / 2 - bounds.x * k, y: (size.h - bounds.h * k) / 2 - bounds.y * k };
}

const toggle = (ids: string[], id: string) => (ids.includes(id) ? ids.filter((x) => x !== id) : [...ids, id]);
const doc1 = (r: E.Edit): DiagramDoc | null => ("doc" in r ? r.doc : null);

function apply(ui: Ui, r: E.Edit, now: boolean, extra: Partial<Ui> = {}): Out {
  if ("error" in r) return { ui, error: r.error };
  return { ui: { ...ui, ...extra }, commit: r.doc, now };
}

function snapDelta(doc0: DiagramDoc, ids: string[], dx: number, dy: number, alt: boolean): { dx: number; dy: number } {
  if (alt) return { dx, dy };
  const first = doc0.nodes.find((n) => ids.includes(n.id));
  if (!first) return { dx, dy };
  return { dx: E.snap((first.x ?? 0) + dx) - (first.x ?? 0), dy: E.snap((first.y ?? 0) + dy) - (first.y ?? 0) };
}

const inside = (b: Box, a: Point, c: Point) => {
  const [x0, x1] = [Math.min(a.x, c.x), Math.max(a.x, c.x)];
  const [y0, y1] = [Math.min(a.y, c.y), Math.max(a.y, c.y)];
  return b.x + b.w / 2 >= x0 && b.x - b.w / 2 <= x1 && b.y + b.h / 2 >= y0 && b.y - b.h / 2 <= y1;
};

/** The marquee rectangle's selection. */
export function marqueeNodes(doc: DiagramDoc, ctx: Ctx, a: Point, b: Point): string[] {
  const boxes = nodeBoxes(doc, ctx.kinds, ctx.measure);
  return doc.nodes.filter((n) => inside(boxes.get(n.id)!, a, b)).map((n) => n.id);
}

export function step(ui: Ui, ev: Ev, ctx: Ctx): Out {
  if (ev.type === "key") return key(ui, ev, ctx);
  const ro = ctx.readOnly;
  const { doc } = ctx;
  const ectx: E.EditCtx = { kinds: ctx.kinds, measure: ctx.measure };

  if (ev.type === "down") {
    if (ui.drag) return { ui };
    const h = ev.hit;
    if (h.type === "port" && !ro) return { ui: { ...ui, sel: sel([h.id]), drag: { type: "connect", node: h.id, port: h.port, to: ev.world, moved: false } } };
    if (h.type === "handle" && !ro) return { ui: { ...ui, drag: { type: "resize", id: h.id, anchor: h.anchor, doc0: doc } } };
    if (h.type === "node" || h.type === "port" || h.type === "handle") {
      const id = h.id;
      if (ev.shift || ev.ctrl) {
        const nodes = toggle(ui.sel.nodes, id);
        return { ui: { ...ui, sel: sel(nodes, ui.sel.edges, ui.sel.groups) } };
      }
      const s = ui.sel.nodes.includes(id) ? ui.sel : sel([id]);
      return { ui: { ...ui, sel: s, drag: ro ? null : { type: "move", from: ev.world, doc0: doc, ids: s.nodes, moved: false } } };
    }
    if (h.type === "edge") return { ui: { ...ui, sel: ev.shift ? sel(ui.sel.nodes, toggle(ui.sel.edges, h.id), ui.sel.groups) : sel([], [h.id]) } };
    if (h.type === "group") {
      const g = doc.groups.find((x) => x.id === h.id);
      return { ui: { ...ui, sel: sel([], [], [h.id]), drag: ro || !g ? null : { type: "move", from: ev.world, doc0: doc, ids: g.members, moved: false } } };
    }
    if (ev.shift) return { ui: { ...ui, drag: { type: "marquee", from: ev.world, to: ev.world, add: true } } };
    return { ui: { ...ui, sel: sel(), drag: { type: "pan", from: ev.screen, view0: ui.view } } };
  }

  if (ev.type === "move") {
    const d = ui.drag;
    if (!d) return { ui };
    if (d.type === "pan") return { ui: { ...ui, view: { ...d.view0, x: d.view0.x + ev.screen.x - d.from.x, y: d.view0.y + ev.screen.y - d.from.y } } };
    if (d.type === "marquee") return { ui: { ...ui, drag: { ...d, to: ev.world } } };
    if (d.type === "connect") return { ui: { ...ui, drag: { ...d, to: ev.world, moved: d.moved || Math.hypot(ev.world.x - d.to.x, ev.world.y - d.to.y) > 2 } } };
    if (d.type === "move") {
      const dx = ev.world.x - d.from.x;
      const dy = ev.world.y - d.from.y;
      if (!d.moved && Math.hypot(dx, dy) * ui.view.k < DRAG_SLOP) return { ui };
      const s = snapDelta(d.doc0, d.ids, dx, dy, ev.alt);
      const r = E.moveNodes(d.doc0, d.ids, s.dx, s.dy, ectx);
      const next = doc1(r);
      if (!next) return { ui };
      return { ui: { ...ui, drag: { ...d, moved: true, last: next } }, preview: next };
    }
    // resize
    const b = nodeBoxes(d.doc0, ctx.kinds, ctx.measure).get(d.id);
    if (!b) return { ui };
    const east = d.anchor === "ne" || d.anchor === "se";
    const south = d.anchor === "sw" || d.anchor === "se";
    const w = east ? ev.world.x - (b.x - b.w / 2) : b.x + b.w / 2 - ev.world.x;
    const h = south ? ev.world.y - (b.y - b.h / 2) : b.y + b.h / 2 - ev.world.y;
    const next = doc1(E.resizeNode(d.doc0, d.id, E.snap(w), E.snap(h), d.anchor, ectx));
    return next ? { ui: { ...ui, drag: { ...d, last: next } }, preview: next } : { ui };
  }

  if (ev.type === "up") {
    const d = ui.drag;
    if (!d) return { ui };
    const done = { ...ui, drag: null };
    if (d.type === "pan") return { ui: done };
    if (d.type === "marquee") {
      const ids = marqueeNodes(doc, ctx, d.from, ev.world);
      return { ui: { ...done, sel: sel(d.add ? [...new Set([...ui.sel.nodes, ...ids])] : ids) } };
    }
    if (d.type === "move") return d.moved && d.last ? { ui: done, commit: d.last, now: true } : { ui: done };
    if (d.type === "resize") return d.last ? { ui: done, commit: d.last, now: true } : { ui: done };
    // connect
    const h = ev.hit;
    if (!d.moved || (h.type === "port" && h.id === d.node) || (h.type === "node" && h.id === d.node)) {
      if (d.moved) return { ui: done };
      return apply(done, E.addConnectedNode(doc, d.node, d.port, ectx), true);
    }
    if (h.type === "node" || h.type === "port") return apply(done, E.connect(doc, d.node, h.id, d.port, h.type === "port" ? h.port : undefined), true);
    // Dropped on empty space: a new node of the same kind there, connected.
    const src = doc.nodes.find((n) => n.id === d.node);
    const added = E.addNode(doc, src?.kind ?? ui.lastKind, ev.world, undefined, ectx);
    if ("error" in added) return { ui: done, error: added.error };
    const id = added.ids![0];
    return apply(done, E.connect(added.doc, d.node, id, d.port), true, { sel: sel([id]) });
  }

  // dblclick
  if (ro) return { ui };
  const h = ev.hit;
  if (h.type === "node") return { ui: { ...ui, editing: { type: "node", id: h.id } } };
  if (h.type === "edge") return { ui: { ...ui, editing: { type: "edge", id: h.id } } };
  if (h.type === "group") return { ui: { ...ui, editing: { type: "group", id: h.id } } };
  if (h.type === "bg" || h.type === "gbody") {
    const r = E.addNode(doc, ui.lastKind, ev.world, undefined, ectx);
    if ("error" in r) return { ui, error: r.error };
    const id = r.ids![0];
    // Empty space inside a group: the new node joins that group (the caption row renames it instead).
    if (h.type === "gbody") r.doc.groups.find((g) => g.id === h.id)?.members.push(id);
    return { ui: { ...ui, sel: sel([id]), editing: { type: "node", id } }, commit: r.doc, now: true };
  }
  return { ui };
}

function key(ui: Ui, ev: Extract<Ev, { type: "key" }>, ctx: Ctx): Out {
  const { doc } = ctx;
  const k = ev.key.length === 1 ? ev.key.toLowerCase() : ev.key;
  const ectx: E.EditCtx = { kinds: ctx.kinds, measure: ctx.measure };
  const ro = ctx.readOnly;
  if (ui.editing) return { ui };
  if (k === "Escape") {
    if (ui.drag) return { ui: { ...ui, drag: null }, cancel: true };
    return { ui: { ...ui, sel: sel() } };
  }
  if (k === "Tab") {
    if (!doc.nodes.length) return { ui };
    const cur = ui.sel.nodes.length === 1 ? doc.nodes.findIndex((n) => n.id === ui.sel.nodes[0]) : -1;
    const n = doc.nodes.length;
    const next = ev.shift ? (cur <= 0 ? n - 1 : cur - 1) : (cur + 1) % n;
    return { ui: { ...ui, sel: sel([doc.nodes[next].id]) } };
  }
  if (ev.ctrl && k === "a") return { ui: { ...ui, sel: sel(doc.nodes.map((n) => n.id)) } };
  if (ro) return { ui };
  if (ev.ctrl && k === "z") return ev.shift ? { ui, redo: true } : { ui, undo: true };
  if (ev.ctrl && k === "y") return { ui, redo: true };
  const s = ui.sel;
  if (k === "Delete" || k === "Backspace") {
    if (selectionEmpty(s)) return { ui };
    return apply(ui, E.deleteItems(doc, s), false, { sel: sel() });
  }
  if (k === "Enter" || k === "F2") {
    const t: Target | null = s.nodes.length === 1 && !s.edges.length && !s.groups.length ? { type: "node", id: s.nodes[0] } : s.edges.length === 1 && !s.nodes.length ? { type: "edge", id: s.edges[0] } : s.groups.length === 1 && !s.nodes.length ? { type: "group", id: s.groups[0] } : null;
    return t ? { ui: { ...ui, editing: t } } : { ui };
  }
  if (k === "ArrowLeft" || k === "ArrowRight" || k === "ArrowUp" || k === "ArrowDown") {
    if (!s.nodes.length) return { ui };
    const d = ev.shift ? 1 : STEP;
    const dx = k === "ArrowLeft" ? -d : k === "ArrowRight" ? d : 0;
    const dy = k === "ArrowUp" ? -d : k === "ArrowDown" ? d : 0;
    return apply(ui, E.moveNodes(doc, s.nodes, dx, dy, ectx), false);
  }
  if (ev.ctrl && k === "d") {
    const r = E.duplicate(doc, s.nodes);
    return "error" in r ? { ui, error: r.error } : { ui: { ...ui, sel: sel(r.ids ?? []) }, commit: r.doc };
  }
  if (ev.ctrl && k === "g") {
    if (ev.shift) {
      const ids = new Set(s.groups);
      for (const g of doc.groups) if (g.members.some((m) => s.nodes.includes(m))) ids.add(g.id);
      let d = doc;
      for (const id of ids) {
        const r = E.ungroup(d, id);
        if ("doc" in r) d = r.doc;
      }
      return ids.size ? { ui: { ...ui, sel: sel(s.nodes) }, commit: d } : { ui, error: "Select a group or a node in a group first" };
    }
    const r = E.group(doc, s.nodes);
    return "error" in r ? { ui, error: r.error } : { ui: { ...ui, sel: sel([], [], r.ids ?? []) }, commit: r.doc };
  }
  return { ui };
}
