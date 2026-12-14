import { Icon } from "../Icon";
import { useMemo, useState } from "react";
import { useNow } from "../../util/format";
import { ProjectCardList } from "./ProjectCards";
import { summaryToCard } from "../../util/projectCard";
import type { PanelSectionDef } from "../ui/PanelSections";
import type { ProjectSummary } from "../../api/types";

type ListProps = {
  projects: ProjectSummary[] | null;
  selectedId: string | null;
  onSelect: (id: string) => void;
  /** After a card action (pause, archive, model…) changed a project. */
  onChanged?: () => void;
  loadError: string | null;
};

/**
 * The "Projects" panel section: collapsible and movable like the others, "+ New" in its header, the number of
 * (active) projects as badge so it shows while collapsed.
 */
export function projectsSection({ projects, onNew, ...list }: ListProps & { onNew: (() => void) | null }): PanelSectionDef {
  const active = projects?.filter((p) => !p.archived_at).length;
  return {
    id: "projects",
    title: (
      <span className="psec-icon-title">
        <Icon name="runs" size={16} /> Projects
      </span>
    ),
    badge: active,
    actions: onNew && (
      <button className="btn small primary" onClick={onNew}>
        + New
      </button>
    ),
    content: <ProjectListBody projects={projects} {...list} />,
  };
}

/**
 * The list of projects as the shared project cards (active, then the collapsible archived ones).
 * The list itself is never clipped: it shows every project and the whole panel scrolls, the selected project's
 * details below the list.
 */
function ProjectListBody({ projects, selectedId, onSelect, onChanged, loadError }: ListProps) {
  const now = useNow(true, 30000);
  const [error, setError] = useState<string | null>(null);
  const cards = useMemo(() => (projects ?? []).map(summaryToCard), [projects]);
  const selectedArchived = cards.some((c) => c.archived && c.id === selectedId);
  const noActive = projects !== null && projects.length > 0 && cards.every((c) => c.archived);
  return (
    <>
      {loadError && <div className="callout error">{loadError}</div>}
      {error && <div className="callout error">{error}</div>}
      <div className="pp-list">
        <ProjectCardList
          cards={cards}
          now={now}
          onError={setError}
          selectedId={selectedId}
          onSelect={onSelect}
          onChanged={onChanged}
          openArchived={selectedArchived}
          scroll={false}
        >
          {projects === null && !loadError && <div className="muted small pad">Loading…</div>}
          {noActive && <div className="muted small pad">No active projects.</div>}
        </ProjectCardList>
      </div>
    </>
  );
}
