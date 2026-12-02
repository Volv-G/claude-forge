import { useEffect, useState, type ReactNode } from "react";
import { api } from "../api/client";

/** Shared project-name cache (id -> name); `loaded` once the list was fetched at least once. */
let names: Record<string, string> = {};
let loaded = false;
let inflight: Promise<void> | null = null;
const subs = new Set<() => void>();

function refresh(): Promise<void> {
  inflight ??= api
    .projects()
    .then((ps) => {
      names = Object.fromEntries(ps.map((p) => [p.id, p.name]));
      loaded = true;
      subs.forEach((f) => f());
    })
    .catch(() => {})
    .finally(() => {
      inflight = null;
    });
  return inflight;
}

export function useProjectName(id: string | null | undefined): { name: string; deleted: boolean } | null {
  const [, tick] = useState(0);
  useEffect(() => {
    if (!id) return;
    const f = () => tick((n) => n + 1);
    subs.add(f);
    // Unknown id: the cache may be stale (new project) — refetch once.
    if (!loaded || !(id in names)) void refresh();
    return () => {
      subs.delete(f);
    };
  }, [id]);
  if (!id) return null;
  if (id in names) return { name: names[id], deleted: false };
  return { name: id, deleted: loaded };
}

/** `Project › Runs › <last>` — the project links to its chat page; a deleted project is plain muted text. */
export function RunCrumb({ projectId, last }: { projectId: string; last?: ReactNode }) {
  const p = useProjectName(projectId);
  return (
    <nav className="crumb" aria-label="Breadcrumb">
      {p?.deleted ? (
        <span className="crumb-project muted" title="Project no longer exists">
          {p.name}
        </span>
      ) : (
        <a className="crumb-project" href={`#/projects/${encodeURIComponent(projectId)}`} title={p?.name}>
          {p?.name ?? projectId}
        </a>
      )}
      <span className="crumb-sep">›</span>
      <a className="crumb-mid" href="#/runs">
        Runs
      </a>
      {last != null && (
        <>
          <span className="crumb-sep">›</span>
          <span className="crumb-last">{last}</span>
        </>
      )}
    </nav>
  );
}
