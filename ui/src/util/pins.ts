/** Pure helpers of the pins UI: detecting what a pasted ref is, labels, links and row text (docs/design/pins.md). */
import type { PinKind, PinView } from "../api/types";

export interface DetectedRef {
  kind: PinKind;
  /** What the user sees before saving ("GitHub pull request", "run"). */
  label: string;
}

const GITHUB = /^https?:\/\/(?:www\.)?github\.com\/([^/\s]+)\/([^/\s#?]+)(\/[^\s?#]*)?/i;

/** Guess what a pasted ref will become (the server decides for real; this is the preview). */
export function detectPinRef(text: string): DetectedRef | null {
  const t = text.trim();
  if (!t) return null;
  if (/^https?:\/\//i.test(t)) {
    const frag = t.split("#")[1] ?? "";
    if (/^\/(projects|runs)\//.test(frag) || frag === "/overseer" || frag.startsWith("/overseer?") || frag.startsWith("/knowledge?")) return detectForgeRoute(frag);
    const gh = GITHUB.exec(t);
    if (!gh) return { kind: "url", label: "link" };
    const rest = (gh[3] ?? "").split("/").filter(Boolean);
    const [a, b] = rest;
    const entity =
      a === "issues" && /^\d+$/.test(b ?? "")
        ? "GitHub issue"
        : a === "pull" && rest[2] === "commits" && rest[3]
          ? "GitHub commit"
          : a === "pull" && /^\d+$/.test(b ?? "")
            ? "GitHub pull request"
            : a === "commit"
              ? "GitHub commit"
              : a === "discussions" && /^\d+$/.test(b ?? "")
                ? "GitHub discussion"
                : a === "blob"
                  ? "GitHub file"
                  : a === "tree"
                    ? "GitHub folder"
                    : a === "releases" && b === "tag"
                      ? "GitHub release"
                      : "GitHub repository";
    return { kind: "github", label: entity };
  }
  if (t.startsWith("#/")) return detectForgeRoute(t.slice(1));
  if (/^run:\S+$/.test(t)) return { kind: "run", label: "run" };
  if (/^page:\S+$/.test(t)) return { kind: "page", label: "page" };
  if (/^note:\S+$/.test(t)) return { kind: "note", label: "knowledge note" };
  if (/^question:\S+$/.test(t)) return { kind: "question", label: "question" };
  if (/^file:\S+$/.test(t)) return { kind: "file", label: "file in the workspace" };
  if (/^exec:\S+\/\S+$/.test(t)) return { kind: "execution", label: "execution" };
  if (/^log:\S+\/\S+#\d+$/.test(t)) return { kind: "log_entry", label: "log entry" };
  return null;
}

function detectForgeRoute(route: string): DetectedRef | null {
  const [path, query = ""] = route.split("?");
  const q = new URLSearchParams(query);
  if (/^\/projects\/[^/]+$/.test(path) && q.has("msg")) return { kind: "chat_message", label: "chat message" };
  if (path === "/overseer" && q.has("msg")) return { kind: "chat_message", label: "overseer chat message" };
  if (/^\/projects\/[^/]+\/pages\/[^/]+$/.test(path)) return { kind: "page", label: "page" };
  if (/^(\/projects\/[^/]+)?\/knowledge$/.test(path) && q.has("note")) return { kind: "note", label: "knowledge note" };
  const run = /^\/runs\/[^/]+$/.test(path);
  if (run && q.has("exec") && q.has("msg")) return { kind: "log_entry", label: "log entry" };
  if (run && q.has("exec")) return { kind: "execution", label: "execution" };
  if (run) return { kind: "run", label: "run" };
  return null;
}

/** "a, b ,, c" -> ["a", "b", "c"]. */
export function parseLabels(text: string): string[] {
  return text
    .split(",")
    .map((s) => s.trim())
    .filter(Boolean);
}

/** Only hash routes and http(s) URLs become links (a pin never renders `javascript:`). */
/** A screenshot pin's href: its image below the API (docs/screenshots.md). */
export function isShotHref(href: string): boolean {
  return /^api\/((runs|projects)\/[^/?#]+|overseer)\/screenshots\/[0-9a-f-]{36}\.png$/.test(href);
}

export function safeHref(href: string): string | null {
  return href.startsWith("#/") || /^https?:\/\//i.test(href) || isShotHref(href) ? href : null;
}

export const isExternal = (href: string) => /^https?:\/\//i.test(href);

/** The link to copy: external ones as they are, internal ones below the current page's URL. */
export function absoluteLink(href: string, base: { origin: string; pathname: string }): string {
  return isExternal(href) ? href : `${base.origin}${base.pathname}${href}`;
}

export interface Chip {
  text: string;
  /** `st-*` class suffix (or "muted"). */
  tone: string;
}

/** The state chip of a row: GitHub state, run/execution status, or "missing". */
export function pinChip(p: PinView): Chip | null {
  if (p.missing) return { text: "missing", tone: "muted" };
  const t = p.target;
  if (t.kind === "github") {
    const s = p.meta?.state;
    return s ? { text: s, tone: s === "open" ? "running" : s === "merged" ? "succeeded" : "muted" } : null;
  }
  if ((t.kind === "run" || t.kind === "execution") && p.resolved.status) return { text: p.resolved.status, tone: p.resolved.status };
  if (t.kind === "question" && p.resolved.status) return { text: p.resolved.status, tone: p.resolved.status === "open" ? "running" : "muted" };
  return null;
}

/** The kind of a pin in words, with the facts that tell similar pins apart. */
export function pinKindText(p: PinView): string {
  const t = p.target;
  const r = p.resolved;
  switch (t.kind) {
    case "github":
      return `${t.entity === "pr" ? "PR" : t.entity} · ${t.owner}/${t.repo}`;
    case "url":
      try {
        return new URL(t.url).hostname;
      } catch {
        return "link";
      }
    case "chat_message":
      return r.author ? `message by ${r.author}` : "message";
    case "run":
      return r.pipeline ? `run · ${r.pipeline}${r.label ? ` / ${r.label}` : ""}` : "run";
    case "execution":
      return r.node ? `execution · ${r.node}${r.worker ? ` · ${r.worker}` : ""}` : "execution";
    case "page":
      return "page";
    case "note":
      return t.scope === "global" ? "global note" : "note";
    case "file":
      return "file · copy its path";
    case "question":
      return "question";
    case "screenshot":
      return r.width && r.height ? `screenshot · ${r.width}×${r.height}${r.by ? ` · ${r.by}` : ""}` : "screenshot";
    case "log_entry":
      return r.node ? `log entry · ${r.node}${r.worker ? ` · ${r.worker}` : ""}` : "log entry";
  }
}

/** A glyph for the kind. */
export function pinGlyph(kind: PinKind): string {
  return { chat_message: "💬", github: "⎇", url: "🔗", run: "▶", execution: "▣", log_entry: "≡", page: "▤", note: "✎", file: "🗎", question: "?", screenshot: "📷" }[kind];
}

/** Move `id` one place up (-1) or down (+1) in display order: its new position, or null at the end. */
export function movedPosition(ids: string[], id: string, delta: -1 | 1): number | null {
  const i = ids.indexOf(id);
  const j = i + delta;
  return i < 0 || j < 0 || j >= ids.length ? null : j;
}

/** The labels used by pins, most common first (for the filter). */
export function labelCounts(pins: PinView[]): [string, number][] {
  const m = new Map<string, number>();
  for (const p of pins) for (const l of p.labels) m.set(l, (m.get(l) ?? 0) + 1);
  return [...m].sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0]));
}

/** Pins that carry `label` (all when null). */
export function filterByLabel(pins: PinView[], label: string | null): PinView[] {
  return label ? pins.filter((p) => p.labels.includes(label)) : pins;
}

/** How many pins before the label filter shows. */
export const FILTER_FROM = 8;

/** Fired after something pinned or unpinned a thing outside the pins section (chat, run view), so lists reload. */
export const PINS_CHANGED = "forge-pins-changed";
export function announcePinsChanged(): void {
  window.dispatchEvent(new Event(PINS_CHANGED));
}

/** The pin of a run, if there is one. */
export function runPin(pins: PinView[], runId: string): PinView | null {
  return pins.find((p) => p.target.kind === "run" && p.target.run_id === runId) ?? null;
}

/** The pin of an execution, if there is one. */
export function execPin(pins: PinView[], runId: string, execId: string): PinView | null {
  return pins.find((p) => p.target.kind === "execution" && p.target.run_id === runId && p.target.exec_id === execId) ?? null;
}

/** The pins of entries of one execution's log, by seq. */
export function logPins(pins: PinView[], runId: string, execId: string): Map<number, PinView> {
  const m = new Map<number, PinView>();
  for (const p of pins) {
    const t = p.target;
    if (t.kind === "log_entry" && t.run_id === runId && t.exec_id === execId && !p.missing) m.set(t.seq, p);
  }
  return m;
}

/** The refs the server accepts from users for runs, executions and log entries. */
export const runRef = (runId: string) => `run:${runId}`;
export const execRef = (runId: string, execId: string) => `exec:${runId}/${execId}`;
export const logRef = (runId: string, execId: string, seq: number) => `log:${runId}/${execId}#${seq}`;
