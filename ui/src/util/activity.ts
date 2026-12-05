/** `GET /api/activity`: everything that is working right now. */
export interface Activity {
  runs: { id: string; pipeline: string; label?: string | null; project?: string | null; project_name?: string | null; paused?: boolean }[];
  workers: { project: string; project_name: string; worker: string; place: string }[];
  primes: { project: string; project_name: string }[];
  overseer: boolean;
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
