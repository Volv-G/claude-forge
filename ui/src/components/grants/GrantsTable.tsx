import { useState } from "react";
import { api } from "../../api/client";
import type { Grant } from "../../api/types";
import { useAction } from "../../state/useAction";
import { fmtRelative, fmtTime, useNow } from "../../util/format";
import { PathLabel } from "./PathLabel";
import { countdown, isActive, modeLabel, requesterText, scopeLabel, shownPath, shownRisk, statusText } from "../../util/grants";

/** Active grants with a live countdown and Revoke, or the recent ones (status instead of the countdown). */
export function GrantsTable({ grants, canRevoke, onChanged, ended = false }: { grants: Grant[]; canRevoke: boolean; onChanged: () => void; ended?: boolean }) {
  const [err, setErr] = useState<string | null>(null);
  const { working, run } = useAction(setErr);
  const now = useNow(!ended && grants.length > 0, 1000);
  if (!grants.length) return <div className="muted small">{ended ? "Nothing yet." : "No access is granted right now."}</div>;
  return (
    <>
      {err && <div className="callout error small">{err}</div>}
      <div className="grants-table-wrap">
      <table className="table grants-table">
        <thead>
          <tr>
            <th>Path</th>
            <th>Mode</th>
            <th>Risk</th>
            <th>Scope</th>
            <th>Requester</th>
            <th>{ended ? "Ended" : "Approved"}</th>
            <th>{ended ? "State" : "Expires in"}</th>
            <th />
          </tr>
        </thead>
        <tbody>
          {grants.map((g) => (
            <tr key={g.id}>
              <td className="grant-path-cell" title={g.access.path === shownPath(g) ? g.access.path : `asked as ${g.access.path}`}>
                <PathLabel path={shownPath(g)} />
                <div className="muted tiny">{g.id}</div>
              </td>
              <td>{modeLabel(g)}</td>
              <td>{shownRisk(g)}</td>
              <td>{scopeLabel(g)}</td>
              <td>{requesterText(g.requester)}</td>
              <td className="nowrap" title={fmtTime(ended ? g.ended_at ?? g.decided_at : g.applied_at ?? g.decided_at)}>{fmtRelative(ended ? g.ended_at ?? g.decided_at ?? g.created_at : g.applied_at ?? g.decided_at, now)}</td>
              <td>
                {ended ? (
                  <span title={g.detail}>
                    {statusText(g)}
                    {g.still_accessible && <span className="warn"> · still reachable through other permissions</span>}
                  </span>
                ) : (
                  <>
                    <span className="grant-countdown" title={fmtTime(g.expires_at)}>{countdown(g.expires_at, now)}</span>
                    {g.revoke_requested && <div className="muted tiny">{statusText(g)}</div>}
                  </>
                )}
              </td>
              <td className="row-actions grant-revoke-cell">
                {!ended && canRevoke && isActive(g) && (
                  <button className="btn small danger" disabled={working || !!g.revoke_requested} onClick={() => void run(() => api.revokeGrant(g.id), { confirmText: `Revoke ${g.id}? The helper removes the access.`, after: onChanged })}>
                    Revoke
                  </button>
                )}
              </td>
            </tr>
          ))}
        </tbody>
      </table>
      </div>
    </>
  );
}
