import type { OverseerCard } from "../api/types";

/** `GET /api/activity`: everything that is working right now. */
export interface Activity {
  runs: { id: string; pipeline: string; label?: string | null; project?: string | null; project_name?: string | null; paused?: boolean }[];
  workers: { project: string; project_name: string; worker: string; place: string }[];
  primes: { project: string; project_name: string }[];
  overseer: boolean;
  /** Ids of paused (not archived) projects. */
  paused_projects?: string[];
  /** Ids of archived projects. */
  archived_projects?: string[];
}

export interface ActivityItem {
  kind: "run" | "worker" | "prime" | "overseer";
  key: string;
  title: string;
  sub?: string;
  href: string;
}

/** Flattens the snapshot into the popover's list (runs, workers, Primes, overseer) and the badge count. */
export function activityItems(a: Activity | null | undefined): ActivityItem[] {
  if (!a) return [];
  const items: ActivityItem[] = [];
  for (const r of a.runs ?? []) {
    items.push({
      kind: "run",
      key: `run:${r.id}`,
      title: r.label || r.pipeline,
      sub: [r.label ? r.pipeline : "", r.project_name ?? "", r.paused ? "paused" : ""].filter(Boolean).join(" · ") || undefined,
      href: `#/runs/${encodeURIComponent(r.id)}`,
    });
  }
  for (const w of a.workers ?? []) {
    items.push({
      kind: "worker",
      key: `worker:${w.project}/${w.worker}/${w.place}`,
      title: w.place === "" ? w.worker : `${w.worker}@${w.place}`,
      sub: `${w.project_name} · ${w.place === "" ? "main workspace" : w.place}`,
      href: agentHref(w.project, w.worker, w.place),
    });
  }
  for (const p of a.primes ?? []) {
    items.push({ kind: "prime", key: `prime:${p.project}`, title: `Prime · ${p.project_name}`, href: `#/projects/${encodeURIComponent(p.project)}` });
  }
  if (a.overseer) items.push({ kind: "overseer", key: "overseer", title: "Overseer", href: "#/overseer" });
  return items;
}

// Not imported from ./agents: the node test runner resolves imports without extensions.
function agentHref(project: string, worker: string, place: string): string {
  return `#/projects/${encodeURIComponent(project)}/agents/${encodeURIComponent(worker)}?place=${encodeURIComponent(place === "" ? "main" : place)}`;
}

/** What the active-projects badge needs to know about one project. */
export interface ProjectWork {
  id: string;
  archived: boolean;
  paused: boolean;
  /** Prime is mid-turn or has a turn queued. */
  primeBusy: boolean;
  activeRuns: number;
  workingWorkers: number;
}

/** Number of projects where work happens right now (Prime busy, a run active or a worker working); paused and archived projects don't count. */
export function countActiveProjects(projects: ProjectWork[]): number {
  return projects.filter((p) => !p.archived && !p.paused && (p.primeBusy || p.activeRuns > 0 || p.workingWorkers > 0)).length;
}

/** Tooltip and accessible label of the badge: "1 project active", "3 projects active". */
export function activeProjectsLabel(n: number): string {
  return `${n} project${n === 1 ? "" : "s"} active`;
}

/** Projects of the activity snapshot (only those with something working), for {@link countActiveProjects}. */
export function activityProjects(a: Activity | null | undefined): ProjectWork[] {
  if (!a) return [];
  const paused = new Set(a.paused_projects ?? []);
  const archived = new Set(a.archived_projects ?? []);
  const by = new Map<string, ProjectWork>();
  const get = (id: string) => {
    let p = by.get(id);
    if (!p) by.set(id, (p = { id, archived: archived.has(id), paused: paused.has(id), primeBusy: false, activeRuns: 0, workingWorkers: 0 }));
    return p;
  };
  for (const r of a.runs ?? []) if (r.project) get(r.project).activeRuns++;
  for (const w of a.workers ?? []) get(w.project).workingWorkers++;
  for (const p of a.primes ?? []) get(p.project).primeBusy = true;
  return [...by.values()];
}

/** An overseer card for {@link countActiveProjects} (cards carry no worker counts; workers work inside runs). */
export function cardWork(c: Pick<OverseerCard, "id" | "archived" | "paused" | "prime" | "active_runs">): ProjectWork {
  return { id: c.id, archived: c.archived, paused: c.paused, primeBusy: c.prime.busy || c.prime.state !== "idle", activeRuns: c.active_runs, workingWorkers: 0 };
}
