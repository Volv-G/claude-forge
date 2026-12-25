import type { WorkspacePlan } from "../api/types";

/** What the human must confirm before the workspace changes (empty: nothing, the change can go ahead). */
export function workspaceConfirmations(plan: WorkspacePlan): string[] {
  const out: string[] = [];
  for (const w of plan.warnings) out.push(w);
  if (plan.worktrees.length > 0) {
    out.push(`Abandon ${plan.worktrees.length} worktree(s) of the old workspace (folders and branches are deleted): ${plan.worktrees.map((w) => `${w.id} (${w.detail})`).join("; ")}`);
  }
  if (plan.shared_with.length > 0) out.push(`This folder is already the workspace of: ${plan.shared_with.join(", ")}`);
  return out;
}

/** The flags the second call sends: only what the plan asked to be confirmed. */
export function workspaceConfirmFlags(plan: WorkspacePlan): { abandon_worktrees?: boolean; allow_shared?: boolean } {
  return { ...(plan.worktrees.length > 0 ? { abandon_worktrees: true } : {}), ...(plan.shared_with.length > 0 ? { allow_shared: true } : {}) };
}

/** Can the user start a change (a non-empty path that differs from the current workspace)? */
export function canCheckWorkspace(input: string, current: string): boolean {
  const t = input.trim();
  return t !== "" && t !== current;
}
