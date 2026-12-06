// Choosing the Forge project (and worktree) for a workspace folder from the resolve result
// (pure core; the per-folder memory itself lives in VS Code's workspaceState).

import type { ResolveMatch, ProjectSummary, WorktreeRef } from "./types";

/** What a folder is mapped to. `manual`: picked from all projects when nothing matched. */
export interface Choice {
  project: string;
  projectName: string;
  worktree: WorktreeRef | null;
  root: string;
  subdir: string;
  match: ResolveMatch["match"] | "manual";
}

export function fromMatch(m: ResolveMatch): Choice {
  return { project: m.project, projectName: m.project_name, worktree: m.worktree, root: m.root, subdir: m.subdir, match: m.match };
}

export function fromProject(p: ProjectSummary): Choice {
  return { project: p.id, projectName: p.name, worktree: null, root: p.workspace.replace(/\\/g, "/"), subdir: "", match: "manual" };
}

function sameTarget(a: { project: string; worktree: WorktreeRef | null }, b: { project: string; worktree: WorktreeRef | null }): boolean {
  return a.project === b.project && (a.worktree?.id ?? null) === (b.worktree?.id ?? null);
}

export type Decision = { kind: "use"; choice: Choice } | { kind: "choose"; matches: ResolveMatch[] } | { kind: "none" };

/**
 * The mapping of a folder:
 * - a remembered choice that is still among the matches (or a manual pick when nothing matches) stays;
 * - exactly one path match is used; otherwise exactly one `repo_branch` match;
 * - several candidates: the user chooses; none: no project (the user may pick one by hand).
 */
export function decide(matches: ResolveMatch[], remembered?: Choice): Decision {
  if (remembered) {
    const still = matches.find((m) => sameTarget({ project: m.project, worktree: m.worktree }, remembered));
    if (still) return { kind: "use", choice: fromMatch(still) };
    if (remembered.match === "manual" && !matches.some((m) => m.match === "path")) return { kind: "use", choice: remembered };
  }
  const path = matches.filter((m) => m.match === "path");
  if (path.length === 1) return { kind: "use", choice: fromMatch(path[0]) };
  if (path.length === 0) {
    const branch = matches.filter((m) => m.match === "repo_branch");
    if (branch.length === 1) return { kind: "use", choice: fromMatch(branch[0]) };
  }
  if (matches.length === 0) return { kind: "none" };
  return { kind: "choose", matches };
}

const KIND_LABEL: Record<Choice["match"], string> = {
  path: "same folder",
  repo_branch: "same repository and branch",
  repo: "same repository",
  manual: "chosen by hand",
};

/** "Demo · coder/x" */
export function choiceLabel(c: Choice): string {
  return c.worktree ? `${c.projectName} · ${c.worktree.id}` : c.projectName;
}

export interface PickItem {
  label: string;
  description: string;
  detail: string;
  match: ResolveMatch;
}

/** Quick-pick rows for the candidates of a folder. */
export function pickItems(matches: ResolveMatch[]): PickItem[] {
  return matches.map((m) => ({
    label: m.worktree ? `${m.project_name} · ${m.worktree.id}` : m.project_name,
    description: `${m.worktree ? `worktree, branch ${m.worktree.branch}` : "main workspace"} · ${KIND_LABEL[m.match]}`,
    detail: m.subdir ? `${m.root}/${m.subdir}` : m.root,
    match: m,
  }));
}

export function kindLabel(c: Choice): string {
  return KIND_LABEL[c.match];
}
