import type { Backlog, BacklogDerivedState, BacklogItem, BacklogItemAction, BacklogPlace, BacklogWork, FailurePolicy, ItemStatus, MergePolicy } from "../api/types";
import { backlogHref } from "./routes.ts";

export { backlogHref };

/** The order items start in: priority (lower first), then position, then id. */
export function startOrder(items: BacklogItem[]): BacklogItem[] {
  return [...items].sort((a, b) => a.priority - b.priority || a.position - b.position || a.id.localeCompare(b.id));
}

export const STATUS_LABEL: Record<ItemStatus, string> = {
  queued: "queued",
  blocked: "blocked",
  running: "running",
  waiting_for_human: "waiting for you",
  succeeded: "done",
  failed: "failed",
  skipped: "skipped",
  cancelled: "cancelled",
  merging: "merging",
  merge_conflict: "merge conflict",
};

/** The `st-*` class (colour) of an item status. */
export function statusTone(s: ItemStatus): string {
  switch (s) {
    case "running":
    case "merging":
      return "st-running";
    case "succeeded":
      return "st-succeeded";
    case "failed":
    case "merge_conflict":
      return "st-failed";
    case "skipped":
      return "st-skipped";
    case "cancelled":
      return "st-cancelled";
    case "waiting_for_human":
      return "st-paused";
    default:
      return "st-pending";
  }
}

const STATE_LABEL: Record<BacklogDerivedState, string> = { active: "active", paused: "paused", stopped: "stopped", idle: "idle", done: "done" };
export const stateLabel = (s: BacklogDerivedState | undefined): string => STATE_LABEL[s ?? "active"] ?? String(s);

export function stateTone(s: BacklogDerivedState | undefined): string {
  switch (s) {
    case "active":
      return "st-running";
    case "paused":
      return "st-paused";
    case "stopped":
      return "st-cancelled";
    case "done":
      return "st-succeeded";
    default:
      return "st-pending";
  }
}

export interface ItemGroup {
  key: string;
  label: string;
  items: BacklogItem[];
}

const GROUPS: { key: string; label: string; has: (i: BacklogItem) => boolean }[] = [
  { key: "running", label: "Running", has: (i) => i.status === "running" || i.status === "merging" },
  { key: "waiting", label: "Waiting for you", has: (i) => i.status === "waiting_for_human" || i.status === "merge_conflict" },
  { key: "ready", label: "Ready", has: (i) => i.status === "queued" && i.ready !== false },
  { key: "blocked", label: "Blocked", has: (i) => i.status === "blocked" },
  { key: "queued", label: "Queued", has: (i) => i.status === "queued" && i.ready === false },
  { key: "done", label: "Done", has: (i) => i.status === "succeeded" },
  { key: "ended", label: "Failed, skipped, cancelled", has: (i) => i.status === "failed" || i.status === "skipped" || i.status === "cancelled" },
];

/** The items grouped for the list tab, in the order of the design; empty groups are left out. */
export function groupItems(items: BacklogItem[]): ItemGroup[] {
  const ordered = startOrder(items);
  return GROUPS.map((g) => ({ key: g.key, label: g.label, items: ordered.filter(g.has) })).filter((g) => g.items.length > 0);
}

export interface Progress {
  total: number;
  done: number;
  running: number;
  waiting: number;
  queued: number;
  ended: number;
}

/** Counts by status (as the list of backlogs has them, or from the items) as the parts of the progress bar. */
export function progressOf(counts: Record<string, number>): Progress {
  const n = (...keys: string[]) => keys.reduce((s, k) => s + (counts[k] ?? 0), 0);
  const total = Object.values(counts).reduce((s, v) => s + v, 0);
  return { total, done: n("succeeded"), running: n("running", "merging"), waiting: n("waiting_for_human", "merge_conflict"), queued: n("queued", "blocked"), ended: n("failed", "skipped", "cancelled") };
}

export function countsOf(items: BacklogItem[]): Record<string, number> {
  const counts: Record<string, number> = {};
  for (const i of items) counts[i.status] = (counts[i.status] ?? 0) + 1;
  return counts;
}

/** `3 of 8 done · 2 running · 1 waiting for you`. */
export function progressText(p: Progress): string {
  const parts = [`${p.done} of ${p.total} done`];
  if (p.running) parts.push(`${p.running} running`);
  if (p.waiting) parts.push(`${p.waiting} waiting for you`);
  if (p.ended) parts.push(`${p.ended} failed or skipped`);
  return parts.join(" · ");
}

export const hasWorktree = (i: BacklogItem): boolean => !!i.worktree;

/** An item that hasn't started can be dragged to another place. */
export const canReorder = (i: BacklogItem): boolean => i.status === "queued" || i.status === "blocked";

/**
 * The new order of the queued items after dragging `dragId` onto `overId` (before it, or after it
 * when it comes from above). `null` when nothing moves or either is not queued.
 */
export function reorderedIds(items: BacklogItem[], dragId: string, overId: string): string[] | null {
  const queued = startOrder(items).filter(canReorder).map((i) => i.id);
  const from = queued.indexOf(dragId);
  const to = queued.indexOf(overId);
  if (from < 0 || to < 0 || from === to) return null;
  const next = queued.filter((id) => id !== dragId);
  next.splice(next.indexOf(overId) + (from < to ? 1 : 0), 0, dragId);
  return next;
}

export interface ItemActionSpec {
  key: BacklogItemAction | "remove" | "edit";
  text: string;
  danger?: boolean;
  /** For confirmations. */
  confirm?: string;
}

/** The actions a row offers for an item's status (what the server would accept). */
export function itemActions(i: BacklogItem): ItemActionSpec[] {
  const edit: ItemActionSpec = { key: "edit", text: "Edit…" };
  const cancel: ItemActionSpec = { key: "cancel", text: "Cancel", danger: true, confirm: `Cancel “${i.title}”?` };
  const remove: ItemActionSpec = { key: "remove", text: "Remove…", danger: true, confirm: `Remove “${i.title}” from the backlog?\n\nOnly the item goes away, not its runs or worktree.` };
  const retry: ItemActionSpec = { key: "retry", text: "Retry" };
  const skip: ItemActionSpec = { key: "skip", text: "Skip" };
  switch (i.status) {
    case "running":
      return [edit, cancel];
    case "merging":
      return [edit];
    case "queued":
    case "blocked":
      return [edit, cancel, remove];
    case "waiting_for_human":
    case "merge_conflict":
      return [...(hasWorktree(i) ? [{ key: "merge", text: "Merge now" } as ItemActionSpec, { key: "keep", text: "Keep the worktree, accept" } as ItemActionSpec] : []), retry, skip, cancel, edit];
    case "failed":
    case "cancelled":
      return [retry, skip, edit, remove];
    default:
      return [edit, remove];
  }
}

/** `after #a, #b` (and how a failed dependency is handled when it isn't the default). */
export function depsText(i: BacklogItem): string {
  if (i.deps.length === 0) return "";
  return `after ${i.deps.map((d) => `#${d.item}${d.on_fail === "wait" ? "" : ` (${d.on_fail} if it fails)`}`).join(", ")}`;
}

/** `attempt 2/3`, empty before the first. */
export function attemptText(i: BacklogItem): string {
  return i.attempts.length === 0 ? "" : `attempt ${i.attempts.length}/${Math.max(i.max_attempts, i.attempts.length)}`;
}

export function policyText(p: FailurePolicy | MergePolicy | null | undefined): string {
  if (p == null) return "";
  if (typeof p === "string") return p.replace("_", " ");
  return `retry ${p.retry.max}×, then ${policyText(p.retry.then)}`;
}

export function placeText(p: BacklogPlace): string {
  if (p === "main") return "main workspace";
  if ("new_worktree" in p) return `new worktree${p.new_worktree.name ? ` ${p.new_worktree.name}` : ""} (${p.new_worktree.role})`;
  return `worktree ${p.worktree.id}`;
}

export function workText(w: BacklogWork): string {
  return "pipeline" in w ? `pipeline ${w.pipeline.name}` : `${w.role.role}: ${w.role.prompt.replace(/\s+/g, " ").slice(0, 80)}`;
}

/** The inner run of the latest attempt, if any. */
export const currentRun = (i: BacklogItem): string | undefined => i.attempts[i.attempts.length - 1]?.run_id;

/** `$4.20 / $20` or `$4.20`. */
export function costText(b: { spent_usd?: number; settings: { budget_usd?: number | null } }, fmt: (n: number) => string): string {
  const spent = fmt(b.spent_usd ?? 0);
  return b.settings.budget_usd != null ? `${spent} / ${fmt(b.settings.budget_usd)}` : spent;
}

/** Items running and the limit: `2/3`. */
export function concurrencyText(b: Backlog): string {
  const running = Object.values(b.items).filter((i) => i.status === "running" || i.status === "merging").length;
  return `${running}/${b.settings.max_concurrency}`;
}

/** A dependency list typed as `a, b` or `#a #b`. */
export function parseIds(text: string): string[] {
  return [...new Set(text.split(/[\s,]+/).map((s) => s.replace(/^#/, "")).filter(Boolean))];
}

/** Why a title can't be added. */
export function itemProblem(f: { title: string; kind: "pipeline" | "role"; pipeline: string; role: string; prompt: string }): string | null {
  if (!f.title.trim()) return "Give the item a title.";
  if (f.kind === "pipeline" && !f.pipeline.trim()) return "Name a pipeline.";
  if (f.kind === "role" && (!f.role.trim() || !f.prompt.trim())) return "Name a role and write what it should do.";
  return null;
}
