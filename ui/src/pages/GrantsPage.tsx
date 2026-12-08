import { useState } from "react";
import { api } from "../api/client";
import { GrantAudit } from "../components/grants/GrantAudit";
import { GrantsTable } from "../components/grants/GrantsTable";
import { HelperPairing } from "../components/grants/HelperPairing";
import { GrantRequestCard } from "../components/grants/GrantRequestCard";
import { SurfaceHeader } from "../components/ui/SurfaceHeader";
import { useAuth } from "../state/auth";
import { useGrants } from "../state/grants";
import { useAction } from "../state/useAction";
import { fmtTime } from "../util/format";
import { groupGrants } from "../util/grants";
import { backCrumb } from "../util/crumbs";
import "../components/grants/grants.css";

type Tab = "grants" | "audit";

/** Settings → Access grants (docs/design/access-grants.md section 10): pending requests, active and recent grants, the auto-deny list, the audit and the helper pairing. */
export function GrantsPage({ initialTab = "grants" }: { initialTab?: Tab }) {
  const { can } = useAuth();
  const operator = can("operator");
  const admin = can("admin");
  const { data, error, reload } = useGrants(operator);
  const [tab, setTab] = useState<Tab>(initialTab);
  const [err, setErr] = useState<string | null>(null);
  const { working, run } = useAction(setErr);
  const groups = groupGrants(data?.grants ?? []);
  const header = (
    <SurfaceHeader
      crumbs={backCrumb("Projects", "#/projects")}
      icon={<span aria-hidden="true">🛡</span>}
      title="Access grants"
      badges={
        <>
          {groups.active.length > 0 && <span className="tag">{groups.active.length} active</span>}
          {groups.pending.length > 0 && <span className="tag tag-warn">{groups.pending.length} waiting</span>}
        </>
      }
      subtitle="Temporary file and folder access for agents. Agents ask; only the grant helper's desktop dialog approves."
      actions={
        <div className="tabs" role="tablist">
          {(["grants", "audit"] as const).map((t) => (
            <button key={t} role="tab" aria-selected={tab === t} className={`tab ${tab === t ? "active" : ""}`} onClick={() => setTab(t)}>
              {t === "grants" ? "Grants" : "Audit"}
            </button>
          ))}
        </div>
      }
    />
  );
  if (!operator) {
    return (
      <div className="page grants-page">
        {header}
        <div className="callout error">Only operators and admins can see access grants.</div>
      </div>
    );
  }
  const revokeAll = () =>
    run(async () => {
      for (const g of groups.active) if (!g.revoke_requested) await api.revokeGrant(g.id);
    }, { confirmText: `Revoke all ${groups.active.length} active grants? The helper removes the access.`, after: reload });
  return (
    <div className="page grants-page">
      {header}
      {(error || err) && <div className="callout error">{error ?? err}</div>}
      {data === null && !error && <div className="muted pad">Loading…</div>}
      {data && tab === "audit" && <GrantAudit grants={data.grants} />}
      {data && tab === "grants" && (
        <>
          <section className="grants-block">
            <h2>Grant helper</h2>
            <HelperPairing helper={data.helper} canManage={admin} activeCount={groups.active.length} onChanged={reload} />
          </section>
          {groups.pending.length > 0 && (
            <section className="grants-block">
              <h2>Waiting for approval</h2>
              {groups.pending.map((g) => (
                <GrantRequestCard key={g.id} grant={g} helper={data.helper} canDeny={admin} onChanged={reload} />
              ))}
            </section>
          )}
          <section className="grants-block">
            <h2>
              Active
              <div className="spacer" />
              {groups.active.length > 1 && (
                <button className="btn small danger" disabled={working} onClick={() => void revokeAll()}>
                  Revoke all
                </button>
              )}
            </h2>
            <GrantsTable grants={groups.active} canRevoke onChanged={reload} />
          </section>
          {groups.incomplete.length > 0 && (
            <section className="grants-block">
              <h2>Cleanup incomplete</h2>
              <div className="callout small">The access is gone, but some objects need an administrator to finish the cleanup. The helper's tray menu shows the commands.</div>
              <GrantsTable grants={groups.incomplete} canRevoke={false} ended onChanged={reload} />
            </section>
          )}
          <section className="grants-block">
            <h2>Auto-deny list</h2>
            {data.denylist.length === 0 ? (
              <div className="muted small">Empty. A path denied twice within 24 h for a project is refused without asking for a while.</div>
            ) : (
              <>
                <ul className="grant-deny">
                  {data.denylist.map((d) => (
                    <li key={`${d.project ?? ""}|${d.path}`}>
                      <code>{d.path}</code> <span className="muted small">{d.project ? `in ${d.project} ` : ""}until {fmtTime(d.until)}</span>
                    </li>
                  ))}
                </ul>
                {admin && (
                  <button className="btn small" disabled={working} onClick={() => void run(() => api.clearGrantDenylist(), { after: reload })}>
                    Clear
                  </button>
                )}
              </>
            )}
          </section>
          <section className="grants-block">
            <h2>Recent</h2>
            <GrantsTable grants={groups.recent.slice(0, 50)} canRevoke={false} ended onChanged={reload} />
          </section>
        </>
      )}
    </div>
  );
}
