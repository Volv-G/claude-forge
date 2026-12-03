import { useCallback, useEffect, useRef, useState } from "react";
import { api } from "../api/client";
import type { ProjectDetail, ProjectSummary } from "../api/types";
import { hasRole } from "../api/types";
import { ChatPanel } from "../components/ChatPanel";
import { NewProjectModal, ProjectPanel } from "../components/ProjectPanel";
import { useAuth } from "../state/auth";
import { useChatStream } from "../state/chatState";
import { navigate } from "../util/format";
import { clampPanelWidth, defaultPanelWidth, panelBounds } from "../util/selection";

const LAST_PROJECT_KEY = "forge.lastProject";
const PANEL_WIDTH_KEY = "forge.projectPanelWidth";

function loadPanelWidth(): number | null {
  const n = Number(localStorage.getItem(PANEL_WIDTH_KEY));
  return Number.isFinite(n) && n > 0 ? n : null;
}

/**
 * The draggable border between the chat and the projects panel. While dragging
 * it only writes a CSS variable on the page (no React re-render of the chat);
 * the width is committed on release.
 */
export function PanelResizer({ page, width, onCommit }: { page: React.RefObject<HTMLDivElement | null>; width: number | null; onCommit: (w: number | null) => void }) {
  const [dragging, setDragging] = useState(false);
  const moved = useRef(false);
  const pageW = () => page.current?.clientWidth ?? window.innerWidth;
  const current = () => width ?? defaultPanelWidth(pageW());
  const [shown, setShown] = useState(() => clampPanelWidth(current(), pageW()));
  useEffect(() => {
    const sync = () => setShown(clampPanelWidth(current(), pageW()));
    sync();
    window.addEventListener("resize", sync);
    return () => window.removeEventListener("resize", sync);
  }, [width]); // eslint-disable-line react-hooks/exhaustive-deps
  const bounds = panelBounds(pageW());

  const onPointerDown = (e: React.PointerEvent<HTMLDivElement>) => {
    if (e.button !== 0) return;
    e.preventDefault();
    e.currentTarget.focus();
    e.currentTarget.setPointerCapture(e.pointerId);
    moved.current = false;
    setDragging(true);
  };
  const onPointerMove = (e: React.PointerEvent<HTMLDivElement>) => {
    if (!dragging || !page.current) return;
    const r = page.current.getBoundingClientRect();
    const w = clampPanelWidth(r.right - e.clientX, r.width);
    moved.current = true;
    page.current.style.setProperty("--pp-w", `${w}px`);
    setShown(w);
  };
  const end = (e: React.PointerEvent<HTMLDivElement>) => {
    if (!dragging) return;
    setDragging(false);
    if (e.currentTarget.hasPointerCapture(e.pointerId)) e.currentTarget.releasePointerCapture(e.pointerId);
    if (moved.current) onCommit(shown);
  };
  const onKeyDown = (e: React.KeyboardEvent) => {
    const step = e.shiftKey ? 64 : 16;
    let w: number | null = null;
    if (e.key === "ArrowLeft") w = shown + step;
    else if (e.key === "ArrowRight") w = shown - step;
    else if (e.key === "Home") w = bounds.min;
    else if (e.key === "End") w = bounds.max;
    else if (e.key === "Enter") {
      e.preventDefault();
      onCommit(null);
      return;
    }
    if (w === null) return;
    e.preventDefault();
    onCommit(clampPanelWidth(w, pageW()));
  };
  return (
    <div
      className={`pp-resizer${dragging ? " dragging" : ""}`}
      role="separator"
      aria-orientation="vertical"
      aria-label="Resize the projects panel (double-click or Enter to reset)"
      aria-valuemin={bounds.min}
      aria-valuemax={bounds.max}
      aria-valuenow={shown}
      tabIndex={0}
      title="Drag to resize · double-click to reset"
      onPointerDown={onPointerDown}
      onPointerMove={onPointerMove}
      onPointerUp={end}
      onPointerCancel={end}
      onDoubleClick={() => onCommit(null)}
      onKeyDown={onKeyDown}
    />
  );
}

const MOBILE_VIEW_KEY = "forge.mobileView";
export type MobileView = "chat" | "project";

/** Phones show the chat and the project panel as two full-height views behind this segmented control. */
export function ViewSwitch({ view, onChange, labels = ["Chat", "Project"] }: { view: MobileView; onChange: (v: MobileView) => void; labels?: [string, string] }) {
  return (
    <div className="view-switch mob-only" role="tablist" aria-label="View">
      {(["chat", "project"] as const).map((v) => (
        <button key={v} role="tab" aria-selected={view === v} className={view === v ? "active" : ""} onClick={() => onChange(v)}>
          {v === "chat" ? labels[0] : labels[1]}
        </button>
      ))}
    </div>
  );
}

function goProject(id: string, replace = false) {
  const target = `#/projects/${encodeURIComponent(id)}`;
  if (replace) {
    window.history.replaceState(null, "", target);
    window.dispatchEvent(new HashChangeEvent("hashchange"));
  } else navigate(target);
}

/** Main entry point: chat with the selected project's Prime (left), projects (right). */
export function ProjectsPage({ projectId, focusPages = false }: { projectId: string | null; focusPages?: boolean }) {
  const { me } = useAuth();
  const canCreate = !me?.auth_enabled || hasRole(me?.user?.role, me?.policy?.prime_role ?? "admin");
  const [projects, setProjects] = useState<ProjectSummary[] | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [detail, setDetail] = useState<ProjectDetail | null>(null);
  const [detailError, setDetailError] = useState<string | null>(null);
  const [creating, setCreating] = useState(false);
  const page = useRef<HTMLDivElement>(null);
  const [view, setViewState] = useState<MobileView>(() => (localStorage.getItem(MOBILE_VIEW_KEY) === "project" ? "project" : "chat"));
  const setView = useCallback((v: MobileView) => {
    localStorage.setItem(MOBILE_VIEW_KEY, v);
    setViewState(v);
  }, []);
  // Opened on the Pages section (the page view's breadcrumb): on mobile that is the Project view.
  useEffect(() => {
    if (focusPages) setView("project");
  }, [focusPages, projectId, setView]);
  const [panelWidth, setPanelWidth] = useState<number | null>(loadPanelWidth);
  const commitWidth = useCallback((w: number | null) => {
    if (w === null) {
      localStorage.removeItem(PANEL_WIDTH_KEY);
      page.current?.style.removeProperty("--pp-w");
    } else localStorage.setItem(PANEL_WIDTH_KEY, String(w));
    setPanelWidth(w);
  }, []);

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
  const refreshTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const scheduleRefresh = useCallback(() => {
    if (refreshTimer.current) clearTimeout(refreshTimer.current);
    refreshTimer.current = setTimeout(() => {
      if (projectId) void loadDetail(projectId);
      void loadProjects();
    }, 600);
  }, [projectId, loadDetail, loadProjects]);
  useEffect(() => () => void (refreshTimer.current && clearTimeout(refreshTimer.current)), []);

  const chat = useChatStream(projectId, scheduleRefresh);
  const project = detail?.project.id === projectId ? detail.project : null;
  const known = !projectId || !projects || projects.some((p) => p.id === projectId);

  return (
    <div className={`projects-page mv-${view}`} ref={page} style={panelWidth ? ({ "--pp-w": `${panelWidth}px` } as React.CSSProperties) : undefined}>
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
          <ChatPanel project={project} chat={chat} switcher={<ViewSwitch view={view} onChange={setView} />} />
        ) : detailError ? (
          <div className="pad">
            <div className="callout error">{detailError}</div>
          </div>
        ) : (
          <div className="muted pad">Loading…</div>
        )}
      </div>
      <PanelResizer page={page} width={panelWidth} onCommit={commitWidth} />
      <ProjectPanel
        projects={projects}
        selectedId={projectId}
        detail={detail}
        detailError={detailError}
        chat={chat.status}
        switcher={<ViewSwitch view={view} onChange={setView} />}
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
