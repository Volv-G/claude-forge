import { SurfaceHeader } from "../components/ui/SurfaceHeader";
import { ProjectRefMenu } from "../components/ui/ProjectRefMenu";
import { PinsSection } from "../components/project/PinsSection";
import { PendingGrants } from "../components/grants/PendingGrants";
import { useGrants } from "../state/grants";
import { AttachmentsSection } from "../components/project/AttachmentsSection";
import { Icon } from "../components/Icon";
import { useEffect, useMemo, useRef, useState } from "react";
import { OVERSEER_ID, api } from "../api/client";
import type { OverseerCard } from "../api/types";
import { ChatPanel } from "../components/chat/ChatPanel";
import type { ChatTarget } from "../util/chatTarget";
import { ProjectStateBadge } from "../components/ProjectStateBadge";
import { NewProjectModal } from "../components/project/NewProjectModal";
import { useAuth } from "../state/auth";
import { useOverseerStream } from "../state/overseerState";
import { useNow } from "../util/format";
import { navigate } from "../util/nav";
import { ActiveProjectsBadge } from "../components/ActiveProjectsBadge";
import { cardWork, countActiveProjects } from "../util/activity";
import { activityLabel, primeDot, primeLabel, questionSummary, spendLine } from "../util/overseer";
import { clampPanelWidth } from "../util/panel";
import { PanelResizer } from "../components/ui/PanelResizer";
import { ViewSwitch } from "../components/ui/ViewSwitch";
import { useAction } from "../state/useAction";
import { useOutsideClick } from "../state/useOutsideClick";
import { ModelDialog } from "../components/ui/ModelDialog";
import { modelLabel } from "../util/models";
import { usePersistedPanel } from "../state/usePersistedPanel";
import { QuestionChip } from "../components/ui/QuestionChip";

const PANEL_KEYS = { view: "forge.overseerMobileView", width: "forge.overseerPanelWidth" };

/** The overseer's chat as a chat target (its endpoints live under a pseudo project id). */
const OVERSEER_TARGET: ChatTarget = { id: OVERSEER_ID, name: "Overseer", kind: "overseer", archived: false, paused: false, who: "the overseer" };

function CardMenu({ card, onError }: { card: OverseerCard; onError: (m: string | null) => void }) {
  const [open, setOpen] = useState(false);
  const [picking, setPicking] = useState(false);
  const ref = useRef<HTMLDivElement>(null);
  useOutsideClick(ref, open, () => setOpen(false));
  const { run: act } = useAction(onError);
  const run = (fn: () => Promise<unknown>, confirmText?: string) => {
    setOpen(false);
    return act(fn, { confirmText });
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
                setOpen(false);
                setPicking(true);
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
      {picking && (
        <ModelDialog
          title={`Model of ${card.name}'s Prime`}
          model={card.prime.model}
          effort={card.prime.effort}
          inherit="Claude Code's default"
          onSave={(model, effort) => api.updateProject(card.id, { prime_model: model, prime_effort: effort })}
          onClose={() => setPicking(false)}
        />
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
        <ProjectRefMenu name={card.name} id={card.id} />
        {card.paused && <span className="tag st-paused">paused</span>}
        {card.archived && <span className="tag">archived</span>}
        <div className="spacer" />
        {(card.prime.model || card.prime.effort) && <span className="muted tiny ov-model">{modelLabel(card.prime.model, card.prime.effort)}</span>}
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
        {!card.archived && (
          <ProjectStateBadge
            projectId={card.id}
            activity={{
              lastTurn: card.prime.last_turn,
              openQuestions: card.open_questions,
              paused: card.paused,
              activeRuns: card.active_runs,
              busyWorkers: card.busy_workers,
              primeBusy: card.prime.busy,
              lastRunStatus: card.last_run_status,
              lastRunAt: card.last_run_at,
            }}
          />
        )}
        {card.active_runs > 0 && <span className="tag st-running">{card.active_runs} running</span>}
        <QuestionChip project={card.id} count={card.open_questions} onOpen={() => navigate(`#/projects/${encodeURIComponent(card.id)}`)} />
        {q && card.open_questions === 0 && (
          <span className="tag" title="Questions from this project">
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
export function OverseerPage({ msg = null }: { msg?: number | null }) {
  const { canManagePrime: allowed, primeRole, can } = useAuth();
  const grants = useGrants(can("operator"));
  const state = useOverseerStream();
  const now = useNow(true, 30000);
  const [creating, setCreating] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [showArchived, setShowArchived] = useState(false);
  const [ownModel, setOwnModel] = useState<{ model?: string | null; effort?: string | null } | null | undefined>(undefined);
  const [pickingOwn, setPickingOwn] = useState(false);
  useEffect(() => {
    if (allowed) void api.overseer().then((s) => setOwnModel(s.prime ?? null)).catch(() => {});
  }, [allowed]);
  const { page, view, setView, panelWidth, commitWidth } = usePersistedPanel(PANEL_KEYS, clampPanelWidth);

  const active = useMemo(() => state.cards.filter((c) => !c.archived), [state.cards]);
  const archived = useMemo(() => state.cards.filter((c) => c.archived), [state.cards]);
  const waiting = state.questions.filter((q) => q.status === "open" && q.triage !== "overseer").length;
  // Live from the overseer stream's cards: the "Projects" tab counts the projects working right now.
  const working = useMemo(() => countActiveProjects(state.cards.map(cardWork)), [state.cards]);
  const switchLabels: [React.ReactNode, React.ReactNode] = [
    "Chat",
    <>
      Projects
      <ActiveProjectsBadge count={working} />
    </>,
  ];

  if (!allowed) {
    return (
      <div className="page">
        <div className="callout">The overseer requires the {primeRole} role. Projects are under “Projects”.</div>
      </div>
    );
  }
  return (
    <div className={`projects-page mv-${view}`} ref={page} style={panelWidth ? ({ "--pp-w": `${panelWidth}px` } as React.CSSProperties) : undefined}>
      <div className="chat-pane">
        <ChatPanel target={OVERSEER_TARGET} chat={state} switcher={<ViewSwitch view={view} onChange={setView} labels={switchLabels} />} focusMsg={msg} />
      </div>
      <PanelResizer page={page} width={panelWidth} onCommit={commitWidth} />
      <div className="projects-panel ov-panel">
        <SurfaceHeader
          className="pp-head"
          icon={<Icon name="runs" size={22} />}
          title="Projects"
          badges={waiting > 0 && <span className="tag tag-warn" title="Questions waiting for you">{waiting} question{waiting === 1 ? "" : "s"}</span>}
          actions={
            <>
              <ViewSwitch view={view} onChange={setView} labels={switchLabels} />
              <button className="btn small" title="The overseer's own model and effort" onClick={() => setPickingOwn(true)}>
                Overseer model{ownModel ? `: ${modelLabel(ownModel.model, ownModel.effort)}` : ""}
              </button>
              <a className="btn small" href="#/overseer/improvements" title="Reports of the self-improvement analysis over all projects">
                Improvements
              </a>
              <button className="btn small primary" onClick={() => setCreating(true)}>
                + New project
              </button>
            </>
          }
        />
        {error && <div className="callout error">{error}</div>}
        <PendingGrants grants={grants.data?.grants ?? []} helper={grants.data?.helper ?? null} onChanged={grants.reload} />
        <PinsSection scope="overseer" canManage={allowed} />
        <AttachmentsSection chatId={OVERSEER_ID} canView={allowed} />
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
      {pickingOwn && (
        <ModelDialog
          title="The overseer's model"
          model={ownModel?.model}
          effort={ownModel?.effort}
          inherit="Claude Code's default"
          onSave={async (model, effort) => {
            const r = await api.setOverseerModel({ model, effort });
            setOwnModel(r);
          }}
          onClose={() => setPickingOwn(false)}
        />
      )}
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
