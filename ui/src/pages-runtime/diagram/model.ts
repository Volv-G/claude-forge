// The render model: positioned primitives (outlines, labels, edge paths and arrowheads, group boxes, bounds) that
// both the React view and the SVG exporter draw (docs/design/page-diagrams.md, section 2).
import type { DiagramDoc, EdgeKind } from "./format.ts";
import { clipToOutline, estimateMeasure, kindOf, LINE_HEIGHT, nodeSize, outlinePath, portPoint, type Box, type KindRegistry, type Measure, type Outline, type Point, type ResolvedKind } from "./kinds.ts";
import { hasPosition, layoutDiagram } from "./layout.ts";

export interface DiagramTheme {
  dark: boolean;
  canvas: string;
  nodeFill: string;
  nodeStroke: string;
  text: string;
  muted: string;
  accent: string;
  edge: string;
  labelBg: string;
  groupFill: string;
  groupStroke: string;
}
/** Palettes derived from the Forge UI (ui/src/styles.css). */
export const DARK: DiagramTheme = { dark: true, canvas: "#0f1115", nodeFill: "#1c2030", nodeStroke: "#363c52", text: "#d9dce5", muted: "#8b92a8", accent: "#d97757", edge: "#a3a9bb", labelBg: "#0f1115", groupFill: "rgba(120,130,170,0.08)", groupStroke: "#4a5170" };
export const LIGHT: DiagramTheme = { dark: false, canvas: "#ffffff", nodeFill: "#eef0f4", nodeStroke: "#c9cdd8", text: "#1d2130", muted: "#6b7289", accent: "#d97757", edge: "#444b5e", labelBg: "#ffffff", groupFill: "rgba(100,110,150,0.07)", groupStroke: "#b4bacb" };
export const themeFor = (name: "light" | "dark"): DiagramTheme => (name === "dark" ? DARK : LIGHT);

export interface RNode {
  id: string;
  /** Centre and size. */
  box: Box;
  kind: ResolvedKind;
  /** The kind id isn't registered: drawn as the default kind. */
  unknownKind: boolean;
  lines: string[];
  outline: Outline;
  fill: string;
  stroke: string;
  textColor: string;
  dash?: string;
}
export interface REdge {
  id: string;
  from: string;
  to: string;
  kind: EdgeKind;
  d: string;
  heads: string[];
  dashed: boolean;
  label?: { text: string; x: number; y: number; w: number; h: number };
  mid: Point;
}
export interface RGroup {
  id: string;
  label: string;
  /** Top-left corner. */
  x: number;
  y: number;
  w: number;
  h: number;
}
export interface RenderModel {
  nodes: RNode[];
  edges: REdge[];
  groups: RGroup[];
  bounds: { x: number; y: number; w: number; h: number };
  doc: DiagramDoc;
}

export const GROUP_PAD = 16;
export const GROUP_CAPTION = 20;
const HEAD = 9;
const BOW = 30;

/** A canvas-backed text measure in the browser (13px system-ui), the 7.2 px/char estimate elsewhere. */
export function browserMeasure(): Measure {
  if (typeof document === "undefined") return estimateMeasure;
  let ctx: CanvasRenderingContext2D | null = null;
  try {
    ctx = document.createElement("canvas").getContext("2d");
    if (ctx) ctx.font = "13px system-ui, sans-serif";
  } catch {
    ctx = null;
  }
  if (!ctx) return estimateMeasure;
  const c = ctx;
  const cache = new Map<string, number>();
  return (line) => {
    let w = cache.get(line);
    if (w === undefined) {
      w = c.measureText(line).width;
      cache.set(line, w);
    }
    return w;
  };
}

const norm = (x: number, y: number): Point => {
  const l = Math.hypot(x, y) || 1;
  return { x: x / l, y: y / l };
};
const r2 = (n: number) => Math.round(n * 100) / 100;

function head(tip: Point, from: Point): string {
  const d = norm(tip.x - from.x, tip.y - from.y);
  const bx = tip.x - d.x * HEAD;
  const by = tip.y - d.y * HEAD;
  const px = -d.y * (HEAD / 2.2);
  const py = d.x * (HEAD / 2.2);
  return `M${r2(tip.x)} ${r2(tip.y)}L${r2(bx + px)} ${r2(by + py)}L${r2(bx - px)} ${r2(by - py)}Z`;
}

/** Everything needed to draw `doc`. Nodes without a position are laid out first (`layoutDiagram`, mode missing). */
export function renderModel(input: DiagramDoc, kinds: KindRegistry, theme: DiagramTheme, measure: Measure = estimateMeasure): RenderModel {
  const doc = input.nodes.every(hasPosition) ? input : layoutDiagram(input, { kinds, measure });
  const boxes = new Map<string, Box>();
  const nodes: RNode[] = doc.nodes.map((n) => {
    const kind = kindOf(kinds, n.kind);
    const s = nodeSize(n, kind, measure);
    const box = { x: n.x ?? 0, y: n.y ?? 0, w: s.w, h: s.h };
    boxes.set(n.id, box);
    const outline = outlinePath(kind.shape, s.w, s.h);
    return {
      id: n.id,
      box,
      kind,
      unknownKind: !kinds[n.kind],
      lines: (n.label || "").split("\n"),
      outline,
      fill: outline.fill ? (kind.style.fill ?? theme.nodeFill) : "none",
      stroke: kind.style.stroke ?? theme.nodeStroke,
      textColor: kind.style.text ?? theme.text,
      ...(kind.style.dash || outline.dashed ? { dash: kind.style.dash ?? "5 4" } : {}),
    };
  });
  const byId = new Map(nodes.map((n) => [n.id, n]));

  // Edges: parallel edges between one pair bow apart.
  const pairCount = new Map<string, number>();
  const pairIndex = new Map<string, number>();
  const pairKey = (a: string, b: string) => (a < b ? `${a}\u0000${b}` : `${b}\u0000${a}`);
  for (const e of doc.edges) pairCount.set(pairKey(e.from, e.to), (pairCount.get(pairKey(e.from, e.to)) ?? 0) + 1);
  const edges: REdge[] = [];
  for (const e of doc.edges) {
    const a = byId.get(e.from);
    const b = byId.get(e.to);
    if (!a || !b) continue;
    const key = pairKey(e.from, e.to);
    const total = pairCount.get(key)!;
    const idx = pairIndex.get(key) ?? 0;
    pairIndex.set(key, idx + 1);
    const kind = e.kind ?? "flow";
    let ctrl: Point | null = null;
    if (total > 1) {
      // Perpendicular to the canonical direction, so A->B and B->A bow to opposite sides.
      const [p, q] = e.from < e.to ? [a.box, b.box] : [b.box, a.box];
      const n = norm(q.y - p.y, -(q.x - p.x));
      const off = (idx - (total - 1) / 2) * BOW * 2;
      ctrl = { x: (a.box.x + b.box.x) / 2 + n.x * off, y: (a.box.y + b.box.y) / 2 + n.y * off };
    }
    const s = portPoint(a.box, a.kind.ports, e.fromPort) ?? clipToOutline(a.box, a.kind.shape, ctrl ?? b.box);
    const t = portPoint(b.box, b.kind.ports, e.toPort) ?? clipToOutline(b.box, b.kind.shape, ctrl ?? a.box);
    const d = ctrl ? `M${r2(s.x)} ${r2(s.y)}Q${r2(ctrl.x)} ${r2(ctrl.y)} ${r2(t.x)} ${r2(t.y)}` : `M${r2(s.x)} ${r2(s.y)}L${r2(t.x)} ${r2(t.y)}`;
    const heads: string[] = [];
    if (kind === "flow" || kind === "async" || kind === "both") heads.push(head(t, ctrl ?? s));
    if (kind === "both") heads.push(head(s, ctrl ?? t));
    const mid = ctrl ? { x: 0.25 * s.x + 0.5 * ctrl.x + 0.25 * t.x, y: 0.25 * s.y + 0.5 * ctrl.y + 0.25 * t.y } : { x: (s.x + t.x) / 2, y: (s.y + t.y) / 2 };
    const re: REdge = { id: e.id, from: e.from, to: e.to, kind, d, heads, dashed: kind === "async", mid };
    if (e.label) re.label = { text: e.label, x: mid.x, y: mid.y, w: Math.ceil(measure(e.label)) + 12, h: 18 };
    edges.push(re);
  }

  const groups: RGroup[] = [];
  for (const g of doc.groups) {
    const bs = g.members.map((m) => boxes.get(m)).filter((b): b is Box => !!b);
    if (!bs.length) continue;
    const x0 = Math.min(...bs.map((b) => b.x - b.w / 2)) - GROUP_PAD;
    const y0 = Math.min(...bs.map((b) => b.y - b.h / 2)) - GROUP_PAD - GROUP_CAPTION;
    const x1 = Math.max(...bs.map((b) => b.x + b.w / 2)) + GROUP_PAD;
    const y1 = Math.max(...bs.map((b) => b.y + b.h / 2)) + GROUP_PAD;
    groups.push({ id: g.id, label: g.label, x: x0, y: y0, w: x1 - x0, h: y1 - y0 });
  }

  const rects: { x0: number; y0: number; x1: number; y1: number }[] = [
    ...nodes.map((n) => ({ x0: n.box.x - n.box.w / 2, y0: n.box.y - n.box.h / 2, x1: n.box.x + n.box.w / 2, y1: n.box.y + n.box.h / 2 })),
    ...groups.map((g) => ({ x0: g.x, y0: g.y, x1: g.x + g.w, y1: g.y + g.h })),
    ...edges.filter((e) => e.label).map((e) => ({ x0: e.label!.x - e.label!.w / 2, y0: e.label!.y - e.label!.h / 2, x1: e.label!.x + e.label!.w / 2, y1: e.label!.y + e.label!.h / 2 })),
  ];
  const bounds = rects.length
    ? { x: Math.min(...rects.map((r) => r.x0)), y: Math.min(...rects.map((r) => r.y0)), w: 0, h: 0 }
    : { x: 0, y: 0, w: 0, h: 0 };
  if (rects.length) {
    bounds.w = Math.max(...rects.map((r) => r.x1)) - bounds.x;
    bounds.h = Math.max(...rects.map((r) => r.y1)) - bounds.y;
  }
  return { nodes, edges, groups, bounds, doc };
}

/** Y of the first text line of a node, local to its top-left corner. */
export const textStartY = (h: number, lines: number) => h / 2 - ((lines - 1) * LINE_HEIGHT) / 2;
