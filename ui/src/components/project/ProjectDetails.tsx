import { Icon } from "../Icon";
import { PagesSection } from "../PagesSection";
import { BacklogsSection } from "./BacklogsSection";
import { PinsSection } from "./PinsSection";
import { useAuth } from "../../state/auth";
import { fmtCost, fmtRelative } from "../../util/format";
import { navigate } from "../../util/nav";
import { PRIME_AGENT, agentHref } from "../../util/agents";
import { Copyable } from "../common";
import { TriggersSection } from "../TriggersSection";
import { WorkersSection } from "./WorkersSection";
import { GraphsSection } from "./GraphsSection";
import { RunsSection } from "./RunsSection";
import { ProjectActions } from "./ProjectActions";
import { PrimeEditMode } from "./PrimeEditMode";
import { PrimeModel } from "./PrimeModel";
import { WorkspaceFolder } from "./WorkspaceFolder";
import { ProjectReviewPolicy } from "./ProjectReviewPolicy";
import { ModelsSection } from "./ModelsSection";
import { ToolchainSection } from "./ToolchainSection";
import { WorktreeSection } from "./WorktreeSection";
import { AppSection } from "./AppSection";
import { ImprovementsSection } from "./ImprovementsSection";
import { AttachmentsSection } from "./AttachmentsSection";
import { PanelSections, type PanelSectionDef } from "../ui/PanelSections";
import { PROJECT_PANEL_KEY } from "../../util/panelLayout";
import { GrantsSection } from "../grants/GrantsSection";
import type { ChatStatus, ProjectDetail } from "../../api/types";

export function ProjectDetails({
  detail,
  chat,
  onChanged,
  onDeleted,
  leading = [],
}: {
  /** Sections of the same pane that come with it (the "Projects" list), in the same reorderable container. */
  leading?: PanelSectionDef[];
  detail: ProjectDetail;
  chat: ChatStatus | null;
  onChanged: () => void;
  onDeleted: () => void;
}) {
  const { canManagePrime: canManage, can } = useAuth();
  const p = detail.project;
  const status = chat ?? detail.chat;
  const allWorkers = Object.values(p.workers);
  const anyRunning = detail.runs.some((r) => r.status === "running");

  const manage = can("operator") && !p.archived_at;
  const sections: PanelSectionDef[] = [
    { id: "access", title: "Access", content: <GrantsSection projectId={p.id} /> },
    { id: "pins", title: "Pins", content: <PinsSection scope={{ project: p.id }} canManage={manage} /> },
    { id: "backlogs", title: "Backlogs", content: <BacklogsSection projectId={p.id} canManage={manage} /> },
    { id: "pages", title: "Pages", content: <PagesSection projectId={p.id} canManage={canManage} /> },
    {
      id: "workers",
      title: "Workers",
      badge: allWorkers.length || undefined,
      content: <WorkersSection projectId={p.id} workers={allWorkers} worktrees={detail.worktrees ?? []} models={p.models} canManage={canManage} onChanged={onChanged} />,
    },
    { id: "models", title: "Models", content: <ModelsSection p={p} canManage={canManage} onChanged={onChanged} /> },
    { id: "worktrees", title: "Worktrees", badge: detail.worktrees?.length || undefined, content: <WorktreeSection p={p} /> },
    { id: "toolchain", title: "Toolchain", content: <ToolchainSection projectId={p.id} refreshKey={JSON.stringify(p.toolchain ?? null)} /> },
    { id: "app", title: "App", content: <AppSection projectId={p.id} app={p.app} canManage={canManage} /> },
    { id: "improvements", title: "Improvements", content: <ImprovementsSection projectId={p.id} /> },
    { id: "attachments", title: "Attachments", content: <AttachmentsSection chatId={p.id} canView={canManage} canEditSettings={can("admin")} onChanged={onChanged} /> },
    {
      id: "knowledge",
      title: "Knowledge",
      content: (
        <div className="pdetail-section">
          <div className="pdetail-h">
            <div className="spacer" />
            <button className="link small" onClick={() => navigate(`#/projects/${encodeURIComponent(p.id)}/knowledge`)}>
              Open
            </button>
          </div>
          <div className="muted small">Notes the investigator keeps so nobody finds the same thing out twice.</div>
        </div>
      ),
    },
    { id: "pipelines", title: "Pipelines", badge: detail.pipelines.length || undefined, content: <GraphsSection projectId={p.id} pipelines={detail.pipelines} /> },
    {
      id: "triggers",
      title: "Triggers",
      content: (
        <TriggersSection
          projectId={p.id}
          canManage={canManage}
          archived={!!p.archived_at}
          choices={{ pipelines: detail.pipelines.map((pl) => pl.name), workers: allWorkers.map((w) => w.name), worktrees: (detail.worktrees ?? []).map((w) => w.id) }}
        />
      ),
    },
    { id: "runs", title: "Runs", badge: detail.runs.length || undefined, content: <RunsSection runs={detail.runs} /> },
  ];

  const projectSection: PanelSectionDef = {
    id: "project",
    title: "Project",
    content: (
      <div className="pdetail-section">
        {p.archived_at && (
          <div className="callout small">
            Archived {fmtRelative(p.archived_at)} — read-only: no chat, no new runs.
          </div>
        )}
        <ProjectActions p={p} busy={status.busy} anyRunning={anyRunning} canManage={canManage} onChanged={onChanged} onDeleted={onDeleted} />
        {p.status && (
          <p className="pdetail-status" title="Set by Prime: what the project is focused on / waiting for">
            <span className="muted tiny">Status</span> {p.status}
          </p>
        )}
        {p.paused_at && <p className="pdetail-desc"><span className="tag st-paused">paused</span> No new Prime turns or runs until resumed; messages queue.</p>}
        {p.description && <p className="pdetail-desc">{p.description}</p>}
        <div className="kv-mini">
          <span className="muted">workspace</span>
          <WorkspaceFolder p={p} canManage={canManage} onChanged={onChanged} />
          <a className="worker-link prime-link" href={agentHref(p.id, PRIME_AGENT)} title="Open: what Prime is doing and has done">
            <Icon name="prime" size={20} /> Prime<span className="link-chev" aria-hidden="true"> ›</span>
          </a>
          <span>
            {status.busy ? <span className="st-running">◐ working</span> : <span className="muted">idle</span>}
            {status.queued > 0 && <span className="muted"> · {status.queued} queued</span>}
            <span className="muted"> · {fmtCost(status.total_cost_usd)}</span>
            <span className="muted"> · </span>
            <PrimeModel p={p} busy={status.busy} canManage={canManage} onChanged={onChanged} />
            <span className="muted"> · </span>
            <PrimeEditMode p={p} busy={status.busy} canManage={canManage} onChanged={onChanged} />
          </span>
          <span className="muted">human review</span>
          <ProjectReviewPolicy p={p} canManage={canManage} onChanged={onChanged} />
          {(p.prime.fork_from || p.prime.resumed_from) && (
            <>
              <span className="muted">session</span>
              <span className="small">
                {p.prime.fork_from ? (
                  <span title="Prime forks this Claude Code session on its next message">
                    continues <Copyable text={p.prime.fork_from} /> on the next message
                  </span>
                ) : (
                  <span title="Prime's conversation was forked from this Claude Code session">
                    forked from <Copyable text={p.prime.resumed_from!} />
                  </span>
                )}
              </span>
            </>
          )}
        </div>
      </div>
    ),
  };

  return (
    <div className="pdetail">
      <PanelSections storageKey={PROJECT_PANEL_KEY} sections={[...leading, projectSection, ...sections]} />
    </div>
  );
}
