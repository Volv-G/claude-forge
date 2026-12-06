import { Fragment, useEffect, useMemo, useState, type ReactNode } from "react";
import { api } from "../api/client";
import type { ExecStatus, RunSummary } from "../api/types";
import { StatusPill } from "../components/common";
import { useAuth } from "../state/auth";
import { elapsed, fmtCost, fmtRelative, fmtTime, useNow } from "../util/format";
import { navigate } from "../util/nav";
import { groupRuns, subRunNode, subRunsLabel } from "../util/subruns";

const COUNT_ORDER: ExecStatus[] = ["running", "succeeded", "failed", "pending", "skipped", "cancelled"];

export function RunsList() {
  const { can } = useAuth();
  const canStart = can("operator");
  const [runs, setRuns] = useState<RunSummary[] | null>(null);
  const [projectNames, setProjectNames] = useState<Record<string, string>>({});
  const [error, setError] = useState<string | null>(null);
  const anyRunning = !!runs?.some((r) => r.status === "running");
  const now = useNow(true, anyRunning ? 1000 : 15000);
  // Sub-runs are listed under their parent run, folded by default.
  const groups = useMemo(() => (runs ? groupRuns(runs) : []), [runs]);
  const [open, setOpen] = useState<ReadonlySet<string>>(new Set());
  const toggle = (id: string) =>
    setOpen((old) => {
      const n = new Set(old);
      if (!n.delete(id)) n.add(id);
      return n;
    });

  useEffect(() => {
    let alive = true;
    const load = () =>
      api
        .runs(true)
        .then((r) => {
          if (!alive) return;
          setRuns(r);
          setError(null);
        })
        .catch((e) => alive && setError((e as Error).message));
    void load();
    api
      .projects()
      .then((ps) => alive && setProjectNames(Object.fromEntries(ps.map((p) => [p.id, p.name]))))
      .catch(() => {});
    const t = setInterval(load, 3000);
    return () => {
      alive = false;
      clearInterval(t);
    };
  }, []);

  return (
    <div className="page">
      <div className="page-head">
        <h1>Runs</h1>
        <div className="spacer" />
        {canStart && (
          <button className="btn primary" onClick={() => navigate("#/runs/new")}>
            + New run
          </button>
        )}
      </div>
      {error && <div className="callout error">Can't reach the Forge server: {error}</div>}
      {runs === null && !error && <div className="muted pad">Loading…</div>}
      {runs && groups.length === 0 && (
        <div className="empty">
          <p>No runs yet.</p>
          {canStart && (
            <button className="btn primary" onClick={() => navigate("#/runs/new")}>
              Start a run
            </button>
          )}
        </div>
      )}
      {groups.length > 0 && (
        <table className="table runs-table">
          <thead>
            <tr>
              <th>Status</th>
              <th>Pipeline</th>
              <th>Run id</th>
              <th>By</th>
              <th>Created</th>
              <th>Duration</th>
              <th>Nodes</th>
              <th className="num">Cost</th>
            </tr>
          </thead>
          <tbody>
            {groups.map((g) => (
              <Fragment key={g.run.id}>
                <RunRow
                  r={g.run}
                  depth={0}
                  now={now}
                  projectNames={projectNames}
                  cost={g.cost}
                  inclSubRuns={g.subRuns.length > 0}
                  chip={
                    g.direct > 0 && (
                      <button
                        className={`tag subrun-chip ${open.has(g.run.id) ? "open" : ""}`}
                        aria-expanded={open.has(g.run.id)}
                        title={open.has(g.run.id) ? "Hide the sub-runs" : "Show the sub-runs (runs its sub-pipeline nodes started)"}
                        onClick={(e) => {
                          e.stopPropagation();
                          toggle(g.run.id);
                        }}
                      >
                        {open.has(g.run.id) ? "▾" : "▸"} {subRunsLabel(g.direct)}
                      </button>
                    )
                  }
                />
                {open.has(g.run.id) && g.subRuns.map((c) => <RunRow key={c.run.id} r={c.run} depth={c.depth} now={now} projectNames={projectNames} cost={c.run.cost_usd} inclSubRuns={false} />)}
              </Fragment>
            ))}
          </tbody>
        </table>
      )}
    </div>
  );
}

function RunRow({
  r,
  depth,
  now,
  projectNames,
  cost,
  inclSubRuns,
  chip,
}: {
  r: RunSummary;
  /** 0 for a top-level run, 1+ for its sub-runs (indented). */
  depth: number;
  now: number;
  projectNames: Record<string, string>;
  cost: number;
  inclSubRuns: boolean;
  chip?: ReactNode;
}) {
  return (
    <tr onClick={() => navigate(`#/runs/${encodeURIComponent(r.id)}`)} className={`clickable ${depth > 0 ? "subrun-row" : ""}`}>
      <td>
        <StatusPill status={r.status} paused={r.paused} />
      </td>
      <td style={depth > 0 ? { paddingLeft: 10 + depth * 18 } : undefined}>
        <div className="strong">
          {depth > 0 && <span className="muted">↳ </span>}
          {depth > 0 && r.parent ? `${subRunNode(r.parent)} (sub-run)` : r.label || r.pipeline_name}
          {depth === 0 && r.project_id && (
            <a
              className="tag tag-project"
              href={`#/projects/${encodeURIComponent(r.project_id)}`}
              onClick={(e) => e.stopPropagation()}
              title={r.origin === "prime" ? "Started by Prime" : "Project"}
            >
              {r.origin === "prime" ? "✦ " : ""}
              {projectNames[r.project_id] ?? r.project_id}
            </a>
          )}
          {chip}
          {r.usage_held && (
            <span className="tag tag-usage" title="An agent node waits for the Claude usage limit to reset">
              usage limit
            </span>
          )}
        </div>
        {depth === 0 && r.worktree && (
          <span className="tag tag-worktree" title={`Ran in worktree ${r.worktree}`}>
            ⎇ {r.worktree}
          </span>
        )}
        {(r.label || depth > 0) && <div className="muted small">{r.pipeline_name}</div>}
        {r.error && (
          <div className="err-line small" title={r.error}>
            {r.error}
          </div>
        )}
      </td>
      <td className="mono small muted">{r.id}</td>
      <td className="small">{r.created_by ?? <span className="muted">–</span>}</td>
      <td title={fmtTime(r.created_at)}>{fmtRelative(r.created_at, now)}</td>
      <td>{elapsed(r.created_at, r.ended_at, now)}</td>
      <td>
        <span className="counts">
          {COUNT_ORDER.filter((s) => r.counts[s]).map((s) => (
            <span key={s} className={`count st-${s}`} title={s}>
              {r.counts[s]} {s}
            </span>
          ))}
        </span>
      </td>
      <td className="num" title={inclSubRuns ? `This run ${fmtCost(r.cost_usd)}, with its sub-runs ${fmtCost(cost)}` : undefined}>
        {fmtCost(cost)}
        {inclSubRuns && <div className="muted small">incl. sub-runs</div>}
      </td>
    </tr>
  );
}
