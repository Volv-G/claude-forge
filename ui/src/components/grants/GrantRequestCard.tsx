import { useState } from "react";
import { api } from "../../api/client";
import type { Grant, HelperStatus } from "../../api/types";
import { useAction } from "../../state/useAction";
import { fmtRelative, fmtTime, useNow } from "../../util/format";
import { approvalHint, countdown, durationText, modeLabel, requesterText, riskClass, scopeLabel, shownPath, shownRisk } from "../../util/grants";
import { PathLabel } from "./PathLabel";
import "./grants.css";

/**
 * A pending access request (docs/design/access-grants.md 7.7, 10). It shows the same fields as the helper's dialog and
 * can only **deny**: approving happens in the helper's desktop dialog, so there is no approve button here.
 */
export function GrantRequestCard({ grant: g, helper, canDeny, onChanged }: { grant: Grant; helper: HelperStatus | null; canDeny: boolean; onChanged: () => void }) {
  const [err, setErr] = useState<string | null>(null);
  const { working, run } = useAction(setErr);
  const now = useNow(true, 1000);
  const risk = shownRisk(g);
  const hint = approvalHint(helper, now);
  const write = g.access.kind === "fs_write";
  return (
    <div className={`grant-card ${riskClass(risk)}`} role="group" aria-label={`Access request ${g.id}`}>
      <div className="grant-card-head">
        <span className="grant-shield" aria-hidden="true">
          🛡
        </span>
        <span className="strong">
          {g.id}: {write ? "write" : "read"} access requested
        </span>
        {risk !== "normal" && <span className={`tag grant-risk ${riskClass(risk)}`}>{risk}</span>}
        <div className="spacer" />
        <span className="muted small" title={fmtTime(g.created_at)}>
          asked {fmtRelative(g.created_at, now)} · expires in {countdown(g.pending_until, now)}
        </span>
      </div>
      <div className="grant-path">
        <PathLabel path={shownPath(g)} title={g.access.path} />
      </div>
      {g.resolved_path && g.resolved_path !== g.access.path && (
        <div className="muted small">
          asked as <code>{g.access.path}</code>
        </div>
      )}
      <div className="kv-mini">
        <span className="muted">by</span>
        <span>{requesterText(g.requester)}</span>
        <span className="muted">access</span>
        <span>
          {modeLabel(g)}
          {write && <span className="warn"> · includes delete</span>}
        </span>
        <span className="muted">asked for</span>
        <span>
          {durationText(g.ttl_s)} · {scopeLabel(g)}
        </span>
        <span className="muted">reason</span>
        <span className="grant-reason">{g.reason}</span>
      </div>
      {(g.risk_reasons ?? []).length > 0 && (
        <ul className="grant-warnings small">
          {g.risk_reasons!.map((r) => (
            <li key={r}>{r}</li>
          ))}
        </ul>
      )}
      <div className={`small ${hint.canWait ? "muted" : "warn"}`}>{hint.text}</div>
      {g.detail && <div className="callout error small">{g.detail}</div>}
      {err && <div className="callout error small">{err}</div>}
      <div className="grant-actions">
        {canDeny && (
          <button className="btn small danger" disabled={working} onClick={() => void run(() => api.denyGrant(g.id), { after: onChanged })} title="Refuse this request. Only the helper's desktop dialog can approve it.">
            Deny
          </button>
        )}
      </div>
    </div>
  );
}
