import { useCallback, useEffect, useState } from "react";
import { api } from "../api/client";
import type { ProjectDetail, ProjectSummary } from "../api/types";
import { ChatPanel } from "../components/chat/ChatPanel";
import { projectTarget } from "../util/chatTarget";
import { NewProjectModal } from "../components/project/NewProjectModal";
import { ProjectPanel } from "../components/project/ProjectPanel";
import { useAuth } from "../state/auth";
import { useChatStream } from "../state/chatState";
import { navigate } from "../util/nav";
import { withLiveQuestionCount } from "../util/questionCounts";
import { announcePinsChanged } from "../util/pins";
import { PanelResizer, PanelToggle } from "../components/ui/PanelResizer";
import { ViewSwitch } from "../components/ui/ViewSwitch";
import { useDebouncedCallback } from "../state/useDebouncedCallback";
import { usePersistedPanel } from "../state/usePersistedPanel";

const LAST_PROJECT_KEY = "forge.lastProject";
const PANEL_KEYS = { view: "forge.mobileView", width: "forge.projectPanelWidth" };

function goProject(id: string, replace = false) {
  const target = `#/projects/${encodeURIComponent(id)}`;
  if (replace) {
    window.history.replaceState(null, "", target);
    window.dispatchEvent(new HashChangeEvent("hashchange"));
  } else navigate(target);
}

/** Main entry point: chat with the selected project's Prime (left), projects (right). */
export function ProjectsPage({ projectId, focusPages = false, msg = null }: { projectId: string | null; focusPages?: boolean; msg?: number | null }) {
  const { canManagePrime: canCreate } = useAuth();
  const [projects, setProjects] = useState<ProjectSummary[] | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [detail, setDetail] = useState<ProjectDetail | null>(null);
  const [detailError, setDetailError] = useState<string | null>(null);
  const [creating, setCreating] = useState(false);
  const { page, view, setView, panelWidth, commitWidth, collapsed, setCollapsed, toggleCollapsed } = usePersistedPanel(PANEL_KEYS);
  // Opened on the Pages section (the page view's breadcrumb): on mobile that is the Project view.
  useEffect(() => {
    if (focusPages) setView("project");
  }, [focusPages, projectId, setView]);

  const loadProjects = useCallback(async () => {
    try {
      const list = await api.projects();
      setProjects(list);
      setLoadError(null);
      return list;
    } catch (e) {
      setLoadError((e as Error).message);
      return null;
    }
  }, []);

  const loadDetail = useCallback(async (id: string) => {
    try {
      const d = await api.project(id);
      setDetail(d);
      setDetailError(null);
    } catch (e) {
      setDetailError((e as Error).message);
    }
  }, []);

  // Project list: initial + slow poll (other users' projects, run counts).
  useEffect(() => {
    void loadProjects();
    const t = setInterval(() => void loadProjects(), 15000);
    return () => clearInterval(t);
  }, [loadProjects]);

  // No project in the URL: open the last used one, else the first.
  useEffect(() => {
    if (projectId || !projects?.length) return;
    const last = localStorage.getItem(LAST_PROJECT_KEY);
    const pick = projects.find((p) => p.id === last) ?? projects.find((p) => !p.archived_at) ?? projects[0];
    goProject(pick.id, true);
  }, [projectId, projects]);

  useEffect(() => {
    setDetail(null);
    setDetailError(null);
    if (!projectId) return;
    localStorage.setItem(LAST_PROJECT_KEY, projectId);
    void loadDetail(projectId);
  }, [projectId, loadDetail]);

  // Coalesce refreshes triggered by chat activity (status changes, run updates).
  const scheduleRefresh = useDebouncedCallback(() => {
    if (projectId) void loadDetail(projectId);
    void loadProjects();
  }, 600);

  // The `pins` change notification (an agent or another user pinned or unpinned): tell the lists to reload.
  const chat = useChatStream(projectId, (ev) => {
    if (ev.type === "project" && ev.reason === "pins") announcePinsChanged();
    scheduleRefresh();
  });
  const project = detail?.project.id === projectId ? detail.project : null;
  const known = !projectId || !projects || projects.some((p) => p.id === projectId);

  return (
    <div className={`projects-page mv-${view}${collapsed ? " pp-collapsed" : ""}`} ref={page} style={panelWidth ? ({ "--pp-w": `${panelWidth}px` } as React.CSSProperties) : undefined}>
      <div className="chat-pane">
        {projects?.length === 0 ? (
          <div className="chat-empty center">
            <div className="chat-empty-title">Create a project to start</div>
            <p className="muted">
              A project is a workspace run by a Prime agent. Chat with Prime to build and run agentic workflows — coders, reviewers,
              testers looping until everything is green.
            </p>
            {canCreate ? (
              <button className="btn primary" onClick={() => setCreating(true)}>
                + New project
              </button>
            ) : (
              <p className="muted small">Ask an administrator to create one.</p>
            )}
          </div>
        ) : !known ? (
          <div className="chat-empty center">
            <div className="callout error">Project “{projectId}” not found.</div>
          </div>
        ) : project ? (
          <ChatPanel target={projectTarget(project)} chat={chat} switcher={<ViewSwitch view={view} onChange={setView} />} focusMsg={msg} />
        ) : detailError ? (
          <div className="pad">
            <div className="callout error">{detailError}</div>
          </div>
        ) : (
          <div className="muted pad">Loading…</div>
        )}
      </div>
      <PanelResizer page={page} width={panelWidth} onCommit={commitWidth} collapsed={collapsed} onCollapsedChange={setCollapsed} />
      <ProjectPanel
        projects={withLiveQuestionCount(projects, projectId, chat.questions)}
        selectedId={projectId}
        detail={detail}
        detailError={detailError}
        chat={chat.status}
        switcher={<ViewSwitch view={view} onChange={setView} />}
        collapseToggle={<PanelToggle collapsed={false} onToggle={toggleCollapsed} className="pp-head-toggle" />}
        onSelect={(id) => {
          goProject(id);
          setView("chat");
        }}
        onNew={canCreate ? () => setCreating(true) : null}
        onChanged={() => {
          if (projectId) void loadDetail(projectId);
          void loadProjects();
        }}
        onDeleted={() => {
          localStorage.removeItem(LAST_PROJECT_KEY);
          void loadProjects().then(() => navigate("#/projects"));
        }}
        loadError={loadError}
      />
      {creating && (
        <NewProjectModal
          onClose={() => setCreating(false)}
          onCreated={(id) => {
            setCreating(false);
            void loadProjects();
            goProject(id);
          }}
        />
      )}
    </div>
  );
}
