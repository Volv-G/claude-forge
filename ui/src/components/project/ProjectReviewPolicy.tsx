import { useState } from "react";
import { useAction } from "../../state/useAction";
import { api } from "../../api/client";
import type { Project } from "../../api/types";
import { POLICY_LABEL, policySelectValue, projectPolicyPatch } from "../../util/reviews";

/** The project's human review policy (docs/design/human-review.md 7): what review steps of its runs get when no run or backlog sets one. */
export function ProjectReviewPolicy({ p, canManage, onChanged }: { p: Project; canManage: boolean; onChanged: () => void }) {
  const [err, setErr] = useState<string | null>(null);
  const { working, run } = useAction(setErr);
  const value = policySelectValue(p.human_review);
  const tip = "When a human_review step of a pipeline asks a person: a run's or backlog's own setting wins over this one";
  if (!canManage || p.archived_at) {
    return (
      <span className="muted small" title={tip}>
        {p.human_review ? POLICY_LABEL[p.human_review] : "never (default)"}
      </span>
    );
  }
  return (
    <span className="small" title={tip}>
      <select
        aria-label="Human review"
        value={value}
        disabled={working}
        onChange={(e) => void run(() => api.updateProject(p.id, { human_review: projectPolicyPatch(e.target.value) }), { after: onChanged })}
      >
        <option value="inherit">default (never)</option>
        <option value="always">always ask</option>
        <option value="until_waived">ask until waived</option>
        <option value="never">never ask</option>
      </select>
      {err && <span className="err-line small"> {err}</span>}
    </span>
  );
}
