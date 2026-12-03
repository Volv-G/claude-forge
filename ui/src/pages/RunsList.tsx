import { useEffect, useState } from "react";
import { api } from "../api/client";
import type { ExecStatus, RunSummary } from "../api/types";
import { StatusPill } from "../components/common";
import { useAuth } from "../state/auth";
import { elapsed, fmtCost, fmtRelative, fmtTime, useNow } from "../util/format";
import { navigate } from "../util/nav";

const COUNT_ORDER: ExecStatus[] = ["running", "succeeded", "failed", "pending", "skipped", "cancelled"];

export function RunsList() {
  const { can } = useAuth();
  const canStart = can("operator");
  const [runs, setRuns] = useState<RunSummary[] | null>(null);
  const [projectNames, setProjectNames] = useState<Record<string, string>>({});
  const [error, setError] = useState<string | null>(null);
  const anyRunning = !!runs?.some((r) => r.status === "running");
  const now = useNow(true, anyRunning ? 1000 : 15000);

  useEffect(() => {
    let alive = true;
    const load = () =>
      api
        .runs()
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
      {runs && runs.length === 0 && (
        <div className="empty">
          <p>No runs yet.</p>
          {canStart && (
            <button className="btn primary" onClick={() => navigate("#/runs/new")}>
              Start a run
            </button>
          )}
        </div>
      )}
      {runs && runs.length > 0 && (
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
            {runs.map((r) => (
              <tr key={r.id} onClick={() => navigate(`#/runs/${encodeURIComponent(r.id)}`)} className="clickable">
                <td>
                  <StatusPill status={r.status} paused={r.paused} />
                </td>
                <td>
                  <div className="strong">
                    {r.label || r.pipeline_name}
                    {r.project_id && (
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
                  </div>
                  {r.worktree && (
                    <span className="tag tag-worktree" title={`Ran in worktree ${r.worktree}`}>
                      ⎇ {r.worktree}
                    </span>
                  )}
                  {r.label && <div className="muted small">{r.pipeline_name}</div>}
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
                <td className="num">{fmtCost(r.cost_usd)}</td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
    </div>
  );
}
