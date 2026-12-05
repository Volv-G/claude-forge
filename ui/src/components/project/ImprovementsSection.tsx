import { useEffect, useState } from "react";
import { api } from "../../api/client";
import type { ReportSummary } from "../../api/types";
import { fmtRelative } from "../../util/format";
import { improvementsHref } from "../../util/improvements";
import { navigate } from "../../util/nav";

/** The project panel's entry to its improvement reports: how many proposals wait for a decision, and a link to the page. */
export function ImprovementsSection({ projectId }: { projectId: string }) {
  const [reports, setReports] = useState<ReportSummary[] | null>(null);
  useEffect(() => {
    let alive = true;
    api.improvements(projectId).then((r) => alive && setReports(r.reports)).catch(() => alive && setReports([]));
    return () => {
      alive = false;
    };
  }, [projectId]);
  const open = (reports ?? []).reduce((n, r) => n + r.open, 0);
  return (
    <div className="pdetail-section">
      <div className="pdetail-h">
        Improvements
        <div className="spacer" />
        <button className="link small" onClick={() => navigate(improvementsHref(projectId))}>
          Open
        </button>
      </div>
      <div className="muted small">
        {reports === null
          ? "Loading…"
          : reports.length === 0
            ? "No analysis yet: the self-improve pipeline proposes changes that save cost and time; only you approve them."
            : `${reports.length} report${reports.length === 1 ? "" : "s"}, the latest ${fmtRelative(reports[0].created_at)}; ${open === 0 ? "nothing waits for a decision" : `${open} proposal${open === 1 ? "" : "s"} waiting for a decision`}.`}
      </div>
    </div>
  );
}
