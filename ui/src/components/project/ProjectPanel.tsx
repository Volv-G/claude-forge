import { projectsSection } from "./ProjectList";
import { ProjectDetails } from "./ProjectDetails";
import { PanelSections } from "../ui/PanelSections";
import { PROJECT_PANEL_KEY } from "../../util/panelLayout";
import type { ChatStatus, ProjectDetail, ProjectSummary } from "../../api/types";

export function ProjectPanel({
  projects,
  selectedId,
  detail,
  detailError,
  chat,
  switcher,
  collapseToggle,
  onSelect,
  onNew,
  onChanged,
  onDeleted,
  loadError,
}: {
  /** Phone-only Chat | Project switch. */
  switcher?: React.ReactNode;
  /** Desktop-only chevron in the panel header that collapses the panel. */
  collapseToggle?: React.ReactNode;
  projects: ProjectSummary[] | null;
  selectedId: string | null;
  detail: ProjectDetail | null;
  detailError: string | null;
  chat: ChatStatus | null;
  onSelect: (id: string) => void;
  onNew: (() => void) | null;
  onChanged: () => void;
  onDeleted: () => void;
  loadError: string | null;
}) {
  const list = projectsSection({ projects, selectedId, onSelect, onNew, onChanged, loadError });
  const loaded = detail && detail.project.id === selectedId;
  return (
    <div className="projects-panel">
      {switcher && <div className="pp-switch mob-only">{switcher}</div>}
      {collapseToggle && <div className="pp-collapse-bar">{collapseToggle}</div>}
      {loaded ? (
        <ProjectDetails detail={detail} chat={chat} onChanged={onChanged} onDeleted={onDeleted} leading={[list]} />
      ) : (
        <>
          <PanelSections storageKey={PROJECT_PANEL_KEY} sections={[list]} />
          {selectedId && (
            <div className="pp-detail">
              {detailError && <div className="callout error">{detailError}</div>}
              {!detail && !detailError && <div className="muted small pad">Loading project…</div>}
            </div>
          )}
        </>
      )}
    </div>
  );
}
