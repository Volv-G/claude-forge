import { useState } from "react";
import { useAction } from "../../state/useAction";
import { api } from "../../api/client";
import type { Project } from "../../api/types";

/** Prime's mode ("can edit" is the default) with a toggle for users who manage projects. */
export function PrimeEditMode({ p, busy, canManage, onChanged }: { p: Project; busy: boolean; canManage: boolean; onChanged: () => void }) {
  const [err, setErr] = useState<string | null>(null);
  const { working, run } = useAction(setErr);
  const canEdit = p.prime.can_edit !== false;
  const toggle = () => run(() => api.updateProject(p.id, { prime_can_edit: !canEdit }), { after: onChanged });
  return (
    <>
      <span className="muted" title={canEdit ? "Prime may edit files and run commands in the workspace" : "Prime can only read the workspace"}>
        {canEdit ? "can edit" : "read-only"}
      </span>
      {canManage && !p.archived_at && (
        <>
          {" "}
          <button
            className="link small"
            disabled={working || busy}
            title={busy ? "Prime is working; stop it first" : canEdit ? "Make Prime read-only" : "Let Prime edit files and run commands in the workspace"}
            onClick={() => void toggle()}
          >
            {canEdit ? "make read-only" : "allow edits"}
          </button>
        </>
      )}
      {err && <span className="err-line small"> {err}</span>}
    </>
  );
}
