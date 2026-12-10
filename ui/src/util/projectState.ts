import type { TurnStatus } from "../api/types";
import { turnChip } from "./turnStatus.ts";

// (Plain helpers, no runtime imports beyond turnStatus: unit-tested with node's type stripping.)

/** What the whole project is doing, as far as the UI knows (every field optional: older servers lack some). */
export interface ProjectActivity {
  /** Prime's latest end_turn status. */
  lastTurn?: TurnStatus | null;
  /** Open questions the user should answer. */
  openQuestions?: number;
  /** Paused project (or backlog / usage hold). */
  paused?: boolean;
  /** Runs running now. */
  activeRuns?: number;
  /** Workers busy now. */
  busyWorkers?: number;
  /** Prime is in a turn. */
  primeBusy?: boolean;
  /** Status of the project's newest run (`failed` = it failed or was denied and nothing newer superseded it). */
  lastRunStatus?: string | null;
  /** When the newest run was created (ISO); lets a newer Prime turn supersede its failure. */
  lastRunAt?: string | null;
}

export interface ProjectState {
  /** waiting | paused | working | blocked | failed | turn (a plain turn chip: done, waiting for run, ...) */
  kind: "waiting" | "paused" | "working" | "blocked" | "failed" | "turn";
  label: string;
  tone: "ok" | "wait" | "warn" | "err" | "run" | "off";
  title: string;
  /** Question to open, when Prime's own turn named one. */
  questionId?: string;
}

/** Creation time of the newest run; null without runs. */
export function latestRunAt(runs: { created_at: string }[]): string | null {
  let best: string | null = null;
  for (const r of runs) if (!best || r.created_at > best) best = r.created_at;
  return best;
}

/** Status of the newest run (by creation time); null without runs. */
export function latestRunStatus(runs: { status: string; created_at: string }[]): string | null {
  let best: { status: string; created_at: string } | null = null;
  for (const r of runs) if (!best || r.created_at > best.created_at) best = r;
  return best ? best.status : null;
}

/**
 * The state badge of a project, from the whole project and not only Prime's last end_turn. Precedence:
 * waiting for you, paused, working (any run, worker or Prime turn), blocked, failed, then Prime's own last turn
 * (done / waiting for run / ...). null = nothing to show.
 */
export function projectState(a: ProjectActivity): ProjectState | null {
  const t = a.lastTurn ?? null;
  const questions = a.openQuestions ?? 0;
  if (questions > 0 || t?.status === "waiting_for_human") {
    const n = questions > 0 ? `${questions} open question${questions === 1 ? "" : "s"}` : "";
    return { kind: "waiting", label: "waiting for you", tone: "warn", title: n || turnChip(t)?.title || "Waiting for your answer", questionId: t?.question_id };
  }
  if (a.paused) return { kind: "paused", label: "paused", tone: "off", title: "Paused: no new Prime turns or runs" };
  const runs = a.activeRuns ?? 0;
  const workers = a.busyWorkers ?? 0;
  if (runs > 0 || workers > 0 || a.primeBusy || t?.status === "running") {
    const parts = [runs > 0 ? `${runs} run${runs === 1 ? "" : "s"}` : "", workers > 0 ? `${workers} worker${workers === 1 ? "" : "s"}` : "", a.primeBusy ? "Prime" : ""].filter(Boolean);
    return { kind: "working", label: runs > 0 ? `running ${runs}` : "working", tone: "run", title: parts.length ? `Active: ${parts.join(", ")}` : "A turn is in progress" };
  }
  if (t?.status === "blocked") {
    const c = turnChip(t)!;
    return { kind: "blocked", label: c.label, tone: c.tone, title: c.title };
  }
  // A failed run is superseded by a Prime turn that ended after the run was created.
  const superseded = !!(t?.ended_at && a.lastRunAt && t.ended_at > a.lastRunAt);
  if (a.lastRunStatus === "failed" && !superseded) return { kind: "failed", label: "failed", tone: "err", title: "The latest run failed or was denied" };
  const c = turnChip(t);
  return c ? { kind: "turn", label: c.label, tone: c.tone, title: c.title, questionId: c.questionId } : null;
}
