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

/** A file attached to a chat message or an answer; the text refers to it as `[file-1]`. A snapshot of the stored attachment (it may have been deleted since). */
export interface ChatFile {
  label: string;
  /** The attachment id (`api/.../attachments/<id>`). */
  id: string;
  name: string;
  size: number;
  media_type: string;
}

/** A stored attachment of a project (or the overseer), as `GET .../attachments` lists it. */
export interface AttachmentItem {
  id: string;
  /** The original file name. */
  name: string;
  /** The sanitised name on disk (inside `<dir>/<id>/`). */
  stored: string;
  size: number;
  media_type: string;
  kind: import("../../util/attachments").FileKind;
  uploaded_by: string;
  uploaded_at: string;
  sent_at?: string;
  /** The interactive page it was uploaded through (page files are never sent from a chat). */
  page?: { id: string; created_at: string };
  /** Relative download URL (`api/...`). */
  url: string;
}

/** `GET .../attachments`: where they are stored, their total and the limits. */
export interface AttachmentList {
  dir: string;
  total_bytes: number;
  limits: import("../../util/attachments").AttachmentLimits;
  items: AttachmentItem[];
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
