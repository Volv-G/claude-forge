import { useEffect, useMemo, useState } from "react";
import { api } from "../api/client";
import { ROOT_EXECUTION_ID, type Execution, type Run } from "../api/types";
import { RunGraph } from "../components/RunGraph";
import { ExecutionPanel } from "../components/ExecutionPanel";
import { StatusPill } from "../components/common";
import { RunCrumb } from "../components/RunCrumb";
import { nodeExecutions } from "../graph/values";
import { useRunStream } from "../state/runState";
import { useRunQuestions } from "../state/runQuestions";
import { useAction } from "../state/useAction";
import { QuestionDialog } from "../components/QuestionDialog";
import { useAuth } from "../state/auth";
import { elapsed, fmtCost, useNow } from "../util/format";
import { navigate } from "../util/nav";
import { nodeOfExec } from "../util/runNode";
import { NodeInspector } from "../graph/PipelineGraphView";

function totalCost(run: Run): number {
  let c = 0;
  for (const e of Object.values(run.executions)) c += e.agent?.cost_usd ?? 0;
  return c;
}

/** Run controls report failures in a browser alert. */
function alertError(message: string | null) {
  if (message !== null) alert(message);
}

export function RunView({
  runId,
  initialExec,
}: {
  runId: string;
  /** Deep link: `#/runs/<id>?exec=code%233`. */
  initialFocus?: string | null;
  initialExec?: string | null;
}) {
  const { state, loadLogs } = useRunStream(runId);
  const canControl = useAuth().can("operator");
  const run = state.run;
  const questions = useRunQuestions(runId, run);
  const { run: runAction } = useAction(alertError);
  const act = (fn: () => Promise<unknown>, confirmText?: string) => runAction(fn, { confirmText, clearError: false });
  const now = useNow(run?.status === "running");

  /** Selected graph node (null = the pipeline itself) and the activation picked in it (null = follow the latest). */
  const [selNode, setSelNode] = useState<string | null>(nodeOfExec(initialExec));
  const [pick, setPick] = useState<string | null>(initialExec ?? null);

  const groups = useMemo(() => (run ? nodeExecutions(run) : new Map<string, Execution[]>()), [run?.executions, run?.graph]); // eslint-disable-line react-hooks/exhaustive-deps
  const activations = selNode ? (groups.get(selNode) ?? []) : [];
  // A node of the graph that has not run yet (no activations): shown by its config, not the run's details.
  const pendingNode = run && selNode && activations.length === 0 && !pick ? run.graph?.nodes.find((n) => n.id === selNode) : undefined;
  const selected = !run
    ? undefined
    : pendingNode
      ? undefined
      : (activations.find((e) => e.id === pick) ?? activations[activations.length - 1] ?? (pick ? run.executions[pick] : undefined) ?? run.executions[ROOT_EXECUTION_ID] ?? Object.values(run.executions)[0]);

  // Keep the URL shareable without triggering a route change.
  const selectedExecId = selected?.id;
  const pendingId = pendingNode?.id;
  useEffect(() => {
    const q = new URLSearchParams();
    if (selectedExecId && selectedExecId !== ROOT_EXECUTION_ID) q.set("exec", selectedExecId);
    else if (pendingId) q.set("exec", pendingId);
    const qs = q.toString();
    const target = `#/runs/${encodeURIComponent(runId)}${qs ? `?${qs}` : ""}`;
    if (window.location.hash !== target) window.history.replaceState(null, "", target);
  }, [runId, selectedExecId, pendingId]);

  if (!run) {
    return (
      <div className="page pad">
        {state.error ? <div className="callout error">{state.error}</div> : <div className="muted">Loading run {runId}…</div>}
      </div>
    );
  }

  const running = run.status === "running" && canControl;
  const activationCount = [...groups.values()].reduce((n, l) => n + l.length, 0);

  return (
    <div className="runview">
      <div className="run-header">
        {run.project_id ? (
          <div className="run-crumb-row">
            <RunCrumb projectId={run.project_id} last={run.label || run.pipeline_name} />
            {run.worktree && (
              <span className="tag tag-worktree" title={`Runs in worktree ${run.worktree}`}>
                ⎇ {run.worktree}
              </span>
            )}
          </div>
        ) : (
          <button className="btn ghost" onClick={() => navigate("#/runs")}>
            ← Runs
          </button>
        )}
        <div className="run-title">
          <span className="run-name">{run.label || run.pipeline_name}</span>
          {run.label && <span className="muted">{run.pipeline_name}</span>}
          <span className="mono muted small">{run.id}</span>
          {run.created_by && <span className="muted small">by {run.created_by}</span>}
          {run.worktree && !run.project_id && (
            <span className="tag tag-worktree" title={`Runs in worktree ${run.worktree}`}>
              ⎇ {run.worktree}
            </span>
          )}
        </div>
        <StatusPill status={run.status} paused={run.paused} />
        <span className="run-stat" title="Elapsed">
          ⏱ {elapsed(run.created_at, run.ended_at, now)}
        </span>
        <span className="run-stat" title="Agent cost">
          {fmtCost(totalCost(run))}
        </span>
        <span className="run-stat mono small" title="Workspace">
          {run.workspace}
        </span>
        <span className={`conn ${state.connected ? "on" : "off"}`} title={state.connected ? "Live" : "Disconnected — retrying"}>
          ●
        </span>
        <div className="spacer" />
        {running &&
          (run.paused ? (
            <button className="btn" onClick={() => act(() => api.resumeRun(run.id))}>
              ▶ Resume
            </button>
          ) : (
            <button className="btn" onClick={() => act(() => api.pauseRun(run.id))} title="Running nodes finish; no new nodes start">
              ❚❚ Pause
            </button>
          ))}
        {running && (
          <button className="btn danger" onClick={() => act(() => api.cancelRun(run.id), "Cancel this run? Running nodes are killed.")}>
            ✕ Cancel run
          </button>
        )}
      </div>
      {run.error && <div className="callout error run-error">{run.error}</div>}

      <QuestionDialog questions={questions} base={{ run: run.id }} canAnswer={canControl} />
      <div className="run-body">
        <div className="graph-pane">
          <div className="graph-toolbar">
            <span className="muted small">
              {run.graph ? `${run.graph.nodes.length} nodes · ${activationCount} activations` : "old graph model"}
            </span>
            <span className="muted small">click a node to inspect it · click the background for the run</span>
          </div>
          <div className="graph-canvas">
            <RunGraph
              run={run}
              selectedId={selNode}
              now={now}
              onSelect={(id) => {
                setSelNode(id);
                setPick(null);
              }}
            />
          </div>
        </div>
        <div className="side-pane">
          {selected ? (
            <ExecutionPanel
              key={selected.id}
              run={run}
              exec={selected}
              entries={state.logs[selected.id] ?? []}
              loaded={!!state.logsLoaded[selected.id]}
              loadLogs={loadLogs}
              activations={activations}
              onPick={setPick}
              now={now}
              canControl={canControl}
            />
          ) : pendingNode && run.graph ? (
            <div className="panel">
              <div className="panel-head">
                <div className="panel-title">
                  <span className="panel-name">{pendingNode.name}</span>
                  <span className="tag">not run yet</span>
                </div>
              </div>
              <div className="panel-scroll gview-side-inline">
                <NodeInspector node={pendingNode} view={run.graph} id={pendingNode.id} />
              </div>
            </div>
          ) : (
            <div className="muted pad">Select a node.</div>
          )}
        </div>
      </div>
    </div>
  );
}
