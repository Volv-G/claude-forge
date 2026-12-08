import { useState } from "react";
import { useAuth } from "../../state/auth";
import { useGrants } from "../../state/grants";
import { groupGrants } from "../../util/grants";
import { GrantAudit } from "./GrantAudit";
import { GrantsTable } from "./GrantsTable";
import { PendingGrants } from "./PendingGrants";

/** The project panel's access grants: pending request cards, the project's active grants and a link to the page. */
export function GrantsSection({ projectId }: { projectId: string }) {
  const { can } = useAuth();
  const operator = can("operator");
  const { data, error, reload } = useGrants(operator, projectId);
  const [audit, setAudit] = useState(false);
  if (!operator) return null;
  const groups = groupGrants(data?.grants ?? []);
  // Nothing was ever asked here and no helper exists: stay out of the way.
  if (data && data.grants.length === 0 && !data.helper.paired) return null;
  return (
    <>
      <PendingGrants grants={groups.pending} helper={data?.helper ?? null} onChanged={reload} />
      <div className="pdetail-section">
        <div className="pdetail-h">
          🛡 Access grants
          <div className="spacer" />
          <button className="link small" onClick={() => setAudit((a) => !a)}>
            {audit ? "Hide audit" : "Audit"}
          </button>
          <a className="link small" href="#/grants">
            All grants
          </a>
        </div>
        <div className="muted small">Temporary file access given to this project's agents; approved only in the helper's desktop dialog.</div>
        {error && <div className="callout error small">{error}</div>}
        <GrantsTable grants={groups.active} canRevoke onChanged={reload} />
        {audit && <GrantAudit grants={data?.grants ?? []} project={projectId} />}
      </div>
    </>
  );
}
