import type { OverseerCard, ProjectSummary } from "../api/types";
import type { ProjectActivity } from "./projectState";

/**
 * What a project card shows. The overseer's cards (`OverseerCard`) carry all of it; a project list entry
 * (`ProjectSummary`) lacks the Prime's model, whether it may edit, the spend and the question breakdown, so those
 * are optional and the card leaves them out when unknown.
 */
export type ProjectCardData = Omit<OverseerCard, "prime" | "spend" | "escalated_questions" | "triage_questions" | "roles"> & {
  prime: Omit<OverseerCard["prime"], "can_edit"> & { can_edit?: boolean };
  spend?: OverseerCard["spend"];
  escalated_questions?: number;
  triage_questions?: number;
};

/** A project list entry as a card (what the Projects page shows). */
export function summaryToCard(p: ProjectSummary): ProjectCardData {
  return {
    id: p.id,
    name: p.name,
    description: p.description,
    workspace: p.workspace,
    archived: !!p.archived_at,
    paused: !!p.paused_at,
    paused_at: p.paused_at,
    status: p.status,
    prime: { state: p.prime_busy ? "working" : "idle", busy: p.prime_busy, queued: 0, last_turn: p.last_turn ?? undefined },
    active_runs: p.active_runs,
    busy_workers: p.busy_workers,
    last_run_status: p.last_run_status,
    last_run_at: p.last_run_at,
    open_questions: p.open_questions ?? 0,
    last_activity: p.last_activity,
  };
}

/** The whole-project activity the shared state badge maps to a label. */
export function cardActivity(card: ProjectCardData): ProjectActivity {
  return {
    lastTurn: card.prime.last_turn,
    openQuestions: card.open_questions,
    paused: card.paused,
    activeRuns: card.active_runs,
    busyWorkers: card.busy_workers,
    primeBusy: card.prime.busy,
    lastRunStatus: card.last_run_status,
    lastRunAt: card.last_run_at,
  };
}

/** Active cards, then archived ones, each in the given order. */
export function cardSections<T extends { archived: boolean }>(cards: T[]): { active: T[]; archived: T[] } {
  return { active: cards.filter((c) => !c.archived), archived: cards.filter((c) => c.archived) };
}
