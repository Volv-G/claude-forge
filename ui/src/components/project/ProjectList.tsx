import { SurfaceHeader } from "../ui/SurfaceHeader";
import { ProjectRefMenu } from "../ui/ProjectRefMenu";
import { Icon } from "../Icon";
import { useState } from "react";
import { fmtRelative } from "../../util/format";
import { projectListSections } from "../../util/projectList";
import { ProjectStateBadge } from "../ProjectStateBadge";
import { QuestionChip } from "../ui/QuestionChip";
import type { ProjectSummary } from "../../api/types";

/**
 * The header and the list of projects (active, then the collapsible archived ones). The list itself is never clipped:
 * it shows every project and the whole panel scrolls, the selected project's details below the list.
 */
export function ProjectList({
  projects,
  selectedId,
  switcher,
  onSelect,
  onNew,
  loadError,
}: {
  projects: ProjectSummary[] | null;
  selectedId: string | null;
  /** Phone-only Chat | Project switch. */
  switcher?: React.ReactNode;
  onSelect: (id: string) => void;
  onNew: (() => void) | null;
  loadError: string | null;
}) {
  const { active, archived } = projectListSections(projects);
  const [showArchived, setShowArchived] = useState(false);
  const selectedArchived = archived.some((p) => p.id === selectedId);
  const item = (p: ProjectSummary) => (
    <div key={p.id} className={`pp-item ${p.id === selectedId ? "active" : ""} ${p.archived_at ? "archived" : ""}`} onClick={() => onSelect(p.id)}>
      <div className="pp-item-top">
        <span className="strong pp-item-name">{p.name}</span>
        <ProjectRefMenu name={p.name} id={p.id} />
        {p.paused_at && <span className="tag st-paused">paused</span>}
        {p.prime_busy && (
          <span className="st-running small" title="Prime is working">
            ◐
          </span>
        )}
        <div className="spacer" />
        {!p.archived_at && (
          <ProjectStateBadge
            projectId={p.id}
            activity={{
              lastTurn: p.last_turn,
              openQuestions: p.open_questions,
              paused: !!p.paused_at,
              activeRuns: p.active_runs,
              busyWorkers: p.busy_workers,
              primeBusy: p.prime_busy,
              lastRunStatus: p.last_run_status,
              lastRunAt: p.last_run_at,
            }}
          />
        )}
        <QuestionChip project={p.id} count={p.open_questions ?? 0} onOpen={() => onSelect(p.id)} />
        {p.active_runs > 0 && <span className="tag st-running">{p.active_runs} running</span>}
      </div>
      <div className="muted tiny">
        {p.worker_count} role{p.worker_count === 1 ? "" : "s"} · {p.pipeline_count} graphs · {p.run_count} runs
        {p.last_activity && <> · {fmtRelative(p.last_activity)}</>}
      </div>
    </div>
  );
  return (
    <>
        <SurfaceHeader
          className="pp-head"
          icon={<Icon name="runs" size={22} />}
          title="Projects"
          actions={
            <>
              {switcher}
              {onNew && (
                <button className="btn small primary" onClick={onNew}>
                  + New
                </button>
              )}
            </>
          }
        />
        {loadError && <div className="callout error">{loadError}</div>}
        <div className="pp-list">
          {projects === null && !loadError && <div className="muted small pad">Loading…</div>}
          {active?.length === 0 && archived.length > 0 && <div className="muted small pad">No active projects.</div>}
          {active?.map(item)}
          {archived.length > 0 && (
            <>
              <button className="pp-archived-toggle link small" onClick={() => setShowArchived((v) => !v)}>
                {showArchived || selectedArchived ? "▾" : "▸"} Archived ({archived.length})
              </button>
              {(showArchived || selectedArchived) && archived.map(item)}
            </>
          )}
        </div>
    </>
  );
}
