import { useCallback, useEffect, useMemo, useState } from "react";
import { api } from "../api/client";
import { ROOT_EXECUTION_ID, type Execution, type Run } from "../api/types";
import { RunGraph } from "../components/RunGraph";
import { ExecutionPanel } from "../components/ExecutionPanel";
import { StatusPill } from "../components/common";
import { useRunStream } from "../state/runState";
import { useAuth } from "../state/auth";
import { ancestry, childrenOf, elapsed, fmtCost, KIND_ICON, navigate, STATUS_ICON, useNow } from "../util/format";

function totalCost(run: Run): number {
  let c = 0;
  for (const e of Object.values(run.executions)) c += e.agent?.cost_usd ?? 0;
  return c;
}

export function RunView({
  runId,
  initialFocus,
  initialExec,
}: {
  runId: string;
  /** Deep link: container to show (`#/runs/<id>?focus=build&exec=build/2/fix`). */
  initialFocus?: string | null;
  initialExec?: string | null;
}) {
  const { state, loadLogs } = useRunStream(runId);
  const canControl = useAuth().can("operator");
  const run = state.run;
  const now = useNow(run?.status === "running");

  const [focusId, setFocusId] = useState<string>(initialFocus || ROOT_EXECUTION_ID);
  /** Selected iteration per loop id; missing → follow the latest iteration. */
  const [iterSel, setIterSel] = useState<Record<string, string>>({});
  const [selectedId, setSelectedId] = useState<string>(initialExec || initialFocus || ROOT_EXECUTION_ID);

  // Keep the URL shareable without triggering a route change.
  useEffect(() => {
    const q = new URLSearchParams();
    if (focusId !== ROOT_EXECUTION_ID) q.set("focus", focusId);
    if (selectedId !== focusId && selectedId !== ROOT_EXECUTION_ID) q.set("exec", selectedId);
    const qs = q.toString();
    const target = `#/runs/${encodeURIComponent(runId)}${qs ? `?${qs}` : ""}`;
    if (window.location.hash !== target) window.history.replaceState(null, "", target);
  }, [runId, focusId, selectedId]);

  const focus = run?.executions[focusId];
  const iterations = useMemo(
    () => (run && focus?.kind === "loop" ? childrenOf(run, focus.id).filter((c) => c.kind === "iteration") : []),
    [run, focus],
  );
  const currentIteration =
    focus?.kind === "loop" ? (iterations.find((i) => i.id === iterSel[focus.id]) ?? iterations[iterations.length - 1]) : undefined;
  const containerId = focus?.kind === "loop" ? currentIteration?.id ?? focus.id : focusId;

  const drill = useCallback((e: Execution) => {
    setFocusId(e.id);
    setSelectedId(e.id);
  }, []);

  if (!run) {
    return (
      <div className="page pad">
        {state.error ? <div className="callout error">{state.error}</div> : <div className="muted">Loading run {runId}…</div>}
      </div>
    );
  }

  const selected = run.executions[selectedId] ?? run.executions[ROOT_EXECUTION_ID] ?? Object.values(run.executions)[0];
  const crumbs = ancestry(run, focusId);
  const running = run.status === "running" && canControl;

  const act = async (fn: () => Promise<unknown>, confirmText?: string) => {
    if (confirmText && !confirm(confirmText)) return;
    try {
      await fn();
    } catch (e) {
      alert((e as Error).message);
    }
  };

  return (
    <div className="runview">
      <div className="run-header">
        <button className="btn ghost" onClick={() => navigate("#/runs")}>
          ← Runs
        </button>
        <div className="run-title">
          <span className="run-name">{run.label || run.pipeline_name}</span>
          {run.label && <span className="muted">{run.pipeline_name}</span>}
          <span className="mono muted small">{run.id}</span>
          {run.created_by && <span className="muted small">by {run.created_by}</span>}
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

      <div className="run-body">
        <div className="graph-pane">
          <div className="graph-toolbar">
            <nav className="crumbs">
              {crumbs.map((c, i) => {
                const last = i === crumbs.length - 1;
                const label = c.kind === "pipeline" ? run.pipeline_name : c.kind === "iteration" ? `iter ${c.node_id}` : c.name;
                const onClick = () => {
                  if (c.kind === "iteration" && c.parent) {
                    setFocusId(c.parent);
                    setIterSel((s) => ({ ...s, [c.parent!]: c.id }));
                  } else {
                    setFocusId(c.id);
                  }
                  setSelectedId(c.id);
                };
                return (
                  <span key={c.id} className="crumb-wrap">
                    {i > 0 && <span className="crumb-sep">›</span>}
                    <button className={`crumb ${last ? "current" : ""}`} onClick={onClick}>
                      {KIND_ICON[c.kind]} {label}
                    </button>
                  </span>
                );
              })}
            </nav>
            {focus?.kind === "loop" && (
              <div className="iterations">
                <span className="muted small">iteration</span>
                {iterations.length === 0 && <span className="muted small">none yet</span>}
                {iterations.map((it) => (
                  <button
                    key={it.id}
                    className={`iter-tab st-${it.status} ${it.id === currentIteration?.id ? "active" : ""}`}
                    title={`${it.name} · ${it.status}`}
                    onClick={() => {
                      setIterSel((s) => ({ ...s, [focus.id]: it.id }));
                      setSelectedId(it.id);
                    }}
                  >
                    {STATUS_ICON[it.status]} {it.node_id}
                  </button>
                ))}
                {iterSel[focus.id] && (
                  <button className="link small" onClick={() => setIterSel((s) => {
                    const n = { ...s };
                    delete n[focus.id];
                    return n;
                  })}>
                    follow latest
                  </button>
                )}
                {focus.loop && (
                  <span className="muted small">
                    max {focus.loop.max_iterations}
                    {focus.loop.until ? ` · until ${focus.loop.until}` : ""}
                  </span>
                )}
              </div>
            )}
          </div>
          <div className="graph-canvas">
            <RunGraph
              run={run}
              containerId={containerId}
              selectedId={selected?.id ?? null}
              now={now}
              onSelect={setSelectedId}
              onDrill={drill}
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
              now={now}
              canControl={canControl}
            />
          ) : (
            <div className="muted pad">Select a node.</div>
          )}
        </div>
      </div>
    </div>
  );
}
