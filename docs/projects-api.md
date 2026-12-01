# Projects, Prime and workers — API contract

A **project** is a workspace directory run by one **Prime** agent (a Claude Code
session the user chats with). Prime designs pipelines (graphs), runs them and
reports back. Agent nodes can be **ephemeral** (fresh session per execution) or
use a project **worker** (`agent.worker: <name>`): a permanent session that is
resumed every time it is used, so e.g. a `coder` and a `reviewer` keep their
memory across loop rounds and across runs.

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
  labels?: string[];            // short tags: what the worker is dedicated to (omitted when empty)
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
  notifications to Prime, which are shown as `notice` instead) and optional
  `images: ChatImage[]` — images pasted into the message:
  `ChatImage = { label: "image-1", file: "<uuid>.<png|jpg|gif|webp>", media_type }`. The text
  refers to them as `[image-1]` (clients render the image inline there; unknown markers stay text;
  images the text doesn't mention follow it). Prime receives each image as an image content block
  introduced by a text block `[image-1]:`. Also optional `steer` (boolean, omitted when
  false): the message was delivered into a turn that was already running (its images go
  along). `queued` in ChatStatus does not count steered messages. Forge's own notifications
  (e.g. run finished) are always queued for the next turn.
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
PATCH  /api/projects/{id}/workers/{name} {labels: string[]} -> Worker      (prime_role; 404 unknown worker,
          400 invalid labels). Replaces the labels ([] clears them) and emits a "workers" project change.
          Labels are normalised: trimmed, empties dropped, duplicates removed case-insensitively (first
          spelling kept); at most 12, each 1-40 characters, no control characters.
DELETE /api/projects/{id}/workers/{name}     -> {ok}                         (prime_role)

MCP (Prime): `define_worker` takes an optional `labels: string[]` (omitted: the worker's labels are kept when
it is redefined; `[]` clears them); `label_worker {name, labels}` sets the labels of an existing worker without
touching its role; `list_workers` returns each worker's `labels`. Prime's context lists them as
`coder-b [team-b, steering] (has memory): …`.

GET    /api/projects/{id}/chat               -> { seq, entries: LogEntry[], status: ChatStatus }
GET    /api/projects/{id}/chat/events        SSE:
          event "snapshot": { seq, entries: LogEntry[], status: ChatStatus, runs: RunSummary[] }
          event "event":    { type: "entry",  entry: LogEntry }
                          | { type: "status", status: ChatStatus }
                          | { type: "run",    run: RunSummary }      (any run of this project changed)
                          | { type: "project", reason: "workers" | "pipelines" | "settings" }
                            (stored state changed: workers defined/changed/removed or busy flag flipped,
                             pipelines saved/deleted, settings/archive/Prime session; only emitted on real
                             changes, whoever made them: MCP tools, REST, or the engine. Re-fetch the project.)
POST   /api/projects/{id}/chat {text, images?: [{label, file}]} -> { ok, queued, steered }   (prime_role)
          steered=true: Prime was busy and the message went into the running turn (prefixed
          `[author] (sent while you were working)`); queued=true: Prime was busy but the turn
          was finishing, so it waits for the next turn. Both false: a new turn started. A message
          is never both. A steer the session never answered (turn ended right then, or the
          process died) is queued again for the next turn, without a second transcript entry.
          `text` may be empty if there are images. Labels are
          `image-<n>` (unique), files come from the upload below (409 for unknown/invalid ones).
POST   /api/projects/{id}/chat/images       body: the raw image bytes -> { file, media_type, url }   (prime_role)
          PNG/JPEG/GIF/WebP, type sniffed from the bytes (the Content-Type header is not trusted);
          400 for anything else, 413 above 5 MB, 409 if the project is archived. `url` is relative
          (`api/projects/{id}/chat/images/{file}`).
GET    /api/projects/{id}/chat/images/{file} -> the image (viewer)  `file` must be `<uuid>.<png|jpg|gif|webp>`
          (anything else is 404); Content-Type from the name, `X-Content-Type-Options: nosniff`,
          `Cache-Control: private, max-age=31536000, immutable`.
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
