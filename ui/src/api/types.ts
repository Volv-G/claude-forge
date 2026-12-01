// Mirrors crates/forge-core/src/spec.rs, crates/forge-core/src/validate.rs and
// crates/forge-engine/src/model.rs. serde field names / enum values are
// snake_case as written there; `Option<T>` with skip_serializing_if becomes an
// optional field, plain `Option<T>` may arrive as `null`.

export type JsonValue = null | boolean | number | string | JsonValue[] | { [key: string]: JsonValue };
export type JsonObject = { [key: string]: JsonValue };

// ---------------------------------------------------------------- spec.rs

export type ValueType = "any" | "string" | "number" | "integer" | "boolean" | "object" | "array";

export interface InputSpec {
  name: string;
  type?: ValueType;
  description?: string;
  default?: JsonValue;
  optional?: boolean;
}

export interface OutputSpec {
  name: string;
  type?: ValueType;
  description?: string;
  optional?: boolean;
}

export interface TaskImpl {
  command?: string[];
  script?: string;
  shell?: JsonValue;
  cwd?: string;
  env?: Record<string, string>;
  stdin?: string;
  allow_failure?: boolean;
}

export interface AgentImpl {
  runtime?: string;
  /** Project worker (permanent session) to run as. */
  worker?: string;
  prompt: string;
  system_prompt?: string;
  model?: string;
  effort?: string;
  permission_mode?: string;
  allowed_tools?: string[];
  disallowed_tools?: string[];
  cwd?: string;
  resume?: string;
  fork?: boolean;
  max_turns?: number;
  max_budget_usd?: number;
  env?: Record<string, string>;
  extra_args?: string[];
}

export interface GraphImpl {
  nodes: Record<string, NodeSpec>;
  output_values?: Record<string, JsonValue>;
}

export type OnExhausted = "fail" | "succeed";

export interface LoopImpl {
  nodes: Record<string, NodeSpec>;
  until?: string;
  max_iterations: number;
  on_exhausted: OnExhausted;
  output_values?: Record<string, JsonValue>;
}

/** `#[serde(flatten)]`-ed into ComponentSpec and NodeSpec. */
export interface ComponentBody {
  inputs?: InputSpec[];
  outputs?: OutputSpec[];
  task?: TaskImpl;
  agent?: AgentImpl;
  graph?: GraphImpl;
  loop?: LoopImpl;
  nodes?: Record<string, NodeSpec>;
  output_values?: Record<string, JsonValue>;
}

export interface ComponentSpec extends ComponentBody {
  name?: string;
  description?: string;
}

export interface NodeSpec extends ComponentBody {
  component?: string;
  arguments?: Record<string, JsonValue>;
  when?: string;
  depends_on?: string[];
  retries?: number;
  timeout_secs?: number;
  display_name?: string;
  description?: string;
}

export type NodeKind = "task" | "agent" | "graph" | "loop";

// ------------------------------------------------------------ validate.rs

export interface Diagnostic {
  /** Slash-separated location, e.g. `nodes/fix_loop/nodes/test`. */
  path: string;
  message: string;
}

// --------------------------------------------------------------- model.rs

export const ROOT_EXECUTION_ID = "root";

export type RunStatus = "running" | "succeeded" | "failed" | "cancelled";

export type ExecStatus = "pending" | "running" | "succeeded" | "failed" | "skipped" | "cancelled";

export type ExecKind = "pipeline" | "task" | "agent" | "graph" | "loop" | "iteration";

export interface AgentInfo {
  runtime: string;
  session_id?: string;
  model?: string;
  permission_mode?: string;
  cwd?: string;
  num_turns: number;
  cost_usd: number;
  accepts_input: boolean;
  pid?: number;
  /** Project worker (permanent session) this agent node ran as. */
  worker?: string;
}

export interface TaskInfo {
  command_line: string;
  cwd?: string;
  exit_code?: number;
  pid?: number;
}

export interface LoopInfo {
  iteration: number;
  max_iterations: number;
  until?: string;
  converged: boolean;
}

export interface Execution {
  id: string;
  parent?: string;
  node_id: string;
  name: string;
  kind: ExecKind;
  component?: string;
  description?: string;
  status: ExecStatus;
  depends_on: string[];
  inputs: JsonValue;
  outputs: JsonValue;
  error?: string;
  skip_reason?: string;
  when?: string;
  attempt: number;
  max_attempts: number;
  started_at?: string;
  ended_at?: string;
  agent?: AgentInfo;
  task?: TaskInfo;
  loop?: LoopInfo;
}

export interface Run {
  id: string;
  pipeline_name: string;
  label?: string;
  created_by?: string;
  spec: ComponentSpec;
  arguments: JsonValue;
  workspace: string;
  status: RunStatus;
  paused: boolean;
  created_at: string;
  ended_at?: string;
  error?: string;
  outputs: JsonValue;
  executions: Record<string, Execution>;
}

export type RunOrigin = "user" | "prime";

export interface RunSummary {
  id: string;
  pipeline_name: string;
  label?: string;
  created_by?: string;
  status: RunStatus;
  paused: boolean;
  created_at: string;
  ended_at?: string;
  error?: string;
  workspace: string;
  project_id?: string;
  origin?: RunOrigin;
  /** Number of task/agent executions per ExecStatus. */
  counts: Partial<Record<ExecStatus, number>>;
  cost_usd: number;
}

export type LogBody =
  | { kind: "stdout"; text: string }
  | { kind: "stderr"; text: string }
  | { kind: "system"; text: string }
  | { kind: "agent_init"; session_id: string; model: string | null; cwd: string | null }
  | { kind: "agent_text"; text: string }
  | { kind: "agent_thinking"; text: string }
  | { kind: "tool_use"; id: string; name: string; input: JsonValue }
  | { kind: "tool_result"; tool_use_id: string; content: string; is_error: boolean }
  | { kind: "user_message"; text: string; author?: string }
  | { kind: "notice"; text: string; level: NoticeLevel; run_id?: string }
  | { kind: "run_started"; run_id: string; pipeline: string; label?: string }
  | {
      kind: "agent_result";
      subtype: string;
      is_error: boolean;
      num_turns: number;
      cost_usd: number;
      result: string | null;
      structured_output: JsonValue | null;
    };

export type NoticeLevel = "info" | "success" | "warning" | "error";

export type LogEntry = { seq: number; ts: string } & LogBody;

export type RunEvent =
  | { type: "run"; run: RunSummary }
  | { type: "execution"; execution: Execution }
  | { type: "log"; execution_id: string; entry: LogEntry };

export type EventEnvelope = { seq: number; run_id: string } & RunEvent;

// ------------------------------------------------------------ HTTP shapes

export interface Health {
  ok: boolean;
  version: string;
  claude_bin: string | null;
  auth_enabled?: boolean;
}

// ---- access control (crates/forge-server/src/auth.rs, lib.rs `me`) ----

/** Ordered: viewer < operator < admin. */
export type Role = "viewer" | "operator" | "admin";

export const ROLE_RANK: Record<Role, number> = { viewer: 0, operator: 1, admin: 2 };

export function hasRole(role: Role | undefined, min: Role): boolean {
  return role !== undefined && ROLE_RANK[role] >= ROLE_RANK[min];
}

export interface Policy {
  inline_pipelines_role: Role;
  /** Minimum role to create projects and chat with Prime. */
  prime_role?: Role;
  workspace_roots: string[];
  default_workspace: string;
}

export interface Me {
  authenticated: boolean;
  auth_enabled: boolean;
  user?: { username: string; role: Role };
  policy?: Policy;
}

export interface UserInfo {
  username: string;
  role: Role;
  disabled: boolean;
  created_at: string;
  last_login?: string;
}

export interface PipelineListItem {
  name: string;
  description?: string;
  file: string;
  inputs: InputSpec[];
  diagnostics: Diagnostic[];
}

export interface PipelineDetail {
  name: string;
  file: string;
  spec: ComponentSpec;
  yaml: string;
  diagnostics: Diagnostic[];
}

export interface ValidateResponse {
  spec?: ComponentSpec;
  diagnostics: Diagnostic[];
  error?: string;
}

export interface StartRunRequest {
  pipeline?: string;
  yaml?: string;
  arguments?: JsonObject;
  workspace?: string;
  label?: string;
  /** Project id: project pipelines resolve first, workspace defaults to the project's. */
  project?: string;
}

export interface Snapshot {
  seq: number;
  run: Run;
}

// ------------------------------------------- projects / Prime (docs/projects-api.md)

export interface Worker {
  name: string;
  role: string;
  model?: string;
  permission_mode?: string;
  allowed_tools: string[];
  disallowed_tools: string[];
  /** Set once the worker has run: it "has memory". */
  session_id?: string;
  cwd?: string;
  created_at: string;
  last_used_at?: string;
  busy: boolean;
}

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
    /** Imported Claude Code session Prime's next conversation forks from. */
    fork_from?: string;
    /** Session the current conversation was forked from. */
    resumed_from?: string;
    /** Prime may edit the workspace and run commands (default true); false = read-only. */
    can_edit?: boolean;
  };
  workers: Record<string, Worker>;
  /** Archived projects are read-only (no chat, no new runs). */
  archived_at?: string;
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
  prime_busy: boolean;
  last_activity?: string;
  archived_at?: string;
}

export interface ChatStatus {
  busy: boolean;
  queued: number;
  session_id?: string;
  total_cost_usd: number;
  last_error?: string;
}

export interface ProjectDetail {
  project: Project;
  pipelines: PipelineListItem[];
  runs: RunSummary[];
  chat: ChatStatus;
}

export interface CreateProjectRequest {
  name: string;
  description?: string;
  workspace?: string;
  /** Claude Code session id (or, for admins, a server path to a .jsonl) for Prime to continue. */
  resume?: string;
}

export interface ChatSnapshot {
  seq: number;
  entries: LogEntry[];
  status: ChatStatus;
  runs: RunSummary[];
}

export type ChatEvent =
  | { type: "entry"; entry: LogEntry }
  | { type: "status"; status: ChatStatus }
  | { type: "run"; run: RunSummary };
