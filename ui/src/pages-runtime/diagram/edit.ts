// Edit operations and the snapshot history (docs/design/page-diagrams.md, section 6). Pure: each operation takes a
// document and returns the new one, or an error message for the status line. The input is never changed.
import { DEFAULT_KIND, EDGE_KINDS, LIMITS, freeId, usedIds, type DiagramDoc, type DiagramEdge, type DiagramGroup, type DiagramNode, type EdgeKind } from "./format.ts";
import { GROUP_CAPTION, GROUP_PAD } from "./model.ts";
import { estimateMeasure, kindOf, nodeSize, resolveKinds, type Box, type KindRegistry, type Measure, type Point } from "./kinds.ts";
import { RANK_GAP, nodeBoxes } from "./layout.ts";
import { jsonEq } from "../patch.ts";

export type Edit = { doc: DiagramDoc; ids?: string[] } | { error: string };
export interface EditCtx {
  kinds?: KindRegistry;
  measure?: Measure;
}
export type Target = { type: "node" | "edge" | "group"; id: string };
export interface Selection {
  nodes: string[];
  edges: string[];
  groups: string[];
}
export const emptySelection = (): Selection => ({ nodes: [], edges: [], groups: [] });

const GRID = 8;
const clone = (d: DiagramDoc): DiagramDoc => structuredClone(d);
const nodeOf = (d: DiagramDoc, id: string) => d.nodes.find((n) => n.id === id);
const groupOfNode = (d: DiagramDoc, id: string) => d.groups.find((g) => g.members.includes(id));
const fail = (error: string): { error: string } => ({ error });
const ctxKinds = (c?: EditCtx) => c?.kinds ?? resolveKinds();

/** The first free spot for a box of `size` near `near`, scanning rings of grid steps. */
export function freeSpot(doc: DiagramDoc, size: { w: number; h: number }, near: Point, ctx?: EditCtx, ignore?: Set<string>): Point {
  const boxes = [...nodeBoxes(doc, ctxKinds(ctx), ctx?.measure ?? estimateMeasure)].filter(([id]) => !ignore?.has(id)).map(([, b]) => b);
  const free = (c: Point) => !boxes.some((o) => Math.abs(c.x - o.x) < (size.w + o.w) / 2 + 12 && Math.abs(c.y - o.y) < (size.h + o.h) / 2 + 12);
  const stepX = size.w + 40;
  const stepY = size.h + 40;
  for (let r = 0; r < 30; r++)
    for (let dy = -r; dy <= r; dy++)
      for (let dx = -r; dx <= r; dx++) {
        if (Math.max(Math.abs(dx), Math.abs(dy)) !== r) continue;
        const c = { x: Math.round(near.x + dx * stepX), y: Math.round(near.y + dy * stepY) };
        if (free(c)) return c;
      }
  return near;
}

function contentCentre(doc: DiagramDoc): Point {
  const ps = doc.nodes.filter((n) => n.x !== undefined && n.y !== undefined);
  if (!ps.length) return { x: 200, y: 120 };
  return { x: Math.round(ps.reduce((s, n) => s + n.x!, 0) / ps.length), y: Math.round(ps.reduce((s, n) => s + n.y!, 0) / ps.length) };
}

/** Add a node of `kind`; `at` is its centre (default: a free spot near the content). */
export function addNode(doc: DiagramDoc, kind: string, at?: Point, label?: string, ctx?: EditCtx): Edit {
  if (doc.nodes.length >= LIMITS.nodes) return fail(`At most ${LIMITS.nodes} nodes`);
  const kinds = ctxKinds(ctx);
  const k = kindOf(kinds, kind);
  const d = clone(doc);
  const id = freeId("n", usedIds(d));
  const node: DiagramNode = { id, kind: kinds[kind] ? kind : DEFAULT_KIND, label: (label ?? k.label).slice(0, LIMITS.nodeLabel) };
  const size = nodeSize(node, k, ctx?.measure);
  const p = at ?? freeSpot(d, size, contentCentre(d), ctx);
  node.x = Math.round(p.x);
  node.y = Math.round(p.y);
  d.nodes.push(node);
  return { doc: d, ids: [id] };
}

/** A new node of the same kind beside `port` of `from`, joined by an edge, and in `from`'s group. */
export function addConnectedNode(doc: DiagramDoc, from: string, port: string, ctx?: EditCtx): Edit {
  const src = nodeOf(doc, from);
  if (!src) return fail("That node is gone");
  if (doc.nodes.length >= LIMITS.nodes) return fail(`At most ${LIMITS.nodes} nodes`);
  if (doc.edges.length >= LIMITS.edges) return fail(`At most ${LIMITS.edges} edges`);
  const kinds = ctxKinds(ctx);
  const k = kindOf(kinds, src.kind);
  const sb = nodeBoxes(doc, kinds, ctx?.measure).get(from)!;
  const pt = k.ports.find((p) => p.id === port) ?? k.ports[1] ?? { id: port, x: 1, y: 0.5 };
  const dx = pt.x - 0.5;
  const dy = pt.y - 0.5;
  const horizontal = Math.abs(dx) >= Math.abs(dy);
  const size = { w: sb.w, h: sb.h };
  const near = horizontal ? { x: sb.x + Math.sign(dx || 1) * (sb.w + RANK_GAP), y: sb.y } : { x: sb.x, y: sb.y + Math.sign(dy || 1) * (sb.h + RANK_GAP) };
  const d = clone(doc);
  const id = freeId("n", usedIds(d));
  const spot = freeSpot(d, size, near, ctx);
  d.nodes.push({ id, kind: src.kind, label: k.label.slice(0, LIMITS.nodeLabel), x: spot.x, y: spot.y });
  const edge: DiagramEdge = { id: freeId("e", usedIds(d)), from, to: id };
  if (src.kind && k.ports.some((p) => p.id === port)) edge.fromPort = port;
  d.edges.push(edge);
  const g = d.groups.find((x) => x.members.includes(from));
  if (g) g.members.push(id);
  return { doc: d, ids: [id] };
}

/** The padded box of a group computed from its members, optionally leaving some out. */
function groupBox(g: DiagramGroup, boxes: Map<string, Box>, skip?: string): { x0: number; y0: number; x1: number; y1: number } | null {
  const bs = g.members.filter((m) => m !== skip).map((m) => boxes.get(m)).filter((b): b is Box => !!b);
  if (!bs.length) return null;
  return {
    x0: Math.min(...bs.map((b) => b.x - b.w / 2)) - GROUP_PAD,
    y0: Math.min(...bs.map((b) => b.y - b.h / 2)) - GROUP_PAD - GROUP_CAPTION,
    x1: Math.max(...bs.map((b) => b.x + b.w / 2)) + GROUP_PAD,
    y1: Math.max(...bs.map((b) => b.y + b.h / 2)) + GROUP_PAD,
  };
}

/** Move nodes by (dx, dy). A single node dropped into another group's box joins it, and one dragged fully out of its group's box leaves. */
export function moveNodes(doc: DiagramDoc, ids: string[], dx: number, dy: number, ctx?: EditCtx): Edit {
  const set = new Set(ids);
  const d = clone(doc);
  let moved = 0;
  for (const n of d.nodes) {
    if (!set.has(n.id)) continue;
    n.x = Math.round((n.x ?? 0) + dx);
    n.y = Math.round((n.y ?? 0) + dy);
    moved++;
  }
  if (!moved) return fail("Nothing to move");
  if (ids.length === 1 && d.groups.length) {
    const id = ids[0];
    const boxes = nodeBoxes(d, ctxKinds(ctx), ctx?.measure);
    const me = boxes.get(id)!;
    const own = groupOfNode(d, id);
    let target: DiagramGroup | undefined;
    for (const g of d.groups) {
      if (g === own) continue;
      const b = groupBox(g, boxes);
      if (b && me.x >= b.x0 && me.x <= b.x1 && me.y >= b.y0 && me.y <= b.y1) target = g;
    }
    if (target) {
      if (own) own.members = own.members.filter((m) => m !== id);
      target.members.push(id);
      d.groups = d.groups.filter((g) => g.members.length);
    } else if (own && own.members.length > 1) {
      const b = groupBox(own, boxes, id)!;
      const out = me.x + me.w / 2 < b.x0 || me.x - me.w / 2 > b.x1 || me.y + me.h / 2 < b.y0 || me.y - me.h / 2 > b.y1;
      if (out) own.members = own.members.filter((m) => m !== id);
    }
  }
  return { doc: d, ids };
}

export type Anchor = "nw" | "ne" | "sw" | "se";

/** Resize a node by dragging its `anchor` corner: the opposite corner stays where it is. */
export function resizeNode(doc: DiagramDoc, id: string, w: number, h: number, anchor: Anchor, ctx?: EditCtx): Edit {
  const kinds = ctxKinds(ctx);
  const n = nodeOf(doc, id);
  if (!n) return fail("That node is gone");
  const kind = kindOf(kinds, n.kind);
  const old = nodeBoxes(doc, kinds, ctx?.measure).get(id)!;
  const nw = Math.round(Math.max(kind.minSize.w, Math.min(LIMITS.sizeMax, w)));
  const nh = Math.round(Math.max(kind.minSize.h, Math.min(LIMITS.sizeMax, h)));
  const east = anchor === "ne" || anchor === "se";
  const south = anchor === "sw" || anchor === "se";
  const fixedX = east ? old.x - old.w / 2 : old.x + old.w / 2;
  const fixedY = south ? old.y - old.h / 2 : old.y + old.h / 2;
  const d = clone(doc);
  const t = nodeOf(d, id)!;
  t.w = nw;
  t.h = nh;
  t.x = Math.round(fixedX + (east ? nw / 2 : -nw / 2));
  t.y = Math.round(fixedY + (south ? nh / 2 : -nh / 2));
  return { doc: d, ids: [id] };
}

/** Snap a coordinate to the 8 px grid. */
export const snap = (v: number) => Math.round(v / GRID) * GRID;

/** A new edge. Refuses self-loops, duplicates (same from, to and kind) and the limit. */
export function connect(doc: DiagramDoc, from: string, to: string, fromPort?: string, toPort?: string): Edit {
  if (from === to) return fail("A node can't connect to itself");
  if (!nodeOf(doc, from) || !nodeOf(doc, to)) return fail("That node is gone");
  if (doc.edges.length >= LIMITS.edges) return fail(`At most ${LIMITS.edges} edges`);
  if (doc.edges.some((e) => e.from === from && e.to === to && (e.kind ?? "flow") === "flow")) return fail(`${from} is already connected to ${to}`);
  const d = clone(doc);
  const edge: DiagramEdge = { id: freeId("e", usedIds(d)), from, to };
  if (fromPort) edge.fromPort = fromPort;
  if (toPort) edge.toPort = toPort;
  d.edges.push(edge);
  return { doc: d, ids: [edge.id] };
}

/** Set the label of a node, edge or group: trimmed and cut to the limit. An empty group label becomes "Group". */
export function setLabel(doc: DiagramDoc, target: Target, text: string): Edit {
  const d = clone(doc);
  const t = text.trim();
  if (target.type === "node") {
    const n = nodeOf(d, target.id);
    if (!n) return fail("That node is gone");
    if (t) n.label = t.slice(0, LIMITS.nodeLabel); // empty keeps the old label
  } else if (target.type === "edge") {
    const e = d.edges.find((x) => x.id === target.id);
    if (!e) return fail("That edge is gone");
    if (t) e.label = t.slice(0, LIMITS.edgeLabel);
    else delete e.label;
  } else {
    const g = d.groups.find((x) => x.id === target.id);
    if (!g) return fail("That group is gone");
    if (t) g.label = t.slice(0, LIMITS.groupLabel); // empty keeps the old label
  }
  return { doc: d };
}

export function setKind(doc: DiagramDoc, nodeIds: string[], kind: string): Edit {
  const d = clone(doc);
  let n = 0;
  for (const node of d.nodes) if (nodeIds.includes(node.id)) (node.kind = kind), n++;
  return n ? { doc: d } : fail("Nothing to change");
}

const dupEdge = (d: DiagramDoc, e: DiagramEdge) => d.edges.some((x) => x !== e && x.from === e.from && x.to === e.to && (x.kind ?? "flow") === (e.kind ?? "flow"));

export function setEdgeKind(doc: DiagramDoc, id: string, kind: EdgeKind): Edit {
  if (!EDGE_KINDS.includes(kind)) return fail(`Unknown edge kind ${kind}`);
  const d = clone(doc);
  const e = d.edges.find((x) => x.id === id);
  if (!e) return fail("That edge is gone");
  if (kind === "flow") delete e.kind;
  else e.kind = kind;
  return dupEdge(d, e) ? fail(`${e.from} and ${e.to} already have a ${kind} edge`) : { doc: d };
}

export function reverseEdge(doc: DiagramDoc, id: string): Edit {
  const d = clone(doc);
  const e = d.edges.find((x) => x.id === id);
  if (!e) return fail("That edge is gone");
  [e.from, e.to] = [e.to, e.from];
  const fp = e.fromPort;
  const tp = e.toPort;
  delete e.fromPort;
  delete e.toPort;
  if (tp) e.fromPort = tp;
  if (fp) e.toPort = fp;
  return dupEdge(d, e) ? fail(`${e.from} is already connected to ${e.to}`) : { doc: d };
}

/** Delete the selection: a node takes its edges and group memberships with it; a group left empty goes; deleting a group keeps its members unless `withMembers`. */
export function deleteItems(doc: DiagramDoc, sel: Partial<Selection>, withMembers = false): Edit {
  const d = clone(doc);
  const gone = new Set(sel.nodes ?? []);
  if (withMembers) for (const g of d.groups) if ((sel.groups ?? []).includes(g.id)) g.members.forEach((m) => gone.add(m));
  const edges = new Set(sel.edges ?? []);
  const before = d.nodes.length + d.edges.length + d.groups.length;
  d.nodes = d.nodes.filter((n) => !gone.has(n.id));
  d.edges = d.edges.filter((e) => !edges.has(e.id) && !gone.has(e.from) && !gone.has(e.to));
  d.groups = d.groups.filter((g) => !(sel.groups ?? []).includes(g.id));
  for (const g of d.groups) g.members = g.members.filter((m) => !gone.has(m));
  d.groups = d.groups.filter((g) => g.members.length);
  return d.nodes.length + d.edges.length + d.groups.length === before ? fail("Nothing to delete") : { doc: d };
}

export function group(doc: DiagramDoc, nodeIds: string[], label?: string): Edit {
  const ids = [...new Set(nodeIds)].filter((id) => nodeOf(doc, id));
  if (!ids.length) return fail("Select the nodes to group first");
  if (doc.groups.length >= LIMITS.groups) return fail(`At most ${LIMITS.groups} groups`);
  for (const id of ids) {
    const g = groupOfNode(doc, id);
    if (g) return fail(`${id} is already in group ${g.label}`);
  }
  const d = clone(doc);
  const id = freeId("g", usedIds(d));
  d.groups.push({ id, label: (label ?? "Group").slice(0, LIMITS.groupLabel), members: ids });
  return { doc: d, ids: [id] };
}

export function ungroup(doc: DiagramDoc, groupId: string): Edit {
  if (!doc.groups.some((g) => g.id === groupId)) return fail("That group is gone");
  const d = clone(doc);
  d.groups = d.groups.filter((g) => g.id !== groupId);
  return { doc: d };
}

export function removeFromGroup(doc: DiagramDoc, nodeIds: string[]): Edit {
  const d = clone(doc);
  let n = 0;
  for (const g of d.groups) {
    const keep = g.members.filter((m) => !nodeIds.includes(m));
    n += g.members.length - keep.length;
    g.members = keep;
  }
  d.groups = d.groups.filter((g) => g.members.length);
  return n ? { doc: d } : fail("Those nodes aren't in a group");
}

/** Copies the nodes (offset 24/24) and the edges between them. */
export function duplicate(doc: DiagramDoc, nodeIds: string[]): Edit {
  const src = doc.nodes.filter((n) => nodeIds.includes(n.id));
  if (!src.length) return fail("Select nodes to duplicate first");
  if (doc.nodes.length + src.length > LIMITS.nodes) return fail(`At most ${LIMITS.nodes} nodes`);
  const d = clone(doc);
  const used = usedIds(d);
  const map = new Map<string, string>();
  const ids: string[] = [];
  for (const n of src) {
    const id = freeId("n", used);
    map.set(n.id, id);
    ids.push(id);
    d.nodes.push({ ...structuredClone(n), id, x: (n.x ?? 0) + 24, y: (n.y ?? 0) + 24 });
  }
  for (const e of doc.edges) {
    if (!map.has(e.from) || !map.has(e.to)) continue;
    if (d.edges.length >= LIMITS.edges) break;
    d.edges.push({ ...structuredClone(e), id: freeId("e", used), from: map.get(e.from)!, to: map.get(e.to)! });
  }
  return { doc: d, ids };
}

// ---- history ---------------------------------------------------------------------------------

export const HISTORY_LIMIT = 100;
export interface History {
  past: DiagramDoc[];
  present: DiagramDoc;
  future: DiagramDoc[];
}
export const newHistory = (doc: DiagramDoc): History => ({ past: [], present: doc, future: [] });

/** Push a new present; a deep-equal one is ignored. A drag is one step: push on pointer up. */
export function pushHistory(h: History, doc: DiagramDoc): History {
  if (jsonEq(h.present, doc)) return h;
  return { past: [...h.past, h.present].slice(-HISTORY_LIMIT), present: doc, future: [] };
}
export function undo(h: History): History | null {
  if (!h.past.length) return null;
  return { past: h.past.slice(0, -1), present: h.past[h.past.length - 1], future: [h.present, ...h.future] };
}
export function redo(h: History): History | null {
  if (!h.future.length) return null;
  return { past: [...h.past, h.present], present: h.future[0], future: h.future.slice(1) };
}
