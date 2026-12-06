import { createContext, memo, useContext, useEffect, useMemo, useRef } from "react";
import {
  Background,
  BaseEdge,
  Controls,
  getBezierPath,
  Handle,
  MarkerType,
  Position,
  ReactFlow,
  ReactFlowProvider,
  useReactFlow,
  type Edge,
  type EdgeProps,
  type Node,
  type NodeProps,
} from "@xyflow/react";
import "@xyflow/react/dist/style.css";
import "./graph.css";
import type { ExecStatus } from "../api/types";
import { STATUS_ICON, elapsed } from "../util/format";
import { ROW, type Layout, type PNode, type PPort, type PWire } from "./layout";
import { PersonGlyph } from "../components/ui/PersonGlyph";

const noop = () => {};
const FIT_VIEW = { padding: 48, maxZoom: 1 };

/** Run-time state of one node (all its activations). */
export interface NodeState {
  count: number;
  /** Status of the latest activation. */
  status: ExecStatus | null;
  started_at?: string;
  ended_at?: string;
  attempt?: number;
  maxAttempts?: number;
  /** Extra short text (exit code...). */
  note?: string;
  /** The worker this node's latest activation actually ran as. */
  worker?: string;
}

/** What the latest value on a wire is. */
export interface WireState {
  kind: "pending" | "value" | "skipped";
  /** The target is running on this wire's value (animated). */
  active: boolean;
  /** Pretty, truncated JSON of the value (tooltip). */
  text?: string;
}

const KIND_ICON: Record<string, string> = {
  pipeline: "▸",
  outputs: "◂",
  task: "⚙",
  agent: "✦",
  if: "◇",
  any: "⤓",
  subpipeline: "⧉",
  legacy: "▦",
};

/** The ticking clock goes through context, not node data, so node objects only change with their state. */
const NowContext = createContext(0);
/** Show/hide a node's unwired built-in outputs. */
const ToggleContext = createContext<(id: string) => void>(() => {});
/** Whether ports can be dragged onto each other (backlog graph: drag a dependency). */
const ConnectContext = createContext(false);
/** Opening a node (the ↗ of a sub-pipeline card); absent when the view opens nothing. */
const OpenContext = createContext<((id: string) => void) | undefined>(undefined);

type GData = { pn: PNode; state?: NodeState; selected: boolean };
type GNode = Node<GData, "g">;

function PortLabel({ p, x, y, side, node }: { p: PPort; x: number; y: number; side: "in" | "out"; node: PNode }) {
  const cls = `port ${side} ${p.role ?? ""} ${p.required ? "" : "optional"} ${p.literal ? "lit" : ""} ${p.from || p.literal || !p.required || side === "out" || node.shape === "pipeline" || node.shape === "outputs" ? "" : "unwired"}`;
  const style = side === "in" ? { top: y - ROW / 2, left: x + 10 } : { top: y - ROW / 2, right: node.w - x + 10 };
  return (
    <span className={cls} style={style} title={p.from ? `${p.name} ← ${p.from}` : p.name}>
      {p.name}
    </span>
  );
}

const GraphNodeView = memo(function GraphNodeView({ data }: NodeProps<GNode>) {
  const { pn, state, selected } = data;
  const now = useContext(NowContext);
  const toggle = useContext(ToggleContext);
  const connectable = useContext(ConnectContext);
  const open = useContext(OpenContext);
  const dim = state?.status === "skipped" || state?.status === "superseded";
  const never = state !== undefined && state.count === 0;
  const st = state?.status ?? undefined;
  const cls = `gnode shape-${pn.shape} kind-${pn.shape} ${st ? `st-${st}` : ""} ${selected ? "selected" : ""} ${dim ? "dim" : ""} ${never ? "never" : ""}`;
  const handles = [...pn.ports.entries()].map(([id, pos]) => {
    const isIn = id.startsWith("in:");
    const name = id.slice(id.indexOf(":") + 1);
    const special = name === "enabled";
    const style: React.CSSProperties = { left: pos.x, top: pos.y, right: "auto", bottom: "auto" };
    return (
      <Handle
        key={id}
        id={id}
        type={isIn ? "target" : "source"}
        position={pos.side}
        isConnectable={connectable}
        className={`h ${special ? "h-special" : ""} ${name === "negative" ? "h-negative" : ""}`}
        style={style}
        title={special ? (isIn ? "enabled (input): falsy skips the node" : "enabled (output): true if it ran") : undefined}
      />
    );
  });
  const ins = pn.inputs.filter((p) => !p.special);
  const outs = pn.outputs.filter((p) => !p.special);
  const head = (
    <div className="gnode-head">
      <span className="gnode-icon">{pn.shape === "human_review" ? <PersonGlyph title="Human review: waits for a person's decision" /> : KIND_ICON[pn.shape]}</span>
      <span className="gnode-title" title={pn.title}>
        {pn.title}
      </span>
      {pn.shape === "if" && <span className="gnode-kind">if</span>}
      {pn.shape === "any" && <span className="gnode-kind">any</span>}
      {pn.shape === "human_review" && <span className="gnode-kind">review</span>}
      {pn.shape === "subpipeline" &&
        (open ? (
          <button
            className="gnode-open nodrag"
            title={`Open ${pn.sub ?? "the sub-pipeline"} (or double-click the node)`}
            onClick={(e) => {
              e.stopPropagation();
              open(pn.id);
            }}
          >
            ↗
          </button>
        ) : (
          <span className="gnode-open" title={`Sub-pipeline ${pn.sub ?? ""}`}>
            ↗
          </span>
        ))}
      {state && state.count > 0 && (
        <span className="gnode-count" title={`${state.count} activation${state.count === 1 ? "" : "s"}`}>
          ×{state.count}
        </span>
      )}
      {st && (
        <span className={`gnode-status st-${st}`} title={st}>
          {STATUS_ICON[st]}
        </span>
      )}
    </div>
  );
  // Run view: the worker the activation really used; static view: the spec's (maybe resolved) one.
  let subText = pn.sub;
  let subMuted = pn.subMuted;
  if (state?.worker && pn.shape === "agent") {
    const model = (pn.node?.config as { model?: string } | undefined)?.model;
    subText = [`⚇ ${state.worker}`, model].filter(Boolean).join(" · ");
    subMuted = false;
  }
  const sub = [subText, state?.note, state?.started_at ? elapsed(state.started_at, state.ended_at, now) : undefined, state && state.attempt && state.attempt > 1 ? `try ${state.attempt}/${state.maxAttempts}` : undefined]
    .filter(Boolean)
    .join(" · ");
  const hiddenNames = pn.node ? pn.node.outputs.filter((o) => !o.special && !pn.outputs.some((p) => p.name === o.name)).map((o) => o.name) : [];
  return (
    <div className={cls} style={{ width: pn.w, height: pn.h }}>
      {handles}
      {head}
      {sub && <div className={`gnode-sub ${subMuted ? "muted" : ""}`}>{sub}</div>}
      {pn.shape !== "legacy" &&
        ins.map((p) => {
          const pos = pn.ports.get(`in:${p.name}`);
          return pos && <PortLabel key={`i${p.name}`} p={p} x={pos.x} y={pos.y} side="in" node={pn} />;
        })}
      {pn.shape !== "legacy" &&
        outs.map((p) => {
          const pos = pn.ports.get(`out:${p.name}`);
          return pos && <PortLabel key={`o${p.name}`} p={p} x={pos.x} y={pos.y} side="out" node={pn} />;
        })}
      {(pn.hidden > 0 || pn.expanded) && (
        <button
          className="gnode-more nodrag"
          title={pn.expanded ? "Hide the unwired built-in outputs" : `Built-in outputs not shown: ${hiddenNames.join(", ")}`}
          onClick={(e) => {
            e.stopPropagation();
            toggle(pn.id);
          }}
        >
          {pn.expanded ? "− built-ins" : `+${pn.hidden}`}
        </button>
      )}
    </div>
  );
});

const nodeTypes = { g: GraphNodeView };

// ------------------------------------------------------------------ edges

type WireData = { w: PWire; st?: WireState; bottom: number; hl: boolean };
type WireEdge = Edge<WireData, "wire">;

const OFFSET: Record<string, [number, number]> = { left: [-22, 0], right: [22, 0], top: [0, -16], bottom: [0, 16] };

function roundedPath(pts: Array<[number, number]>, r: number): string {
  let d = `M ${pts[0][0]} ${pts[0][1]}`;
  for (let i = 1; i < pts.length - 1; i++) {
    const [px, py] = pts[i - 1];
    const [cx, cy] = pts[i];
    const [nx, ny] = pts[i + 1];
    const l1 = Math.hypot(cx - px, cy - py) || 1;
    const l2 = Math.hypot(nx - cx, ny - cy) || 1;
    const k1 = Math.min(r, l1 / 2) / l1;
    const k2 = Math.min(r, l2 / 2) / l2;
    d += ` L ${cx - (cx - px) * k1} ${cy - (cy - py) * k1} Q ${cx} ${cy} ${cx + (nx - cx) * k2} ${cy + (ny - cy) * k2}`;
  }
  const last = pts[pts.length - 1];
  return `${d} L ${last[0]} ${last[1]}`;
}

function WireEdgeView({ sourceX, sourceY, targetX, targetY, sourcePosition, targetPosition, data, markerEnd }: EdgeProps<WireEdge>) {
  const { w, st, bottom, hl } = data!;
  let path: string;
  let lx: number;
  let ly: number;
  if (w.back) {
    const so = OFFSET[sourcePosition] ?? [22, 0];
    const to = OFFSET[targetPosition] ?? [-22, 0];
    const lane = bottom + 30 + w.lane * 16;
    const a: [number, number] = [sourceX + so[0], sourceY + so[1]];
    const b: [number, number] = [targetX + to[0], targetY + to[1]];
    path = roundedPath([[sourceX, sourceY], a, [a[0], lane], [b[0], lane], b, [targetX, targetY]], 12);
    // Labels sit at the source end, next to the port they come from.
    lx = sourceX + 8;
    ly = sourceY - 5;
  } else if (w.via && w.via.length > 0 && sourcePosition === Position.Right && targetPosition === Position.Left) {
    // A long edge: through dagre's waypoints (between the nodes), with short horizontal stubs.
    path = roundedPath([[sourceX, sourceY], [sourceX + 24, sourceY], ...w.via, [targetX - 24, targetY], [targetX, targetY]], 60);
    lx = sourceX + 8;
    ly = sourceY - 5;
  } else {
    const [p] = getBezierPath({ sourceX, sourceY, targetX, targetY, sourcePosition, targetPosition });
    path = p;
    lx = sourceX + 8;
    ly = sourceY - 5;
  }
  const kind = st?.kind ?? "pending";
  const hasPath = w.label.length > w.fromPort.length; // a JSON path is in use: always show it
  const cls = `wire ${w.back ? "back" : ""} out-${w.output === "enabled" ? "enabled" : w.output === "negative" ? "negative" : "data"} v-${kind} ${st?.active ? "active" : ""} ${hl ? "hl" : ""} ${w.required ? "" : "optional"}`;
  const tip = [`${w.from}.${w.label} → ${w.to}.${w.toPort}`, kind === "skipped" ? "skipped" : kind === "value" ? st?.text : undefined].filter(Boolean).join("\n");
  return (
    <g className={cls}>
      <BaseEdge path={path} markerEnd={markerEnd} interactionWidth={16} />
      {w.label && (
        <text x={lx} y={ly} className={`wire-label ${hasPath ? "always" : ""}`} textAnchor="start">
          {w.label}
        </text>
      )}
      <title>{tip}</title>
    </g>
  );
}

const edgeTypes = { wire: WireEdgeView };

function markerColor(w: PWire): string {
  if (w.output === "negative") return "#e0823d";
  if (w.output === "enabled") return "#8b93a5";
  return w.back ? "#6aa3ff" : "#8b93a5";
}

// ------------------------------------------------------------------ graph

export interface FlowGraphProps {
  layout: Layout;
  nodeState?: Map<string, NodeState>;
  wireState?: Map<string, WireState>;
  selectedId: string | null;
  now?: number;
  onSelect: (id: string | null) => void;
  /** Double-clicking a node; when given, double-clicking no longer zooms in. */
  onOpen?: (id: string) => void;
  /** Show/hide a node's unwired built-in outputs. */
  onToggleExpand?: (id: string) => void;
  /** Dragging from an output port to an input port: `from` is the node the arrow starts at. */
  onConnect?: (from: string, to: string) => void;
  /** A node to centre the view on instead of fitting the whole graph (back from a sub-run). */
  focusId?: string | null;
}

function stateSig(s?: NodeState): string {
  return s ? `${s.count}|${s.status}|${s.started_at}|${s.ended_at}|${s.attempt}|${s.note}|${s.worker}` : "";
}

function Graph({ layout, nodeState, wireState, selectedId, now = 0, onSelect, onOpen, onToggleExpand, onConnect, focusId }: FlowGraphProps) {
  // Reuse each node object until its state, selection or position changes: React Flow
  // re-adopts every node whose object changed, and doing that needlessly made it
  // intermittently treat nodes as unmeasured (hidden nodes, missing edges). Nodes have
  // explicit sizes so it never has to wait for a measurement before laying out.
  const nodeCache = useRef(new Map<string, { node: GNode; sig: string }>());
  const nodes = useMemo(() => {
    const next = new Map<string, { node: GNode; sig: string }>();
    const list = layout.nodes.map((pn) => {
      const position = layout.positions.get(pn.id) ?? { x: 0, y: 0 };
      const state = nodeState?.get(pn.id);
      const selected = pn.id === selectedId;
      const sig = `${layout.key}|${position.x},${position.y}|${selected}|${stateSig(state)}|${!!onConnect}`;
      const prev = nodeCache.current.get(pn.id);
      const node: GNode =
        prev && prev.sig === sig
          ? prev.node
          : { id: pn.id, type: "g", position, width: pn.w, height: pn.h, data: { pn, state, selected }, draggable: false, connectable: !!onConnect };
      next.set(pn.id, { node, sig });
      return node;
    });
    nodeCache.current = next;
    return list;
  }, [layout, nodeState, selectedId, onConnect]);

  const edgeCache = useRef(new Map<string, { edge: WireEdge; sig: string }>());
  const edges = useMemo(() => {
    const next = new Map<string, { edge: WireEdge; sig: string }>();
    const list = layout.wires.map((w) => {
      const st = wireState?.get(w.id);
      const hl = selectedId !== null && (w.from === selectedId || w.to === selectedId);
      const sig = `${layout.key}|${st?.kind}|${st?.active}|${st?.text}|${hl}`;
      const prev = edgeCache.current.get(w.id);
      const edge: WireEdge =
        prev && prev.sig === sig
          ? prev.edge
          : {
              id: w.id,
              type: "wire",
              source: w.from,
              target: w.to,
              sourceHandle: `out:${w.fromPort}`,
              targetHandle: `in:${w.toPort}`,
              animated: false,
              data: { w, st, bottom: layout.bottom, hl },
              markerEnd: { type: MarkerType.ArrowClosed, width: 14, height: 14, color: markerColor(w) },
            };
      next.set(w.id, { edge, sig });
      return edge;
    });
    edgeCache.current = next;
    return list;
  }, [layout, wireState, selectedId]);

  // A focused node is centred (at most at 100 %) instead of fitting the whole graph.
  const focusRef = useRef<string | null>(null);
  focusRef.current = focusId && layout.positions.has(focusId) ? focusId : null;
  const fitOptions = (duration: number) => (focusRef.current ? { ...FIT_VIEW, duration, nodes: [{ id: focusRef.current }] } : { ...FIT_VIEW, duration });

  // Refit when the structure changes.
  const { fitView } = useReactFlow();
  useEffect(() => {
    const t = setTimeout(() => void fitView(fitOptions(150)), 30);
    return () => clearTimeout(t);
  }, [layout.key, fitView, focusId]); // eslint-disable-line react-hooks/exhaustive-deps

  // Refit when the canvas changes size (the side panel appearing, the window resizing),
  // so the graph never ends up off-centre or cut off.
  const wrapRef = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const domNode = wrapRef.current;
    if (!domNode) return;
    let t: ReturnType<typeof setTimeout>;
    const ro = new ResizeObserver(() => {
      clearTimeout(t);
      t = setTimeout(() => void fitView(fitOptions(0)), 120);
    });
    ro.observe(domNode);
    return () => {
      ro.disconnect();
      clearTimeout(t);
    };
  }, [fitView]); // eslint-disable-line react-hooks/exhaustive-deps

  return (
    <NowContext.Provider value={now}>
      <OpenContext.Provider value={onOpen}>
      <ConnectContext.Provider value={!!onConnect}>
      <ToggleContext.Provider value={onToggleExpand ?? noop}>
      <div ref={wrapRef} className="flow-fill">
      <ReactFlow
        nodes={nodes}
        edges={edges}
        nodeTypes={nodeTypes}
        edgeTypes={edgeTypes}
        nodesDraggable={false}
        nodesConnectable={!!onConnect}
        onConnect={(c) => c.source && c.target && c.source !== c.target && onConnect?.(c.source, c.target)}
        elementsSelectable={false}
        fitView
        fitViewOptions={FIT_VIEW}
        minZoom={0.15}
        maxZoom={2}
        proOptions={{ hideAttribution: true }}
        onNodeClick={(_, n) => onSelect(n.id)}
        onNodeDoubleClick={onOpen ? (_, n) => onOpen(n.id) : undefined}
        zoomOnDoubleClick={!onOpen}
        onPaneClick={() => onSelect(null)}
      >
        <Background gap={18} size={1} />
        <Controls showInteractive={false} />
      </ReactFlow>
      </div>
      </ToggleContext.Provider>
      </ConnectContext.Provider>
      </OpenContext.Provider>
    </NowContext.Provider>
  );
}

export function FlowGraph(props: FlowGraphProps) {
  return (
    <ReactFlowProvider>
      <Graph {...props} />
    </ReactFlowProvider>
  );
}

