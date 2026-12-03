import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { OVERSEER_ID, api } from "../api/client";
import type { OverseerCard, Project } from "../api/types";
import { hasRole } from "../api/types";
import { ChatPanel } from "../components/ChatPanel";
import { TurnChip } from "../components/TurnChip";
import { NewProjectModal } from "../components/ProjectPanel";
import { useAuth } from "../state/auth";
import { useOverseerStream } from "../state/overseerState";
import { navigate, useNow } from "../util/format";
import { activityLabel, primeDot, primeLabel, questionSummary, spendLine } from "../util/overseer";
import { clampPanelWidth } from "../util/selection";
import { PanelResizer } from "../components/ui/PanelResizer";
import { ViewSwitch, type MobileView } from "../components/ui/ViewSwitch";

const MOBILE_VIEW_KEY = "forge.overseerMobileView";
const PANEL_WIDTH_KEY = "forge.overseerPanelWidth";

/** The overseer's chat as a (pseudo) project, so the project chat panel can show it. */
const OVERSEER_AS_PROJECT: Project = { id: OVERSEER_ID, name: "Overseer", workspace: "", created_at: "", prime: {}, workers: {} };

function loadPanelWidth(): number | null {
  const n = Number(localStorage.getItem(PANEL_WIDTH_KEY));
  return Number.isFinite(n) && n > 0 ? n : null;
}

function CardMenu({ card, onError }: { card: OverseerCard; onError: (m: string | null) => void }) {
  const [open, setOpen] = useState(false);
  const ref = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!open) return;
    const close = (e: Event) => {
      if (ref.current && !ref.current.contains(e.target as Node)) setOpen(false);
    };
    document.addEventListener("mousedown", close);
    return () => document.removeEventListener("mousedown", close);
  }, [open]);
  const run = async (fn: () => Promise<unknown>, confirmText?: string) => {
    setOpen(false);
    if (confirmText && !confirm(confirmText)) return;
    onError(null);
    try {
      await fn();
    } catch (e) {
      onError((e as Error).message);
    }
  };
  const busy = card.prime.busy;
  return (
    <div className="row-menu" ref={ref}>
      <button className="row-menu-btn" aria-label={`Actions for ${card.name}`} aria-expanded={open} onClick={() => setOpen((o) => !o)}>
        ⋯
      </button>
      {open && (
        <div className="row-menu-pop">
          <button className="row-menu-item" onClick={() => navigate(`#/projects/${encodeURIComponent(card.id)}`)}>
            Open project
          </button>
          {!card.archived && (
            <button className="row-menu-item" onClick={() => void run(() => (card.paused ? api.resumeProject(card.id) : api.pauseProject(card.id)))}>
              {card.paused ? "Resume project" : "Pause project"}
            </button>
          )}
          {!card.archived && (
            <button className="row-menu-item" disabled={!busy} onClick={() => void run(() => api.stopChat(card.id))}>
              Stop Prime
            </button>
          )}
          {!card.archived && (
            <button
              className="row-menu-item"
              disabled={busy}
              onClick={() => void run(() => api.resetChat(card.id), `Start a new conversation with ${card.name}'s Prime? It forgets the current one.`)}
            >
              New conversation
            </button>
          )}
          {!card.archived && (
            <button
              className="row-menu-item"
              onClick={() => {
                const m = prompt(`Model for ${card.name}'s Prime (e.g. opus, sonnet; empty = default)`, card.prime.model ?? "");
                if (m !== null) void run(() => api.updateProject(card.id, { prime_model: m.trim() }));
              }}
            >
              Set model…
            </button>
          )}
          {!card.archived && (
            <button className="row-menu-item" onClick={() => void run(() => api.updateProject(card.id, { prime_can_edit: !card.prime.can_edit }))}>
              {card.prime.can_edit ? "Make Prime read-only" : "Let Prime edit"}
            </button>
          )}
          <button
            className="row-menu-item danger"
            disabled={!card.archived && (busy || card.active_runs > 0)}
            title={!card.archived && (busy || card.active_runs > 0) ? "Stop Prime and the runs first" : undefined}
            onClick={() =>
              void run(
                () => api.updateProject(card.id, { archived: !card.archived }),
                card.archived ? undefined : `Archive “${card.name}”? It becomes read-only until restored.`,
              )
            }
          >
            {card.archived ? "Restore project" : "Archive project"}
          </button>
        </div>
      )}
    </div>
  );
}

function ProjectCard({ card, now, onError }: { card: OverseerCard; now: number; onError: (m: string | null) => void }) {
  const q = questionSummary(card);
  return (
    <div className={`ov-card ${card.archived ? "archived" : ""} ${card.paused ? "paused" : ""}`}>
      <div className="ov-card-top">
        <span className={`ov-dot ${primeDot(card)}`} title={primeLabel(card)} />
        <a className="ov-name strong" href={`#/projects/${encodeURIComponent(card.id)}`} title={card.workspace}>
          {card.name}
        </a>
        {card.paused && <span className="tag st-paused">paused</span>}
        {card.archived && <span className="tag">archived</span>}
        <div className="spacer" />
        {card.prime.model && <span className="muted tiny ov-model">{card.prime.model}</span>}
        {!card.prime.can_edit && <span className="tag" title="Prime can't edit the workspace">read-only</span>}
        <CardMenu card={card} onError={onError} />
      </div>
      <div className={`ov-status ${card.status ? "" : "muted"}`}>{card.status ?? (card.description || "No status yet")}</div>
      <div className="ov-meta">
        {card.prime.state !== "idle" && !card.archived && (
          <span className={`tag ${card.prime.state === "working" ? "st-running" : ""}`}>
            {card.prime.state === "working" ? "Prime working" : `${card.prime.queued} queued`}
          </span>
        )}
        {!card.archived && card.prime.state === "idle" && <TurnChip turn={card.prime.last_turn} projectId={card.id} />}
        {card.active_runs > 0 && <span className="tag st-running">{card.active_runs} running</span>}
        {q && (
          <span className={`tag ${card.open_questions > 0 ? "tag-warn" : ""}`} title="Questions from this project">
            ? {q}
          </span>
        )}
        <span className="muted tiny">{activityLabel(card, now)}</span>
        <div className="spacer" />
        <span className="muted tiny" title="Spend (information)">
          {spendLine(card.spend)}
        </span>
      </div>
    </div>
  );
}

/** Home page: the overseer chat (left) and one card per project (right). */
export function OverseerPage() {
  const { me } = useAuth();
  const allowed = !me?.auth_enabled || hasRole(me?.user?.role, me?.policy?.prime_role ?? "admin");
  const state = useOverseerStream();
  const now = useNow(true, 30000);
  const [creating, setCreating] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [showArchived, setShowArchived] = useState(false);
  const page = useRef<HTMLDivElement>(null);
  const [view, setViewState] = useState<MobileView>(() => (localStorage.getItem(MOBILE_VIEW_KEY) === "project" ? "project" : "chat"));
  const setView = useCallback((v: MobileView) => {
    localStorage.setItem(MOBILE_VIEW_KEY, v);
    setViewState(v);
  }, []);
  const [panelWidth, setPanelWidth] = useState<number | null>(loadPanelWidth);
  const commitWidth = useCallback((w: number | null) => {
    if (w === null) {
      localStorage.removeItem(PANEL_WIDTH_KEY);
      page.current?.style.removeProperty("--pp-w");
    } else localStorage.setItem(PANEL_WIDTH_KEY, String(clampPanelWidth(w, page.current?.clientWidth ?? window.innerWidth)));
    setPanelWidth(w);
  }, []);

  const active = useMemo(() => state.cards.filter((c) => !c.archived), [state.cards]);
  const archived = useMemo(() => state.cards.filter((c) => c.archived), [state.cards]);
  const waiting = state.questions.filter((q) => q.status === "open" && q.triage !== "overseer").length;

  if (!allowed) {
    return (
      <div className="page">
        <div className="callout">The overseer requires the {me?.policy?.prime_role ?? "admin"} role. Projects are under “Projects”.</div>
      </div>
    );
  }
  return (
    <div className={`projects-page mv-${view}`} ref={page} style={panelWidth ? ({ "--pp-w": `${panelWidth}px` } as React.CSSProperties) : undefined}>
      <div className="chat-pane">
        <ChatPanel project={OVERSEER_AS_PROJECT} chat={state} switcher={<ViewSwitch view={view} onChange={setView} labels={["Chat", "Projects"]} />} />
      </div>
      <PanelResizer page={page} width={panelWidth} onCommit={commitWidth} />
      <div className="projects-panel ov-panel">
        <div className="pp-head">
          <span className="pp-title">Projects</span>
          {waiting > 0 && <span className="tag tag-warn" title="Questions waiting for you">{waiting} question{waiting === 1 ? "" : "s"}</span>}
          <div className="spacer" />
          <ViewSwitch view={view} onChange={setView} labels={["Chat", "Projects"]} />
          <button className="btn small primary" onClick={() => setCreating(true)}>
            + New project
          </button>
        </div>
        {error && <div className="callout error">{error}</div>}
        <div className="ov-cards">
          {state.loaded && state.cards.length === 0 && (
            <div className="chat-empty center">
              <div className="chat-empty-title">No projects yet</div>
              <p className="muted">Ask the overseer to create one, or press “New project”.</p>
            </div>
          )}
          {!state.loaded && <div className="muted pad">Loading…</div>}
          {active.map((c) => (
            <ProjectCard key={c.id} card={c} now={now} onError={setError} />
          ))}
          {archived.length > 0 && (
            <>
              <button className="link small pp-archived-toggle" onClick={() => setShowArchived((v) => !v)}>
                {showArchived ? "Hide" : "Show"} {archived.length} archived
              </button>
              {showArchived && archived.map((c) => <ProjectCard key={c.id} card={c} now={now} onError={setError} />)}
            </>
          )}
        </div>
      </div>
      {creating && (
        <NewProjectModal
          onClose={() => setCreating(false)}
          onCreated={(id) => {
            setCreating(false);
            navigate(`#/projects/${encodeURIComponent(id)}`);
          }}
        />
      )}
    </div>
  );
}
