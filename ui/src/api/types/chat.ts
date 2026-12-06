import type { ForgeEvent } from "./pages";
import type { Question } from "./questions";
import type { Review } from "./reviews";
import type { LogEntry, RunSummary, TurnStatus } from "./runs";

/** An image attached to a chat message; the text refers to it as `[label]`. */
export interface ChatImage {
  label: string;
  file: string;
  media_type: string;
}

/** One selected range of a code question; lines are 1-based and inclusive. */
export interface CodeRange {
  start_line: number;
  end_line: number;
  /** The selected text (capped by the client); absent when it didn't fit. */
  code?: string;
  truncated?: boolean;
}

/** The code a chat message is about (a question from the VS Code extension). */
export interface CodeContext {
  source: "vscode";
  /** Relative to the workspace or worktree root. */
  path: string;
  /** Absent/empty: the whole file. */
  ranges?: CodeRange[];
  language?: string;
  branch?: string;
  commit?: string;
  /** The file had uncommitted changes on the user's side. */
  dirty?: boolean;
  /** The Forge worktree id the client resolved its folder to. */
  worktree?: string;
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
  /** The turn is paused until the Claude usage limit resets. */
  held_until?: string;
}

export interface ChatSnapshot {
  seq: number;
  entries: LogEntry[];
  status: ChatStatus;
  runs: RunSummary[];
  /** Open and recent questions agents asked the user. */
  questions?: Question[];
  /** Open human reviews of the project. */
  reviews?: Review[];
}

export type ChatEvent =
  | { type: "entry"; entry: LogEntry }
  | { type: "status"; status: ChatStatus }
  | { type: "run"; run: RunSummary }
  | { type: "project"; reason: "workers" | "pipelines" | "settings" | "worktrees" | "pins" }
  | { type: "question"; question: Question }
  /** A human review opened or changed (the chat view doesn't use it yet). */
  | { type: "review"; review: Review }
  | { type: "forge_event"; event: ForgeEvent };
