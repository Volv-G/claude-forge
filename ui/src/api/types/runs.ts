// Mirrors crates/forge-pipeline/src/spec.rs, crates/forge-pipeline/src/validate.rs and
// crates/forge-engine/src/model.rs. serde field names / enum values are
// snake_case as written there; `Option<T>` with skip_serializing_if becomes an
// optional field, plain `Option<T>` may arrive as `null`.

import type { ChatFile, ChatImage, CodeContext } from "./chat";
import type { ModelSource } from "./workers";
import type { ResolvedPolicy, ReviewPolicy, RunReviewInfo } from "./reviews";
import type { UsageWait } from "./usage";

export type JsonValue = null | boolean | number | string | JsonValue[] | { [key: string]: JsonValue };
export type JsonObject = { [key: string]: JsonValue };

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
  /** Inputs whose firings start a fresh budget (a human's feedback). */
  exempt?: string[];
  max_exempt?: number;
}

/** `human_review` node config (docs/design/human-review.md 4.1). */
export interface HumanReviewImpl {
  subject?: "change" | "document";
  title?: string;
  summary?: string;
  document?: string;
  content?: string;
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
  human_review?: HumanReviewImpl;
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
  human_review?: HumanReviewImpl;
  /** Input name -> wire (or literal). `enabled` is the special skip input. */
  inputs?: Record<string, InputWire>;
  arguments?: Record<string, InputWire>;
  outputs?: OutputSpec[];
  retries?: number;
  timeout_secs?: number;
  display_name?: string;
  description?: string;
}

export type NodeKind = "task" | "agent" | "if" | "any" | "pipeline" | "human_review";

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
  /** Sub-pipeline nodes: the referenced pipeline. */
  pipeline?: string;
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

export interface Diagnostic {
  /** Slash-separated location, e.g. `nodes/fix_loop/nodes/test`. */
  path: string;
  message: string;
}

export const ROOT_EXECUTION_ID = "root";

export type RunStatus = "running" | "succeeded" | "failed" | "cancelled";

export type ExecStatus = "pending" | "running" | "succeeded" | "failed" | "skipped" | "cancelled" | "superseded";

/** "graph" | "loop" | "iteration" | "legacy" only occur in runs recorded before graph model v2;
 *  the UI still renders them until the port-based UI lands. */
export type ExecKind = "pipeline" | "task" | "agent" | "if" | "any" | "human_review" | "subpipeline" | "graph" | "loop" | "iteration" | "legacy";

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
  effort?: string;
  /** An effort was configured but the model doesn't support it. */
  effort_dropped?: boolean;
  model_source?: ModelSource;
  permission_mode?: string;
  cwd?: string;
  num_turns: number;
  cost_usd: number;
  accepts_input: boolean;
  pid?: number;
  /** Project worker (permanent session) this agent node ran as. */
  worker?: string;
  last_turn?: TurnStatus;
  /** Tool calls the permissions denied (`Tool: message`). */
  denied_tools?: string[];
  /** Suggested allow rules for the denied calls (`Write`, `Bash(<program>:*)`, `mcp__...`). */
  denied_rules?: string[];
  /** Warnings about the result, e.g. `no files changed`. */
  warnings?: string[];
}

export interface TaskInfo {
  command_line: string;
  cwd?: string;
  exit_code?: number;
  pid?: number;
}

/** The child run (sub-run) of a sub-pipeline execution, mirrored on the parent's execution. */
export interface SubRunInfo {
  run_id: string;
  /** The pipeline the sub-run runs. */
  pipeline: string;
  status: RunStatus;
  /** Names of the sub-run's running nodes (a few at most), e.g. `["review#2", "tests#2"]`. */
  active?: string[];
  /** An execution of the sub-run waits for a human. */
  awaiting_human?: boolean;
  /** The sub-run only waits for a human (a review) and survives a restart. */
  parked?: boolean;
  /** The sub-run waits for the Claude usage limit. */
  usage_held?: boolean;
  cost_usd: number;
  /** Sub-run ids of earlier attempts (retries), oldest first. */
  attempts?: string[];
}

/** Where a sub-run (the child run of a sub-pipeline node) comes from. */
export interface RunParent {
  run_id: string;
  /** The parent's sub-pipeline execution (`<node>#<activation>`). */
  exec_id: string;
  /** 1 for a sub-run of a top-level run. */
  depth: number;
  /** Pipeline names of the ancestors, outermost first (the parent's own pipeline last). */
  chain: string[];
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
  /** Sub-pipeline executions: the sub-run of this activation. */
  subrun?: SubRunInfo;
  /** `human_review` executions: the review it opened (`R3`). */
  review?: string;
  /** Agent nodes: waiting for the Claude usage limit to reset. */
  usage_wait?: UsageWait;
}

export interface Run {
  id: string;
  pipeline_name: string;
  /** The canonical id of the pipeline that ran (`project/x`, `shared/x@3`, `builtin/x`); absent for inline pipelines. */
  pipeline_source?: string;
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
  /** A sub-run: the run and sub-pipeline execution that started it. */
  parent?: RunParent;
  /** The run family's stored human review policy (on a root run; null/absent: inherit).
   *  `GET /api/runs/{id}` puts the computed policy under the same name: see `RunDetail`. */
  review_policy?: ReviewPolicy | ResolvedPolicy | null;
  /** The scheduler checkpoint while the run only waits for a human (a summary event sets `true`). */
  parked?: JsonObject | boolean | null;
  /** The backlog item the run works for. */
  backlog_item?: string;
  base_commit?: string;
}

/** `GET /api/runs/{id}`: the run plus what the server computes for it. */
export type RunDetail = Omit<Run, "review_policy"> & RunReviewInfo & { children?: RunSummary[] };

export type RunOrigin = "user" | "prime" | "trigger" | "event" | "backlog" | "subpipeline";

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
  /** The nodes running now (node ids); absent when none is. */
  active?: string[];
  /** A sub-run: the run and sub-pipeline execution that started it. */
  parent?: RunParent;
  /** The run only waits for a human (a review) and survives a restart. */
  parked?: boolean;
  /** An agent node (or a sub-run) waits for a Claude usage hold in force. */
  usage_held?: boolean;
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
  | { kind: "user_message"; text: string; author?: string; images?: ChatImage[]; files?: ChatFile[]; context?: CodeContext; steer?: boolean }
  | { kind: "notice"; text: string; level: NoticeLevel; run_id?: string; steer?: boolean }
  | { kind: "run_started"; run_id: string; pipeline: string; label?: string }
  /** A screenshot an agent took (docs/screenshots.md); `url` is the image below the API base. */
  | { kind: "screenshot"; shot: import("./screenshots").ShotMeta; url: string }
  | {
      kind: "question";
      id: string;
      asker: string;
      question: string;
      context?: string;
      options?: string[];
      status: "answered" | "dismissed" | "cancelled";
      answer?: string;
      /** The answer's images (chat images of the transcript's chat). */
      images?: ChatImage[];
      /** The answer's files (attachments of the transcript's chat). */
      files?: ChatFile[];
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

export interface PipelineListItem {
  name: string;
  description?: string;
  file: string;
  inputs: InputSpec[];
  diagnostics: Diagnostic[];
  /** Where it comes from (see `LibraryEntry`). */
  scope?: import("./library").LibraryScope;
  canonical?: string;
  version?: number;
  /** Project copies of a built-in name: how they compare to it. */
  compared_to_builtin?: import("./library").BuiltinComparison;
}

export interface PipelineDetail {
  name: string;
  file: string;
  spec: ComponentSpec;
  graph?: GraphView;
  yaml: string;
  diagnostics: Diagnostic[];
  scope?: import("./library").LibraryScope;
  canonical?: string;
  version?: number;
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

export interface Snapshot {
  seq: number;
  run: Run;
}
