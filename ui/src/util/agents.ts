import type { ActivityItem, InstanceActivity, LogEntry, Worker } from "../api/types";

/** Route name of Prime's agent view (a worker name can't contain `@`). */
export const PRIME_AGENT = "@prime";

/** Link to an agent's activity view; `place` (`""`/`main` = main workspace, else a worktree id) focuses one worker of the role. */
export function agentHref(projectId: string, name: string, place?: string): string {
  const base = `#/projects/${encodeURIComponent(projectId)}/agents/${encodeURIComponent(name)}`;
  return place === undefined ? base : `${base}?place=${encodeURIComponent(place === "" ? "main" : place)}`;
}

/** Anchor id of a worker section in the agent view (`main` for the main workspace). */
export function instanceAnchor(worktree: string): string {
  return `instance-${(worktree === "" ? "main" : worktree).replace(/[^A-Za-z0-9_-]/g, "_")}`;
}

/**
 * The workers of a role (the wire field is `instances`): the main workspace, every place it has a session in and every
 * worktree it owns. This is the same rule as the server's agent view (`Engine::worker_activity`: main, workers with a
 * session, owned worktrees; it also adds workers seen only in run history, which the client cannot know). `""` = main workspace, else a worktree id; main first.
 */
export function workerInstanceKeys(w: Pick<Worker, "name" | "instances">, worktrees: Array<{ id: string; worker: string }>): string[] {
  const keys = ["", ...Object.keys(w.instances ?? {}), ...worktrees.filter((t) => t.worker === w.name).map((t) => t.id)];
  const uniq = [...new Set(keys)];
  return [...uniq.filter((k) => k === ""), ...uniq.filter((k) => k !== "").sort()];
}

/** "coder"'s head text: "3 workers" or "3 workers · 2 working" (a busy role with no busy worker counts as 1). */
export function workersSummary(w: Pick<Worker, "instances" | "busy">, keys: string[]): string {
  const busy = keys.filter((k) => w.instances?.[k]?.busy).length || (w.busy ? 1 : 0);
  return busy > 0 ? `${workersText(keys.length)} · ${busy} working` : workersText(keys.length);
}

/** "1 worker" / "3 workers". */
export function workersText(n: number): string {
  return `${n} worker${n === 1 ? "" : "s"}`;
}

/** Where a run's execution is shown in the run view. */
export function execHref(runId: string, execId?: string): string {
  return `#/runs/${encodeURIComponent(runId)}${execId ? `?exec=${encodeURIComponent(execId)}` : ""}`;
}

/** A place as people read it: "main workspace" or the worktree id. */
export function placeLabel(worktree: string): string {
  return worktree === "" ? "main workspace" : worktree;
}

/** A worker's name: `coder` for the role's worker in the main workspace, `coder@coder/x` in a worktree (as in MCP targets). */
export function workerLabel(role: string, place?: string | null): string {
  return place ? `${role}@${place}` : role;
}

/** "1 role · 1 worker" / "2 roles · 5 workers": the Roles section's count. */
export function rolesSummary(roles: number, workers: number): string {
  return `${roles} role${roles === 1 ? "" : "s"} · ${workersText(workers)}`;
}

/** One worker of a role, by where it works (see `workerPlaces`). */
export interface WorkerPlace<T> {
  /** `""` = main workspace, else a worktree id. */
  key: string;
  kind: "main" | "owned" | "shared" | "gone";
  worktree?: T;
}

/**
 * Where a role's workers are, one entry per worker (same keys and order as `workerInstanceKeys`): the main workspace, a
 * worktree the role owns, a worktree of another role it also works in (e.g. a reviewer in the coder's worktree), or a
 * worktree that is gone but whose memory is still kept.
 */
export function workerPlaces<T extends { id: string; worker: string }>(
  w: Pick<Worker, "name" | "instances">,
  worktrees: T[],
): WorkerPlace<T>[] {
  const byId = new Map(worktrees.map((t) => [t.id, t]));
  return workerInstanceKeys(w, worktrees).map((key) => {
    if (key === "") return { key, kind: "main" as const };
    const t = byId.get(key);
    if (!t) return { key, kind: "gone" as const };
    return { key, kind: t.worker === w.name ? ("owned" as const) : ("shared" as const), worktree: t };
  });
}

/** Busy workers first; then the most recently active; then main before worktrees, by name. */
export function sortInstances(list: InstanceActivity[]): InstanceActivity[] {
  const last = (i: InstanceActivity) => i.current?.started_at ?? i.recent[0]?.started_at ?? i.last_used_at ?? "";
  return [...list].sort((a, b) => Number(b.busy) - Number(a.busy) || last(b).localeCompare(last(a)) || a.worktree.localeCompare(b.worktree));
}


/** The places a worker is running in right now, sorted. */
export function busyInstances(w: Pick<Worker, "instances">): string[] {
  return Object.entries(w.instances ?? {})
    .filter(([, i]) => i.busy)
    .map(([k]) => placeLabel(k))
    .sort();
}

/** Compact live status for a worker row: "coder · 2 working" with the places in a tooltip; null when idle. */
export function workerStatusLine(w: Pick<Worker, "name" | "instances" | "busy">): { text: string; short: string; tooltip: string } | null {
  const places = busyInstances(w);
  if (places.length === 0) return w.busy ? { text: `${w.name} · working`, short: "working", tooltip: "working" } : null;
  return { text: `${w.name} · ${places.length} working`, short: `${places.length} working`, tooltip: `working in: ${places.join(", ")}` };
}

/** The last `n` entries worth showing in a live tail (no chat notices/questions). */
export function tailEntries(entries: LogEntry[], n = 50): LogEntry[] {
  const skip = new Set(["notice", "question", "run_started"]);
  const keep = entries.filter((e) => !skip.has(e.kind));
  return keep.length > n ? keep.slice(keep.length - n) : keep;
}

/** Entries of Prime's current turn: everything since it started. */
export function entriesSince(entries: LogEntry[], startedAt: string | undefined): LogEntry[] {
  if (!startedAt) return entries;
  const t = Date.parse(startedAt);
  return entries.filter((e) => Date.parse(e.ts) >= t);
}

/** Where a recent/current item leads: its run at that node (none for Prime turns). */
export function itemHref(item: ActivityItem): string | null {
  return item.run_id ? execHref(item.run_id, item.exec_id) : null;
}

/** Labels of one worker (a role in one place) (`""` = main workspace, else a worktree id). */
export function instanceLabels(w: Pick<Worker, "instances">, instance: string): string[] {
  return w.instances?.[instance]?.labels ?? [];
}

/** Every label used by any worker of the given roles: unique case-insensitively (first spelling), sorted. */
export function allInstanceLabels(workers: Array<Pick<Worker, "instances">>): string[] {
  const seen = new Map<string, string>();
  for (const w of workers) {
    for (const i of Object.values(w.instances ?? {})) {
      for (const l of i.labels ?? []) if (!seen.has(l.toLowerCase())) seen.set(l.toLowerCase(), l);
    }
  }
  return [...seen.values()].sort((a, b) => a.toLowerCase().localeCompare(b.toLowerCase()));
}

/** Does any worker of the role carry the label (case-insensitive)? */
export function workerHasLabel(w: Pick<Worker, "instances">, label: string): boolean {
  const l = label.toLowerCase();
  return Object.values(w.instances ?? {}).some((i) => (i.labels ?? []).some((x) => x.toLowerCase() === l));
}

/** The workers to show for a label filter (all when there is none). */
export function filterWorkers<T extends Pick<Worker, "instances">>(workers: T[], label: string | null): T[] {
  return label ? workers.filter((w) => workerHasLabel(w, label)) : workers;
}

/** The filter, or null if no worker carries it any more. */
export function activeFilter(labels: string[], filter: string | null): string | null {
  return filter && labels.some((l) => l.toLowerCase() === filter.toLowerCase()) ? filter : null;
}
