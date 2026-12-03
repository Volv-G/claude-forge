// Mirrors crates/forge-pipeline/src/spec.rs, crates/forge-pipeline/src/validate.rs and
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

/** `any` node config (graph model v2, docs/graph-model.md). */
export interface AnyImpl {
  max_activations: number;
}

/** An input binding: a wire string (`node.output.path`), a literal, or the long form. */
export type InputWire = JsonValue | { from?: string; value?: JsonValue; required?: boolean; default?: JsonValue };

/** `#[serde(flatten)]`-ed into ComponentSpec. */
export interface ComponentBody {
  inputs?: InputSpec[];
  outputs?: OutputSpec[];
  task?: TaskImpl;
  agent?: AgentImpl;
  if?: TaskImpl;
  any?: AnyImpl;
  nodes?: Record<string, NodeSpec>;
  /** Pipeline outputs: name -> wire (`node.output.path`). */
  output_values?: Record<string, JsonValue>;
}

export interface ComponentSpec extends ComponentBody {
  name?: string;
  description?: string;
}

export interface NodeSpec {
  component?: string;
  task?: TaskImpl;
  agent?: AgentImpl;
  if?: TaskImpl;
  any?: AnyImpl;
  /** Input name -> wire (or literal). `enabled` is the special skip input. */
  inputs?: Record<string, InputWire>;
  arguments?: Record<string, InputWire>;
  outputs?: OutputSpec[];
  retries?: number;
  timeout_secs?: number;
  display_name?: string;
  description?: string;
}

export type NodeKind = "task" | "agent" | "if" | "any";

// ------------------------------------------------- view.rs (resolved graph)

/** One input or output port of a node. */
export interface GraphPort {
  name: string;
  type?: string;
  /** Inputs: the wire (`node.output.path`) this input is bound to. */
  from?: string;
  literal?: JsonValue;
  required?: boolean;
  default?: JsonValue;
  /** The special `enabled` port. */
  special?: boolean;
}

export interface GraphNode {
  id: string;
  kind: NodeKind;
  name: string;
  component?: string;
  description?: string;
  inputs: GraphPort[];
  /** Declared outputs first, then builtins, then `enabled`. */
  outputs: GraphPort[];
  /** The implementation's configuration (prompt, script, worker, ...). */
  config: Record<string, JsonValue>;
  max_activations?: number;
  retries?: number;
  timeout_secs?: number;
}

/** A wire from one exact output to one exact input. */
export interface GraphWire {
  id: string;
  /** Source node id, or `pipeline` for a pipeline input. */
  from_node: string;
  from_output: string;
  /** JSON path applied to the value (`.items[0]`), empty if none. */
  path: string;
  to_node: string;
  to_input: string;
  required: boolean;
}

export interface GraphOutput {
  name: string;
  from_node?: string;
  from_output?: string;
  path: string;
  literal?: JsonValue;
}

export interface GraphView {
  nodes: GraphNode[];
  wires: GraphWire[];
  pipeline_inputs: InputSpec[];
  outputs: GraphOutput[];
}

// ------------------------------------------------------------ validate.rs

export interface Diagnostic {
  /** Slash-separated location, e.g. `nodes/fix_loop/nodes/test`. */
  path: string;
  message: string;
}

// --------------------------------------------------------------- model.rs

export const ROOT_EXECUTION_ID = "root";

export type RunStatus = "running" | "succeeded" | "failed" | "cancelled";

export type ExecStatus = "pending" | "running" | "succeeded" | "failed" | "skipped" | "cancelled" | "superseded";

/** "graph" | "loop" | "iteration" | "legacy" only occur in runs recorded before graph model v2;
 *  the UI still renders them until the port-based UI lands. */
export type ExecKind = "pipeline" | "task" | "agent" | "if" | "any" | "graph" | "loop" | "iteration" | "legacy";

export type TurnState = "done" | "waiting_for_run" | "waiting_for_human" | "blocked" | "unfinished" | "interrupted" | "running";

/** How an agent's turn ended (docs/turns.md). */
export interface TurnStatus {
  status: TurnState | (string & {});
  summary: string;
  question_id?: string;
  run_ids?: string[];
  reason?: string;
  started_at: string;
  ended_at?: string;
  retries: number;
  /** "done" inferred: the turn ended without end_turn and nothing was pending. */
  implicit?: boolean;
  recovery?: boolean;
}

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
  last_turn?: TurnStatus;
}

export interface TaskInfo {
  command_line: string;
  cwd?: string;
  exit_code?: number;
  pid?: number;
}

/** Pre-v2 runs only. */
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
  /** Which activation of the node this is (from 1); execution ids are `<node>#<n>`. */
  activation?: number;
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
  /** Pre-v2 runs only. */
  when?: string;
  attempt: number;
  max_attempts: number;
  started_at?: string;
  ended_at?: string;
  agent?: AgentInfo;
  task?: TaskInfo;
  /** Blocked on a question it asked the user (ask_human). */
  awaiting_human?: boolean;
  /** Pre-v2 runs only. */
  loop?: LoopInfo;
}

export interface Run {
  id: string;
  pipeline_name: string;
  label?: string;
  created_by?: string;
  project_id?: string;
  spec: ComponentSpec;
  /** Resolved graph for rendering; absent for runs recorded before graph model v2. */
  graph?: GraphView;
  arguments: JsonValue;
  workspace: string;
  /** Worktree id (`<worker>/<name>`) the run works in. */
  worktree?: string;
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
  worktree?: string;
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
  | { kind: "user_message"; text: string; author?: string; images?: ChatImage[]; steer?: boolean }
  | { kind: "notice"; text: string; level: NoticeLevel; run_id?: string; steer?: boolean }
  | { kind: "run_started"; run_id: string; pipeline: string; label?: string }
  | {
      kind: "question";
      id: string;
      asker: string;
      question: string;
      context?: string;
      options?: string[];
      status: "answered" | "dismissed" | "cancelled";
      answer?: string;
      by?: string;
      run_id?: string;
    }
  | {
      kind: "agent_result";
      subtype: string;
      is_error: boolean;
      num_turns: number;
      cost_usd: number;
      result: string | null;
      structured_output: JsonValue | null;
      /** How the turn ended (project chats). */
      turn?: TurnStatus;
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
  commit?: string;
  self_deploy?: boolean;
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
  /** Extra folders (--sessions-dir) the server can read Claude Code sessions from. */
  session_dirs?: string[];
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
  graph?: GraphView;
  yaml: string;
  diagnostics: Diagnostic[];
}

export interface ValidateResponse {
  spec?: ComponentSpec;
  graph?: GraphView;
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
  /** Worktree id (`<worker>/<name>`) of the project: becomes the run's workspace. */
  worktree?: string;
}

/** An image attached to a chat message; the text refers to it as `[label]`. */
export interface ChatImage {
  label: string;
  file: string;
  media_type: string;
}

export interface Snapshot {
  seq: number;
  run: Run;
}

// ------------------------------------------- projects / Prime (docs/projects-api.md)

/** A built-in worker type (GET /api/worker-types). */
export interface WorkerType {
  id: string;
  display_name: string;
  summary: string;
  role: string;
  model?: string | null;
  permission_mode?: string | null;
  allowed_tools: string[];
  disallowed_tools: string[];
  kind?: string | null;
}

/** A worker's effective definition: template + overrides + the project's worker_context. */
export interface ResolvedWorker {
  role: string;
  model?: string | null;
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
  permission_mode?: string;
  allowed_tools: string[];
  disallowed_tools: string[];
  /** One memory (session) per place the worker works: "" = main workspace, else a worktree id. */
  instances: Record<string, WorkerInstance>;
  created_at: string;
  /** Running somewhere (any instance). */
  busy: boolean;
  /** Role marker: `investigator` records knowledge. */
  kind?: string;
}

export interface WorkerInstance {
  /** Set once the worker has run there: it "has memory". */
  session_id?: string;
  cwd?: string;
  last_used_at?: string;
  /** Short tags saying what this instance is dedicated to (roles have no labels). */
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
  /** Labels of the worker's instance in this worktree. */
  labels?: string[];
}

export function workerHasMemory(w: Worker): boolean {
  return Object.values(w.instances ?? {}).some((i) => !!i.session_id);
}

export function workerLastUsed(w: Worker): string | undefined {
  return Object.values(w.instances ?? {})
    .map((i) => i.last_used_at)
    .filter((t): t is string => !!t)
    .sort()
    .pop();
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
    last_turn?: TurnStatus;
  };
  workers: Record<string, Worker>;
  /** Env var templates for runs in a worktree ({{ worktree.id|name|worker|slug|path }}). */
  worktree_env?: Record<string, string>;
  /** Folders (path templates) deleted when a worktree is merged/removed; unset: the CARGO_TARGET_DIR template of worktree_env. */
  worktree_cleanup?: string[];
  /** Archived projects are read-only (no chat, no new runs). */
  archived_at?: string;
  /** Paused: no new Prime turns and no new runs (messages queue). */
  paused_at?: string;
  /** One-line status set by Prime (what the project is focused on / waiting for). */
  status?: string;
  /** Knowledge base settings. */
  knowledge?: { auto_recall: boolean; k: number };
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
  paused_at?: string;
  status?: string;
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
  | { type: "project"; reason: "workers" | "pipelines" | "settings" | "worktrees" }
  | { type: "question"; question: Question }
  | { type: "forge_event"; event: ForgeEvent };

export type EventSourceKind = "schedule" | "webhook" | "run" | "page" | "question" | "manual" | "system";
export type Target = "prime" | { worker: string; worktree?: string };

/** An event on a project's event bus (docs/events.md). */
export interface ForgeEvent {
  id: string;
  project: string;
  ts: string;
  source: { kind: EventSourceKind; id?: string };
  type: string;
  data: unknown;
  actor?: { kind: "user" | "guest" | "agent" | "system"; name: string };
  targets?: Target[];
}

export type QuestionStatus = "open" | "answered" | "dismissed" | "cancelled";

/** A question an agent (Prime or a pipeline agent / worker) asked the user. */
export interface Question {
  /** `Q<n>`, unique within the project (or the run, for runs without a project). */
  id: string;
  project?: string;
  run_id?: string;
  asker: { kind: "prime" | "agent"; run_id?: string; exec_id?: string; worker?: string; instance?: string };
  question: string;
  options: string[];
  multiple: boolean;
  allow_free_text: boolean;
  context?: string;
  wait: boolean;
  status: QuestionStatus;
  created_at: string;
  resolved_at?: string;
  resolved_by?: string;
  answer?: { choices: string[]; text?: string };
  explanation?: string;
  /** Open question whose asking node is gone (e.g. after a restart). */
  asker_gone?: boolean;
  /** Goes straight to the user (never triaged by the overseer). */
  direct?: boolean;
  /** \`overseer\`: the overseer decides first (hidden from the user); \`escalated\`: passed on to the user. */
  triage?: "overseer" | "escalated";
  /** The overseer's note when it escalated. */
  escalation_note?: string;
}

// ---- the overseer (docs/overseer.md) ----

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
  prime: { state: "idle" | "working" | "queued"; busy: boolean; queued: number; model?: string; can_edit: boolean; last_error?: string; last_turn?: TurnStatus };
  active_runs: number;
  /** Open questions the user can see. */
  open_questions: number;
  escalated_questions: number;
  /** Questions the overseer still decides on. */
  triage_questions: number;
  workers: number;
  last_activity?: string;
  spend: { today: number; week: number; total: number };
}

export interface OverseerSnapshot {
  seq: number;
  entries: LogEntry[];
  status: ChatStatus;
  projects: OverseerCard[];
  questions: Question[];
  available: boolean;
}

// ------------------------------------------- agent activity (GET .../workers/{name}/activity, .../prime/activity)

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
  /** What this instance is dedicated to. */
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

export interface QuestionAnswer {
  choices?: string[];
  text?: string;
}

// ---- Interactive pages (docs/pages.md) ----

export interface PageSummary {
  id: string;
  title: string;
  current_version: number;
  targets: Target[];
  created_by: string;
  created_at: string;
  updated_at: string;
  /** Path of the public link, relative to the Forge root: `p/<project>/<page>/<secret>`. Only sent to users who may manage pages (operator+); absent for viewers. */
  share_path?: string;
  last_event: string | null;
}

export interface PageDetail extends PageSummary {
  source: string;
  state: unknown;
  versions: { version: number; bytes: number; modified: string | null }[];
}

// ---- triggers (docs/triggers.md) ----

export type TriggerSource =
  | { kind: "schedule"; cron?: string; every?: string; timezone?: string; timezone_effective?: string }
  | { kind: "webhook"; secret?: string; github_secret?: string }
  | { kind: "event"; type: string; source_kind?: string; source_id?: string; where?: { path: string; equals: unknown }[] }
  | { kind: "manual" };

export type TriggerTarget =
  | { kind: "run"; pipeline: string; arguments?: Record<string, unknown>; worktree?: string | null; label?: string | null }
  | { kind: "prime"; message: string }
  | { kind: "worker"; name: string; worktree?: string | null; message: string };

export interface TriggerOutcome {
  status: "started" | "delivered" | "queued" | "skipped" | "failed";
  run_id?: string;
  reason?: string;
}

export interface Trigger {
  id: string;
  name: string;
  enabled: boolean;
  source: TriggerSource;
  target: TriggerTarget;
  overlap: "skip" | "queue" | "parallel";
  caps: { max_firings_per_day?: number; max_cost_usd_per_day?: number };
  created_by?: string;
  created_at: string;
  last_fired_at?: string;
  last_result?: TriggerOutcome;
  /** Schedules: the next fire time (null when paused). */
  next_fire?: string | null;
  /** Webhooks: `hooks/<project>/<id>`, relative to the app root. */
  webhook_path?: string;
  project?: string;
}

/** What the editor sends (create) or changes (update). */
export type TriggerInput = Partial<Pick<Trigger, "name" | "enabled" | "source" | "target" | "overlap" | "caps">>;

export interface TriggerHistoryEntry {
  at: string;
  source: { kind?: string; [k: string]: unknown };
  outcome: TriggerOutcome;
}

// -- knowledge base (docs/knowledge.md) ---------------------------------------

export type KnowledgeScope = "project" | "global";
export type KnowledgeStatusName = "active" | "pending_approval" | "rejected" | "archived" | "superseded";

export interface KnowledgeAuthor {
  kind: string;
  name: string;
  worker?: string;
  worktree?: string;
}

export interface KnowledgeSource {
  run_id?: string;
  exec_id?: string;
  project?: string;
}

export interface KnowledgeRefs {
  files: string[];
  commit?: string;
}

/** A note in a list or a search result (the body is only in [KnowledgeNote]). */
export interface KnowledgeHit {
  id: string;
  scope: KnowledgeScope;
  title: string;
  /** Matches of a full-text hit are wrapped in the brackets U+27E6 and U+27E7. */
  snippet: string;
  score: number;
  cosine?: number;
  bm25?: number;
  tags: string[];
  author: KnowledgeAuthor;
  source: KnowledgeSource;
  refs: KnowledgeRefs;
  status: KnowledgeStatusName;
  created_at: string;
  updated_at: string;
  age_days: number;
  recall_count: number;
  /** Feedback of agents (rate_note). */
  used: number;
  irrelevant: number;
  wrong: number;
  stale?: boolean;
}

export interface KnowledgeNote {
  id: string;
  scope: KnowledgeScope;
  title: string;
  body: string;
  tags: string[];
  author: KnowledgeAuthor;
  source: KnowledgeSource;
  refs: KnowledgeRefs;
  status: KnowledgeStatusName;
  created_at: string;
  updated_at: string;
  recall_count: number;
  last_recalled_at?: string;
  used: number;
  irrelevant: number;
  wrong: number;
  last_used_at?: string;
  meta: { approval?: { project: string; question: string }; reject_reason?: string; promoted_from?: string; merged_from?: string[]; archive_reason?: string };
  supersedes?: string;
  superseded_by?: string;
  stale?: boolean;
  age_days: number;
  history?: { id: string; status: KnowledgeStatusName; title: string; updated_at: string }[];
}

export interface KnowledgeCounts {
  active: number;
  pending_approval: number;
  rejected: number;
  archived: number;
  superseded: number;
  vectors: number;
  missing_vectors: number;
  db_bytes: number;
}

export interface KnowledgeStatus {
  model: { state: "not_started" | "downloading" | "ready" | "unavailable"; name?: string; dim?: number; error?: string; search: string };
  global: KnowledgeCounts | null;
  projects: { project: string; counts: KnowledgeCounts }[];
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
