import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { api } from "../api/client";
import { ROOT_EXECUTION_ID, type Execution, type ReviewPolicy, type RunReviewInfo, type RunSummary } from "../api/types";
import { RunGraph } from "../components/RunGraph";
import { ExecutionPanel } from "../components/ExecutionPanel";
import { StatusPill } from "../components/common";
import { SurfaceHeader } from "../components/ui/SurfaceHeader";
import { backCrumb, projectCrumbs } from "../util/crumbs";
import { useProjectName } from "../state/projectNames";
import { nodeExecutions } from "../graph/values";
import { useRunStream } from "../state/runState";
import { useRunQuestions } from "../state/runQuestions";
import { useAction } from "../state/useAction";
import { QuestionDialog } from "../components/QuestionDialog";
import { useAuth } from "../state/auth";
import { elapsed, fmtCost, useNow } from "../util/format";
import { nodeOfExec } from "../util/runNode";
import { sourceText } from "../util/library";
import { NodeInspector } from "../graph/PipelineGraphView";
import { PinToggle } from "../components/PinToggle";
import { useScopePins } from "../state/useScopePins";
import { runPin, runRef } from "../util/pins";
import { attemptOfRun, backlogCrumb, backlogOfRun } from "../util/backlog";
import { runCostInclSubRuns, subRunCrumbs, subRunNode, subRunOf } from "../util/subruns";
import { navigate } from "../util/nav";
import { pipelineHref, runHref } from "../util/routes";
import { RunReviewChip } from "../components/Review";
import { execOfReview, openReviewExec, reviewHref } from "../util/reviews";

/** Run controls report failures in a browser alert. */
function alertError(message: string | null) {
  if (message !== null) alert(message);
}

export function RunView({
  runId,
  initialFocus = null,
  initialExec,
  initialMsg = null,
  initialReview = null,
}: {
  runId: string;
  /** Deep link: `?focus=<node>` selects and centres a node (the back action of a sub-run). */
  initialFocus?: string | null;
  /** Deep link: `#/runs/<id>?exec=code%233`. */
  initialExec?: string | null;
  /** Deep link: `&msg=<seq>`, an entry of that execution's log. */
  initialMsg?: number | null;
  /** Deep link: `?review=R3` selects the review step that opened that review. */
  initialReview?: string | null;
}) {
  const { state, loadLogs } = useRunStream(runId);
  const canControl = useAuth().can("operator");
  const run = state.run;
  const projName = useProjectName(run?.project_id);
  // An inner run of a backlog item links back to its backlog (with the attempt it is).
  const inner = run ? backlogOfRun(run) : null;
  const [attempt, setAttempt] = useState<number | null>(null);
  const innerKey = inner ? `${inner.project}/${inner.backlog}/${inner.item}` : "";
  useEffect(() => {
    setAttempt(null);
    if (!inner) return;
    let alive = true;
    api
      .backlog(inner.project, inner.backlog)
      .then((b) => alive && setAttempt(attemptOfRun(b, inner.item, runId)))
      .catch(() => {});
    return () => {
      alive = false;
    };
  }, [innerKey, runId]); // eslint-disable-line react-hooks/exhaustive-deps
  const questions = useRunQuestions(runId, run);
  const { run: runAction } = useAction(alertError);
  const act = (fn: () => Promise<unknown>, confirmText?: string) => runAction(fn, { confirmText, clearError: false });
  const now = useNow(run?.status === "running");
  // Pins go to the run's project (a run without one has nowhere to pin).
  const [pinError, setPinError] = useState<string | null>(null);
  const pins = useScopePins(run?.project_id ? { project: run.project_id } : null, setPinError);
  const canPin = canControl && !!run?.project_id;

  /** Selected graph node (null = the pipeline itself) and the activation picked in it (null = follow the latest). */
  const [selNode, setSelNode] = useState<string | null>(initialFocus ?? nodeOfExec(initialExec));
  const [pick, setPick] = useState<string | null>(initialExec ?? null);
  /** The node the view is centred on until another one is selected. */
  const [focus, setFocus] = useState<string | null>(initialFocus);

  // Sub-runs: the run summaries (sub-runs included) name a sub-run's ancestors in the crumb
  // and add the sub-runs' costs to this run's total.
  const hasSubRuns = !!run && (!!run.parent || Object.values(run.executions).some((e) => e.kind === "subpipeline"));
  const [summaries, setSummaries] = useState<RunSummary[] | null>(null);
  const liveRun = run?.status === "running";
  useEffect(() => {
    if (!hasSubRuns) return;
    let alive = true;
    const load = () =>
      api
        .runs(true)
        .then((rs) => alive && setSummaries(rs))
        .catch(() => {});
    void load();
    const t = liveRun ? setInterval(load, 10000) : undefined;
    return () => {
      alive = false;
      if (t) clearInterval(t);
    };
  }, [runId, hasSubRuns, liveRun]);
  const byId = useMemo(() => new Map((summaries ?? []).map((r) => [r.id, r])), [summaries]);

  // Human review (docs/design/human-review.md 9.4): the policy a review step of this run gets now, whether
  // the pipeline has a step to ask in, and the family's root. Only `GET /api/runs/{id}` computes them, so
  // they are reloaded when the run or one of its review steps changes, and after the policy is set.
  const [reviewInfo, setReviewInfo] = useState<RunReviewInfo | null>(null);
  const [reviewTick, setReviewTick] = useState(0);
  const reviewSig = run
    ? `${run.status}|${run.parked ? 1 : 0}|${Object.values(run.executions)
        .filter((e) => e.kind === "human_review")
        .map((e) => `${e.id}:${e.status}`)
        .join(",")}`
    : "";
  useEffect(() => {
    if (!reviewSig) return;
    let alive = true;
    api
      .run(runId)
      .then((d) => {
        if (alive && d.review_policy && typeof d.review_policy === "object") setReviewInfo({ review_policy: d.review_policy, has_review_step: !!d.has_review_step, root_run: d.root_run || runId });
      })
      .catch(() => {});
    return () => {
      alive = false;
    };
  }, [runId, reviewSig, reviewTick]);
  const setReviewPolicy = (policy: ReviewPolicy | null) => {
    if (!reviewInfo) return;
    void act(async () => {
      await api.setRunReviewPolicy(reviewInfo.root_run, policy);
      setReviewTick((t) => t + 1);
    });
  };

  const groups = useMemo(() => (run ? nodeExecutions(run) : new Map<string, Execution[]>()), [run?.executions, run?.graph]); // eslint-disable-line react-hooks/exhaustive-deps
  const activations = selNode ? (groups.get(selNode) ?? []) : [];
  // A node of the graph that has not run yet (no activations): shown by its config, not the run's details.
  const pendingNode = run && selNode && activations.length === 0 && !pick ? run.graph?.nodes.find((n) => n.id === selNode) : undefined;
  const selected = !run
    ? undefined
    : pendingNode
      ? undefined
      : (activations.find((e) => e.id === pick) ?? activations[activations.length - 1] ?? (pick ? run.executions[pick] : undefined) ?? run.executions[ROOT_EXECUTION_ID] ?? Object.values(run.executions)[0]);

  /** Double-click (or ↗) on a sub-pipeline node: its selected activation's sub-run, else the latest one's. */
  const selectedForOpen = selected;
  const openSubRun = useCallback(
    (nodeId: string) => {
      const list = groups.get(nodeId) ?? [];
      const exec = selectedForOpen && selectedForOpen.node_id === nodeId ? selectedForOpen : list[list.length - 1];
      const child = subRunOf(exec);
      if (child) navigate(runHref(child));
    },
    [groups, selectedForOpen],
  );

  /** Select a node's activation and centre the view on it. */
  const showExec = useCallback((e: Execution) => {
    setSelNode(e.node_id);
    setPick(e.id);
    setFocus(e.node_id);
  }, []);
  // `?review=R3`: select the review step that opened it once the run is there; a review of a sub-run
  // (not among this run's executions) opens that sub-run.
  const reviewLinkDone = useRef(false);
  useEffect(() => {
    if (!initialReview || !run || reviewLinkDone.current) return;
    reviewLinkDone.current = true;
    const e = execOfReview(run.executions, initialReview);
    if (e) return showExec(e);
    if (!run.project_id) return;
    api
      .review(run.project_id, initialReview)
      .then((r) => {
        if (r.run_id !== runId) navigate(reviewHref(r.run_id, r.id));
      })
      .catch(() => {});
  }, [initialReview, run, runId, showExec]);

  // Keep the URL shareable without triggering a route change.
  const selectedExecId = selected?.id;
  const pendingId = pendingNode?.id;
  useEffect(() => {
    const q = new URLSearchParams();
    if (selectedExecId && selectedExecId !== ROOT_EXECUTION_ID) q.set("exec", selectedExecId);
    else if (pendingId) q.set("exec", pendingId);
    if (initialMsg !== null && selectedExecId === initialExec) q.set("msg", String(initialMsg));
    const qs = q.toString();
    const target = `#/runs/${encodeURIComponent(runId)}${qs ? `?${qs}` : ""}`;
    if (window.location.hash !== target) window.history.replaceState(null, "", target);
  }, [runId, selectedExecId, pendingId, initialMsg, initialExec]);

  if (!run) {
    return (
      <div className="page pad">
        {state.error ? <div className="callout error">{state.error}</div> : <div className="muted">Loading run {runId}…</div>}
      </div>
    );
  }

  const running = run.status === "running" && canControl;
  const activationCount = [...groups.values()].reduce((n, l) => n + l.length, 0);
  const cost = runCostInclSubRuns(run, summaries);
  const subNode = run.parent ? subRunNode(run.parent) : null;

  return (
    <div className="runview">
      <SurfaceHeader
        className="run-header"
        crumbs={
          run.project_id
            ? [
                ...projectCrumbs(run.project_id, projName?.name, projName?.deleted, { label: "Runs", href: "#/runs" }),
                ...(inner ? [backlogCrumb(inner, attempt)] : []),
                ...subRunCrumbs(run.parent, byId),
              ]
            : run.parent
              ? [{ label: "Runs", href: "#/runs" }, ...subRunCrumbs(run.parent, byId)]
              : backCrumb("Runs", "#/runs")
        }
        title={subNode ?? (run.label || run.pipeline_name)}
        titleTip={run.label}
        badges={
          <>
            {subNode && (
              <span className="tag" title={`A sub-run: node ${subNode} of its parent run runs the pipeline ${run.pipeline_name}`}>
                sub-run
              </span>
            )}
            {(run.label || subNode) && <span className="muted">{run.pipeline_name}</span>}
            {sourceText(run.pipeline_source) && (
              <span className="tag" title={`The pipeline that ran: ${run.pipeline_source}`}>
                {sourceText(run.pipeline_source)}
              </span>
            )}
            <span className="mono muted small">{run.id}</span>
            {run.created_by && <span className="muted small">by {run.created_by}</span>}
            {run.worktree && (
              <span className="tag tag-worktree" title={`Runs in worktree ${run.worktree}`}>
                ⎇ {run.worktree}
              </span>
            )}
            <StatusPill status={run.status} paused={run.paused} />
            {reviewInfo && (
              <RunReviewChip info={reviewInfo} waiting={openReviewExec(run.executions)} parked={!!run.parked} canControl={canControl && run.status === "running"} onSet={setReviewPolicy} onOpenReview={showExec} />
            )}
            <span className="run-stat" title="Elapsed">
              ⏱ {elapsed(run.created_at, run.ended_at, now)}
            </span>
            <span className="run-stat" title={cost.sub > 0 ? `Agent cost incl. sub-runs (this run ${fmtCost(cost.own)}, sub-runs ${fmtCost(cost.sub)})` : "Agent cost"}>
              {fmtCost(cost.own + cost.sub)}
              {cost.sub > 0 && <span className="muted small"> incl. sub-runs</span>}
            </span>
            <span className="run-stat mono small" title="Workspace">
              {run.workspace}
            </span>
            <span className={`conn ${state.connected ? "on" : "off"}`} title={state.connected ? "Live" : "Disconnected — retrying"}>
              ●
            </span>
          </>
        }
        actions={
          <>
            {canPin && <PinToggle what="run" pinned={runPin(pins.pins, run.id)} onPin={() => void pins.pin(runRef(run.id))} onUnpin={(id) => void pins.unpin(id)} />}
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
          </>
        }
      />
      {run.error && <div className="callout error run-error">{run.error}</div>}
      {pinError && <div className="callout error run-error">{pinError}</div>}

      <QuestionDialog questions={questions} base={{ run: run.id }} canAnswer={canControl} />
      <div className="run-body">
        <div className="graph-pane">
          <div className="graph-toolbar">
            <span className="muted small">
              {run.graph ? `${run.graph.nodes.length} nodes · ${activationCount} activations` : "old graph model"}
            </span>
            <span className="muted small">
              click a node to inspect it · click the background for the run{run.graph?.nodes.some((n) => n.kind === "pipeline") ? " · double-click a sub-pipeline to open its sub-run" : ""}
            </span>
          </div>
          <div className="graph-canvas">
            <RunGraph
              run={run}
              selectedId={selNode}
              now={now}
              focusId={focus}
              onSelect={(id) => {
                // Clicking the selected node again keeps the activation picked in it.
                if (id !== selNode) setPick(null);
                if (id !== focus) setFocus(null);
                setSelNode(id);
              }}
              onOpen={openSubRun}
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
              pinning={run.project_id ? { pins, canPin, focusSeq: selected.id === initialExec ? initialMsg : null } : undefined}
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
                <NodeInspector node={pendingNode} view={run.graph} id={pendingNode.id} onOpenPipeline={(name) => navigate(pipelineHref(run.project_id ?? null, name))} />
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
