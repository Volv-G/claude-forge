import { ProjectList } from "./ProjectList";
import { ProjectDetails } from "./ProjectDetails";
import type { ChatStatus, ProjectDetail, ProjectSummary } from "../../api/types";

export function ProjectPanel({
  projects,
  selectedId,
  detail,
  detailError,
  chat,
  switcher,
  onSelect,
  onNew,
  onChanged,
  onDeleted,
  loadError,
}: {
  /** Phone-only Chat | Project switch. */
  switcher?: React.ReactNode;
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
  return (
    <div className="projects-panel">
      <ProjectList projects={projects} selectedId={selectedId} switcher={switcher} onSelect={onSelect} onNew={onNew} onChanged={onChanged} loadError={loadError} />
      {selectedId && (
        <div className="pp-detail">
          {detailError && <div className="callout error">{detailError}</div>}
          {!detail && !detailError && <div className="muted small pad">Loading project…</div>}
          {detail && detail.project.id === selectedId && (
            <ProjectDetails detail={detail} chat={chat} onChanged={onChanged} onDeleted={onDeleted} />
          )}
        </div>
      )}
    </div>
  );
}
