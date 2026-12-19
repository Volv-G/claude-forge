// Node kinds: the built-in table, the registry a page extends, outline geometry (drawing, edge clipping, ports)
// and node sizing (docs/design/page-diagrams.md, sections 1 and 2). Pure.
import { DEFAULT_KIND, LIMITS, type DiagramNode } from "./format.ts";

export type Shape = "rect" | "round" | "cylinder" | "ellipse" | "diamond" | "hexagon" | "bar" | "note" | "dashed" | "queue";
export interface Point {
  x: number;
  y: number;
}
export interface Box extends Point {
  /** The centre. */
  w: number;
  h: number;
}
export interface Port {
  id: string;
  /** Fractions 0..1 of the box. */
  x: number;
  y: number;
}
export interface KindStyle {
  fill?: string;
  stroke?: string;
  text?: string;
  dash?: string;
}
export interface NodeKindDef {
  label: string;
  shape?: Shape;
  size?: { w: number; h: number };
  minSize?: { w: number; h: number };
  ports?: Port[];
  style?: KindStyle;
  /** A custom React renderer (page code); exports use `shape`. Typed loosely so this file stays free of React. */
  render?: (p: any) => unknown;
  inToolbar?: boolean;
}
export interface ResolvedKind {
  id: string;
  label: string;
  shape: Shape;
  size: { w: number; h: number };
  minSize: { w: number; h: number };
  ports: Port[];
  style: KindStyle;
  render?: NodeKindDef["render"];
  inToolbar: boolean;
}
export type KindRegistry = Record<string, ResolvedKind>;
/** Width in px of one line of label text at 13px system-ui. */
export type Measure = (line: string) => number;

export const SIDE_PORTS: Port[] = [
  { id: "t", x: 0.5, y: 0 },
  { id: "r", x: 1, y: 0.5 },
  { id: "b", x: 0.5, y: 1 },
  { id: "l", x: 0, y: 0.5 },
];

export const BUILTIN_KINDS: Record<string, NodeKindDef> = {
  service: { label: "Service", shape: "round", size: { w: 120, h: 48 } },
  database: { label: "Database", shape: "cylinder", size: { w: 110, h: 60 } },
  queue: { label: "Queue", shape: "queue", size: { w: 130, h: 44 } },
  client: { label: "Client", shape: "ellipse", size: { w: 120, h: 48 } },
  decision: { label: "Decision", shape: "diamond", size: { w: 120, h: 72 } },
  external: { label: "External", shape: "dashed", size: { w: 120, h: 48 } },
  api: { label: "API", shape: "hexagon", size: { w: 140, h: 48 } },
  layer: { label: "Layer", shape: "bar", size: { w: 260, h: 36 } },
  note: { label: "Note", shape: "note", size: { w: 140, h: 56 } },
};

/** Fallback estimate used in tests and before a canvas exists: 7.2 px per character. */
export const estimateMeasure: Measure = (line) => line.length * 7.2;

const clampSize = (v: number) => Math.max(LIMITS.sizeMin, Math.min(LIMITS.sizeMax, v));

/** The built-ins plus the page's own or overriding kinds. */
export function resolveKinds(custom: Record<string, NodeKindDef> = {}): KindRegistry {
  const out: KindRegistry = {};
  for (const [id, def] of Object.entries({ ...BUILTIN_KINDS, ...custom })) {
    const prev = BUILTIN_KINDS[id];
    const d = { ...prev, ...def };
    const size = d.size ?? { w: 120, h: 48 };
    out[id] = {
      id,
      label: d.label || id,
      shape: d.shape ?? "round",
      size: { w: clampSize(size.w), h: clampSize(size.h) },
      minSize: d.minSize ?? { w: Math.min(60, size.w), h: Math.min(28, size.h) },
      ports: d.ports && d.ports.length ? d.ports : SIDE_PORTS,
      style: d.style ?? {},
      ...(d.render ? { render: d.render } : {}),
      inToolbar: d.inToolbar !== false,
    };
  }
  return out;
}

/** An unregistered kind is drawn as the default kind. */
export const kindOf = (kinds: KindRegistry, id: string): ResolvedKind => kinds[id] ?? kinds[DEFAULT_KIND] ?? resolveKinds()[DEFAULT_KIND];

const PAD: Record<Shape, { x: number; y: number }> = {
  rect: { x: 28, y: 18 },
  round: { x: 28, y: 18 },
  dashed: { x: 28, y: 18 },
  queue: { x: 44, y: 18 },
  note: { x: 28, y: 22 },
  bar: { x: 28, y: 14 },
  cylinder: { x: 28, y: 34 },
  ellipse: { x: 40, y: 22 },
  hexagon: { x: 44, y: 18 },
  diamond: { x: 64, y: 34 },
};
export const LINE_HEIGHT = 16;

/** The node's size: explicit `w`/`h`, else the kind's default grown to fit the label. */
export function nodeSize(node: Pick<DiagramNode, "label" | "w" | "h">, kind: ResolvedKind, measure: Measure = estimateMeasure): { w: number; h: number } {
  const lines = (node.label || "").split("\n");
  const pad = PAD[kind.shape] ?? PAD.round;
  const textW = Math.max(0, ...lines.map((l) => measure(l)));
  const w = node.w ?? clampSize(Math.max(kind.size.w, Math.ceil(textW + pad.x)));
  const h = node.h ?? clampSize(Math.max(kind.size.h, lines.length * LINE_HEIGHT + pad.y));
  return { w, h };
}

/** A port's point on the box (centre-based). Unknown port: null. */
export function portPoint(box: Box, ports: Port[], id: string | undefined): Point | null {
  const p = id ? ports.find((q) => q.id === id) : undefined;
  return p ? { x: box.x - box.w / 2 + p.x * box.w, y: box.y - box.h / 2 + p.y * box.h } : null;
}

/** The port nearest to `pt` and its distance. */
export function nearestPort(box: Box, ports: Port[], pt: Point): { id: string; dist: number } | null {
  let best: { id: string; dist: number } | null = null;
  for (const p of ports) {
    const q = portPoint(box, ports, p.id)!;
    const dist = Math.hypot(q.x - pt.x, q.y - pt.y);
    if (!best || dist < best.dist) best = { id: p.id, dist };
  }
  return best;
}

const CUT = 14; // corner cut of the hexagon, fold of the note

/** The polygon of a shape in box-local coordinates (0,0 = top-left), or null when it is a rectangle or an ellipse. */
function polygon(shape: Shape, w: number, h: number): Point[] | null {
  if (shape === "diamond") return [{ x: w / 2, y: 0 }, { x: w, y: h / 2 }, { x: w / 2, y: h }, { x: 0, y: h / 2 }];
  if (shape === "hexagon") return [{ x: CUT, y: 0 }, { x: w - CUT, y: 0 }, { x: w, y: h / 2 }, { x: w - CUT, y: h }, { x: CUT, y: h }, { x: 0, y: h / 2 }];
  return null;
}

/** Where the line from the box centre towards `toward` leaves the outline. */
export function clipToOutline(box: Box, shape: Shape, toward: Point): Point {
  const dx = toward.x - box.x;
  const dy = toward.y - box.y;
  if (dx === 0 && dy === 0) return { x: box.x, y: box.y };
  const hw = box.w / 2;
  const hh = box.h / 2;
  if (shape === "ellipse") {
    const t = 1 / Math.sqrt((dx * dx) / (hw * hw) + (dy * dy) / (hh * hh));
    return { x: box.x + dx * t, y: box.y + dy * t };
  }
  const poly = polygon(shape, box.w, box.h);
  if (poly) {
    // The ray from the centre, against each polygon edge.
    let best = Infinity;
    for (let i = 0; i < poly.length; i++) {
      const a = poly[i];
      const b = poly[(i + 1) % poly.length];
      const ex = b.x - a.x;
      const ey = b.y - a.y;
      const den = dx * ey - dy * ex;
      if (Math.abs(den) < 1e-9) continue;
      const ax = a.x - hw;
      const ay = a.y - hh;
      const t = (ax * ey - ay * ex) / den;
      const u = (ax * dy - ay * dx) / den;
      if (t > 0 && u >= -1e-9 && u <= 1 + 1e-9 && t < best) best = t;
    }
    if (Number.isFinite(best)) return { x: box.x + dx * best, y: box.y + dy * best };
  }
  const t = Math.min(dx === 0 ? Infinity : hw / Math.abs(dx), dy === 0 ? Infinity : hh / Math.abs(dy));
  return { x: box.x + dx * t, y: box.y + dy * t };
}

export interface Outline {
  /** The main path, local to the top-left corner. */
  d: string;
  /** Extra stroke-only paths (the cylinder's rim, the queue's stripes, the note's fold). */
  extra: string[];
  fill: boolean;
  dashed: boolean;
}

const f = (n: number) => String(Math.round(n * 100) / 100);

/** SVG path data of a shape in a `w` x `h` box (origin at the top-left). */
export function outlinePath(shape: Shape, w: number, h: number): Outline {
  const rr = (r: number) => `M${f(r)} 0H${f(w - r)}Q${f(w)} 0 ${f(w)} ${f(r)}V${f(h - r)}Q${f(w)} ${f(h)} ${f(w - r)} ${f(h)}H${f(r)}Q0 ${f(h)} 0 ${f(h - r)}V${f(r)}Q0 0 ${f(r)} 0Z`;
  switch (shape) {
    case "rect":
      return { d: `M0 0H${f(w)}V${f(h)}H0Z`, extra: [], fill: true, dashed: false };
    case "dashed":
      return { d: rr(6), extra: [], fill: true, dashed: true };
    case "ellipse": {
      const rx = w / 2;
      const ry = h / 2;
      return { d: `M0 ${f(ry)}A${f(rx)} ${f(ry)} 0 1 0 ${f(w)} ${f(ry)}A${f(rx)} ${f(ry)} 0 1 0 0 ${f(ry)}Z`, extra: [], fill: true, dashed: false };
    }
    case "diamond":
      return { d: `M${f(w / 2)} 0L${f(w)} ${f(h / 2)}L${f(w / 2)} ${f(h)}L0 ${f(h / 2)}Z`, extra: [], fill: true, dashed: false };
    case "hexagon":
      return { d: `M${CUT} 0H${f(w - CUT)}L${f(w)} ${f(h / 2)}L${f(w - CUT)} ${f(h)}H${CUT}L0 ${f(h / 2)}Z`, extra: [], fill: true, dashed: false };
    case "cylinder": {
      const ry = Math.min(10, h / 4);
      return {
        d: `M0 ${f(ry)}A${f(w / 2)} ${f(ry)} 0 0 1 ${f(w)} ${f(ry)}V${f(h - ry)}A${f(w / 2)} ${f(ry)} 0 0 1 0 ${f(h - ry)}Z`,
        extra: [`M0 ${f(ry)}A${f(w / 2)} ${f(ry)} 0 0 0 ${f(w)} ${f(ry)}`],
        fill: true,
        dashed: false,
      };
    }
    case "queue":
      return { d: rr(8), extra: [`M16 6V${f(h - 6)}`, `M${f(w - 16)} 6V${f(h - 6)}`], fill: true, dashed: false };
    case "bar":
      return { d: rr(4), extra: [], fill: true, dashed: false };
    case "note":
      return { d: `M0 0H${f(w - CUT)}L${f(w)} ${CUT}V${f(h)}H0Z`, extra: [`M${f(w - CUT)} 0V${CUT}H${f(w)}`], fill: false, dashed: false };
    default:
      return { d: rr(10), extra: [], fill: true, dashed: false };
  }
}
