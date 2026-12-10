/** The hash routes of the app: parsing a location hash into a route, and building hrefs. */
export { agentHref } from "./agents.ts";

export type Section = "overseer" | "runs" | "users" | "knowledge" | "library" | "projects" | "grants";

export type Route =
  | { kind: "users" }
  /** Settings → Access grants; `audit`: the audit tab. */
  | { kind: "grants"; audit: boolean }
  /** The helper's pairing code to confirm (`#/grants/pair?code=..&secret=..`, opened by the helper). */
  | { kind: "grantsPair"; code: string; secret: string }
  | { kind: "knowledge"; projectId: string | null; note: string | null }
  | { kind: "newRun"; pipeline: string | null; projectId: string | null }
  /** `review`: `?review=R3` selects the review step that opened that review. */
  | { kind: "run"; runId: string; focus: string | null; exec: string | null; msg: number | null; review: string | null }
  | { kind: "page"; projectId: string; pageId: string }
  /** A pipeline's definition; `projectId` null: the global library. `via`: the pipelines it was opened from, outermost first. */
  | { kind: "pipeline"; projectId: string | null; name: string; via: string[] }
  | { kind: "runs" }
  /** The pipeline library (every scope); `projectId`: as that project sees it; `name`: the entry to show. */
  | { kind: "library"; projectId: string | null; name: string | null }
  | { kind: "agent"; projectId: string; name: string; place: string | null }
  | { kind: "overseer"; msg: number | null }
  | { kind: "backlog"; projectId: string; backlog: string }
  | { kind: "improvements"; projectId: string | null; report: string | null }
  | { kind: "projects"; projectId: string | null; focusPages: boolean; focusPins: boolean; msg: number | null };

export interface ParsedRoute {
  route: Route;
  /** The path part of the hash (no `#`, no query); the page identity for React keys. */
  path: string;
  /** The top-nav entry that is highlighted. */
  section: Section;
}

/** The project's page: its chat and panel. */
export function backlogHref(projectId: string, backlog: string): string {
  return `${projectHref(projectId)}/backlogs/${encodeURIComponent(backlog)}`;
}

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

/**
 * A pipeline's definition page (`projectId` null: the global library). `via` is the trail of
 * pipelines it was opened from (outermost first), kept in `?via=a,b`.
 */
export function pipelineHref(projectId: string | null, name: string, via: string[] = []): string {
  const base = projectId ? `${projectHref(projectId)}/pipelines/${encodeURIComponent(name)}` : `#/pipelines/${encodeURIComponent(name)}`;
  return via.length ? `${base}?via=${via.map(encodeURIComponent).join(",")}` : base;
}

/** Opening the sub-pipeline `inner` from the definition of `current` (itself reached through `via`): the trail grows by `current`. */
export function subPipelineHref(projectId: string | null, via: string[], current: string, inner: string): string {
  return pipelineHref(projectId, inner, [...via, current]);
}

/** The route of a project's knowledge page (`projectId` null: the global one). */
export function knowledgeHref(projectId?: string | null, note?: string | null): string {
  const base = projectId ? `${projectHref(projectId)}/knowledge` : "#/knowledge";
  return note ? `${base}?note=${encodeURIComponent(note)}` : base;
}

/** A hash whose `?` (and the query's `=` / `&`) arrived percent-encoded, as some clients that open
 *  links (editors) write fragments: `#/projects/x%3Fmsg%3D5` works like `#/projects/x?msg=5`. The
 *  path keeps its own encoding (`%2F` in ids). */
function unencodedHash(hash: string): string {
  const at = hash.search(/%3F/i);
  if (hash.includes("?") || at < 0) return hash;
  try {
    return `${hash.slice(0, at)}?${decodeURIComponent(hash.slice(at + 3))}`;
  } catch {
    return hash;
  }
}

export function parseRoute(hash: string): ParsedRoute {
  const [path, query = ""] = unencodedHash(hash).replace(/^#/, "").split("?");
  const params = new URLSearchParams(query);
  const dec = decodeURIComponent;
  const section: Section =
    path === "" || path === "/" || path === "/overseer" || path === "/overseer/improvements"
      ? "overseer"
      : path.startsWith("/runs")
        ? "runs"
        : path === "/users"
          ? "users"
          : path === "/grants" || path === "/grants/pair"
            ? "grants"
            : path === "/knowledge"
            ? "knowledge"
            : path === "/library"
              ? "library"
              : "projects";
  /** `?msg=<seq>`: a chat message or log entry to scroll to. */
  const msgParam = Number(params.get("msg"));
  const msg = Number.isInteger(msgParam) && msgParam > 0 ? msgParam : null;
  const done = (route: Route): ParsedRoute => ({ route, path, section });

  if (path === "/users") return done({ kind: "users" });
  if (path === "/grants") return done({ kind: "grants", audit: params.get("tab") === "audit" });
  if (path === "/grants/pair") return done({ kind: "grantsPair", code: params.get("code") ?? "", secret: params.get("secret") ?? "" });
  if (path === "/knowledge") return done({ kind: "knowledge", projectId: null, note: params.get("note") });
  const km = path.match(/^\/projects\/([^/]+)\/knowledge$/);
  if (km) return done({ kind: "knowledge", projectId: dec(km[1]), note: params.get("note") });
  if (path === "/runs/new") return done({ kind: "newRun", pipeline: params.get("pipeline"), projectId: params.get("project") });
  const m = path.match(/^\/runs\/(.+)$/);
  if (m) return done({ kind: "run", runId: dec(m[1]), focus: params.get("focus"), exec: params.get("exec"), msg, review: params.get("review") });
  // A run under its project (`#/projects/<p>/runs/<run>`), as some links write it: the same run page.
  const pr = path.match(/^\/projects\/[^/]+\/runs\/([^/]+)$/);
  if (pr) return { route: { kind: "run", runId: dec(pr[1]), focus: params.get("focus"), exec: params.get("exec"), msg, review: params.get("review") }, path, section: "runs" };
  if (path === "/overseer/improvements") return done({ kind: "improvements", projectId: null, report: params.get("report") });
  const im = path.match(/^\/projects\/([^/]+)\/improvements$/);
  if (im) return done({ kind: "improvements", projectId: dec(im[1]), report: params.get("report") });
  const bl = path.match(/^\/projects\/([^/]+)\/backlogs\/([^/]+)$/);
  if (bl) return done({ kind: "backlog", projectId: dec(bl[1]), backlog: dec(bl[2]) });
  const pg = path.match(/^\/projects\/([^/]+)\/pages\/([^/]+)$/);
  if (pg) return done({ kind: "page", projectId: dec(pg[1]), pageId: dec(pg[2]) });
  const via = (params.get("via") ?? "").split(",").filter((v) => v !== "");
  const gp = path.match(/^\/pipelines\/([^/]+)$/);
  if (gp) return done({ kind: "pipeline", projectId: null, name: dec(gp[1]), via });
  const pp = path.match(/^\/projects\/([^/]+)\/pipelines\/([^/]+)$/);
  if (pp) return done({ kind: "pipeline", projectId: dec(pp[1]), name: dec(pp[2]), via });
  if (path === "/runs") return done({ kind: "runs" });
  if (path === "/library") return done({ kind: "library", projectId: params.get("project"), name: params.get("name") });
  const am = path.match(/^\/projects\/([^/]+)\/agents\/([^/]+)$/);
  if (am) return done({ kind: "agent", projectId: dec(am[1]), name: dec(am[2]), place: params.get("place") ?? params.get("instance") });
  if (section === "overseer") return done({ kind: "overseer", msg });
  const pm = path.match(/^\/projects\/([^/]+)$/);
  return done({ kind: "projects", projectId: pm ? dec(pm[1]) : null, focusPages: params.get("section") === "pages", focusPins: params.get("section") === "pins", msg });
}

/** The link to one message of a chat: a project's (`chatId` its id) or the overseer's (`_overseer`). */
export function chatMsgHref(chatId: string, seq: number): string {
  return chatId === "_overseer" ? `#/overseer?msg=${seq}` : `${projectHref(chatId)}?msg=${seq}`;
}

/** The link to one entry of an execution's log. */
export function logMsgHref(runId: string, execId: string, seq: number): string {
  return `${runHref(runId)}?exec=${encodeURIComponent(execId)}&msg=${seq}`;
}

/** The pipeline library page; `projectId`: as that project sees it; `name`: an entry to open. */
export function libraryHref(projectId?: string | null, name?: string | null): string {
  const q = new URLSearchParams();
  if (projectId) q.set("project", projectId);
  if (name) q.set("name", name);
  const qs = q.toString();
  return qs ? `#/library?${qs}` : "#/library";
}
