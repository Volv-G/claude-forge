import { memo, useRef, useState } from "react";
import { api } from "../../api/client";
import { ProjectRefMenu } from "../ui/ProjectRefMenu";
import { ProjectStateBadge } from "../ProjectStateBadge";
import { QuestionChip } from "../ui/QuestionChip";
import { ModelDialog } from "../ui/ModelDialog";
import { useAction } from "../../state/useAction";
import { useOutsideClick } from "../../state/useOutsideClick";
import { navigate } from "../../util/nav";
import { modelLabel } from "../../util/models";
import { activityLabel, primeDot, primeLabel, questionSummary, spendLine } from "../../util/overseer";
import { cardActivity, cardSections, type ProjectCardData } from "../../util/projectCard";

type OnError = (message: string | null) => void;

/** The "⋯" menu of a project card: open, pause, stop Prime, new conversation, model, edit rights, archive. */
function CardMenu({ card, onError, onChanged }: { card: ProjectCardData; onError: OnError; onChanged?: () => void }) {
  const [open, setOpen] = useState(false);
  const [picking, setPicking] = useState(false);
  const ref = useRef<HTMLDivElement>(null);
  useOutsideClick(ref, open, () => setOpen(false));
  const { run: act } = useAction(onError);
  const run = (fn: () => Promise<unknown>, confirmText?: string) => {
    setOpen(false);
    return act(fn, { confirmText, after: onChanged });
  };
  const busy = card.prime.busy;
  const canEdit = card.prime.can_edit;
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
          {!card.archived && canEdit !== undefined && (
            <button className="row-menu-item" onClick={() => void run(() => api.updateProject(card.id, { prime_can_edit: !canEdit }))}>
              {canEdit ? "Make Prime read-only" : "Let Prime edit"}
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
          onSave={async (model, effort) => {
            await api.updateProject(card.id, { prime_model: model, prime_effort: effort });
            onChanged?.();
          }}
          onClose={() => setPicking(false)}
        />
      )}
    </div>
  );
}

/** One project: name, project-ref control, status line, state badge, runs, questions, last activity, spend, menu. */
export const ProjectCard = memo(function ProjectCard({
  card,
  now,
  onError,
  selected = false,
  onSelect,
  onChanged,
}: {
  card: ProjectCardData;
  now: number;
  onError: OnError;
  /** Highlights the card (the Projects page's open project). */
  selected?: boolean;
  /** Makes the card clickable (selects the project instead of following links). */
  onSelect?: (id: string) => void;
  /** After a menu action changed the project (lists that do not stream reload here). */
  onChanged?: () => void;
}) {
  const q = questionSummary({ open_questions: card.open_questions, escalated_questions: card.escalated_questions ?? 0, triage_questions: card.triage_questions ?? 0 });
  const select = (e: React.MouseEvent) => {
    if (!onSelect) return;
    // Links, buttons and menus inside the card keep their own behaviour.
    if ((e.target as HTMLElement).closest("a, button, .row-menu, .proj-ref")) return;
    onSelect(card.id);
  };
  return (
    <div
      className={`ov-card ${card.archived ? "archived" : ""} ${card.paused ? "paused" : ""}${selected ? " selected" : ""}${onSelect ? " selectable" : ""}`}
      onClick={select}
    >
      <div className="ov-card-top">
        <span className={`ov-dot ${primeDot(card)}`} title={primeLabel(card)} />
        <a
          className="ov-name strong"
          href={`#/projects/${encodeURIComponent(card.id)}`}
          title={card.workspace}
          onClick={(e) => {
            if (!onSelect) return;
            e.preventDefault();
            onSelect(card.id);
          }}
        >
          {card.name}
        </a>
        <ProjectRefMenu name={card.name} id={card.id} />
        {card.paused && <span className="tag st-paused">paused</span>}
        {card.archived && <span className="tag">archived</span>}
        <div className="spacer" />
        {(card.prime.model || card.prime.effort) && <span className="muted tiny ov-model">{modelLabel(card.prime.model, card.prime.effort)}</span>}
        {card.prime.can_edit === false && <span className="tag" title="Prime can't edit the workspace">read-only</span>}
        <CardMenu card={card} onError={onError} onChanged={onChanged} />
      </div>
      <div className={`ov-status ${card.status ? "" : "muted"}`}>{card.status ?? (card.description || "No status yet")}</div>
      <div className="ov-meta">
        {card.prime.state !== "idle" && !card.archived && (
          <span className={`tag ${card.prime.state === "working" ? "st-running" : ""}`}>
            {card.prime.state === "working" ? "Prime working" : `${card.prime.queued} queued`}
          </span>
        )}
        {!card.archived && <ProjectStateBadge projectId={card.id} activity={cardActivity(card)} />}
        {card.active_runs > 0 && <span className="tag st-running">{card.active_runs} running</span>}
        <QuestionChip project={card.id} count={card.open_questions} onOpen={() => (onSelect ? onSelect(card.id) : navigate(`#/projects/${encodeURIComponent(card.id)}`))} />
        {q && card.open_questions === 0 && (
          <span className="tag" title="Questions from this project">
            ? {q}
          </span>
        )}
        <span className="muted tiny">{activityLabel(card, now)}</span>
        <div className="spacer" />
        {card.spend && (
          <span className="muted tiny" title="Spend (information)">
            {spendLine(card.spend)}
          </span>
        )}
      </div>
    </div>
  );
});

/**
 * A responsive grid of project cards: the active ones, then the archived ones behind a toggle. The caller passes
 * the (filtered, sorted) cards and may add `children` (empty and loading notes) ahead of the cards.
 */
export function ProjectCardList({
  cards,
  now,
  onError,
  selectedId,
  onSelect,
  onChanged,
  openArchived = false,
  scroll = true,
  children,
}: {
  cards: ProjectCardData[];
  now: number;
  onError: OnError;
  selectedId?: string | null;
  onSelect?: (id: string) => void;
  onChanged?: () => void;
  /** Keep the archived cards visible (e.g. the selected project is archived). */
  openArchived?: boolean;
  /** The list scrolls itself (a panel that does not); false lets the surrounding panel scroll. */
  scroll?: boolean;
  children?: React.ReactNode;
}) {
  const [showArchived, setShowArchived] = useState(false);
  const { active, archived } = cardSections(cards);
  const card = (c: ProjectCardData) => (
    <ProjectCard key={c.id} card={c} now={now} onError={onError} selected={c.id === selectedId} onSelect={onSelect} onChanged={onChanged} />
  );
  const open = showArchived || openArchived;
  return (
    <div className={`ov-cards${scroll ? "" : " flow"}`}>
      {children}
      {active.map(card)}
      {archived.length > 0 && (
        <>
          <button className="link small pp-archived-toggle" onClick={() => setShowArchived((v) => !v)}>
            {open ? "Hide" : "Show"} {archived.length} archived
          </button>
          {open && archived.map(card)}
        </>
      )}
    </div>
  );
}
