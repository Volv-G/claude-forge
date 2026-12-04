import { projectHref } from "./routes.ts";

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
