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
}

/** Later events of the same stream (`event: event`). */
export type ChatEvent = { type: "entry"; entry: LogEntry } | { type: "status"; status: ChatStatus } | { type: string };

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
