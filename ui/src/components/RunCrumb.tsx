import type { ReactNode } from "react";
import { useProjectName } from "../state/projectNames";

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
