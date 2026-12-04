import type { ForgeEvent } from "./pages";
import type { Question } from "./questions";
import type { LogEntry, RunSummary, TurnStatus } from "./runs";

/** An image attached to a chat message; the text refers to it as `[label]`. */
export interface ChatImage {
  label: string;
  file: string;
  media_type: string;
}

export interface ChatStatus {
  busy: boolean;
  queued: number;
  session_id?: string;
  /** The agent's own cost (all its turns). */
  total_cost_usd: number;
  /** Cost of all runs of the project (workers and agent nodes, deleted ones too). */
  runs_cost_usd?: number;
  last_error?: string;
  last_turn?: TurnStatus;
  /** Approximate size of the agent's context in tokens (unknown after a restart, reset or compaction). */
  context_tokens?: number;
  /** A /compact turn is running. */
  compacting?: boolean;
}

export interface ChatSnapshot {
  seq: number;
  entries: LogEntry[];
  status: ChatStatus;
  runs: RunSummary[];
  /** Open and recent questions agents asked the user. */
  questions?: Question[];
}

export type ChatEvent =
  | { type: "entry"; entry: LogEntry }
  | { type: "status"; status: ChatStatus }
  | { type: "run"; run: RunSummary }
  | { type: "project"; reason: "workers" | "pipelines" | "settings" | "worktrees" | "pins" }
  | { type: "question"; question: Question }
  | { type: "forge_event"; event: ForgeEvent };
