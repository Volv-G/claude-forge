import { SurfaceHeader } from "../ui/SurfaceHeader";
import { Icon } from "../Icon";
import { useMemo, useState } from "react";
import { useNow } from "../../util/format";
import { ProjectCardList } from "./ProjectCards";
import { summaryToCard } from "../../util/projectCard";
import type { ProjectSummary } from "../../api/types";

/**
 * The header and the list of projects as the shared project cards (active, then the collapsible archived ones).
 * The list itself is never clipped: it shows every project and the whole panel scrolls, the selected project's
 * details below the list.
 */
export function ProjectList({
  projects,
  selectedId,
  switcher,
  onSelect,
  onNew,
  onChanged,
  loadError,
}: {
  projects: ProjectSummary[] | null;
  selectedId: string | null;
  /** Phone-only Chat | Project switch. */
  switcher?: React.ReactNode;
  onSelect: (id: string) => void;
  onNew: (() => void) | null;
  /** After a card action (pause, archive, model…) changed a project. */
  onChanged?: () => void;
  loadError: string | null;
}) {
  const now = useNow(true, 30000);
  const [error, setError] = useState<string | null>(null);
  const cards = useMemo(() => (projects ?? []).map(summaryToCard), [projects]);
  const selectedArchived = cards.some((c) => c.archived && c.id === selectedId);
  const noActive = projects !== null && projects.length > 0 && cards.every((c) => c.archived);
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
