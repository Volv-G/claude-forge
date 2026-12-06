// Dev-only fixture data (loaded only when the UI is opened with `?mock=1`
// under `vite dev`). Simulates a small implement → test → fix loop.
import type {
  EventEnvelope,
  Execution,
  LogBody,
  LogEntry,
  PipelineListItem,
  Run,
  RunEvent,
  RunSummary,
  Snapshot,
} from "../api/types";
import type { ChatStatus, ProjectDetail, ProjectSummary, Question, Worker } from "../api/types";
import type { ChatStreamHandlers, StreamHandlers } from "../api/client";

const t0 = Date.now() - 95_000;
const iso = (offset: number) => new Date(t0 + offset).toISOString();

function ex(p: Partial<Execution> & Pick<Execution, "id" | "node_id" | "kind">): Execution {
  return {
    parent: "root",
    name: p.node_id,
    status: "pending",
    depends_on: [],
    inputs: {},
    outputs: {},
    attempt: 0,
    max_attempts: 1,
    ...p,
  } as Execution;
}

function buildRun(): Run {
  const executions: Execution[] = [
    ex({ id: "root", parent: undefined, node_id: "root", name: "implement-until-green", kind: "pipeline", status: "running", started_at: iso(0) }),
    ex({
      id: "plan",
      node_id: "plan",
      kind: "agent",
      status: "succeeded",
      started_at: iso(1000),
      ended_at: iso(31000),
      attempt: 1,
      inputs: { feature: "Add a --json flag to the CLI" },
      outputs: { steps: ["parse flag", "serialize output", "add test"], result: "Plan ready.", session_id: "1f3c-plan", cost_usd: 0.031 },
      agent: { runtime: "claude-code", session_id: "1f3c0d7e-8a8e-4b39-9a54-plan", model: "claude-opus-5-5", permission_mode: "plan", num_turns: 4, cost_usd: 0.031, accepts_input: false },
    }),
    ex({
      id: "build",
      node_id: "build",
      kind: "loop",
      status: "running",
      depends_on: ["plan"],
      started_at: iso(32000),
      attempt: 1,
      loop: { iteration: 2, max_iterations: 5, until: "nodes.test.outputs.exit_code == 0", converged: false },
    }),
    ex({ id: "build/1", parent: "build", node_id: "1", name: "iteration 1", kind: "iteration", status: "succeeded", started_at: iso(32000), ended_at: iso(70000) }),
    ex({
      id: "build/1/fix",
      parent: "build/1",
      node_id: "fix",
      kind: "agent",
      status: "succeeded",
      started_at: iso(32500),
      ended_at: iso(64000),
      attempt: 1,
      outputs: { result: "Implemented flag.", session_id: "77aa-fix", cost_usd: 0.12 },
      agent: { runtime: "claude-code", session_id: "77aa21c4-fix", model: "claude-opus-5-5", permission_mode: "acceptEdits", num_turns: 9, cost_usd: 0.12, accepts_input: false },
    }),
    ex({
      id: "build/1/test",
      parent: "build/1",
      node_id: "test",
      kind: "task",
      status: "succeeded",
      depends_on: ["build/1/fix"],
      started_at: iso(64100),
      ended_at: iso(70000),
      attempt: 1,
      outputs: { exit_code: 101, stdout: "running 12 tests\n...", stderr: "test cli::json ... FAILED" },
      task: { command_line: "cargo test", exit_code: 101 },
    }),
    ex({ id: "build/2", parent: "build", node_id: "2", name: "iteration 2", kind: "iteration", status: "running", started_at: iso(70100) }),
    ex({
      id: "build/2/fix",
      parent: "build/2",
      node_id: "fix",
      kind: "agent",
      status: "running",
      started_at: iso(70200),
      attempt: 1,
      inputs: { failure: "test cli::json ... FAILED" },
      agent: { runtime: "claude-code", session_id: "77aa21c4-fix", model: "claude-opus-5-5", permission_mode: "acceptEdits", num_turns: 3, cost_usd: 0.04, accepts_input: true },
    }),
    ex({ id: "build/2/test", parent: "build/2", node_id: "test", kind: "task", depends_on: ["build/2/fix"], task: { command_line: "cargo test" } }),
    ex({ id: "report", node_id: "report", kind: "task", depends_on: ["build"], when: "nodes.build.outputs.converged" }),
    ex({ id: "notify", node_id: "notify", kind: "task", depends_on: ["plan"], status: "skipped", skip_reason: "condition `inputs.notify` is false" }),
  ];
  return {
    id: "20261130-213700-ab12",
    pipeline_name: "implement-until-green",
    label: "json flag",
    spec: { name: "implement-until-green" },
    arguments: { feature: "Add a --json flag to the CLI" },
    workspace: "C:\\Users\\dev\\repo",
    status: "running",
    paused: false,
    created_at: iso(0),
    outputs: {},
    executions: Object.fromEntries(executions.map((e) => [e.id, e])),
  };
}

let run = buildRun();
let seq = 100;
const logs: Record<string, LogEntry[]> = {
  "build/1/test": [
    { seq: 10, ts: iso(64200), kind: "system", text: "$ cargo test" },
    { seq: 11, ts: iso(65000), kind: "stdout", text: "running 12 tests" },
    { seq: 12, ts: iso(69000), kind: "stderr", text: "test cli::json ... FAILED" },
    { seq: 13, ts: iso(69900), kind: "system", text: "exit code 101" },
  ],
  "build/2/fix": [
    { seq: 20, ts: iso(70300), kind: "agent_init", session_id: "77aa21c4-fix", model: "claude-opus-5-5", cwd: "C:\\Users\\dev\\repo" },
    { seq: 21, ts: iso(70300), kind: "user_message", text: "The test `cli::json` fails:\n```\nassertion failed: out.starts_with('{')\n```\nFix it." },
    { seq: 22, ts: iso(72000), kind: "agent_thinking", text: "The serializer prints a banner first." },
    { seq: 23, ts: iso(73000), kind: "agent_text", text: "Let me look at the **output** path in `src/cli.rs`." },
    { seq: 24, ts: iso(73500), kind: "tool_use", id: "tu1", name: "Read", input: { file_path: "src/cli.rs" } },
    { seq: 25, ts: iso(74000), kind: "tool_result", tool_use_id: "tu1", content: "fn main() {\n    println!(\"banner\");\n}", is_error: false },
    { seq: 26, ts: iso(75000), kind: "tool_use", id: "tu2", name: "Bash", input: { command: "cargo test cli::json" } },
    { seq: 27, ts: iso(80000), kind: "tool_result", tool_use_id: "tu2", content: "error: test failed", is_error: true },
  ],
};

function summary(): RunSummary {
  const counts: RunSummary["counts"] = {};
  let cost = 0;
  for (const e of Object.values(run.executions)) {
    if (e.kind === "task" || e.kind === "agent") counts[e.status] = (counts[e.status] ?? 0) + 1;
    cost += e.agent?.cost_usd ?? 0;
  }
  const { id, pipeline_name, label, status, paused, created_at, ended_at, error, workspace } = run;
  return { id, pipeline_name, label, status, paused, created_at, ended_at, error, workspace, counts, cost_usd: cost };
}

const pipelines: PipelineListItem[] = [
  {
    name: "implement-until-green",
    description: "Plan a feature, then loop implement → test until tests pass.",
    file: "examples/pipelines/implement-until-green.yaml",
    inputs: [
      { name: "feature", type: "string", description: "What to build" },
      { name: "test_command", type: "string", default: "cargo test" },
      { name: "max_iterations", type: "integer", default: 5 },
      { name: "notify", type: "boolean", optional: true },
    ],
    diagnostics: [],
  },
];

export async function mockRequest<T>(method: string, path: string, body?: unknown): Promise<T> {
  await new Promise((r) => setTimeout(r, 80));
  const out = (v: unknown) => v as T;
  // Client paths are relative (`api/...`); normalise to `/api/...`.
  const p = "/" + path.split("?")[0].replace(/^\/+/, "");
  if (p === "/api/auth/me")
    return out({
      authenticated: true,
      auth_enabled: true,
      user: { username: "mock", role: "admin" },
      policy: { inline_pipelines_role: "admin", workspace_roots: [], default_workspace: "C:\work" },
    });
  if (p === "/api/users") return out([{ username: "mock", role: "admin", disabled: false, created_at: new Date().toISOString() }]);
  if (p === "/api/health") return out({ ok: true, version: "0.1.0-mock", commit: "mock123", claude_bin: "claude.exe" });
  if (p === "/api/usage-hold") return out({ hold: null, probing: false, lapsed: false, waiting: { agent_nodes: 0, chats: 0 } });
  if (p === "/api/pipelines") return out(pipelines);
  if (p.startsWith("/api/pipelines/")) return out({ name: pipelines[0].name, file: pipelines[0].file, spec: {}, yaml: "name: implement-until-green\n", diagnostics: [] });
  if (p === "/api/validate") return out({ spec: { inputs: [{ name: "goal", type: "string" }] }, diagnostics: [] });
  if (p === "/api/projects" && method === "GET") return out(mockProjects);
  if (p === "/api/projects" && method === "POST") return out(projectDetail.project);
  if (p.endsWith("/chat") && method === "POST") return out({ ok: true, queued: false, steered: chatStatus.busy });
  if (p.includes("/chat/")) return out({ ok: true });
  if (p.includes("/pipelines/") && p.startsWith("/api/projects/"))
    return out({ name: "code-review-test", file: "projects/demo/pipelines/code-review-test.yaml", spec: {}, yaml: CODE_REVIEW_YAML, diagnostics: [] });
  if ((p.includes("/roles/") || p.includes("/workers/"))) return out(method === "DELETE" ? { ok: true } : projectDetail.project.workers.coder);
  if (p.startsWith("/api/projects/")) return out(projectDetail);
  if (p === "/api/runs" && method === "GET") return out([summary()]);
  if (p === "/api/runs" && method === "POST") return out(run);
  if (p.endsWith("/logs")) {
    const id = decodeURIComponent(path.split("execution_id=")[1] ?? "");
    return out({ entries: logs[id] ?? [] });
  }
  if (p.endsWith("/questions")) return out({ questions: [] });
  if (p.endsWith("/pause")) return out(((run = { ...run, paused: true }), summary()));
  if (p.endsWith("/resume")) return out(((run = { ...run, paused: false }), summary()));
  if (p.endsWith("/cancel")) return out(((run = { ...run, status: "cancelled", ended_at: new Date().toISOString() }), summary()));
  if (p.includes("/executions/")) {
    void body;
    return out({ ok: true });
  }
  if (p.startsWith("/api/runs/")) return out(run);
  throw new Error(`mock: no route for ${method} ${path}`);
}

export function mockSubscribe(_runId: string, h: StreamHandlers): () => void {
  h.onConnection(true);
  h.onSnapshot({ seq, run } satisfies Snapshot);
  let step = 0;
  const emit = (ev: RunEvent) => {
    seq += 1;
    h.onEvent({ ...ev, seq, run_id: run.id } as EventEnvelope);
  };
  const setExec = (id: string, patch: Partial<Execution>) => {
    const e = { ...run.executions[id], ...patch };
    run = { ...run, executions: { ...run.executions, [id]: e } };
    emit({ type: "execution", execution: e });
  };
  const log = (id: string, entry: LogBody) => {
    const full = { ...entry, seq: seq + 1, ts: new Date().toISOString() } as LogEntry;
    emit({ type: "log", execution_id: id, entry: full });
  };
  const timer = setInterval(() => {
    if (run.paused || run.status !== "running") return;
    step += 1;
    const now = new Date().toISOString();
    switch (step) {
      case 1:
        log("build/2/fix", { kind: "agent_text", text: "The banner line breaks JSON output. Removing it when `--json` is set." });
        break;
      case 2:
        log("build/2/fix", { kind: "tool_use", id: "tu3", name: "Edit", input: { file_path: "src/cli.rs", old_string: "println!(\"banner\");", new_string: "if !json { println!(\"banner\"); }" } });
        break;
      case 3:
        log("build/2/fix", { kind: "tool_result", tool_use_id: "tu3", content: "File updated.", is_error: false });
        break;
      case 4:
        log("build/2/fix", { kind: "agent_result", subtype: "success", is_error: false, num_turns: 6, cost_usd: 0.09, result: "Fixed the banner.", structured_output: null });
        setExec("build/2/fix", { status: "succeeded", ended_at: now, outputs: { result: "Fixed the banner.", session_id: "77aa21c4-fix", cost_usd: 0.09 }, agent: { ...run.executions["build/2/fix"].agent!, num_turns: 6, cost_usd: 0.09, accepts_input: false } });
        setExec("build/2/test", { status: "running", started_at: now, attempt: 1 });
        log("build/2/test", { kind: "system", text: "$ cargo test" });
        break;
      case 5:
        log("build/2/test", { kind: "stdout", text: "running 12 tests\ntest result: ok. 12 passed" });
        break;
      case 6:
        setExec("build/2/test", { status: "succeeded", ended_at: now, outputs: { exit_code: 0, stdout: "test result: ok", stderr: "" }, task: { command_line: "cargo test", exit_code: 0 } });
        setExec("build/2", { status: "succeeded", ended_at: now });
        setExec("build", { status: "succeeded", ended_at: now, outputs: { iterations: 2, converged: true }, loop: { ...run.executions["build"].loop!, converged: true } });
        setExec("report", { status: "running", started_at: now, attempt: 1, task: { command_line: "git diff --stat" } });
        break;
      case 8:
        setExec("report", { status: "succeeded", ended_at: now, outputs: { exit_code: 0, stdout: " src/cli.rs | 2 +-" }, task: { command_line: "git diff --stat", exit_code: 0 } });
        setExec("root", { status: "succeeded", ended_at: now });
        run = { ...run, status: "succeeded", ended_at: now };
        emit({ type: "run", run: summary() });
        break;
    }
  }, 1500);
  return () => clearInterval(timer);
}

// ------------------------------------------------------------ projects / chat

const CODE_REVIEW_YAML = `name: code-review-test
inputs:
  - { name: task, type: string }
nodes:
  build:
    loop:
      max_iterations: 6
      until: nodes.review.outputs.approved && nodes.test.outputs.passed
      nodes:
        code:   { agent: { worker: coder,    prompt: "{{ inputs.task }}" } }
        review: { depends_on: [code], agent: { worker: reviewer, prompt: "Review the change" } }
        test:   { depends_on: [code], agent: { worker: tester,   prompt: "Run the tests" } }
`;

const worker = (name: string, role: string, session?: string, busy = false): Worker => ({
  name,
  role,
  model: "sonnet",
  permission_mode: "acceptEdits",
  allowed_tools: ["Read", "Edit", "Bash"],
  disallowed_tools: [],
  instances: session ? { "": { session_id: session, last_used_at: iso(80_000), busy } } : {},
  created_at: iso(0),
  busy,
});

const mockProjects: ProjectSummary[] = [
  {
    id: "demo",
    name: "Demo app",
    description: "CLI with JSON output",
    workspace: "C:\\work\\demo",
    created_at: iso(0),
    worker_count: 3,
    pipeline_count: 1,
    run_count: 1,
    active_runs: 1,
    prime_busy: true,
    last_activity: iso(90_000),
  },
  { id: "docs", name: "Docs site", workspace: "C:\\work\\docs", created_at: iso(0), worker_count: 0, pipeline_count: 0, run_count: 0, active_runs: 0, prime_busy: false },
];

let chatStatus: ChatStatus = { busy: true, queued: 0, session_id: "prime-1", total_cost_usd: 0.031 };

const projectDetail: ProjectDetail = {
  project: {
    id: "demo",
    name: "Demo app",
    description: "CLI with JSON output",
    workspace: "C:\\work\\demo",
    created_at: iso(0),
    created_by: "mock",
    prime: { session_id: "prime-1" },
    workers: {
      coder: worker("coder", "You write the code.", "w-coder", true),
      reviewer: worker("reviewer", "You review diffs strictly.", "w-rev"),
      tester: worker("tester", "You run the test suite."),
    },
  },
  pipelines: [{ name: "code-review-test", description: "coder → reviewer + tester until green", file: "code-review-test.yaml", inputs: [{ name: "task", type: "string" }], diagnostics: [] }],
  get runs() {
    return [{ ...summary(), project_id: "demo", origin: "prime" as const }];
  },
  get chat() {
    return chatStatus;
  },
};

export function mockSubscribeChat(_projectId: string, h: ChatStreamHandlers): () => void {
  let cseq = 0;
  const entry = (body: LogBody): LogEntry => ({ ...body, seq: ++cseq, ts: new Date().toISOString() }) as LogEntry;
  const entries: LogEntry[] = [
    entry({ kind: "user_message", author: "mock", text: "Add a `--json` flag to the CLI. Have a coder implement it, a reviewer review it and a tester run the tests until both are green." }),
    entry({
      kind: "agent_text",
      text: [
        "Plan:",
        "",
        "1. Define roles **coder**, **reviewer**, **tester**",
        "2. Save `code-review-test` and run it",
        "",
        "```yaml",
        "until: nodes.review.outputs.approved && nodes.test.outputs.passed",
        "```",
      ].join("\n"),
    }),
    entry({ kind: "tool_use", id: "t1", name: "mcp__forge__save_pipeline", input: { name: "code-review-test", yaml: CODE_REVIEW_YAML } }),
    entry({ kind: "tool_result", tool_use_id: "t1", content: "saved code-review-test (0 diagnostics)", is_error: false }),
    entry({ kind: "tool_use", id: "t2", name: "mcp__forge__start_run", input: { pipeline: "code-review-test", arguments: { task: "--json flag" } } }),
    entry({ kind: "tool_result", tool_use_id: "t2", content: JSON.stringify({ run_id: run.id }), is_error: false }),
    entry({ kind: "run_started", run_id: run.id, pipeline: "code-review-test", label: "--json flag" }),
    entry({ kind: "agent_result", subtype: "success", is_error: false, num_turns: 4, cost_usd: 0.031, result: null, structured_output: null }),
    entry({ kind: "notice", level: "warning", text: "build · iteration 1: review requested changes, tests failed", run_id: run.id }),
    ...["needs_fix", "tests", "tests_red", "done"].map((n) => entry({ kind: "notice", level: "info", text: `${n} succeeded — exit 0`, run_id: run.id })),
  ];
  // `?mock&question` opens a question dialog (for layout checks).
  const questions: Question[] = new URLSearchParams(window.location.search).has("question")
    ? [
        {
          id: "Q1",
          project: "demo",
          asker: { kind: "prime" },
          question: "Deploy the new build to production now, or wait until the nightly window?",
          options: ["Deploy now", "Wait for the nightly window", "Deploy to staging first"],
          multiple: false,
          allow_free_text: true,
          context: "All 12 tests pass and the reviewer approved after two iterations.",
          wait: true,
          status: "open",
          created_at: new Date().toISOString(),
        },
      ]
    : [];
  h.onConnection(true);
  h.onSnapshot({ seq: cseq, entries, status: chatStatus, runs: [{ ...summary(), project_id: "demo", origin: "prime" }], questions });
  let step = 0;
  const timer = setInterval(() => {
    step += 1;
    if (step === 2) h.onEvent({ type: "entry", entry: entry({ kind: "notice", level: "success", text: "build · iteration 2: review approved, tests passed", run_id: run.id }) });
    if (step === 4) {
      h.onEvent({ type: "entry", entry: entry({ kind: "agent_text", text: "Done ✅ — the loop converged after **2 iterations**. The reviewer approved and all 12 tests pass." }) });
      chatStatus = { ...chatStatus, busy: false, total_cost_usd: 0.044 };
      h.onEvent({ type: "status", status: chatStatus });
    }
  }, 2000);
  return () => clearInterval(timer);
}
