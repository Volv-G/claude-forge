import type { TurnStatus } from "./runs";

/** A built-in worker type (GET /api/worker-types). */
export interface WorkerType {
  id: string;
  display_name: string;
  summary: string;
  role: string;
  model?: string | null;
  effort?: string | null;
  permission_mode?: string | null;
  allowed_tools: string[];
  disallowed_tools: string[];
  kind?: string | null;
}

/** Where a resolved model came from. */
export type ModelSource = "node" | "worker" | "project_type_default" | "type" | "default" | "advisor";

/** A model and/or effort choice. */
export interface ModelChoice {
  model?: string;
  effort?: string;
}

/** The project's model settings (Project.models; absent while at the defaults). */
export interface ProjectModels {
  /** Per built-in role (API: worker type), the project's default. */
  type_defaults?: Record<string, ModelChoice>;
  /** The model optimizer's mode. */
  selection: "off" | "advise" | "auto";
  /** Models the optimizer may choose from, cheapest first. */
  allowed: string[];
}

/** GET /api/models: what the model and effort pickers offer. */
export interface ModelsInfo {
  aliases: string[];
  efforts: string[];
  effort_support: { model: string; efforts: string[] }[];
  auto: string;
  default_note: string;
}

/** A worker's effective definition: template + overrides + the project's worker_context. */
export interface ResolvedWorker {
  role: string;
  model?: string | null;
  effort?: string | null;
  model_source?: ModelSource;
  /** An effort is set but the model doesn't support it, so it is dropped. */
  effort_dropped?: boolean;
  permission_mode?: string | null;
  allowed_tools: string[];
  disallowed_tools: string[];
}

export interface Worker {
  name: string;
  /** Custom worker: the whole role. Typed worker: only the extra instructions. */
  role: string;
  /** Built-in type the worker is linked to; absent = custom worker. */
  type?: string;
  resolved?: ResolvedWorker;
  model?: string;
  effort?: string;
  permission_mode?: string;
  allowed_tools: string[];
  disallowed_tools: string[];
  /** One memory (session) per place the worker works: "" = main workspace, else a worktree id. */
  instances: Record<string, WorkerInstance>;
  created_at: string;
  /** Running somewhere (any worker). */
  busy: boolean;
  /** Role marker: `investigator` records knowledge. */
  kind?: string;
}

export interface WorkerInstance {
  /** Set once the worker has run there: it "has memory". */
  session_id?: string;
  cwd?: string;
  last_used_at?: string;
  /** Short tags saying what this worker is dedicated to (roles have no labels). */
  labels?: string[];
  busy?: boolean;
}

/** A git worktree owned by a worker (docs/worktrees.md). */
export interface WorktreeInfo {
  id: string;
  worker: string;
  name: string;
  branch: string;
  base: string;
  path: string;
  created_at: string;
  exists: boolean;
  ahead?: number;
  behind?: number;
  dirty?: number;
  active_runs: string[];
  /** Labels of the role's worker in this worktree. */
  labels?: string[];
}

/** One execution of a worker, or one Prime turn (no run/exec ids). */
export interface ActivityItem {
  run_id?: string;
  run_label?: string;
  pipeline?: string;
  /** Execution id like `code#2`. */
  exec_id?: string;
  /** `running`, `succeeded`, `failed`, `cancelled`, ... */
  status: string;
  awaiting_human: boolean;
  started_at?: string;
  ended_at?: string;
  cost_usd: number;
  turns: number;
  /** Tool calls (Prime turns). */
  steps?: number;
  summary: string;
}

export interface InstanceActivity {
  /** Worktree id; "" is the main workspace. */
  worktree: string;
  /** What this worker is dedicated to. */
  labels?: string[];
  session_id: string | null;
  busy: boolean;
  current: ActivityItem | null;
  recent: ActivityItem[];
  totals: { executions: number; cost_today_usd: number; cost_total_usd: number };
  last_used_at: string | null;
  last_turn?: TurnStatus;
}

export interface AgentActivity {
  kind: "worker" | "prime";
  name: string;
  model: string | null;
  role: string;
  total_cost_usd: number;
  instances: InstanceActivity[];
}
