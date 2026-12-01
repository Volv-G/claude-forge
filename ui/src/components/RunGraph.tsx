import { createContext, memo, useContext, useEffect, useMemo, useRef } from "react";
import {
  Background,
  Controls,
  Handle,
  MarkerType,
  Position,
  ReactFlow,
  ReactFlowProvider,
  useReactFlow,
  type Edge,
  type Node,
  type NodeProps,
} from "@xyflow/react";
import dagre from "@dagrejs/dagre";
import "@xyflow/react/dist/style.css";
import type { Execution, Run } from "../api/types";
import { KIND_ICON, KIND_LABEL, STATUS_ICON, childrenOf, elapsed, fmtCost } from "../util/format";

const NODE_W = 230;
const NODE_H = 78;
const FIT_VIEW = { padding: 0.15, maxZoom: 1 };

type ExecNodeData = {
  exec: Execution;
  selected: boolean;
  onDrill: (e: Execution) => void;
};
type ExecFlowNode = Node<ExecNodeData, "exec">;

/**
 * The ticking clock for elapsed timers. It goes through context rather than
 * node data so node objects only change when their execution does: React Flow
 * re-adopts every node whose object changed, and doing that once a second made
 * it intermittently treat nodes as unmeasured (hidden nodes, missing edges).
 */
const NowContext = createContext(0);

const ExecNode = memo(function ExecNode({ data }: NodeProps<ExecFlowNode>) {
  const { exec: e, selected, onDrill } = data;
  const now = useContext(NowContext);
  const drillable = e.kind === "loop" || e.kind === "graph";
  return (
    <div
      className={`exec-node kind-${e.kind} st-${e.status} ${selected ? "selected" : ""}`}
      style={{ width: NODE_W, height: NODE_H }}
    >
      <Handle type="target" position={Position.Left} isConnectable={false} />
      <div className="exec-node-top">
        <span className={`kind-badge kind-${e.kind}`}>
          {KIND_ICON[e.kind]} {KIND_LABEL[e.kind]}
        </span>
        <span className="exec-node-status" title={e.status}>
          {STATUS_ICON[e.status]} {e.status}
        </span>
      </div>
      <div className="exec-node-name" title={e.name}>
        {e.name}
      </div>
      <div className="exec-node-meta">
        <span>{e.started_at ? elapsed(e.started_at, e.ended_at, now) : e.status === "skipped" ? "skipped" : "waiting"}</span>
        {e.agent?.worker && (
          <span className="node-worker" title={`permanent worker: ${e.agent.worker}`}>
            ⚇ {e.agent.worker}
          </span>
        )}
        {e.agent && (
          <span>
            {e.agent.num_turns} turns · {fmtCost(e.agent.cost_usd)}
          </span>
        )}
        {e.loop && (
          <span>
            iter {e.loop.iteration}/{e.loop.max_iterations}
            {e.loop.converged ? " ✓" : ""}
          </span>
        )}
        {e.task?.exit_code !== undefined && e.task.exit_code !== null && <span>exit {e.task.exit_code}</span>}
        {e.attempt > 1 && (
          <span>
            try {e.attempt}/{e.max_attempts}
          </span>
        )}
        {drillable && (
          <button
            className="drill"
            title="Open"
            onClick={(ev) => {
              ev.stopPropagation();
              onDrill(e);
            }}
          >
            open ›
          </button>
        )}
      </div>
      <Handle type="source" position={Position.Right} isConnectable={false} />
    </div>
  );
});

const nodeTypes = { exec: ExecNode };

function layout(children: Execution[]): Map<string, { x: number; y: number }> {
  const g = new dagre.graphlib.Graph();
  g.setGraph({ rankdir: "LR", nodesep: 28, ranksep: 70, marginx: 20, marginy: 20 });
  g.setDefaultEdgeLabel(() => ({}));
  const ids = new Set(children.map((c) => c.id));
  for (const c of children) g.setNode(c.id, { width: NODE_W, height: NODE_H });
  for (const c of children) for (const d of c.depends_on) if (ids.has(d)) g.setEdge(d, c.id);
  dagre.layout(g);
  const out = new Map<string, { x: number; y: number }>();
  for (const c of children) {
    const n = g.node(c.id) as { x: number; y: number } | undefined;
    out.set(c.id, n ? { x: n.x - NODE_W / 2, y: n.y - NODE_H / 2 } : { x: 0, y: 0 });
  }
  return out;
}

interface Props {
  run: Run;
  containerId: string;
  selectedId: string | null;
  now: number;
  onSelect: (id: string) => void;
  onDrill: (e: Execution) => void;
}

function Graph({ run, containerId, selectedId, now, onSelect, onDrill }: Props) {
  const children = useMemo(() => childrenOf(run, containerId), [run, containerId]);
  // Re-layout only when the structure changes, not on every status update.
  const structureKey = children.map((c) => `${c.id}<${c.depends_on.join(",")}`).join("|");
  const positions = useMemo(() => layout(children), [structureKey]); // eslint-disable-line react-hooks/exhaustive-deps

  // Reuse each node object until its execution, selection or position changes
  // (see NowContext). Nodes are a fixed size, so React Flow never has to wait
  // for a measurement before laying out or fitting the view.
  const nodeCache = useRef(new Map<string, ExecFlowNode>());
  const nodes = useMemo(() => {
    const next = new Map<string, ExecFlowNode>();
    const list = children.map((e) => {
      const position = positions.get(e.id) ?? { x: 0, y: 0 };
      const selected = e.id === selectedId;
      const prev = nodeCache.current.get(e.id);
      const reuse =
        prev &&
        prev.data.exec === e &&
        prev.data.selected === selected &&
        prev.data.onDrill === onDrill &&
        prev.position.x === position.x &&
        prev.position.y === position.y;
      const node: ExecFlowNode = reuse
        ? prev
        : {
            id: e.id,
            type: "exec",
            position,
            width: NODE_W,
            height: NODE_H,
            data: { exec: e, selected, onDrill },
            draggable: false,
            connectable: false,
          };
      next.set(e.id, node);
      return node;
    });
    nodeCache.current = next;
    return list;
  }, [children, positions, selectedId, onDrill]);

  const edges = useMemo(() => {
    const ids = new Set(children.map((c) => c.id));
    const out: Edge[] = [];
    for (const c of children) {
      for (const d of c.depends_on) {
        if (!ids.has(d)) continue;
        const src = run.executions[d];
        const active = c.status === "running" || (src?.status === "succeeded" && c.status === "pending");
        out.push({
          id: `${d}->${c.id}`,
          source: d,
          target: c.id,
          animated: active,
          className: `edge st-${src?.status ?? "pending"}`,
          markerEnd: { type: MarkerType.ArrowClosed, width: 16, height: 16 },
        });
      }
    }
    return out;
  }, [children, run.executions]);

  // Refit when nodes are added/removed or the user drills into another container.
  const { fitView } = useReactFlow();
  useEffect(() => {
    const t = setTimeout(() => void fitView({ ...FIT_VIEW, duration: 150 }), 20);
    return () => clearTimeout(t);
  }, [structureKey, containerId, fitView]);

  if (children.length === 0) {
    return <div className="graph-empty">Nothing here yet — nodes appear when this container starts.</div>;
  }

  return (
    <NowContext.Provider value={now}>
      <ReactFlow
        nodes={nodes}
        edges={edges}
        nodeTypes={nodeTypes}
        nodesDraggable={false}
        nodesConnectable={false}
        elementsSelectable={false}
        fitView
        fitViewOptions={FIT_VIEW}
        minZoom={0.2}
        maxZoom={2}
        proOptions={{ hideAttribution: true }}
        onNodeClick={(_, n) => onSelect(n.id)}
        onNodeDoubleClick={(_, n) => {
          const e = run.executions[n.id];
          if (e && (e.kind === "loop" || e.kind === "graph")) onDrill(e);
        }}
        onPaneClick={() => onSelect(containerId)}
      >
        <Background gap={18} size={1} />
        <Controls showInteractive={false} />
      </ReactFlow>
    </NowContext.Provider>
  );
}

export function RunGraph(props: Props) {
  return (
    <ReactFlowProvider>
      <Graph {...props} />
    </ReactFlowProvider>
  );
}
