import { useState } from "react";
import { api } from "../../api/client";
import type { Grant, GrantRecord } from "../../api/types";
import { usePolling } from "../../state/usePolling";
import { fmtTime } from "../../util/format";
import { PathLabel } from "./PathLabel";
import { AUDIT_EVENTS, auditRows } from "../../util/grants";

/** Forge's grant records (design 8), filterable by project, path and outcome. The authoritative log is on the desktop. */
export function GrantAudit({ grants, project }: { grants: Grant[]; project?: string }) {
  const [records, setRecords] = useState<GrantRecord[] | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const [filter, setFilter] = useState({ project: "", path: "", outcome: "" });
  usePolling(() => api.grantAudit(project ? { project } : {}), { onData: (r) => (setRecords(r.records), setErr(null)), onError: (e) => setErr(e.message), intervalMs: 15000 }, [project]);
  const rows = records ? auditRows(records, grants, filter) : [];
  return (
    <div className="grant-audit">
      <div className="callout small">
        This is Forge's own record, a convenience view. The authoritative audit log is kept on the desktop by the grant helper (open it from the helper's tray menu).
      </div>
      <div className="grant-filters">
        {!project && <input type="text" aria-label="Filter by project" placeholder="project" value={filter.project} onChange={(e) => setFilter({ ...filter, project: e.target.value })} />}
        <input type="text" aria-label="Filter by path" placeholder="path contains…" value={filter.path} onChange={(e) => setFilter({ ...filter, path: e.target.value })} />
        <select aria-label="Filter by outcome" value={filter.outcome} onChange={(e) => setFilter({ ...filter, outcome: e.target.value })}>
          <option value="">any outcome</option>
          {AUDIT_EVENTS.map((e) => (
            <option key={e} value={e}>
              {e.replace(/_/g, " ")}
            </option>
          ))}
        </select>
      </div>
      {err && <div className="callout error">{err}</div>}
      {records === null && !err && <div className="muted pad">Loading…</div>}
      {records && rows.length === 0 && <div className="muted small">No records match.</div>}
      {rows.length > 0 && (
        <table className="table grants-table">
          <thead>
            <tr>
              <th>When</th>
              <th>Request</th>
              <th>Project</th>
              <th>Path</th>
              <th>What happened</th>
            </tr>
          </thead>
          <tbody>
            {rows.map((r, i) => (
              <tr key={`${r.record.at}-${r.record.id ?? "-"}-${i}`}>
                <td className="nowrap">{fmtTime(r.record.at)}</td>
                <td>{r.record.id ?? "–"}</td>
                <td>{r.project ?? "–"}</td>
                <td className="grant-path-cell">{r.path ? <PathLabel path={r.path} /> : "–"}</td>
                <td>{r.text}</td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
    </div>
  );
}
