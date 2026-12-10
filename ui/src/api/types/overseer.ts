import type { ChatStatus } from "./chat";
import type { Question } from "./questions";
import type { LogEntry, TurnStatus } from "./runs";

export interface OverseerCard {
  id: string;
  name: string;
  description?: string;
  workspace: string;
  archived: boolean;
  paused: boolean;
  paused_at?: string;
  /** The project's one-line status, set by its Prime. */
  status?: string;
  prime: { state: "idle" | "working" | "queued"; busy: boolean; queued: number; model?: string; effort?: string; can_edit: boolean; last_error?: string; last_turn?: TurnStatus };
  active_runs: number;
  busy_workers?: number;
  last_run_status?: string | null;
  last_run_at?: string | null;
  /** Open questions the user can see. */
  open_questions: number;
  escalated_questions: number;
  /** Questions the overseer still decides on. */
  triage_questions: number;
  /** Number of roles (each has one worker per place it works in). */
  roles: number;
  last_activity?: string;
  spend: { today: number; week: number; total: number };
}

export interface OverseerSnapshot {
  seq: number;
  entries: LogEntry[];
  status: ChatStatus;
  /** The overseer's own model and effort. */
  prime?: { model?: string | null; effort?: string | null } | null;
  projects: OverseerCard[];
  questions: Question[];
  available: boolean;
}
