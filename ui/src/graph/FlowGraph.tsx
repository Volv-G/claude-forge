import { createContext, memo, useContext, useEffect, useMemo, useRef } from "react";
import {
  Background,
  BaseEdge,
  Controls,
  getBezierPath,
  Handle,
  MarkerType,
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
import { DIAMOND_TOP, ROW, type Layout, type PNode, type PPort, type PWire } from "./layout";

const FIT_VIEW = { padding: 0.12, maxZoom: 1 };

/** Run-time state of one node (all its activations). */
export interface NodeState {
  count: number;
  /** Status of the latest activation. */
  status: ExecStatus | null;
  started_at?: string;
  ended_at?: string;
  attempt?: number;
  maxAttempts?: number;
  /** Extra short text (worker, exit code...). */
  note?: string;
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
  legacy: "▦",
};

/** The ticking clock goes through context, not node data, so node objects only change with their state. */
const NowContext = createContext(0);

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
  const dim = state?.status === "skipped";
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
        isConnectable={false}
        className={`h ${special ? "h-special" : ""} ${name === "negative" ? "h-negative" : ""}`}
        style={style}
      />
    );
  });
  const ins = pn.inputs.filter((p) => !p.special);
  const outs = pn.outputs.filter((p) => !p.special);
  const head = (
    <div className="gnode-head" style={pn.shape === "if" ? { height: DIAMOND_TOP } : undefined}>
      <span className="gnode-icon">{KIND_ICON[pn.shape]}</span>
      <span className="gnode-title" title={pn.title}>
        {pn.title}
      </span>
      {pn.shape === "if" && <span className="gnode-kind">if</span>}
      {pn.shape === "any" && <span className="gnode-kind">any</span>}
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
  const sub = [pn.sub, state?.note, state?.started_at ? elapsed(state.started_at, state.ended_at, now) : undefined, state && state.attempt && state.attempt > 1 ? `try ${state.attempt}/${state.maxAttempts}` : undefined]
    .filter(Boolean)
    .join(" · ");
  const diamond = pn.shape === "if" && (
    <svg className="diamond" width={pn.w} height={pn.h - DIAMOND_TOP} style={{ top: DIAMOND_TOP }}>
      <polygon points={`${pn.w / 2},1 ${pn.w - 1},${(pn.h - DIAMOND_TOP) / 2} ${pn.w / 2},${pn.h - DIAMOND_TOP - 1} 1,${(pn.h - DIAMOND_TOP) / 2}`} />
    </svg>
  );
  return (
    <div className={cls} style={{ width: pn.w, height: pn.h }}>
      {handles}
      {diamond}
      {head}
      {pn.shape !== "if" && sub && <div className="gnode-sub">{sub}</div>}
      {pn.shape === "if" && sub && (
        <div className="gnode-sub if-sub" style={{ top: pn.h - 16 }}>
          {sub}
        </div>
      )}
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
      {pn.inputs.some((p) => p.special) && pn.shape !== "legacy" && <span className="port-enabled in" style={{ left: (pn.ports.get("in:enabled")?.x ?? 22) + 7, top: pn.shape === "if" ? DIAMOND_TOP - 2 : -1 }}>enabled</span>}
      {pn.outputs.some((p) => p.special) && pn.shape !== "legacy" && <span className="port-enabled out" style={{ left: (pn.ports.get("out:enabled")?.x ?? pn.w - 22) + 7, top: pn.h - 11 }}>enabled</span>}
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
    lx = (a[0] + b[0]) / 2;
    ly = lane - 4;
  } else {
    const [p, x, y] = getBezierPath({ sourceX, sourceY, targetX, targetY, sourcePosition, targetPosition });
    path = p;
    lx = x;
    ly = y - 4;
  }
  const kind = st?.kind ?? "pending";
  const cls = `wire ${w.back ? "back" : ""} out-${w.output === "enabled" ? "enabled" : w.output === "negative" ? "negative" : "data"} v-${kind} ${st?.active ? "active" : ""} ${hl ? "hl" : ""} ${w.required ? "" : "optional"}`;
  const tip = [`${w.from}.${w.label} → ${w.to}.${w.toPort}`, kind === "skipped" ? "skipped" : kind === "value" ? st?.text : undefined].filter(Boolean).join("\n");
  return (
    <g className={cls}>
      <BaseEdge path={path} markerEnd={markerEnd} interactionWidth={16} />
      {w.label && (
        <text x={lx} y={ly} className="wire-label" textAnchor="middle">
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
}

function stateSig(s?: NodeState): string {
  return s ? `${s.count}|${s.status}|${s.started_at}|${s.ended_at}|${s.attempt}|${s.note}` : "";
}

function Graph({ layout, nodeState, wireState, selectedId, now = 0, onSelect }: FlowGraphProps) {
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
      const sig = `${layout.key}|${position.x},${position.y}|${selected}|${stateSig(state)}`;
      const prev = nodeCache.current.get(pn.id);
      const node: GNode =
        prev && prev.sig === sig
          ? prev.node
          : { id: pn.id, type: "g", position, width: pn.w, height: pn.h, data: { pn, state, selected }, draggable: false, connectable: false };
      next.set(pn.id, { node, sig });
      return node;
    });
    nodeCache.current = next;
    return list;
  }, [layout, nodeState, selectedId]);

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

  // Refit when the structure changes.
  const { fitView } = useReactFlow();
  useEffect(() => {
    const t = setTimeout(() => void fitView({ ...FIT_VIEW, duration: 150 }), 30);
    return () => clearTimeout(t);
  }, [layout.key, fitView]);

  return (
    <NowContext.Provider value={now}>
      <ReactFlow
        nodes={nodes}
        edges={edges}
        nodeTypes={nodeTypes}
        edgeTypes={edgeTypes}
        nodesDraggable={false}
        nodesConnectable={false}
        elementsSelectable={false}
        fitView
        fitViewOptions={FIT_VIEW}
        minZoom={0.15}
        maxZoom={2}
        proOptions={{ hideAttribution: true }}
        onNodeClick={(_, n) => onSelect(n.id)}
        onPaneClick={() => onSelect(null)}
      >
        <Background gap={18} size={1} />
        <Controls showInteractive={false} />
      </ReactFlow>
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

