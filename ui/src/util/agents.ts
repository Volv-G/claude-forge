import type { ActivityItem, InstanceActivity, LogEntry, Worker } from "../api/types";

/** Route name of Prime's agent view (a worker name can't contain `@`). */
export const PRIME_AGENT = "@prime";

export function agentHref(projectId: string, name: string): string {
  return `#/projects/${encodeURIComponent(projectId)}/agents/${encodeURIComponent(name)}`;
}

/** Where a run's execution is shown in the run view. */
export function execHref(runId: string, execId?: string): string {
  return `#/runs/${encodeURIComponent(runId)}${execId ? `?exec=${encodeURIComponent(execId)}` : ""}`;
}

export function instanceLabel(worktree: string): string {
  return worktree === "" ? "main workspace" : worktree;
}

/** Busy instances first; then the most recently active; then main before worktrees, by name. */
export function sortInstances(list: InstanceActivity[]): InstanceActivity[] {
  const last = (i: InstanceActivity) => i.current?.started_at ?? i.recent[0]?.started_at ?? i.last_used_at ?? "";
  return [...list].sort((a, b) => Number(b.busy) - Number(a.busy) || last(b).localeCompare(last(a)) || a.worktree.localeCompare(b.worktree));
}


/** The places a worker is running in right now, sorted. */
export function busyInstances(w: Pick<Worker, "instances">): string[] {
  return Object.entries(w.instances ?? {})
    .filter(([, i]) => i.busy)
    .map(([k]) => instanceLabel(k))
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

/** Labels of one instance of a worker (`""` = main workspace, else a worktree id). */
export function instanceLabels(w: Pick<Worker, "instances">, instance: string): string[] {
  return w.instances?.[instance]?.labels ?? [];
}

/** Every label used by any instance of the given workers: unique case-insensitively (first spelling), sorted. */
export function allInstanceLabels(workers: Array<Pick<Worker, "instances">>): string[] {
  const seen = new Map<string, string>();
  for (const w of workers) {
    for (const i of Object.values(w.instances ?? {})) {
      for (const l of i.labels ?? []) if (!seen.has(l.toLowerCase())) seen.set(l.toLowerCase(), l);
    }
  }
  return [...seen.values()].sort((a, b) => a.toLowerCase().localeCompare(b.toLowerCase()));
}

/** Does any instance of the worker carry the label (case-insensitive)? */
export function workerHasLabel(w: Pick<Worker, "instances">, label: string): boolean {
  const l = label.toLowerCase();
  return Object.values(w.instances ?? {}).some((i) => (i.labels ?? []).some((x) => x.toLowerCase() === l));
}

/** The workers to show for a label filter (all when there is none). */
export function filterWorkers<T extends Pick<Worker, "instances">>(workers: T[], label: string | null): T[] {
  return label ? workers.filter((w) => workerHasLabel(w, label)) : workers;
}

/** The filter, or null if no instance carries it any more. */
export function activeFilter(labels: string[], filter: string | null): string | null {
  return filter && labels.some((l) => l.toLowerCase() === filter.toLowerCase()) ? filter : null;
}
