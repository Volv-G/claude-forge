import { Icon } from "../Icon";
import { fmtRelative, fmtTime, useNow } from "../../util/format";
import { navigate } from "../../util/nav";
import { StatusPill } from "../common";
import type { RunSummary } from "../../api/types";

/** The project's latest runs. */
export function RunsSection({ runs }: { runs: RunSummary[] }) {
  const anyRunning = runs.some((r) => r.status === "running");
  const now = useNow(true, anyRunning ? 1000 : 15000);
  return (
    <div className="pdetail-section">
      <div className="pdetail-h">
        <Icon name="runs" size={16} /> Runs <span className="muted">{runs.length}</span>
        <div className="spacer" />
        {runs.length > 0 && (
          <button className="link small" onClick={() => navigate("#/runs")}>
            all runs
          </button>
        )}
      </div>
      {runs.length === 0 && <div className="muted small">No runs yet.</div>}
      {runs.slice(0, 15).map((r) => (
        <div key={r.id} className="prun" onClick={() => navigate(`#/runs/${encodeURIComponent(r.id)}`)}>
          <StatusPill status={r.status} paused={r.paused} />
          <span className="prun-name" title={r.label || r.pipeline_name}>
            {r.label || r.pipeline_name}
          </span>
          {r.origin === "prime" && (
            <span className="tag" title="Started by Prime">
              ✦
            </span>
          )}
          <span className="muted tiny prun-time" title={fmtTime(r.created_at)}>
            {fmtRelative(r.created_at, now)}
          </span>
        </div>
      ))}
    </div>
  );
}
