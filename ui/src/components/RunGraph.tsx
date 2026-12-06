import { useCallback, useMemo, useState } from "react";
import type { Execution, Run } from "../api/types";
import { FlowGraph, type NodeState, type WireState } from "../graph/FlowGraph";
import { PIPELINE_ID, buildLayout, layoutKey, legacyLayout, type Layout } from "../graph/layout";
import { nodeExecutions, resolvePath, valueText } from "../graph/values";
import { subPipelineNodeState } from "../util/subruns";

interface Props {
  run: Run;
  /** Selected graph node id (or null). */
  selectedId: string | null;
  now: number;
  onSelect: (nodeId: string | null) => void;
  /** Double-click (or ↗) on a sub-pipeline node: open its sub-run. */
  onOpen?: (nodeId: string) => void;
  /** A node to centre the view on (back from a sub-run). */
  focusId?: string | null;
}

const FINISHED = new Set(["succeeded", "skipped", "failed", "cancelled"]);

function nodeStateOf(list: Execution[] | undefined): NodeState {
  const last = list?.[list.length - 1];
  if (!last) return { count: 0, status: null };
  const exit = last.task?.exit_code !== undefined && last.task.exit_code !== null ? `exit ${last.task.exit_code}` : undefined;
  if (last.kind === "subpipeline") {
    // Coloured by the sub-run's status, its running nodes as the subtitle.
    const sub = subPipelineNodeState(last);
    const note = [last.awaiting_human ? "⏳ waiting for you" : undefined, sub.note].filter(Boolean).join(" · ") || undefined;
    return { count: list.length, status: sub.status, started_at: last.started_at, ended_at: last.ended_at, attempt: last.attempt, maxAttempts: last.max_attempts, note };
  }
  const note = last.awaiting_human ? (last.kind === "human_review" && last.review ? `⏳ waiting for review ${last.review}` : "⏳ waiting for you") : exit;
  return { count: list.length, status: last.status, started_at: last.started_at, ended_at: last.ended_at, attempt: last.attempt, maxAttempts: last.max_attempts, note, worker: last.agent?.worker };
}

/** The latest value on each wire, derived from the latest finished activation of its source. */
function wireStates(run: Run, layout: Layout, groups: Map<string, Execution[]>): Map<string, WireState> {
  const kinds = new Map(layout.nodes.map((n) => [n.id, n.node?.kind]));
  const out = new Map<string, WireState>();
  for (const w of layout.wires) {
    const path = w.wire?.path ?? w.label.slice(w.fromPort.length);
    let st: WireState;
    if (w.from === PIPELINE_ID) {
      const args = (run.arguments ?? {}) as Record<string, unknown>;
      st = { kind: "value", active: false, text: valueText(resolvePath(args[w.fromPort], path)) };
    } else {
      const list = groups.get(w.from) ?? [];
      let src: Execution | undefined;
      for (let i = list.length - 1; i >= 0; i--) {
        if (FINISHED.has(list[i].status)) {
          src = list[i];
          break;
        }
      }
      if (!src) st = { kind: "pending", active: false };
      else if (src.status !== "succeeded") st = { kind: "skipped", active: false };
      else {
        const outputs = (src.outputs ?? {}) as Record<string, unknown>;
        const has = w.fromPort in outputs;
        // Branch outputs (an `if`'s, a review's approved/feedback/given_up) are absent when not taken.
        const k = kinds.get(w.from);
        if (!has && (k === "if" || k === "human_review")) st = { kind: "skipped", active: false };
        else st = { kind: "value", active: false, text: valueText(resolvePath(outputs[w.fromPort], path)) };
      }
      const target = groups.get(w.to);
      if (st.kind === "value" && target && target[target.length - 1]?.status === "running") st = { ...st, active: true };
    }
    out.set(w.id, st);
  }
  return out;
}

export function RunGraph({ run, selectedId, now, onSelect, onOpen, focusId }: Props) {
  const legacy = !run.graph;
  const topCount = legacy ? Object.values(run.executions).filter((e) => e.parent === "root").length : 0;
  const graphKey = run.graph ? layoutKey(run.graph) : `legacy:${run.id}:${topCount}`;
  // Nodes whose built-in outputs the user opened (the card grows, so the layout is rebuilt).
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
  const layout = useMemo(() => (run.graph ? buildLayout(run.graph, expanded) : legacyLayout(run)), [graphKey, expandedKey]);
  const groups = useMemo(() => nodeExecutions(run), [run.executions, run.graph]); // eslint-disable-line react-hooks/exhaustive-deps

  const nodeState = useMemo(() => {
    const m = new Map<string, NodeState>();
    for (const n of layout.nodes) if (n.id !== PIPELINE_ID && !n.id.startsWith("@")) m.set(n.id, nodeStateOf(groups.get(n.id)));
    return m;
  }, [layout, groups]);
  const wireState = useMemo(() => wireStates(run, layout, groups), [run, layout, groups]);
  // Double-click opens sub-runs only in graphs that have sub-pipelines; elsewhere it keeps zooming.
  const hasSub = !!run.graph?.nodes.some((n) => n.kind === "pipeline");

  if (layout.nodes.length === 0) {
    return <div className="graph-empty">Nothing here yet.</div>;
  }
  return (
    <>
      {legacy && <div className="callout muted small legacy-note">Recorded with the old graph model — limited view (no ports, loops or activations).</div>}
      <FlowGraph layout={layout} nodeState={nodeState} wireState={wireState} selectedId={selectedId} now={now} onSelect={onSelect} onOpen={hasSub ? onOpen : undefined} onToggleExpand={toggle} focusId={focusId} />
    </>
  );
}
