import type { ProjectSummary } from "../api/types";

/**
 * The rows of the Projects panel: active projects, then archived ones, each in the server's order (oldest first).
 * Every project is a row of its own, keyed by id: several projects may share one workspace folder.
 */
export function projectListSections(projects: ProjectSummary[] | null): { active: ProjectSummary[] | null; archived: ProjectSummary[] } {
  if (!projects) return { active: null, archived: [] };
  return { active: projects.filter((p) => !p.archived_at), archived: projects.filter((p) => p.archived_at) };
}
