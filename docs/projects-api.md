# Projects, Prime and workers — API contract

A **project** is a workspace directory run by one **Prime** agent (a Claude Code
session the user chats with). Prime designs pipelines (graphs), runs them and
reports back. Agent nodes can be **ephemeral** (fresh session per execution) or
use a project **worker** (`agent.worker: <name>`): a permanent session that is
resumed every time it is used, so e.g. a `coder` and a `reviewer` keep their
memory across loop iterations and across runs.

Prime talks to Forge through an MCP server (`/mcp/{project}`, loopback +
per-project bearer token, not for browsers).

## Types

```ts
interface Worker {
  name: string;
  role: string;                 // appended system prompt
  model?: string;
  permission_mode?: string;
  allowed_tools: string[];
  disallowed_tools: string[];
  session_id?: string;          // set once the worker has run: it "has memory"
  cwd?: string;                 // fixed on first use (sessions are per-directory)
  created_at: string;
  last_used_at?: string;
  busy: boolean;                // runtime only: currently running in some node
}

interface Project {
  id: string;                   // slug, e.g. "forge-ui"
  name: string;
  description?: string;
  workspace: string;            // absolute dir
  created_at: string;
  created_by?: string;
  prime: {
    session_id?: string;
    model?: string;
    fork_from?: string;         // imported Claude Code session the next conversation forks from
    resumed_from?: string;      // session the current conversation was forked from
    can_edit: boolean;          // Prime may edit files / run commands in the workspace (default true, also for old projects)
  };
  workers: Record<string, Worker>;
  archived_at?: string;         // archived = read-only: chat and new runs are refused (409)
}

interface ProjectSummary {
  id: string; name: string; description?: string; workspace: string;
  created_at: string;
  worker_count: number; pipeline_count: number;
  run_count: number; active_runs: number;
  prime_busy: boolean;
  last_activity?: string;       // last chat entry or run start
  archived_at?: string;
}

interface ChatStatus {
  busy: boolean;                // a Prime turn is running
  queued: number;               // user/forge messages waiting for the next turn
  session_id?: string;
  total_cost_usd: number;       // Prime's own cost (all turns)
  last_error?: string;
}
```

Chat entries are `LogEntry` (`{seq, ts, kind, ...}` — discriminator `kind`, same as run logs) with
these changes/additions to the body union:

* `user_message` gets optional `author` (username; absent for Forge's own
  notifications to Prime, which are shown as `notice` instead).
* `{ kind: "notice", text, level: "info" | "success" | "warning" | "error", run_id?: string }`
  — Forge progress lines: node/iteration finished, run finished, errors.
  These are the *intermediate results* the user sees without Prime spending tokens.
* `{ kind: "run_started", run_id, pipeline, label?: string }` — Prime started a
  run; the UI renders a live run card (status from the chat stream's `run` events).
* Prime's own turn produces the usual `agent_text`, `agent_thinking`,
  `tool_use` (`name` like `mcp__forge__start_run`), `tool_result`, and a final
  `agent_result` (cost/turns) per turn. `system`/`stderr` entries may appear
  (errors).

`RunSummary` gains `project_id?: string` and `origin?: "user" | "prime"`.
`AgentInfo` (execution.agent) gains `worker?: string`.
`/api/auth/me` → `policy.prime_role: Role` (default `admin`): minimum role to
create projects and chat with Prime (Prime can run arbitrary pipelines, so it
defaults to the same role as pasted YAML).

## Endpoints

```
GET    /api/projects                         -> ProjectSummary[]            (viewer)
POST   /api/projects {name, description?, workspace?, resume?}  -> Project   (prime_role)
          resume: a Claude Code session id, found in the server account's ~/.claude/projects
          (or CLAUDE_CONFIG_DIR) and any --sessions-dir; admins may give a server path to a
          .jsonl. 400 if not found (nothing is created).
GET    /api/projects/{id}                    -> { project: Project, pipelines: PipelineListItem[],
                                                  runs: RunSummary[], chat: ChatStatus }   (viewer)
PATCH  /api/projects/{id} {name?, description?, prime_model?, archived?, prime_can_edit?} -> Project  (prime_role)
          prime_can_edit: true lets Prime edit the workspace and run commands (Edit/Write/NotebookEdit/Bash,
          run with bypassPermissions), false makes it read-only; a change posts a chat notice
          archived: true archives (409 while runs are active or Prime is busy), false restores
DELETE /api/projects/{id}                    -> {ok}  (admin; 409 while runs are active or Prime is busy)
          the project folder is kept on the server, renamed to projects/.deleted-<id>-<time>
POST   /api/projects/{id}/prime/session      body: a session transcript (.jsonl, up to 64 MB)
                                             -> { ok, session_id }   (prime_role; 409 if busy/archived)
GET    /api/projects/{id}/pipelines/{name}   -> PipelineDetail  (project-owned pipeline)
POST   /api/projects/{id}/workers/{name}/reset -> Worker   (forget session)   (prime_role)
DELETE /api/projects/{id}/workers/{name}     -> {ok}                         (prime_role)

GET    /api/projects/{id}/chat               -> { seq, entries: LogEntry[], status: ChatStatus }
GET    /api/projects/{id}/chat/events        SSE:
          event "snapshot": { seq, entries: LogEntry[], status: ChatStatus, runs: RunSummary[] }
          event "event":    { type: "entry",  entry: LogEntry }
                          | { type: "status", status: ChatStatus }
                          | { type: "run",    run: RunSummary }      (any run of this project changed)
POST   /api/projects/{id}/chat {text}        -> { ok, queued }   (prime_role)  queued=true if Prime was busy
POST   /api/projects/{id}/chat/stop          -> { ok }           (prime_role)  stop the current turn
POST   /api/projects/{id}/chat/reset         -> { ok }           (prime_role)  start a new Prime conversation

Resuming a session: the transcript is installed as
`<claude config>/projects/<workspace with non-alphanumerics as "-">/<id>.jsonl`
(where `claude --resume` finds it for the workspace) and Prime's next turn runs
`--resume <id> --fork-session`, so neither the original nor the installed copy
changes.

POST   /api/runs  gains optional `project` (project id): project pipelines resolve first,
                  workspace defaults to the project's, `worker:` nodes work.
GET    /api/runs?project={id}                -> only that project's runs
```

PipelineListItem / PipelineDetail are the existing shapes from `/api/pipelines`.
