import { projectState, type ProjectActivity } from "../util/projectState";

/** The state badge of a project (waiting for you / paused / working / blocked / failed / done), from the whole project. */
export function ProjectStateBadge({ activity, projectId }: { activity: ProjectActivity; projectId?: string }) {
  const s = projectState(activity);
  if (!s) return null;
  const turn = activity.lastTurn;
  const title = s.kind === "turn" && turn?.implicit ? `${s.title} (inferred: the turn ended without end_turn)` : s.title;
  const cls = `tag turn-chip turn-${s.tone}`;
  const href = s.kind === "waiting" && projectId ? `#/projects/${encodeURIComponent(projectId)}` : undefined;
  return href ? (
    <a className={cls} href={href} title={title}>
      {s.label}
    </a>
  ) : (
    <span className={cls} title={title}>
      {s.label}
    </span>
  );
}
