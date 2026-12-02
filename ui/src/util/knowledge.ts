// Pure helpers of the Knowledge pages (no React/DOM, so `npm test` can run them).
import type { KnowledgeHit, KnowledgeNote, KnowledgeStatus } from "../api/types";

export interface KnowledgeFilters {
  q: string;
  /** Comma/space separated tags the note must all have. */
  tags: string;
  /** active | pending_approval | rejected | archived | superseded | all */
  status: string;
  /** Project pages only: project | global | both. */
  scope: string;
  staleOnly: boolean;
  /** Only notes agents rarely found useful. */
  rareOnly: boolean;
}

export const DEFAULT_FILTERS: KnowledgeFilters = { q: "", tags: "", status: "active", scope: "project", staleOnly: false, rareOnly: false };

export function parseTags(s: string): string[] {
  return s
    .split(/[,\s]+/)
    .map((t) => t.trim().toLowerCase())
    .filter(Boolean);
}

/** Query string for `GET …/knowledge` (global page: no scope). */
export function listQuery(f: KnowledgeFilters, global: boolean): string {
  const p = new URLSearchParams();
  if (f.q.trim()) p.set("q", f.q.trim());
  const tags = parseTags(f.tags);
  if (tags.length) p.set("tags", tags.join(","));
  if (f.status !== "active") p.set("status", f.status);
  if (!global && f.scope !== "project") p.set("scope", f.scope);
  if (f.staleOnly) p.set("stale", "true");
  if (f.rareOnly) p.set("rare", "true");
  const s = p.toString();
  return s ? `?${s}` : "";
}

export interface SnippetPart {
  text: string;
  hit: boolean;
}

/** Split a snippet at its highlight markers (U+27E6 ... U+27E7). */
export function snippetParts(snippet: string): SnippetPart[] {
  const out: SnippetPart[] = [];
  let rest = snippet;
  while (rest.length) {
    const open = rest.indexOf("⟦");
    if (open < 0) {
      out.push({ text: rest, hit: false });
      break;
    }
    if (open > 0) out.push({ text: rest.slice(0, open), hit: false });
    const close = rest.indexOf("⟧", open);
    if (close < 0) {
      out.push({ text: rest.slice(open + 1), hit: false });
      break;
    }
    out.push({ text: rest.slice(open + 1, close), hit: true });
    rest = rest.slice(close + 1);
  }
  return out;
}

export function ageText(days: number): string {
  if (days < 1) return "today";
  if (days === 1) return "1 day old";
  if (days < 60) return `${days} days old`;
  return `${Math.round(days / 30)} months old`;
}

export function authorText(n: Pick<KnowledgeHit | KnowledgeNote, "author">): string {
  const a = n.author;
  if (a.kind === "user") return a.name;
  return a.worker ? `${a.worker}${a.worktree ? `@${a.worktree}` : ""}` : a.name || "agent";
}

export function refsText(r: { files: string[]; commit?: string }): string {
  const files = r.files.length > 3 ? `${r.files.slice(0, 3).join(", ")} +${r.files.length - 3}` : r.files.join(", ");
  const commit = r.commit ? r.commit.slice(0, 8) : "";
  return [files, commit && `@ ${commit}`].filter(Boolean).join(" ");
}

/** "used 3× · irrelevant 1× · wrong 1×" (only what happened), or "" when nobody rated the note. */
export function feedbackText(n: { used?: number; irrelevant?: number; wrong?: number }): string {
  const parts: string[] = [];
  if (n.used) parts.push(`used ${n.used}×`);
  if (n.irrelevant) parts.push(`irrelevant ${n.irrelevant}×`);
  if (n.wrong) parts.push(`wrong ${n.wrong}×`);
  return parts.join(" · ");
}

export function runLink(runId: string): string {
  return `#/runs/${encodeURIComponent(runId)}`;
}

export function statusLabel(s: string): string {
  return s === "pending_approval" ? "pending approval" : s;
}

export function modelLine(st: KnowledgeStatus | null): string {
  if (!st) return "";
  const m = st.model;
  switch (m.state) {
    case "ready":
      return `hybrid search (${m.name})`;
    case "downloading":
      return "full-text search; the embedding model is loading";
    case "unavailable":
      return `full-text search only: the embedding model is unavailable${m.error ? ` (${m.error.split("\n")[0].slice(0, 120)})` : ""}`;
    default:
      return "full-text search; the embedding model has not started";
  }
}

/** Where a note lives in the REST API. */
export function noteBase(projectId: string | null, scope: "project" | "global"): string {
  return scope === "global" || !projectId ? "api/knowledge/global" : `api/projects/${encodeURIComponent(projectId)}/knowledge`;
}
