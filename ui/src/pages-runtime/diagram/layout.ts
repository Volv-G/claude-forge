// Auto-layout: a small deterministic layered layout (docs/design/page-diagrams.md, section 5).
import type { DiagramDoc, DiagramNode, Direction } from "./format.ts";
import { estimateMeasure, kindOf, nodeSize, resolveKinds, type Box, type KindRegistry, type Measure } from "./kinds.ts";

export interface LayoutOptions {
  direction?: Direction;
  /** `all`: lay out everything; `missing`: keep positioned nodes and place the others. */
  mode?: "missing" | "all";
  measure?: Measure;
  kinds?: KindRegistry;
}

export const RANK_GAP = 90;
export const NODE_GAP = 40;
export const GROUP_GAP = 24;
const MARGIN = 40;
const CAPTION = 20;

export const hasPosition = (n: DiagramNode) => typeof n.x === "number" && typeof n.y === "number";

/** The box of every node (centre + size), using the position when it has one. */
export function nodeBoxes(doc: DiagramDoc, kinds: KindRegistry, measure: Measure = estimateMeasure): Map<string, Box> {
  const out = new Map<string, Box>();
  for (const n of doc.nodes) {
    const s = nodeSize(n, kindOf(kinds, n.kind), measure);
    out.set(n.id, { x: n.x ?? 0, y: n.y ?? 0, w: s.w, h: s.h });
  }
  return out;
}

/** Lay out `doc`; returns a new document (the input is not changed). */
export function layoutDiagram(doc: DiagramDoc, opts: LayoutOptions = {}): DiagramDoc {
  const kinds = opts.kinds ?? resolveKinds();
  const measure = opts.measure ?? estimateMeasure;
  const dir: Direction = opts.direction ?? doc.direction ?? "LR";
  const mode = opts.mode ?? "missing";
  if (!doc.nodes.length) return doc;
  const positioned = doc.nodes.filter(hasPosition).length;
  if (mode === "missing" && positioned === doc.nodes.length) return doc;
  const sizes = nodeBoxes(doc, kinds, measure);
  const pos = mode === "all" || positioned === 0 ? fullLayout(doc, sizes, dir) : placeMissing(doc, sizes, dir);
  return { ...doc, nodes: doc.nodes.map((n) => ({ ...n, x: Math.round(pos.get(n.id)!.x), y: Math.round(pos.get(n.id)!.y) })) };
}

function fullLayout(doc: DiagramDoc, sizes: Map<string, Box>, dir: Direction): Map<string, { x: number; y: number }> {
  const ids = doc.nodes.map((n) => n.id);
  const lr = dir === "LR";
  const along = (id: string) => (lr ? sizes.get(id)!.w : sizes.get(id)!.h);
  const cross = (id: string) => (lr ? sizes.get(id)!.h : sizes.get(id)!.w);
  const groupOf = new Map<string, string>();
  for (const g of doc.groups) for (const m of g.members) groupOf.set(m, g.id);

  // 2. Break cycles: DFS in document order; back edges are reversed for ranking only.
  const out = new Map<string, string[]>(ids.map((i) => [i, []]));
  for (const e of doc.edges) out.get(e.from)?.push(e.to);
  const state = new Map<string, 0 | 1 | 2>();
  const back = new Set<string>();
  const visit = (u: string) => {
    state.set(u, 1);
    for (const v of out.get(u)!) {
      if (state.get(v) === 1) back.add(`${u}>${v}`);
      else if (!state.get(v)) visit(v);
    }
    state.set(u, 2);
  };
  for (const id of ids) if (!state.get(id)) visit(id);
  const dag: [string, string][] = doc.edges.map((e) => (back.has(`${e.from}>${e.to}`) ? [e.to, e.from] : [e.from, e.to]));

  // 3. Rank by longest path.
  const preds = new Map<string, string[]>(ids.map((i) => [i, []]));
  const succs = new Map<string, string[]>(ids.map((i) => [i, []]));
  for (const [a, b] of dag) {
    preds.get(b)!.push(a);
    succs.get(a)!.push(b);
  }
  const rank = new Map<string, number>();
  const rankOf = (id: string, seen = new Set<string>()): number => {
    const known = rank.get(id);
    if (known !== undefined) return known;
    if (seen.has(id)) return 0;
    seen.add(id);
    const r = Math.max(-1, ...preds.get(id)!.map((p) => rankOf(p, seen))) + 1;
    rank.set(id, r);
    return r;
  };
  for (const id of ids) rankOf(id);
  const nRanks = Math.max(...rank.values()) + 1;
  const layers: string[][] = Array.from({ length: nRanks }, () => []);
  for (const id of ids) layers[rank.get(id)!].push(id);

  // 4. Order within ranks: barycenter sweeps, keeping groups contiguous.
  const index = new Map<string, number>();
  const reindex = () => layers.forEach((l) => l.forEach((id, i) => index.set(id, i)));
  reindex();
  const sweep = (down: boolean) => {
    const order = down ? layers.map((_, i) => i).slice(1) : layers.map((_, i) => i).slice(0, -1).reverse();
    for (const r of order) {
      const nb = (id: string) => (down ? preds : succs).get(id)!;
      const bary = new Map<string, number>();
      for (const id of layers[r]) {
        const ns = nb(id);
        bary.set(id, ns.length ? ns.reduce((s, n) => s + index.get(n)!, 0) / ns.length : index.get(id)!);
      }
      const gmean = new Map<string, number>();
      const gsum = new Map<string, number[]>();
      for (const id of layers[r]) {
        const g = groupOf.get(id);
        if (g) gsum.set(g, [...(gsum.get(g) ?? []), bary.get(id)!]);
      }
      for (const [g, xs] of gsum) gmean.set(g, xs.reduce((a, b) => a + b, 0) / xs.length);
      const key = (id: string) => (groupOf.has(id) ? gmean.get(groupOf.get(id)!)! : bary.get(id)!);
      const orig = new Map(layers[r].map((id, i) => [id, i]));
      layers[r].sort((a, b) => key(a) - key(b) || (groupOf.get(a) ?? "").localeCompare(groupOf.get(b) ?? "") || bary.get(a)! - bary.get(b)! || orig.get(a)! - orig.get(b)!);
      layers[r].forEach((id, i) => index.set(id, i));
    }
  };
  sweep(true);
  sweep(false);
  sweep(true);
  sweep(false);

  // 5. Coordinates.
  const result = new Map<string, { x: number; y: number }>();
  let cursor = 0;
  const spans: { start: number; size: number; items: { id: string; c: number }[] }[] = [];
  for (const layer of layers) {
    const size = Math.max(...layer.map(along));
    let c = 0;
    const items: { id: string; c: number }[] = [];
    layer.forEach((id, i) => {
      if (i > 0) {
        const prev = groupOf.get(layer[i - 1]);
        const cur = groupOf.get(id);
        c += NODE_GAP + (prev !== cur ? GROUP_GAP + (cur ? CAPTION : 0) : 0);
      } else if (groupOf.has(id)) c += CAPTION;
      items.push({ id, c: c + cross(id) / 2 });
      c += cross(id);
    });
    items.forEach((it) => (it.c -= c / 2));
    spans.push({ start: cursor + size / 2, size: c, items });
    cursor += size + RANK_GAP;
  }
  for (const s of spans) for (const it of s.items) result.set(it.id, lr ? { x: s.start, y: it.c } : { x: it.c, y: s.start });
  // Shift to a positive origin.
  let minX = Infinity;
  let minY = Infinity;
  for (const [id, p] of result) {
    const b = sizes.get(id)!;
    minX = Math.min(minX, p.x - b.w / 2);
    minY = Math.min(minY, p.y - b.h / 2);
  }
  for (const p of result.values()) {
    p.x += MARGIN - minX;
    p.y += MARGIN - minY;
  }
  return result;
}

const overlaps = (a: Box, b: Box, pad = 12) => Math.abs(a.x - b.x) < (a.w + b.w) / 2 + pad && Math.abs(a.y - b.y) < (a.h + b.h) / 2 + pad;

/** Place the nodes without a position next to a positioned neighbour (or below the content), at the first free spot. */
function placeMissing(doc: DiagramDoc, sizes: Map<string, Box>, dir: Direction): Map<string, { x: number; y: number }> {
  const lr = dir === "LR";
  const placed = new Map<string, Box>();
  for (const n of doc.nodes) if (hasPosition(n)) placed.set(n.id, sizes.get(n.id)!);
  const result = new Map<string, { x: number; y: number }>();
  for (const [id, b] of placed) result.set(id, { x: b.x, y: b.y });
  for (const n of doc.nodes) {
    if (placed.has(n.id)) continue;
    const s = sizes.get(n.id)!;
    let base: { x: number; y: number } | null = null;
    for (const e of doc.edges) {
      const other = e.from === n.id ? e.to : e.to === n.id ? e.from : null;
      const nb = other ? placed.get(other) : undefined;
      if (!nb) continue;
      const sgn = e.from === n.id ? -1 : 1; // a node comes after its predecessor
      base = lr ? { x: nb.x + sgn * ((nb.w + s.w) / 2 + RANK_GAP), y: nb.y } : { x: nb.x, y: nb.y + sgn * ((nb.h + s.h) / 2 + RANK_GAP) };
      break;
    }
    if (!base) {
      let left = Infinity;
      let bottom = -Infinity;
      for (const b of placed.values()) {
        left = Math.min(left, b.x - b.w / 2);
        bottom = Math.max(bottom, b.y + b.h / 2);
      }
      base = { x: left + s.w / 2, y: bottom + NODE_GAP + s.h / 2 };
    }
    const stepA = lr ? s.w + NODE_GAP : s.h + NODE_GAP;
    const stepC = lr ? s.h + NODE_GAP : s.w + NODE_GAP;
    let spot = base;
    search: for (let r = 0; r < 40; r++) {
      for (let da = -r; da <= r; da++) {
        for (let dc = -r; dc <= r; dc++) {
          if (Math.max(Math.abs(da), Math.abs(dc)) !== r) continue;
          const c = lr ? { x: base.x + da * stepA, y: base.y + dc * stepC } : { x: base.x + dc * stepC, y: base.y + da * stepA };
          const box = { ...c, w: s.w, h: s.h };
          if (![...placed.values()].some((o) => overlaps(box, o))) {
            spot = c;
            break search;
          }
        }
      }
    }
    placed.set(n.id, { ...spot, w: s.w, h: s.h });
    result.set(n.id, spot);
  }
  return result;
}
