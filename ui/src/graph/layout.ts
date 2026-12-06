import dagre from "@dagrejs/dagre";
import { Position } from "@xyflow/react";
import type { Execution, GraphNode, GraphPort, GraphView, GraphWire, Run } from "../api/types";

/** Pseudo node ids for the pipeline's own inputs and outputs. */
export const PIPELINE_ID = "pipeline";
export const OUTPUTS_ID = "@outputs";

export const ROW = 18;
export const HEAD = 36;
const PAD = 10;

/** `pipeline`/`outputs`: the pseudo nodes of the pipeline's own inputs and outputs; `subpipeline`: a node of kind `pipeline`;
 *  `human_review`: a step that waits for a person (its own card with a person glyph). */
export type NodeShape = "pipeline" | "outputs" | "task" | "agent" | "if" | "any" | "human_review" | "subpipeline" | "legacy";

/** The card shape of a graph node (a `pipeline` node is a sub-pipeline, not the pipeline-inputs pseudo node). */
export function shapeOf(kind: GraphNode["kind"]): NodeShape {
  return kind === "pipeline" ? "subpipeline" : kind;
}

export interface PPort {
  name: string;
  special: boolean;
  /** `if` nodes: the primary output, or the `negative` one. */
  role?: "primary" | "negative";
  required: boolean;
  from?: string;
  literal?: boolean;
  /** An output every node of the kind has without declaring it (hidden on the card unless wired). */
  builtin?: boolean;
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
  /** `sub` is an unresolved template. */
  subMuted?: boolean;
  /** Unwired built-in outputs not shown on the card. */
  hidden: number;
  /** The card shows its built-in outputs. */
  expanded: boolean;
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
  /** Waypoints (from dagre) that carry a long forward edge around the nodes in between. */
  via?: Array<[number, number]>;
}

export interface Layout {
  nodes: PNode[];
  wires: PWire[];
  positions: Map<string, { x: number; y: number }>;
  /** Bottom of the laid-out nodes; back edges run below it. */
  bottom: number;
  key: string;
}

function toPort(p: GraphPort, role?: "primary" | "negative", builtin = false): PPort {
  return { name: p.name, special: !!p.special, role, required: p.required !== false, from: p.from, literal: p.literal !== undefined, builtin };
}

/** Outputs every node of a kind has without declaring them (hidden unless wired). */
const BUILTIN_OUTPUTS: Record<string, string[]> = {
  task: ["stdout", "stderr", "exit_code"],
  agent: ["result", "session_id", "cost_usd"],
  if: ["stdout", "stderr", "exit_code"],
  pipeline: ["run_id", "status", "cost_usd"],
  // `approved`, `feedback` and `given_up` stay on the card: they are the step's branches.
  human_review: ["decision", "comments", "review_id"],
};

/** Height of the "+N built-in outputs" toggle row. */
const MORE_H = 16;

function sizeOf(shape: NodeShape, inputs: PPort[], outputs: PPort[], hidden: number): { w: number; h: number } {
  const rows = Math.max(inputs.filter((p) => !p.special).length, outputs.filter((p) => !p.special).length, 1);
  const more = hidden > 0 ? MORE_H : 0;
  const body = HEAD + rows * ROW + PAD + more;
  switch (shape) {
    case "pipeline":
    case "outputs":
      return { w: 170, h: body };
    case "any":
      return { w: 150, h: body };
    case "human_review":
      return { w: 220, h: body };
    case "legacy":
      return { w: 200, h: 58 };
    default:
      return { w: 250, h: body };
  }
}

export function buildNode(id: string, shape: NodeShape, title: string, inputs: PPort[], outputs: PPort[], sub?: string, node?: GraphNode, hidden = 0, subMuted = false, expanded = false): PNode {
  const { w, h } = sizeOf(shape, inputs, outputs, hidden);
  const ports = new Map<string, PortPos>();
  if (shape === "legacy") {
    ports.set("in:in", { x: 0, y: h / 2, side: Position.Left });
    ports.set("out:out", { x: w, y: h / 2, side: Position.Right });
  } else {
    inputs.filter((p) => !p.special).forEach((p, i) => ports.set(`in:${p.name}`, { x: 0, y: HEAD + i * ROW + ROW / 2, side: Position.Left }));
    outputs.filter((p) => !p.special).forEach((p, i) => ports.set(`out:${p.name}`, { x: w, y: HEAD + i * ROW + ROW / 2, side: Position.Right }));
    // `enabled`: a small dot on the top / bottom border, centred; no label.
    for (const p of inputs.filter((x) => x.special)) ports.set(`in:${p.name}`, { x: w / 2, y: 0, side: Position.Top });
    for (const p of outputs.filter((x) => x.special)) ports.set(`out:${p.name}`, { x: w / 2, y: h, side: Position.Bottom });
  }
  return { id, shape, title, sub, subMuted, inputs, outputs, w, h, ports, node, hidden, expanded };
}

/** The line under a node's title, and whether it is a muted (unresolved) value. */
function nodeSub(n: GraphNode, view: GraphView): { text?: string; muted?: boolean } {
  if (n.kind === "any") return { text: `max ${n.max_activations ?? "?"} activations` };
  if (n.kind === "agent") {
    const c0 = n.config as { role?: string; worker?: string; model?: string };
    const c = { role: c0.role ?? c0.worker, model: c0.model };
    let worker: string | undefined;
    let muted = false;
    if (c.role) {
      const m = /^\s*\{\{\s*inputs\.([A-Za-z0-9_-]+)\s*\}\}\s*$/.exec(c.role);
      if (!m) worker = c.role;
      else {
        // A templated role: resolve it when its input is a literal or a pipeline input with a default.
        const port = n.inputs.find((p) => p.name === m[1]);
        const pin = port?.from ? /^pipeline\.([A-Za-z0-9_-]+)$/.exec(port.from) : null;
        if (port?.literal !== undefined && typeof port.literal === "string") worker = port.literal;
        else if (pin) {
          const def = view.pipeline_inputs.find((i) => i.name === pin[1])?.default;
          if (typeof def === "string") worker = `${def} (pipeline.${pin[1]})`;
        }
        if (!worker) {
          worker = c.role;
          muted = true;
        }
      }
    }
    const text = [worker ? `⚇ ${worker}` : null, c.model].filter(Boolean).join(" · ");
    return { text: text || undefined, muted };
  }
  if (n.kind === "pipeline") return { text: n.pipeline };
  if (n.kind === "human_review") {
    const subject = (n.config as { subject?: string }).subject;
    return { text: subject === "document" ? "reviews a document" : "reviews the change" };
  }
  return { text: n.component ? `component ${n.component}` : undefined };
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

export function place(nodes: PNode[], wires: PWire[]): { positions: Map<string, { x: number; y: number }>; bottom: number; routes: Map<string, Array<{ x: number; y: number }>> } {
  const g = new dagre.graphlib.Graph();
  g.setGraph({ rankdir: "LR", nodesep: 56, ranksep: 115, marginx: 24, marginy: 24 });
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
  // Edges that span several ranks get dagre's waypoints, so they pass between nodes, not behind them.
  const routes = new Map<string, Array<{ x: number; y: number }>>();
  for (const k of seen) {
    const [a, b] = k.split(">");
    const e = g.edge(a, b) as { points?: Array<{ x: number; y: number }> } | undefined;
    if (e?.points && e.points.length > 3) routes.set(k, e.points);
  }
  return { positions, bottom, routes };
}

export function assignLanes(wires: PWire[], positions: Map<string, { x: number; y: number }>): void {
  // Back edges that start further right get the inner lanes, so routes nest.
  const backs = wires.filter((w) => w.back);
  backs.sort((a, b) => (positions.get(b.from)?.x ?? 0) - (positions.get(a.from)?.x ?? 0));
  backs.forEach((w, i) => (w.lane = i));
}

/** Lay out a resolved graph (v2): nodes with ports, port-to-port wires, back edges apart. */
export function buildLayout(view: GraphView, expanded: ReadonlySet<string> = new Set()): Layout {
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
  // Outputs something reads: shown on the card even when they are built-ins.
  const wired = new Set<string>();
  for (const w of view.wires) wired.add(`${w.from_node}.${w.from_output}`);
  for (const o of view.outputs) if (o.from_node) wired.add(`${o.from_node}.${o.from_output}`);
  for (const n of view.nodes) {
    const builtins = new Set(BUILTIN_OUTPUTS[n.kind] ?? []);
    const open = expanded.has(n.id);
    const all = n.outputs.map((p, i) => {
      const firstDeclared = n.kind === "if" && i === 0 && !p.special;
      return toPort(p, firstDeclared ? "primary" : n.kind === "if" && p.name === "negative" ? "negative" : undefined, builtins.has(p.name) && !p.special);
    });
    const shown = all.filter((p) => !p.builtin || open || wired.has(`${n.id}.${p.name}`));
    const hidden = all.filter((p) => p.builtin && !shown.includes(p)).length;
    // Collapsed with nothing hidden = no toggle; expanded keeps it so it can be closed again.
    const toggleable = all.filter((p) => p.builtin && !wired.has(`${n.id}.${p.name}`)).length;
    const sub = nodeSub(n, view);
    nodes.push(buildNode(n.id, shapeOf(n.kind), n.name, n.inputs.map((p) => toPort(p)), shown, sub.text, n, open ? toggleable : hidden, sub.muted, open));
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
  const { positions, bottom, routes } = place(nodes, valid);
  assignLanes(valid, positions);
  for (const w of valid) {
    const pts = w.back ? undefined : routes.get(`${w.from}>${w.to}`);
    if (pts) w.via = pts.slice(1, -1).map((p) => [p.x, p.y] as [number, number]);
  }
  return { nodes, wires: valid, positions, bottom, key: layoutKey(view, expanded) };
}

export function layoutKey(view: GraphView, expanded: ReadonlySet<string> = new Set()): string {
  return (
    view.nodes.map((n) => `${n.id}:${n.kind}:${n.inputs.length}:${n.outputs.length}`).join("|") +
    "#" +
    view.wires.map((w) => w.id).join("|") +
    "#" +
    view.outputs.map((o) => `${o.name}=${o.from_node}.${o.from_output}`).join("|") +
    "#" +
    [...expanded].sort().join(",")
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
