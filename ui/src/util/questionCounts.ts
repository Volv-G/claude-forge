import type { ProjectSummary, Question } from "../api/types";

/** Open questions the user should answer: the overseer still triaging a question keeps it hidden (as in the question dialog). */
export function isUserQuestion(q: Pick<Question, "status" | "triage">): boolean {
  return q.status === "open" && q.triage !== "overseer";
}

/** Per-project counts of the questions the user should answer (answered, dismissed, cancelled and overseer-triaged ones don't count). */
export function questionCountsByProject(questions: Pick<Question, "project" | "status" | "triage">[]): Record<string, number> {
  const out: Record<string, number> = {};
  for (const q of questions) {
    if (!q.project || !isUserQuestion(q)) continue;
    out[q.project] = (out[q.project] ?? 0) + 1;
  }
  return out;
}

/** "1 question", "2 questions". */
export function questionChipLabel(n: number): string {
  return `${n} question${n === 1 ? "" : "s"}`;
}

/** Tooltip and accessible name of the chip. */
export function questionChipTitle(n: number): string {
  return `${questionChipLabel(n)} waiting for you: click to answer`;
}

/**
 * The project list with the open-question count of `liveProject` taken from its live chat stream (the list itself is
 * refreshed on a slow poll and on stream events), so the chip changes the moment a question is asked or answered.
 */
export function withLiveQuestionCount(projects: ProjectSummary[] | null, liveProject: string | null, live: Question[] | null): ProjectSummary[] | null {
  if (!projects || !liveProject || !live) return projects;
  const n = questionCountsByProject(live.map((q) => ({ ...q, project: q.project ?? liveProject })))[liveProject] ?? 0;
  return projects.map((p) => (p.id === liveProject && p.open_questions !== n ? { ...p, open_questions: n } : p));
}

/** A click on a question chip: which project's questions the dialog should show again (even if minimized). */
let pending: { project: string; at: number } | null = null;
/** A request nobody honoured within this time is dropped, so it cannot pop a dialog open much later. */
const PENDING_MS = 5000;
export const SHOW_QUESTIONS_EVENT = "forge:show-questions";

export function requestShowQuestions(project: string): void {
  pending = { project, at: Date.now() };
  window.dispatchEvent(new Event(SHOW_QUESTIONS_EVENT));
}
/** The pending request, once (the dialog calls this when it can honour it). */
export function takeShowQuestions(matches: (project: string) => boolean): string | null {
  if (pending !== null && Date.now() - pending.at > PENDING_MS) pending = null;
  if (pending === null || !matches(pending.project)) return null;
  const p = pending.project;
  pending = null;
  return p;
}
