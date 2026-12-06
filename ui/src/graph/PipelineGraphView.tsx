import { useCallback, useMemo, useState } from "react";
import type { GraphNode, GraphPort, GraphView, JsonValue } from "../api/types";
import { FlowGraph } from "./FlowGraph";
import { OUTPUTS_ID, PIPELINE_ID, buildLayout, layoutKey } from "./layout";

const LONG_TEXT = ["prompt", "system_prompt", "script", "stdin"];

function show(v: JsonValue | undefined): string {
  return typeof v === "string" ? v : JSON.stringify(v);
}

function PortRow({ p, kind }: { p: GraphPort; kind: "in" | "out" }) {
  return (
    <div className="insp-row">
      <span className="k">{p.name}</span>
      {p.type && p.type !== "any" && <span className="muted">: {p.type}</span>}
      {kind === "in" && p.from && <span className="wire-ref">← {p.from}</span>}
      {kind === "in" && p.literal !== undefined && <span>= {show(p.literal)}</span>}
      {kind === "in" && !p.from && p.literal === undefined && !p.special && <span className="opt">unwired{p.default !== undefined ? ` (default ${show(p.default)})` : ""}</span>}
      {kind === "in" && p.required === false && <span className="opt">optional{p.default !== undefined ? `, default ${show(p.default)}` : ""}</span>}
    </div>
  );
}

/** Config of a selected node: kind, prompt/script, worker, inputs with their wires, outputs. */
export function NodeInspector({ node, view, id, onOpenPipeline }: { node?: GraphNode; view: GraphView; id: string; onOpenPipeline?: (name: string) => void }) {
  if (id === PIPELINE_ID) {
    return (
      <>
        <div className="insp-title">pipeline inputs</div>
        <div className="insp-sec">
          {view.pipeline_inputs.length === 0 && <span className="muted">none</span>}
          {view.pipeline_inputs.map((i) => (
            <div key={i.name} className="insp-row">
              <span className="k">{i.name}</span>
              <span className="muted">: {i.type ?? "any"}</span>
              {i.default !== undefined && <span>= {show(i.default)}</span>}
              {i.optional && <span className="opt">optional</span>}
            </div>
          ))}
        </div>
      </>
    );
  }
  if (id === OUTPUTS_ID) {
    return (
      <>
        <div className="insp-title">pipeline outputs</div>
        <div className="insp-sec">
          {view.outputs.map((o) => (
            <div key={o.name} className="insp-row">
              <span className="k">{o.name}</span>
              {o.from_node ? <span className="wire-ref">← {o.from_node}.{o.from_output}{o.path}</span> : <span>= {show(o.literal)}</span>}
            </div>
          ))}
        </div>
      </>
    );
  }
  if (!node) return <span className="muted">Select a node.</span>;
  const cfg = node.config ?? {};
  const long = LONG_TEXT.filter((k) => typeof cfg[k] === "string" && (cfg[k] as string).trim() !== "");
  const short = Object.entries(cfg).filter(([k, v]) => !LONG_TEXT.includes(k) && v !== null && v !== undefined && v !== false && !(Array.isArray(v) && v.length === 0));
  return (
    <>
      <div className="insp-title">
        <span className={`kind-badge kind-${node.kind}`}>{node.kind}</span>
        <span>{node.name}</span>
        {node.id !== node.name && <span className="muted mono">{node.id}</span>}
      </div>
      {node.description && <div className="muted">{node.description}</div>}
      {node.component && <div className="insp-row"><span className="k">component</span><span>{node.component}</span></div>}
      {node.pipeline && (
        <div className="insp-row">
          <span className="k">sub-pipeline</span>
          <span className="mono">{node.pipeline}</span>
          {onOpenPipeline && (
            <button className="btn small" title={`Open the definition of ${node.pipeline}`} onClick={() => onOpenPipeline(node.pipeline!)}>
              Open ↗
            </button>
          )}
        </div>
      )}
      {typeof (cfg.role ?? cfg.worker) === "string" && <div><span className="tag tag-worker">role: {String(cfg.role ?? cfg.worker)}</span></div>}
      {node.kind === "if" && <div className="muted">First output is the primary (condition); <b style={{ color: "#e0823d" }}>negative</b> carries true when it is falsy.</div>}
      {node.kind === "human_review" && (
        <div className="muted">
          A human gate: waits for a person's decision, unless the human review policy is never (then it is skipped as approved). One of approved, feedback or given_up is set; decision, comments and review_id always are.
        </div>
      )}
      {node.kind === "any" && <div className="muted">Fires on every fresh input; max {node.max_activations} activations. Outputs value, source, count, exhausted.</div>}
      {short.length > 0 && (
        <div className="insp-sec">
          <h4>Config</h4>
          {short.map(([k, v]) => (
            <div key={k} className="insp-row">
              <span className="k">{k}</span>
              <span>{show(v as JsonValue)}</span>
            </div>
          ))}
          {node.retries ? <div className="insp-row"><span className="k">retries</span><span>{node.retries}</span></div> : null}
          {node.timeout_secs ? <div className="insp-row"><span className="k">timeout_secs</span><span>{node.timeout_secs}</span></div> : null}
        </div>
      )}
      {long.map((k) => (
        <div key={k} className="insp-sec">
          <h4>{k}</h4>
          <pre className="insp-pre">{cfg[k] as string}</pre>
        </div>
      ))}
      <div className="insp-sec">
        <h4>Inputs</h4>
        {node.inputs.map((p) => (
          <PortRow key={p.name} p={p} kind="in" />
        ))}
      </div>
      <div className="insp-sec">
        <h4>Outputs</h4>
        {node.outputs.map((p) => (
          <PortRow key={p.name} p={p} kind="out" />
        ))}
      </div>
    </>
  );
}

/**
 * A pipeline's graph (no run state) with a node inspector beside it. `onOpenPipeline`: opening a
 * sub-pipeline node's inner pipeline (double-click, or the inspector's Open button).
 */
export function PipelineGraphView({ graph, height, onOpenPipeline }: { graph: GraphView; height?: number | string; onOpenPipeline?: (name: string) => void }) {
  const key = layoutKey(graph);
  const [expanded, setExpanded] = useState<ReadonlySet<string>>(new Set());
  const toggle = useCallback(
    (id: string) =>
      setExpanded((old) => {
        const n = new Set(old);
        if (!n.delete(id)) n.add(id);
        return n;
      }),
    [],
  );
  const expandedKey = [...expanded].sort().join(",");
  // eslint-disable-next-line react-hooks/exhaustive-deps
  const layout = useMemo(() => buildLayout(graph, expanded), [key, expandedKey]);
  const [sel, setSel] = useState<string | null>(null);
  const node = graph.nodes.find((n) => n.id === sel);
  // Only graphs with sub-pipelines take over double-click; the others keep double-click to zoom.
  const hasSub = onOpenPipeline !== undefined && graph.nodes.some((n) => n.pipeline);
  const open = useCallback(
    (id: string) => {
      const inner = graph.nodes.find((n) => n.id === id)?.pipeline;
      if (inner) onOpenPipeline?.(inner);
    },
    [graph, onOpenPipeline],
  );
  return (
    <div className="gview" style={height ? { height } : undefined}>
      <div className="gview-canvas">
        <FlowGraph layout={layout} selectedId={sel} onSelect={setSel} onOpen={hasSub ? open : undefined} onToggleExpand={toggle} />
      </div>
      <div className="gview-side">
        {sel ? <NodeInspector node={node} view={graph} id={sel} onOpenPipeline={onOpenPipeline} /> : <span className="muted">Click a node to see its config, inputs (with their wires) and outputs.</span>}
      </div>
    </div>
  );
}
