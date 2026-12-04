import { useState } from "react";
import { api } from "../../api/client";
import { modelLabel } from "../../util/models";
import { ModelDialog } from "../ui/ModelDialog";
import type { Project } from "../../api/types";

/** Prime's model and effort, with a picker for users who manage Prime (applies from its next session). */
export function PrimeModel({ p, busy, canManage, onChanged }: { p: Project; busy: boolean; canManage: boolean; onChanged: () => void }) {
  const [open, setOpen] = useState(false);
  const text = modelLabel(p.prime.model, p.prime.effort);
  return (
    <>
      <span className="muted" title="Prime's model and effort; a change applies from its next session">
        {text}
      </span>
      {canManage && !p.archived_at && (
        <>
          {" "}
          <button className="link small" disabled={busy} title={busy ? "Prime is working; stop it first" : "Change Prime's model and effort"} onClick={() => setOpen(true)}>
            change
          </button>
        </>
      )}
      {open && (
        <ModelDialog
          title="Prime's model"
          model={p.prime.model}
          effort={p.prime.effort}
          inherit="Claude Code's default"
          onSave={async (model, effort) => {
            await api.updateProject(p.id, { prime_model: model, prime_effort: effort });
            onChanged();
          }}
          onClose={() => setOpen(false)}
        />
      )}
    </>
  );
}
