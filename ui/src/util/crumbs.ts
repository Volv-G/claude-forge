import { pipelineHref, projectHref } from "./routes.ts";

/** One step of a surface header's breadcrumb. No `href` = plain text (current or no longer linkable). */
export type Crumb = { label: string; href?: string; muted?: boolean; title?: string; back?: boolean };

/** `<Project> › <section>` — the project links to its page; a deleted project is plain muted text. */
export function projectCrumbs(projectId: string, name: string | undefined, deleted: boolean | undefined, section?: { label: string; href: string }): Crumb[] {
  const label = name ?? projectId;
  const project: Crumb = deleted ? { label, muted: true, title: "Project no longer exists" } : { label, href: projectHref(projectId), title: name };
  return section ? [project, { label: section.label, href: section.href }] : [project];
}

/** The back link of a surface without a project: `← <label>`. */
export function backCrumb(label: string, href: string): Crumb[] {
  return [{ label: `← ${label}`, href, back: true }];
}

/**
 * The crumb of a pipeline's definition page: `<Project> › Pipelines › <via[0]> › … ›` (the page's
 * title is the pipeline itself). Each pipeline of the trail links back to its own page, with the
 * trail that led there. `projectId` null: the global library (`Pipelines › …`).
 */
export function pipelineCrumbs(projectId: string | null, name: string | undefined, deleted: boolean | undefined, via: string[]): Crumb[] {
  const head: Crumb[] = projectId ? projectCrumbs(projectId, name, deleted, { label: "Pipelines", href: projectHref(projectId) }) : [{ label: "Pipelines" }];
  return [...head, ...via.map((p, i) => ({ label: p, href: pipelineHref(projectId, p, via.slice(0, i)) }))];
}
