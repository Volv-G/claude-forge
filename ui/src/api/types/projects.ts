import type { ChatStatus } from "./chat";
import type { PipelineListItem, RunSummary, TurnStatus } from "./runs";
import type { ReviewPolicy } from "./reviews";
import type { ProjectModels, Worker, WorktreeInfo } from "./workers";

export interface Project {
  id: string;
  name: string;
  description?: string;
  workspace: string;
  created_at: string;
  created_by?: string;
  prime: {
    session_id?: string;
    model?: string;
    effort?: string;
    /** Imported Claude Code session Prime's next conversation forks from. */
    fork_from?: string;
    /** Session the current conversation was forked from. */
    resumed_from?: string;
    /** Prime may edit the workspace and run commands (default true); false = read-only. */
    can_edit?: boolean;
    last_turn?: TurnStatus;
  };
  workers: Record<string, Worker>;
  /** Env var templates for runs in a worktree ({{ worktree.id|name|worker|slug|path }}). */
  worktree_env?: Record<string, string>;
  /** Folders (path templates) deleted when a worktree is merged/removed; unset: the CARGO_TARGET_DIR template of worktree_env. */
  worktree_cleanup?: string[];
  /** Build folders of new worktrees seeded from a template folder; absent = off. */
  worktree_seed?: { from: string; to?: string }[];
  /** Absolute folders file pins may point into (besides the workspace, attachments and active grants). */
  pin_roots?: string[];
  /** Archived projects are read-only (no chat, no new runs). */
  archived_at?: string;
  /** Paused: no new Prime turns and no new runs (messages queue). */
  paused_at?: string;
  /** One-line status set by Prime (what the project is focused on / waiting for). */
  status?: string;
  /** Knowledge base settings. */
  knowledge?: { auto_recall: boolean; k: number };
  /** Model settings; absent while at the defaults. */
  models?: ProjectModels;
  /** Build/test/lint/format/typecheck commands, env and wrapper (docs/design/pipeline-library.md). */
  toolchain?: import("./library").ToolchainSettings;
  /** How to start a throwaway instance of the project's app (docs/screenshots.md). */
  app?: import("./screenshots").AppSetting;
  /** Shared library settings: pinned shared versions. */
  library?: { pins?: Record<string, number> };
  /** The project's human review policy (unset: never). */
  human_review?: ReviewPolicy | null;
  /** File attachment limits and type lists (absent while at the defaults). */
  attachments?: import("../../util/attachments").AttachmentLimits;
}

export interface ProjectSummary {
  id: string;
  name: string;
  description?: string;
  workspace: string;
  created_at: string;
  worker_count: number;
  pipeline_count: number;
  run_count: number;
  active_runs: number;
  /** Open questions the user should answer (not those the overseer still triages). Absent from older servers. */
  open_questions?: number;
  prime_busy: boolean;
  /** Prime's latest end_turn status. Absent from older servers. */
  last_turn?: import("./runs").TurnStatus | null;
  /** Workers busy now. Absent from older servers. */
  busy_workers?: number;
  /** Status of the newest run (`failed` also covers denied). Absent from older servers or without runs. */
  last_run_status?: string | null;
  /** Creation time of the newest run. */
  last_run_at?: string | null;
  last_activity?: string;
  archived_at?: string;
  paused_at?: string;
  status?: string;
}

export interface ProjectDetail {
  project: Project;
  pipelines: PipelineListItem[];
  runs: RunSummary[];
  chat: ChatStatus;
  worktrees?: WorktreeInfo[];
}

export interface CreateProjectRequest {
  name: string;
  description?: string;
  workspace?: string;
  /** Claude Code session id (or, for admins, a server path to a .jsonl) for Prime to continue. */
  resume?: string;
}

/** A Claude Code session the server can read (GET /api/sessions). */
export interface SessionInfo {
  session_id: string;
  folder: string;
  workspace: string;
  workspace_exact: boolean;
  title?: string | null;
  first_user_message?: string | null;
  last_modified?: string | null;
  size_bytes: number;
  message_count: number;
  store: string;
  path: string;
}

export interface SessionList {
  sessions: SessionInfo[];
  total: number;
  searched: string[];
  note?: string;
}

/** What `PUT /projects/{id}/workspace` found (docs/projects-api.md). */
export interface WorkspacePlan {
  workspace: string;
  previous: string;
  warnings: string[];
  worktrees: { id: string; detail: string }[];
  shared_with: string[];
}

export interface WorkspaceChangeResult {
  applied: boolean;
  plan: WorkspacePlan;
  project?: Project;
}
