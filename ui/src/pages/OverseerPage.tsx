import { SurfaceHeader } from "../components/ui/SurfaceHeader";
import { PinsSection } from "../components/project/PinsSection";
import { PendingGrants } from "../components/grants/PendingGrants";
import { useGrants } from "../state/grants";
import { AttachmentsSection } from "../components/project/AttachmentsSection";
import { Icon } from "../components/Icon";
import { useEffect, useMemo, useState } from "react";
import { OVERSEER_ID, api } from "../api/client";
import { ChatPanel } from "../components/chat/ChatPanel";
import type { ChatTarget } from "../util/chatTarget";
import { NewProjectModal } from "../components/project/NewProjectModal";
import { useAuth } from "../state/auth";
import { useOverseerStream } from "../state/overseerState";
import { useNow } from "../util/format";
import { navigate } from "../util/nav";
import { ActiveProjectsBadge } from "../components/ActiveProjectsBadge";
import { cardWork, countActiveProjects } from "../util/activity";
import { ProjectCardList } from "../components/project/ProjectCards";
import { clampPanelWidth } from "../util/panel";
import { PanelResizer } from "../components/ui/PanelResizer";
import { ViewSwitch } from "../components/ui/ViewSwitch";
import { ModelDialog } from "../components/ui/ModelDialog";
import { modelLabel } from "../util/models";
import { usePersistedPanel } from "../state/usePersistedPanel";

const PANEL_KEYS = { view: "forge.overseerMobileView", width: "forge.overseerPanelWidth" };

/** The overseer's chat as a chat target (its endpoints live under a pseudo project id). */
const OVERSEER_TARGET: ChatTarget = { id: OVERSEER_ID, name: "Overseer", kind: "overseer", archived: false, paused: false, who: "the overseer" };

/** Home page: the overseer chat (left) and one card per project (right). */
export function OverseerPage({ msg = null }: { msg?: number | null }) {
  const { canManagePrime: allowed, primeRole, can } = useAuth();
  const grants = useGrants(can("operator"));
  const state = useOverseerStream();
  const now = useNow(true, 30000);
  const [creating, setCreating] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [ownModel, setOwnModel] = useState<{ model?: string | null; effort?: string | null } | null | undefined>(undefined);
  const [pickingOwn, setPickingOwn] = useState(false);
  useEffect(() => {
    if (allowed) void api.overseer().then((s) => setOwnModel(s.prime ?? null)).catch(() => {});
  }, [allowed]);
  const { page, view, setView, panelWidth, commitWidth } = usePersistedPanel(PANEL_KEYS, clampPanelWidth);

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
        <ProjectCardList cards={state.cards} now={now} onError={setError}>
          {state.loaded && state.cards.length === 0 && (
            <div className="chat-empty center">
              <div className="chat-empty-title">No projects yet</div>
              <p className="muted">Ask the overseer to create one, or press “New project”.</p>
            </div>
          )}
          {!state.loaded && <div className="muted pad">Loading…</div>}
        </ProjectCardList>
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
