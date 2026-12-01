import dagre from "@dagrejs/dagre";
import { Position } from "@xyflow/react";
import type { Execution, GraphNode, GraphPort, GraphView, GraphWire, Run } from "../api/types";

/** Pseudo node ids for the pipeline's own inputs and outputs. */
export const PIPELINE_ID = "pipeline";
export const OUTPUTS_ID = "@outputs";

export const ROW = 18;
export const HEAD = 36;
const PAD = 10;

export type NodeShape = "pipeline" | "outputs" | "task" | "agent" | "if" | "any" | "legacy";

export interface PPort {
  name: string;
  special: boolean;
  /** `if` nodes: the primary output, or the `negative` one. */
  role?: "primary" | "negative";
  required: boolean;
  from?: string;
  literal?: boolean;
}

export interface PortPos {
  x: number;
  y: number;
  side: Position;
}

export interface PNode {
  id: string;
  shape: NodeShape;
  title: string;
  sub?: string;
  inputs: PPort[];
  outputs: PPort[];
  w: number;
  h: number;
  /** Keyed `in:<name>` / `out:<name>`. */
  ports: Map<string, PortPos>;
  node?: GraphNode;
}

export interface PWire {
  id: string;
  from: string;
  fromPort: string;
  to: string;
  toPort: string;
  /** Output name plus JSON path. */
  label: string;
  /** Closes a cycle: drawn around the graph instead of through it. */
  back: boolean;
  /** Route lane of a back edge (0, 1, ...). */
  lane: number;
  required: boolean;
  /** Which output feeds it (`negative`, `enabled`, ...) for styling. */
  output: string;
  /** The source wire (absent for pipeline-output wires). */
  wire?: GraphWire;
}

export interface Layout {
  nodes: PNode[];
  wires: PWire[];
  positions: Map<string, { x: number; y: number }>;
  /** Bottom of the laid-out nodes; back edges run below it. */
  bottom: number;
  key: string;
}

function toPort(p: GraphPort, role?: "primary" | "negative"): PPort {
  return { name: p.name, special: !!p.special, role, required: p.required !== false, from: p.from, literal: p.literal !== undefined };
}

/** Port positions for a standard (rectangular) node. */
function boxPorts(inputs: PPort[], outputs: PPort[], w: number): Map<string, PortPos> {
  const ports = new Map<string, PortPos>();
  let i = 0;
  for (const p of inputs.filter((x) => !x.special)) ports.set(`in:${p.name}`, { x: 0, y: HEAD + i++ * ROW + ROW / 2, side: Position.Left });
  i = 0;
  for (const p of outputs.filter((x) => !x.special)) ports.set(`out:${p.name}`, { x: w, y: HEAD + i++ * ROW + ROW / 2, side: Position.Right });
  for (const p of inputs.filter((x) => x.special)) ports.set(`in:${p.name}`, { x: 22, y: 0, side: Position.Top });
  return finishSpecialOutputs(ports, outputs, w, 0);
}

function finishSpecialOutputs(ports: Map<string, PortPos>, outputs: PPort[], w: number, h: number): Map<string, PortPos> {
  for (const p of outputs.filter((x) => x.special)) ports.set(`out:${p.name}`, { x: w - 22, y: h, side: Position.Bottom });
  return ports;
}

export const DIAMOND_TOP = 24;

function sizeOf(shape: NodeShape, inputs: PPort[], outputs: PPort[]): { w: number; h: number } {
  const rows = Math.max(inputs.filter((p) => !p.special).length, outputs.filter((p) => !p.special).length, 1);
  switch (shape) {
    case "pipeline":
    case "outputs":
      return { w: 170, h: HEAD + rows * ROW + PAD };
    case "any":
      return { w: 150, h: HEAD + rows * ROW + PAD };
    case "if":
      return { w: 290, h: DIAMOND_TOP + Math.max(120, rows * ROW + 70) };
    case "legacy":
      return { w: 200, h: 58 };
    default:
      return { w: 240, h: HEAD + rows * ROW + PAD };
  }
}

function buildNode(id: string, shape: NodeShape, title: string, inputs: PPort[], outputs: PPort[], sub?: string, node?: GraphNode): PNode {
  const { w, h } = sizeOf(shape, inputs, outputs);
  let ports: Map<string, PortPos>;
  if (shape === "if") {
    // Ports sit on the slanted sides of the diamond below the caption.
    ports = new Map();
    const dh = h - DIAMOND_TOP;
    const place = (list: PPort[], side: "in" | "out") => {
      const items = list.filter((p) => !p.special);
      items.forEach((p, i) => {
        const y = DIAMOND_TOP + dh / 2 + (i - (items.length - 1) / 2) * ROW;
        const dx = (Math.abs(y - DIAMOND_TOP - dh / 2) / (dh / 2)) * (w / 2);
        ports.set(`${side}:${p.name}`, { x: side === "in" ? dx : w - dx, y, side: side === "in" ? Position.Left : Position.Right });
      });
    };
    place(inputs, "in");
    place(outputs, "out");
    for (const p of inputs.filter((x) => x.special)) ports.set(`in:${p.name}`, { x: w / 2 - 30, y: DIAMOND_TOP, side: Position.Top });
    finishSpecialOutputs(ports, outputs, w, h);
    for (const p of outputs.filter((x) => x.special)) ports.set(`out:${p.name}`, { x: w / 2 + 30, y: h, side: Position.Bottom });
  } else if (shape === "legacy") {
    ports = new Map([
      ["in:in", { x: 0, y: h / 2, side: Position.Left }],
      ["out:out", { x: w, y: h / 2, side: Position.Right }],
    ]);
  } else {
    ports = boxPorts(inputs, outputs, w);
    finishSpecialOutputs(ports, outputs, w, h);
  }
  return { id, shape, title, sub, inputs, outputs, w, h, ports, node };
}

function nodeSub(n: GraphNode): string | undefined {
  if (n.kind === "any") return `max ${n.max_activations ?? "?"} activations`;
  if (n.kind === "agent") {
    const c = n.config as { worker?: string; model?: string };
    return [c.worker ? `⚇ ${c.worker}` : null, c.model].filter(Boolean).join(" · ") || undefined;
  }
  return n.component ? `component ${n.component}` : undefined;
}

/** Edges that close a cycle (found by DFS from the sources). */
export function findBackEdges(ids: string[], edges: Array<{ id: string; from: string; to: string }>): Set<string> {
  const out = new Map<string, Array<{ id: string; to: string }>>();
  const indeg = new Map<string, number>(ids.map((i) => [i, 0]));
  for (const e of edges) {
    if (!indeg.has(e.from) || !indeg.has(e.to)) continue;
    (out.get(e.from) ?? out.set(e.from, []).get(e.from)!).push({ id: e.id, to: e.to });
    indeg.set(e.to, (indeg.get(e.to) ?? 0) + 1);
  }
  const back = new Set<string>();
  const state = new Map<string, 1 | 2>(); // 1 = on stack, 2 = done
  const visit = (u: string) => {
    state.set(u, 1);
    for (const e of out.get(u) ?? []) {
      if (e.to === u || state.get(e.to) === 1) back.add(e.id);
      else if (!state.has(e.to)) visit(e.to);
    }
    state.set(u, 2);
  };
  for (const id of ids) if (indeg.get(id) === 0 && !state.has(id)) visit(id);
  for (const id of ids) if (!state.has(id)) visit(id);
  return back;
}

function place(nodes: PNode[], wires: PWire[]): { positions: Map<string, { x: number; y: number }>; bottom: number } {
  const g = new dagre.graphlib.Graph();
  g.setGraph({ rankdir: "LR", nodesep: 36, ranksep: 90, marginx: 24, marginy: 24 });
  g.setDefaultEdgeLabel(() => ({}));
  for (const n of nodes) g.setNode(n.id, { width: n.w, height: n.h });
  const seen = new Set<string>();
  for (const w of wires) {
    if (w.back || w.from === w.to) continue;
    const k = `${w.from}>${w.to}`;
    if (seen.has(k)) continue;
    seen.add(k);
    g.setEdge(w.from, w.to);
  }
  dagre.layout(g);
  const positions = new Map<string, { x: number; y: number }>();
  let bottom = 0;
  for (const n of nodes) {
    const p = g.node(n.id) as { x: number; y: number } | undefined;
    const pos = p ? { x: p.x - n.w / 2, y: p.y - n.h / 2 } : { x: 0, y: 0 };
    positions.set(n.id, pos);
    bottom = Math.max(bottom, pos.y + n.h);
  }
  return { positions, bottom };
}

function assignLanes(wires: PWire[], positions: Map<string, { x: number; y: number }>): void {
  // Back edges that start further right get the inner lanes, so routes nest.
  const backs = wires.filter((w) => w.back);
  backs.sort((a, b) => (positions.get(b.from)?.x ?? 0) - (positions.get(a.from)?.x ?? 0));
  backs.forEach((w, i) => (w.lane = i));
}

/** Lay out a resolved graph (v2): nodes with ports, port-to-port wires, back edges apart. */
export function buildLayout(view: GraphView): Layout {
  const nodes: PNode[] = [];
  if (view.pipeline_inputs.length > 0 || view.wires.some((w) => w.from_node === PIPELINE_ID)) {
    nodes.push(
      buildNode(
        PIPELINE_ID,
        "pipeline",
        "pipeline inputs",
        [],
        view.pipeline_inputs.map((i) => ({ name: i.name, special: false, required: !i.optional && i.default === undefined })),
      ),
    );
  }
  for (const n of view.nodes) {
    const outs = n.outputs.map((p, i) => {
      const firstDeclared = n.kind === "if" && i === 0 && !p.special;
      return toPort(p, firstDeclared ? "primary" : n.kind === "if" && p.name === "negative" ? "negative" : undefined);
    });
    nodes.push(buildNode(n.id, n.kind, n.name, n.inputs.map((p) => toPort(p)), outs, nodeSub(n), n));
  }
  const wires: PWire[] = view.wires.map((w) => ({
    id: w.id,
    from: w.from_node,
    fromPort: w.from_output,
    to: w.to_node,
    toPort: w.to_input,
    label: `${w.from_output}${w.path}`,
    back: false,
    lane: 0,
    required: w.required,
    output: w.from_output,
    wire: w,
  }));
  const outWires = view.outputs.filter((o) => o.from_node && o.from_output);
  if (view.outputs.length > 0) {
    nodes.push(
      buildNode(
        OUTPUTS_ID,
        "outputs",
        "pipeline outputs",
        view.outputs.map((o) => ({ name: o.name, special: false, required: true, literal: o.literal !== undefined })),
        [],
      ),
    );
    for (const o of outWires) {
      wires.push({
        id: `out:${o.name}`,
        from: o.from_node!,
        fromPort: o.from_output!,
        to: OUTPUTS_ID,
        toPort: o.name,
        label: `${o.from_output}${o.path}`,
        back: false,
        lane: 0,
        required: true,
        output: o.from_output!,
      });
    }
  }
  // Drop wires whose ports don't exist (a stale/invalid spec must not crash rendering).
  const byId = new Map(nodes.map((n) => [n.id, n]));
  const valid = wires.filter((w) => byId.get(w.from)?.ports.has(`out:${w.fromPort}`) && byId.get(w.to)?.ports.has(`in:${w.toPort}`));
  const back = findBackEdges(nodes.map((n) => n.id), valid);
  for (const w of valid) w.back = back.has(w.id);
  const { positions, bottom } = place(nodes, valid);
  assignLanes(valid, positions);
  return { nodes, wires: valid, positions, bottom, key: layoutKey(view) };
}

export function layoutKey(view: GraphView): string {
  return (
    view.nodes.map((n) => `${n.id}:${n.kind}:${n.inputs.length}:${n.outputs.length}`).join("|") +
    "#" +
    view.wires.map((w) => w.id).join("|") +
    "#" +
    view.outputs.map((o) => `${o.name}=${o.from_node}.${o.from_output}`).join("|")
  );
}

/** Runs recorded before graph model v2: a plain graph of the top-level executions. */
export function legacyLayout(run: Run): Layout {
  const top = Object.values(run.executions).filter((e: Execution) => e.parent === "root");
  const nodes = top.map((e) => buildNode(e.id, "legacy", e.name, [{ name: "in", special: false, required: true }], [{ name: "out", special: false, required: true }], e.kind));
  const ids = new Set(top.map((e) => e.id));
  const wires: PWire[] = [];
  for (const e of top) {
    for (const d of e.depends_on) {
      if (!ids.has(d)) continue;
      wires.push({ id: `${d}->${e.id}`, from: d, fromPort: "out", to: e.id, toPort: "in", label: "", back: false, lane: 0, required: true, output: "out" });
    }
  }
  const { positions, bottom } = place(nodes, wires);
  return { nodes, wires, positions, bottom, key: `legacy:${top.map((e) => e.id).join(",")}` };
}
