/** The hash routes of the app: parsing a location hash into a route, and building hrefs. */
export { agentHref } from "./agents.ts";

export type Section = "overseer" | "runs" | "users" | "knowledge" | "projects";

export type Route =
  | { kind: "users" }
  | { kind: "knowledge"; projectId: string | null }
  | { kind: "newRun"; pipeline: string | null; projectId: string | null }
  | { kind: "run"; runId: string; focus: string | null; exec: string | null }
  | { kind: "page"; projectId: string; pageId: string }
  | { kind: "runs" }
  | { kind: "agent"; projectId: string; name: string; instance: string | null }
  | { kind: "overseer" }
  | { kind: "projects"; projectId: string | null; focusPages: boolean; focusPins: boolean };

export interface ParsedRoute {
  route: Route;
  /** The path part of the hash (no `#`, no query); the page identity for React keys. */
  path: string;
  /** The top-nav entry that is highlighted. */
  section: Section;
}

/** The project's page: its chat and panel. */
export function projectHref(projectId: string): string {
  return `#/projects/${encodeURIComponent(projectId)}`;
}

export function runHref(runId: string): string {
  return `#/runs/${encodeURIComponent(runId)}`;
}

/** The project panel scrolled to its pins. */
export function pinsHref(projectId: string): string {
  return `${projectHref(projectId)}?section=pins`;
}

export function pageHref(projectId: string, pageId: string): string {
  return `${projectHref(projectId)}/pages/${encodeURIComponent(pageId)}`;
}

/** The route of a project's knowledge page (`projectId` null: the global one). */
export function knowledgeHref(projectId?: string | null): string {
  return projectId ? `${projectHref(projectId)}/knowledge` : "#/knowledge";
}

export function parseRoute(hash: string): ParsedRoute {
  const [path, query = ""] = hash.replace(/^#/, "").split("?");
  const params = new URLSearchParams(query);
  const dec = decodeURIComponent;
  const section: Section =
    path === "" || path === "/" || path === "/overseer"
      ? "overseer"
      : path.startsWith("/runs")
        ? "runs"
        : path === "/users"
          ? "users"
          : path === "/knowledge"
            ? "knowledge"
            : "projects";
  const done = (route: Route): ParsedRoute => ({ route, path, section });

  if (path === "/users") return done({ kind: "users" });
  if (path === "/knowledge") return done({ kind: "knowledge", projectId: null });
  const km = path.match(/^\/projects\/([^/]+)\/knowledge$/);
  if (km) return done({ kind: "knowledge", projectId: dec(km[1]) });
  if (path === "/runs/new") return done({ kind: "newRun", pipeline: params.get("pipeline"), projectId: params.get("project") });
  const m = path.match(/^\/runs\/(.+)$/);
  if (m) return done({ kind: "run", runId: dec(m[1]), focus: params.get("focus"), exec: params.get("exec") });
  const pg = path.match(/^\/projects\/([^/]+)\/pages\/([^/]+)$/);
  if (pg) return done({ kind: "page", projectId: dec(pg[1]), pageId: dec(pg[2]) });
  if (path === "/runs") return done({ kind: "runs" });
  const am = path.match(/^\/projects\/([^/]+)\/agents\/([^/]+)$/);
  if (am) return done({ kind: "agent", projectId: dec(am[1]), name: dec(am[2]), instance: params.get("instance") });
  if (section === "overseer") return done({ kind: "overseer" });
  const pm = path.match(/^\/projects\/([^/]+)$/);
  return done({ kind: "projects", projectId: pm ? dec(pm[1]) : null, focusPages: params.get("section") === "pages", focusPins: params.get("section") === "pins" });
}
