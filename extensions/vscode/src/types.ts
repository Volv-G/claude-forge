// The parts of Forge's REST API the extension uses (see docs/projects-api.md in the repository).

/** One selected range; lines are 1-based and inclusive. */
export interface CodeRange {
  start_line: number;
  end_line: number;
  code?: string;
  truncated?: boolean;
}

/** The code a chat message is about (`POST /api/projects/{id}/chat` `context`). */
export interface CodeContext {
  source: "vscode";
  /** Relative to the Forge workspace or worktree root, `/` separators. */
  path: string;
  ranges?: CodeRange[];
  language?: string;
  branch?: string;
  commit?: string;
  dirty?: boolean;
  worktree?: string;
}

export interface WorktreeRef {
  id: string;
  branch: string;
  path: string;
}

export type MatchKind = "path" | "repo_branch" | "repo";

/** `GET /api/workspaces/resolve` -> `{ matches }`. */
export interface ResolveMatch {
  project: string;
  project_name: string;
  worktree: WorktreeRef | null;
  match: MatchKind;
  /** Absolute path on the Forge machine (`/`). */
  root: string;
  /** The folder below the root (`/`, empty at the root). */
  subdir: string;
}

/** A chat transcript entry (`{seq, ts, kind, ...}`); only the fields the extension reads. */
export interface LogEntry {
  seq: number;
  ts: string;
  kind: string;
  text?: string;
  author?: string;
  context?: CodeContext;
  level?: string;
  steer?: boolean;
  name?: string;
  question?: string;
  status?: string;
}

export interface ChatStatus {
  busy: boolean;
  queued: number;
  last_error?: string;
}

/** `GET /api/projects/{id}/chat/events`: the first event and after a resync. */
export interface ChatSnapshot {
  seq: number;
  entries: LogEntry[];
  status: ChatStatus;
  /** The project's open reviews (only for callers with the Prime role). */
  reviews?: Review[];
}

/** Later events of the same stream (`event: event`). */
export type ChatEvent =
  | { type: "entry"; entry: LogEntry }
  | { type: "status"; status: ChatStatus }
  | { type: "review"; review: Review }
  | { type: string };

export interface Me {
  authenticated: boolean;
  auth_enabled: boolean;
  user?: { username: string; role: "viewer" | "operator" | "admin" };
  policy?: { prime_role?: "viewer" | "operator" | "admin" };
}

export interface ProjectSummary {
  id: string;
  name: string;
  workspace: string;
  archived_at?: string | null;
}

export interface PostChatResult {
  ok: boolean;
  queued: boolean;
  steered: boolean;
  seq?: number;
}

// ---- human reviews (docs/projects-api.md, "Human reviews") ------------------------------------

export type ReviewStatus = "open" | "approved" | "approved_forward" | "changes_requested" | "given_up" | "cancelled";

export type ReviewSubject =
  | { kind: "change"; workspace: string; worktree?: string | null; branch?: string | null; base_commit: string; tree: string }
  | { kind: "document"; workspace: string; path?: string | null; snapshot: string };

export interface ReviewComment {
  id: string;
  /** Relative to the checkout, `/` separators; empty: about the review as a whole. */
  path: string;
  /** 1-based. */
  line: number;
  side: "head" | "base";
  body: string;
  author: string;
  created_at: string;
  round: number;
}

export interface Review {
  id: string;
  project?: string | null;
  run_id: string;
  round: number;
  title: string;
  summary: string;
  subject: ReviewSubject;
  policy: { policy: "always" | "until_waived" | "never"; source: unknown };
  feedback_open: boolean;
  merges: boolean;
  status: ReviewStatus;
  comments: ReviewComment[];
  message?: string | null;
  converted?: string | null;
  decided_by?: string | null;
  /** The labels of the decisions offered (list and detail routes; not on the chat stream). */
  options?: string[];
  /** `GET /api/reviews` only. */
  project_name?: string;
}

export interface ChangedFile {
  path: string;
  old_path?: string | null;
  status: "A" | "M" | "D" | "R";
  binary: boolean;
  additions: number;
  deletions: number;
  symlink: boolean;
}

export interface ReviewRound {
  id: string;
  round: number;
  status: ReviewStatus;
  message?: string | null;
  comments: ReviewComment[];
  decided_by?: string | null;
}

/** `GET /api/projects/{id}/reviews/{rid}`. */
export interface ReviewDetail extends Review {
  options: string[];
  files: ChangedFile[];
  files_error?: string;
  rounds: ReviewRound[];
  /** The checkout (change) or the document (design) on the Forge machine. */
  local_path: string;
  forge_instance: string;
}

export type Decision = "approve" | "approve_forward" | "request_changes" | "give_up";

/** `POST …/decision`. */
export interface DecisionResult {
  review: Review;
  converted?: string | null;
}
