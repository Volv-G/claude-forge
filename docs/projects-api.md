# Projects, Prime, roles and workers — API contract

A **project** is a workspace directory run by one **Prime** agent (a Claude Code
session the user chats with). Prime designs pipelines (graphs), runs them and
reports back. Agent nodes can be **ephemeral** (fresh session per execution) or
use a project **role** (`agent.role: <name>`, alias `agent.worker`): the role's worker in the
run's place has a permanent session that is resumed every time it is used, so e.g. a `coder`
and a `reviewer` keep their memory across loop rounds and across runs.

Terminology: a **type** is a built-in template (`GET /api/worker-types`); a **role** is a named
definition in a project (`Worker` below, `project.workers`); a **worker** is a role at work in
one place, the main workspace or one worktree (`WorkerInstance` below, `instances`), with its
own session, labels and busy state. The wire field names keep the older words. The REST routes
are `/api/projects/{id}/roles...`; `/api/projects/{id}/workers...` stays as an alias of each.

Prime talks to Forge through an MCP server (`/mcp/{project}`, loopback +
per-project bearer token, not for browsers).

## Types

```ts
interface Worker {
  name: string;
  role: string;                 // appended system prompt (typed worker: only the EXTRA instructions)
  kind?: "investigator";        // the one capability marker code checks
  type?: string;                // built-in worker type (docs/design/builtin-workers.md); absent = custom worker
  resolved?: { role: string; model?: string; permission_mode?: string; allowed_tools: string[]; disallowed_tools: string[] };
                                // REST/MCP only: effective definition = template + overrides + project.worker_context
  model?: string;               // typed worker: undefined = the type's default (same for the fields below)
  permission_mode?: string;
  allowed_tools: string[];
  disallowed_tools: string[];
  instances: Record<string, WorkerInstance>;  // one memory per place: "" = main workspace, else a worktree id
  created_at: string;
  busy: boolean;                // runtime only: running in some node (any worker)
}

interface WorkerInstance {      // (pre-worktree project.json files: the worker's session_id/cwd/last_used_at
  session_id?: string;          //  become instance "" when the project is loaded)
  cwd?: string;                 // fixed on first use (Claude Code sessions are per-directory)
  last_used_at?: string;
  labels?: string[];            // short tags: what THIS worker is dedicated to (omitted when empty); roles have no labels
  busy?: boolean;               // runtime only
}

interface Worktree {            // stored in project.worktrees["<worker>/<name>"]; see docs/worktrees.md
  worker: string; name: string;
  branch: string;               // "<worker>/<name>"
  base: string;                 // branch it was created from and merges into
  path: string;                 // <data>/projects/<project>/worktrees/<worker>/<name>
  created_at: string;
}

interface WorktreeInfo extends Worktree {  // + git status (cached ~3 s, git calls have timeouts)
  id: string;                   // "<worker>/<name>"
  exists: boolean;              // folder present
  ahead?: number; behind?: number;  // commits only on the branch / only on base
  dirty?: number;               // files with uncommitted changes
  active_runs: string[];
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
    effort?: string;            // low | medium | high | xhigh | max; refused with a model that doesn't support it
    fork_from?: string;         // imported Claude Code session the next conversation forks from
    resumed_from?: string;      // session the current conversation was forked from
    can_edit: boolean;          // Prime may edit files / run commands in the workspace (default true, also for old projects)
  };
  workers: Record<string, Worker>;
  worktrees?: Record<string, Worktree>;
  worktree_env?: Record<string, string>;  // env for runs in a worktree; templates over {{ worktree.id|name|worker|slug|path }}
  worktree_cleanup?: string[];            // folders deleted with a worktree; default: the CARGO_TARGET_DIR template
  worktree_seed?: {from: string, to?: string}[];  // build folders of NEW worktrees seeded from a template folder; see docs/worktrees.md
  pin_roots?: string[];                   // absolute folders file pins may point into (besides workspace, attachments, active grants); PATCH replaces, [] clears; admin role over REST, Prime sets it through MCP update_project; see design/pins.md "File pins"
  worktrees_dir?: string;                 // absolute root for NEW worktrees (<dir>/<project>/<worker>/<name>); PATCH "" clears; see docs/worktrees.md
  worker_context?: string;                // rules added to EVERY worker's prompt (max 4000 chars). Readable by all signed-in users and in run logs: no secrets. PATCH "" clears; MCP update_project takes it too
  human_review?: "always" | "until_waived" | "never";  // the project's human review policy (unset = never); PATCH "" or "inherit" clears; MCP update_project / set_review_policy take it too
  models?: {                              // model settings; omitted while at the defaults
    type_defaults?: Record<string, { model?: string; effort?: string; min?: string }>;  // per built-in type; beats the type's shipped model, loses to the role's own and a node's; `min` is the cheapest model the optimizer may choose for roles of the type
    selection: "off" | "advise" | "auto"; // the model optimizer's mode (docs/design/self-improvement.md section 7)
    allowed: string[];                    // models the optimizer may choose from, cheapest first (default haiku, sonnet, opus)
  };
  git_identity?: { name: string; email: string };  // committer for commits Forge makes (merge_worktree rebase); unset = repo config, branch tip author, then Claude Forge <forge@localhost>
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
  held_until?: string;          // the turn is paused until the Claude usage limit resets (see Usage hold)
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
  introduced by a text block `[image-1]:`. Optional `files: ChatFile[]`: files attached to the
  message, referred to as `[file-1]` (see [File attachments](#file-attachments)); Prime received
  their paths and excerpts after the text. Also optional `steer` (boolean, omitted when
  false): the message was delivered into a turn that was already running (its images go
  along). `queued` in ChatStatus does not count steered messages. Forge's own notifications
  (run finished, events, answers, deploy outcome...) take the same path: steered into the
  running turn (keeping their `[forge]` / `[event ...]` prefixes), queued for the next turn only
  if the turn is finishing, and queued again if the turn never answered them.
  Also optional `context: CodeContext`: the code the message is about (a question from the
  VS Code extension); `text` is then the question as typed, and Prime received it rendered
  with the context: `[author] (from VS Code) about `path:12-20` (lang), branch `b` @ sha[,
  uncommitted local changes]; in worktree `w` | the main workspace (<abs path>, HEAD sha)`,
  the question, and one fenced block per range (see `types/code_context.rs`).

  ```ts
  interface CodeContext {
    source: "vscode";
    path: string;              // relative to the workspace/worktree root, `/` separators, no `.`/`..`
    ranges?: CodeRange[];      // omitted/empty: the whole file; at most 20
    language?: string;         // editor language id, [A-Za-z0-9_+.-]{1,64}
    branch?: string; commit?: string;  // the user's checkout (<= 200 chars each)
    dirty?: boolean;           // the file has uncommitted changes on the user's side
    worktree?: string;         // the Forge worktree id the client resolved its folder to
  }
  interface CodeRange { start_line: number; end_line: number; code?: string; truncated?: boolean }
  // 1-based inclusive lines; at most 64 KiB of `code` in total
  ```
* `{ kind: "notice", text, level: "info" | "success" | "warning" | "error", run_id?: string, steer?: boolean }`
  (`steer: true`: reports a Forge message delivered into Prime's running turn)
  — Forge progress lines: node/iteration finished, run finished, errors.
  These are the *intermediate results* the user sees without Prime spending tokens.
* `{ kind: "run_started", run_id, pipeline, label?: string }` — Prime started a
  run; the UI renders a live run card (status from the chat stream's `run` events).
* `{ kind: "question", id, asker, question, context?, options?, status: "answered" | "dismissed" | "cancelled", answer?, by?, run_id? }`
  — the record of a question an agent asked the user ([ask-human.md](ask-human.md)), appended when it
  is resolved. `asker` is `prime` or `<run>/<exec>` (`(worker <name>)` for a role's workers); `answer` is the
  answer (or the dismissal's explanation); `by` the user who resolved it.
* Prime's own turn produces the usual `agent_text`, `agent_thinking`,
  `tool_use` (`name` like `mcp__forge__start_run`), `tool_result`, and a final
  `agent_result` (cost/turns) per turn. `system`/`stderr` entries may appear
  (errors).

`RunSummary` gains `project_id?: string` and `origin?: "user" | "prime"`.
`AgentInfo` (execution.agent) gains `worker?: string`.
`/api/auth/me` → `policy.prime_role: Role` (default `admin`): minimum role to
create projects and chat with Prime (Prime can run arbitrary pipelines, so it
defaults to the same role as pasted YAML).
`policy.session_dirs: string[]`: the `--sessions-dir` folders the server can read sessions from.

## Personal API tokens

Long-lived credentials for API clients (the VS Code extension, scripts). A token acts as its user
with the user's **current** role: role changes apply at once, disabling or removing the user stops
it (removal also deletes the user's tokens). Send it as `Authorization: Bearer forge_pat_...`;
like HTTP Basic it needs no `X-Forge-Request` header. An invalid bearer value is 401 (no fallback
to other credentials). Only the SHA-256 of a token is stored (`<data-dir>/api_tokens.json`).

```
GET    /api/auth/tokens                       -> { tokens: ApiTokenInfo[] }       own tokens (any user)
POST   /api/auth/tokens {name, expires_days?} -> 201 { token, info: ApiTokenInfo } (any user)
          `token` is the full token, returned only here. name 1-64 chars; expires_days 30 | 90 | 365,
          omitted = never expires. At most 20 tokens per user. 403 when the request itself uses a
          token (create tokens from the UI, so a leaked token can't mint more); 400 when
          authentication is off (no users).
DELETE /api/auth/tokens/{id}                  -> { ok }   own token; 404 otherwise

interface ApiTokenInfo { id: string; name: string; prefix: string /* first 12 chars */;
  created_at: string; expires_at: string | null; last_used_at: string | null /* written at most hourly */ }
```

## VS Code extension download

The VS Code extension (`extensions/vscode`) this Forge ships, for every signed-in role (user menu →
**VS Code extension** in the UI). Its version is Forge's version.

```
GET /api/vscode                     -> { available: bool, version: string, file_name: "forge-vscode-<version>.vsix",
                                         url: "api/vscode/forge-vscode.vsix" /* relative to the UI */, size: number | null }
GET /api/vscode/forge-vscode.vsix   -> the .vsix (Content-Type application/vsix, Content-Disposition attachment
                                       with file_name); 404 {error} saying how to build it when this build has none
```

The file is read on each request: `<ui-dir>/vscode/forge-vscode.vsix` in a release (`deploy\build.ps1`
and self-deploy put it there; the static UI answers 404 for `/vscode/` in any spelling: case,
percent escapes, `\`, trailing dots), else
`extensions/vscode/dist/forge-vscode.vsix` of the source checkout. Code: `crates/forge-server/src/vscode_api.rs`.

## Endpoints

```
GET    /api/projects                         -> ProjectSummary[]            (viewer)
GET    /api/activity                         -> { runs, workers, primes, overseer, paused_projects, archived_projects }  (any signed-in user)
          what works right now (in memory, cheap): running runs {id, pipeline, label, project, project_name, paused},
          busy workers {project, project_name, worker, place} and Primes mid-turn {project, project_name} of
          unarchived projects, overseer: its turn is running (false below the prime role); paused_projects /
          archived_projects: project ids. The UI polls it every 5 s for the top bar's activity dot and the
          active-projects count on "Projects" (a project with a busy Prime, a running run or a busy worker,
          neither paused nor archived).
POST   /api/projects {name, description?, workspace?, resume?}  -> Project   (prime_role)
          resume: a Claude Code session id, found in the server account's ~/.claude/projects
          (or CLAUDE_CONFIG_DIR) and any --sessions-dir; admins may give a server path to a
          .jsonl. 400 if not found (nothing is created); the error lists the searched folders
          and points to deploy\grant-sessions.ps1 (grants the service account read-only access
          to one session folder and adds it to --sessions-dir; anything running as the service
          account can then read those transcripts).
GET    /api/projects/{id}                    -> { project: Project, pipelines: PipelineListItem[],
                                                  runs: RunSummary[], chat: ChatStatus }   (viewer)
PATCH  /api/projects/{id} {name?, description?, prime_model?, prime_effort?, models?, archived?, prime_can_edit?} -> Project  (prime_role)
          prime_model/prime_effort: "" = default; 400 listing the allowed values for a bad model/effort, `auto` (Prime) or
          a pair the model doesn't support (e.g. effort with haiku). models: {type_defaults?, selection?, allowed?}:
          type_defaults entries are merged (null removes one), allowed replaces the list
          prime_can_edit: true lets Prime edit the workspace and run commands (Edit/Write/NotebookEdit/Bash,
          run with bypassPermissions), false makes it read-only; a change posts a chat notice
          archived: true archives (409 while runs are active or Prime is busy), false restores
PUT    /api/projects/{id}/workspace {workspace, dry_run?, abandon_worktrees?, allow_shared?}
          -> {applied, plan: {workspace, previous, warnings[], worktrees[{id, detail}], shared_with[]}, project?}  (prime_role)
          Changes the project's workspace folder. The folder must be absolute, an existing readable folder, not a drive
          root, a user profile folder (or a parent of one), nor Forge's data/program folder or a system folder; it is
          stored canonical (`..` and links resolved). Non-admins are also held to --workspace-root. 400 for a bad
          folder or the current one; 409 while the project has active runs, a busy worker or a busy Prime, or is archived.
          `dry_run: true` only returns the plan. 409 `code: "worktrees"` (with `plan`) while the project has worktrees
          of the old workspace: merge or remove them, or send `abandon_worktrees: true` (their folders and branches are
          deleted). 409 `code: "shared"` when another project already uses the folder, unless `allow_shared: true`.
          `warnings`: the folder is not a git repository, or is a different one than before. On success, in one
          update: the workspace changes, every worker session of every place (main and worktrees) and Prime's session
          are forgotten (labels, runs and chat history stay), and tool rules of roles that name a path in the old
          folder are dropped. The next turns use the new folder as working directory; new worktrees branch from the
          new repository's checked-out branch. Logged as `workspace changed from X to Y by <user>`, announced in
          Prime's chat, and emitted as a project change (`reason: "workspace"`). Prime has no tool for this
          (`update_project` doesn't take a workspace); the overseer's `set_workspace` does the same without
          `abandon_worktrees`/`allow_shared`.
DELETE /api/projects/{id}                    -> {ok}  (admin; 409 while runs are active or Prime is busy)
          the project folder is kept on the server, renamed to projects/.deleted-<id>-<time>
POST   /api/projects/{id}/prime/session      body: a session transcript (.jsonl, up to 256 MB),
                                             or no body with ?session=<id> (a session the server can read)
                                             -> { ok, session_id }   (prime_role; 409 if busy/archived)
GET    /api/projects/{id}/pipelines/{name}   -> PipelineDetail  (project-owned pipeline)
POST   /api/projects/{id}/roles/{name}/reset[?worktree=<id>|main] -> Worker   (prime_role)
          forgets memory: of one worker (a worktree id, or `main`) or, without the
          parameter, of all the role's workers. 409 if an affected worker is running.
POST   /api/projects/{id}/roles/{name}/allow-tool {rule, retry_run?} -> {role, rule, changed, allowed_tools, retry_run?}   (operator)
          adds one allow rule (the fix for a denied tool call, docs/turns.md) to the role's `allowed_tools`, merged and
          deduplicated. 400 for a broad rule (`Bash`, `Bash(*)`, `bypassPermissions`), 404 unknown project, role or run.
          `retry_run` (a run of the project) is cancelled if running and started again; the reply carries the new run's id.
          MCP (Prime): `allow_role_tool(name, rule, retry_run?)`. Also under `/workers/{name}/allow-tool`.
GET    /api/projects/{id}/worktrees          -> { worktrees: WorktreeInfo[] }   (viewer; also runs housekeeping)
POST   /api/projects/{id}/worktrees {worker, name, base?, labels?: string[]} -> WorktreeInfo (201)  (prime_role)
          400 not a git repo / bad name / unknown base, 404 unknown worker, 409 exists
POST   /api/projects/{id}/worktrees/{worker}/{name}/merge {keep?: bool} -> MergeReport   (prime_role)
          rebase the branch onto its base, fast-forward the base; then (unless keep) remove the folder,
          the branch and the workers' sessions. 409 on rebase conflicts (aborted, nothing changed; the
          message lists the files), active runs, uncommitted changes, nothing to merge, or local edits
          in the workspace checkout of the base to files the merge touches.
DELETE /api/projects/{id}/worktrees/{worker}/{name}[?force=true&delete_branch=false] -> Removed   (prime_role)
          abandon: deletes folder, branch (default) and the workers' sessions. 409 while runs are active, or
          for uncommitted changes / commits not in the base (the message says how many) without force.
GET    /api/projects/{id}  also returns `worktrees: WorktreeInfo[]`.
GET    /api/workspaces/resolve?path=<abs folder>&remote=<git url>&branch=<name>   (viewer)
          -> { matches: [{ project, project_name, worktree: null | {id, branch, path},
                           match: "path" | "repo_branch" | "repo", root, subdir }] }
          Which project (and worktree) a client's folder belongs to (the VS Code extension). `path`:
          workspaces and worktrees of non-archived projects that equal or contain it (`/` or `\`,
          case-insensitive for Windows paths); the longest root wins, ties are all returned, `subdir`
          is the folder below the root. Only when nothing matches by path, `remote` (https, ssh or
          scp-like; compared as `host/org/repo`) against each workspace's `remote.origin.url`
          (cached 60 s): roots with `branch` checked out are `repo_branch`, otherwise the project's
          main workspace is `repo`. `root` is the absolute path on the Forge machine (`/`).
          Matching: `crates/forge-engine/src/worktrees/resolve.rs`.
PATCH  /api/projects/{id}  also accepts `worktree_env: {KEY: template}` (replaces the map; 400 for invalid
          names, FORGE_* names or templates that don't render). Project changes of kind `worktrees` are
          emitted on the chat stream when worktrees are added or removed.
          Also `worktree_cleanup: string[]` (path templates deleted when a worktree is merged/removed; replaces
          the list, `[]` = off, unset = the CARGO_TARGET_DIR template of `worktree_env`; 400 for relative paths,
          paths without the slug, or paths that are/contain the worktree, data folder, workspace or profile).
          Removed/MergeReport.removed then have `cleaned`, `freed_bytes`, `cleanup_errors`.
          Also `worktree_seed: [{from, to?}]` (replaces the list, `[]` = off; `from` an absolute folder, `to` a path
          template with the worktree slug, empty = the CARGO_TARGET_DIR template of `worktree_env`; 400 otherwise).
          Not an MCP `update_project` field.
          Also `pin_roots: string[]` (admin role over REST, like the rest of this PATCH; Prime sets it through MCP `update_project`; replaces the list, `[]` clears; each an existing absolute folder, not a drive root, the profile folder or a parent of it, nor a system, Forge data or program folder, else 400; prime role; the MCP `update_project` tool takes it too).
          Also `git_identity: {name, email}` (`{}` clears; 400 unless both non-empty, no newlines or
          angle brackets, email containing `@`); the MCP `update_project` tool takes the same field.
PATCH  /api/projects/{id}/roles/{name} {labels: string[], worktree?: string} -> Worker      (prime_role; 404 unknown
          role or worktree, 400 invalid labels). Replaces the labels of one worker (`worktree`: a worktree id; omitted, "" or
          "main" = the main workspace; the worker entry is created if it has no session yet) ([] clears them) and emits a "workers" project change.
          Labels are normalised: trimmed, empties dropped, duplicates removed case-insensitively (first
          spelling kept); at most 12, each 1-40 characters, no control characters.
GET    /api/models -> {aliases, efforts, effort_support, auto, default_note}   (any signed-in user; for the pickers)
PATCH  /api/projects/{id}/roles/{name} {labels?, kind?, worktree?, model?, effort?} -> Worker  (prime_role)
          model/effort: "" clears the override (inherit); model may be `auto`; a bad value or an unsupported pair is a 400.
          Model resolution of a turn (`role` = the role's own setting): node > role > project models.type_defaults[type] > the type's > Claude Code's default;
          effort follows the same chain and is dropped (AgentInfo.effort_dropped) when the model doesn't support it.
          AgentInfo has effort, effort_dropped and model_source (node|role|project_type_default|type|default|advisor).
PATCH  /api/overseer {model?, effort?} -> {model, effort}   (prime_role; "" = default; `auto` refused; MCP `set_overseer_model`)
GET    /api/worker-types -> WorkerType[]     (any signed-in user) {id, display_name, summary, role, model?, effort?, permission_mode?, allowed_tools, disallowed_tools, kind?}
POST   /api/projects/{id}/roles {name, type, role?} -> Worker (201)  (prime_role; 400 bad name or unknown type, 409 exists)
          adds a role linked to a built-in type; `role` = extra instructions. GET /api/projects/{id} and
          these responses add `resolved` to each role. MCP `define_role(name, type?, role?, kind?, model?, effort?, ...)`: `type`
          omitted keeps the type, `""` detaches (role required); `kind` omitted = the type's kind (typed), kept
          (detach) or none (custom). Re-linking a custom investigator to a type without that kind clears the kind
          (the reply carries a `warning`).
DELETE /api/projects/{id}/roles/{name}       -> {ok}                         (prime_role; 409 while it owns worktrees)

MCP (Prime): `create_worktree(role, name, base?, labels?)` labels the role's new worker there; `label_worker {role, labels, worktree?}`
sets the labels of one worker (no `worktree` or `main` = the main workspace); `define_role` rejects `labels`
(roles have none); `list_roles` returns each worker's `labels` in `roles[].workers[]`, `list_worktrees` per worktree.
Renamed MCP tools keep working under their old names (`define_worker`, `list_workers`, `delete_worker`,
`reset_worker`) and old parameter names (`worker` for `role`, `name` in `label_worker`) but are not listed
(`mcp/aliases.rs`). Prime's context lists them under each role: `- worktree `coder/triggers` [trigger system] (…)`.

Triggers (see [triggers.md](triggers.md)): viewer reads, `prime_role` changes and fires.

```
GET    /api/projects/{id}/triggers                  -> { triggers: Trigger[] }   secrets masked ("…a1b2"); schedules carry next_fire
POST   /api/projects/{id}/triggers {name, source, target, overlap?, caps?, enabled?, id?}
                                                    -> 201 { trigger }  (webhook secret in full, this once)   (prime_role)
GET    /api/projects/{id}/triggers/{tid}            -> { trigger }
PATCH  /api/projects/{id}/triggers/{tid} {…fields}  -> { trigger }  (source/target replaced as a whole; the webhook secret is kept)   (prime_role)
DELETE /api/projects/{id}/triggers/{tid}            -> { deleted }                                (prime_role)
POST   /api/projects/{id}/triggers/{tid}/fire {payload?} -> { outcome }  (works on paused triggers)   (prime_role)
POST   /api/projects/{id}/triggers/{tid}/secret     -> { trigger }  (new secret in full)          (prime_role)
GET    /api/projects/{id}/triggers/{tid}/history?limit= -> { history: [{at, source, outcome}] } newest first

POST   /hooks/{project}/{trigger}                   public webhook (outside /api and the session auth)
          secret: X-Forge-Secret | Authorization: Bearer | ?secret=, or X-Hub-Signature-256 when github_secret is set
          -> 202 {outcome, run_id?, reason?} | 400 | 401 | 404 | 409 (paused) | 413 (> 1 MB) | 429 (60/min)
```

Errors: 400 with the precise message (bad cron, unknown pipeline/worker/worktree, bad template), 404 unknown
project/trigger, 409 duplicate id. MCP (Prime): `list_triggers`, `create_trigger`, `update_trigger`,
`delete_trigger`, `fire_trigger`, `trigger_history`.

GET    /api/projects/{id}/chat               -> { seq, entries: LogEntry[], status: ChatStatus }
GET    /api/projects/{id}/chat/events        SSE:
          event "snapshot": { seq, entries: LogEntry[], status: ChatStatus, runs: RunSummary[], questions: Question[], reviews: Review[] }
                            (questions and the open reviews only for the prime role)
          event "event":    { type: "entry",  entry: LogEntry }
                          | { type: "status", status: ChatStatus }
                          | { type: "run",    run: RunSummary }      (any run of this project changed)
                          | { type: "question", question: Question }  (a question was opened, answered, dismissed or cancelled)
                          | { type: "review", review: Review }        (a human review was opened, commented, decided or cancelled)
                          | { type: "project", reason: "workers" | "pipelines" | "settings" | "worktrees" }
                            (stored state changed: workers defined/changed/removed or busy flag flipped,
                             pipelines saved/deleted, settings/archive/Prime session; only emitted on real
                             changes, whoever made them: MCP tools, REST, or the engine. Re-fetch the project.)
POST   /api/projects/{id}/chat {text, images?: [{label, file}], files?: [{label, id}], context?: CodeContext}
          -> { ok, queued, steered, seq }   (prime_role)
          `seq` is the new `user_message` entry's (deep link `#/projects/{id}?msg={seq}`).
          `context` (see `user_message` above) is validated (400 when invalid; then `text` may be
          empty); its `worktree` is looked up in the project, an unknown one (merged meanwhile)
          falls back to the main workspace. Forge adds that place's path and HEAD for Prime.
          steered=true: Prime was busy and the message went into the running turn (prefixed
          `[author] (sent while you were working)`); queued=true: Prime was busy but the turn
          was finishing, so it waits for the next turn. Both false: a new turn started. A message
          is never both. A steer the session never answered (turn ended right then, or the
          process died) is queued again for the next turn, without a second transcript entry.
          `text` may be empty if there are images. Labels are
          `image-<n>` (unique), files come from the upload below (409 for unknown/invalid ones).
          `files`: attachments uploaded with `POST .../attachments` (below) under labels `file-<n>`
          that the text refers to as `[file-1]`; checked against the project's attachments (409 for
          unknown/deleted ones, a bad label, more than `max_files_per_message` or more than
          `max_message_mb` together). The transcript keeps `files: ChatFile[]` (name, size and
          type from the store); Prime gets the text plus an `<attached-files>` block (see
          [File attachments](#file-attachments)).
POST   /api/projects/{id}/chat/images       body: the raw image bytes -> { file, media_type, url }   (prime_role)
          PNG/JPEG/GIF/WebP, type sniffed from the bytes (the Content-Type header is not trusted);
          400 for anything else, 413 above 5 MB, 409 if the project is archived. `url` is relative
          (`api/projects/{id}/chat/images/{file}`).
GET    /api/projects/{id}/chat/images/{file} -> the image (viewer)  `file` must be `<uuid>.<png|jpg|gif|webp>`
          (anything else is 404); Content-Type from the name, `X-Content-Type-Options: nosniff`,
          `Cache-Control: private, max-age=31536000, immutable`.
POST   /api/projects/{id}/chat/stop          -> { ok }           (prime_role)  stop the current turn
POST   /api/projects/{id}/chat/reset         -> { ok }           (prime_role)  start a new Prime conversation
POST   /api/projects/{id}/chat/compact       {instructions?} -> { ok }  (prime_role)  compact Prime's context (409 while busy / no conversation); /api/overseer/chat/compact is the admin twin
POST   /api/projects/{id}/pause | /resume    -> { ok }           (prime_role)  paused: no new Prime turns or runs (messages queue); `paused_at`, `status` (Prime's status line) are on the project
GET    /api/overseer, POST /api/overseer/chat ... the overseer chat and project cards: see docs/overseer.md

### File attachments

Files (documents, data, code) attached to chat messages and answers; design: [design/file-attachments.md](design/file-attachments.md).
Stored per scope under the data dir (`<data>/projects/<id>/attachments/<uuid>/<safe name>`, the overseer's in
`<data>/overseer/attachments/`), never in a repository or workspace. Every route needs the prime_role and
none is reachable from a shared page (`/p/...`). Every response has `X-Content-Type-Options: nosniff`,
`Cache-Control: private, no-store` and `Cross-Origin-Resource-Policy: same-origin`.

`Attachment = { id (uuid), name (original), stored (safe name on disk), size, media_type, kind: "text" | "pdf" |
"office" | "zip" | "image" | "other", uploaded_by, uploaded_at, sent_at?, url }`.
`ChatFile = { label: "file-1", id, name, size, media_type }` (on `user_message`, `question` entries and
`Question.answer.files`): a snapshot, so a deleted file still shows (its download is 404).

```
POST   /api/projects/{id}/attachments?name=<file name>   body: the raw bytes -> 201 Attachment   (prime_role)
          The extension of the (sanitised) name AND the content decide the type: 415 for a refused type
          ("`setup.exe` was refused: executable files (.exe) can't be attached. ...", "`report.pdf` was
          refused: its content isn't a PDF."), 413 above `max_file_mb` or when the project's attachments
          would exceed `max_project_mb`, 409 if archived, 400 without `name`.
GET    /api/projects/{id}/attachments -> { dir, total_bytes, limits: AttachmentSettings, items: Attachment[] }
          `dir` is the absolute folder (shown in the UI). Uploads never sent with a message or answer are
          deleted after 24 hours (on listing and at start).
GET    /api/projects/{id}/attachments/{att}  -> the file as `application/octet-stream`, `Content-Disposition:
          attachment; filename="<ascii>"; filename*=UTF-8''<name>`. `?inline=1` previews text (as
          `text/plain; charset=utf-8`, HTML too, with `Content-Security-Policy: sandbox; default-src 'none'`)
          and PDF (`application/pdf`, `default-src 'none'`); 400 for other kinds. 404 for a file of
          another project, a deleted one or an id that isn't a uuid.
DELETE /api/projects/{id}/attachments/{att} -> { ok, id }
POST   /api/projects/{id}/pages/{page}/attachments?name=<file name>   body: the raw bytes (operator)
          -> 201 { file: { id, name, size, media_type, kind, uploaded_by, uploaded_at, sent }, limits }; the
          file belongs to the page (id + creation time) and counts in its quota (`max_files_per_page`,
          `max_page_mb`) and the project's; 404 unknown project or page, 409 archived, 413 sizes and quotas,
          415 types and unreadable images, 429 over 30 uploads per minute per page and user
DELETE /api/projects/{id}/pages/{page}/attachments/{att}[?force=1] -> { ok, limits } (operator; 404 for a file
          the page doesn't own, 409 for one already delivered to an agent unless `force=1`)
POST/GET /api/overseer/attachments, GET/DELETE /api/overseer/attachments/{att}   the same for the overseer
```

Types (built in): text (txt md csv tsv json jsonl yaml xml html log ini toml cfg conf, source code by
extension incl. js/mjs, and files without an extension: valid UTF-8 or UTF-16 with a BOM, no NUL), pdf
(`%PDF-` in the first KB), office (docx xlsx pptx odt ods odp: zip header), zip (stored, never extracted),
images (png jpg gif webp: sniffed, then fully decoded on the server, at most 16384 px per side; 415 "it isn't a readable PNG image" when that fails). Always refused unless the project allows them: exe dll sys drv msi msp
msix appx appxbundle bat cmd com scr pif cpl ps1 psm1 psd1 vbs vbe jse wsf wsh hta lnk url reg jar inf scf
gadget application msc. Precedence: the project's `deny`, then its `allow` (no content check for a type only
the project allows), then the built-in deny list, then the built-in kinds.

`Project.attachments` (`AttachmentSettings`, omitted while default) = `{ max_file_mb: 25 (1..=100),
max_message_mb: 50 (1..=500), max_files_per_message: 10 (1..=50), max_project_mb: 1024 (1..=100000), max_files_per_page: 50 (1..=500), max_page_mb: 200 (1..=5000),
allow?: string[], deny?: string[] }` (extensions without the dot, at most 100 each). Change it with
`PATCH /api/projects/{id} {attachments: {...}}` (only the given fields change; admin only, 403 otherwise).

`limits` (`AttachmentLimits`, in the page routes and the page detail) = `{ max_file_bytes, max_files_per_message,
max_message_bytes, remaining_files, remaining_bytes }`: what the page may still upload (the smaller of its own quota
and the project's). Page events (`POST /p/{project}/{page}/{secret}/events`) take `files?: string[]`, ids of files of
this page (400 for any other id, 413 above `max_files_per_message`/`max_message_bytes`); the page detail
(`GET …/pages/{page}`) lists `attachments` and `attachment_limits` for operators; MCP `get_page` lists the
`attachments` without paths. Deleting a page (REST and MCP) deletes its files: `{ok, removed_files, warning?}`. Chat
messages and answers refuse page files. See [pages.md](pages.md).

Agents get each file as its local path plus a short description, and for small text files an excerpt
(at most 4 KB or 80 lines per file, 12 KB per message), in an `<attached-files>` block that frames
names and contents as untrusted data. Prime, the overseer and agent nodes of a project run with
`--add-dir <attachments folder>` so they can read the files. Deleting a project removes its attachments
(they are not kept in the `.deleted-…` folder).

### Questions agents ask the user ("ask a human")

See [ask-human.md](ask-human.md). `Question` = `{ id: "Q<n>", project?, run_id?, asker: { kind: "prime" | "agent",
run_id?, exec_id?, worker?, instance? }, question (markdown), options: string[], multiple, allow_free_text,
allow_details?, context?, wait, status: "open" | "answered" | "dismissed" | "cancelled", created_at, resolved_at?,
resolved_by?, answer?: { choices: string[], text?, details?, images?: ChatImage[], files?: ChatFile[] }, explanation?, asker_gone? }`. `asker_gone` (in
responses): the asking node no longer exists (e.g. after a restart).

GET    /api/projects/{id}/questions          -> { questions: Question[] }   (prime_role)  all open + the 50 latest resolved, oldest first
POST   /api/projects/{id}/questions/{qid}/answer  {choices?: string[], text?: string, details?: string, images?: [{label, file}], files?: [{label, id}]} -> { ok, question }   (prime_role)
POST   /api/projects/{id}/questions/{qid}/dismiss {explanation: string}               -> { ok, question }   (prime_role)
GET    /api/runs/{id}/questions              -> { questions: Question[] }   questions of the agents of this run (any run)
POST   /api/runs/{id}/questions/{qid}/answer | /dismiss    same bodies (operator)

Validation (400): every choice must be one of `options`; a single-choice question takes at most one;
`text` only if `allow_free_text`; `details` only for a question with options and `allow_details` (default true; a choice or `Other…` text must go with it); an answer needs a choice, text, an image or a file; `explanation` is required to dismiss.
`images` (only with `allow_free_text`; at most 20): files uploaded with `POST /api/projects/{id}/chat/images`
(`/api/overseer/chat/images` for the overseer's questions) under labels `image-<n>` that the text refers to
as `[image-1]`; a bad label or file name, or a file that was never uploaded, is 400, and questions of runs
without a project take none. The asker gets them as image blocks (blocking `ask_human`: MCP image content
in the tool result; see [ask-human.md](ask-human.md#images-in-answers)).
`files` (only with `allow_free_text`): attachments of the question's project (or the overseer's) under labels
`file-<n>`, checked like a chat message's files (400 for unknown ones or a broken limit). The asker gets
their paths and excerpts after the answer text (see [File attachments](#file-attachments)).
404 unknown question, 409 already answered/dismissed/cancelled. Answering a question whose asker is a
blocked tool call returns the answer to it; for a non-blocking one it is delivered as a message
`[human answer to Q<n>] …` / `[human dismissed Q<n>] …`. Nodes waiting on a question have
`awaiting_human: true` on their execution (run stream).

Resuming a session: the transcript is installed as
`<claude config>/projects/<workspace with non-alphanumerics as "-">/<id>.jsonl`
(where `claude --resume` finds it for the workspace) and Prime's next turn runs
`--resume <id> --fork-session`, so neither the original nor the installed copy
changes.

POST   /api/runs  gains optional `project` (project id): project pipelines resolve first,
                  workspace defaults to the project's, `role:` nodes work; and optional `worktree`
                  (`<role>/<name>` of that project; not together with `workspace`): the run's workspace
                  becomes the worktree, nodes get FORGE_WORKTREE / FORGE_WORKTREE_PATH plus the project's
                  `worktree_env`, role nodes use their worker's memory for that worktree. Run and RunSummary
                  carry `worktree`.
GET    /api/runs?project={id}                -> only that project's runs
GET    /api/runs?top_level=false             -> sub-runs too. Default `top_level=true`: only runs without a
                                                `parent` (the child runs of sub-pipeline nodes are hidden)
GET    /api/runs/{id}                        -> Run + `children: RunSummary[]` (its direct sub-runs, oldest first)
```

Sub-runs (docs/graph-model.md, "Sub-pipelines"): Run and RunSummary carry `parent?: { run_id, exec_id, depth,
chain }` and `origin: "subpipeline"`; the parent's execution has `kind: "subpipeline"` and `subrun: { run_id,
pipeline, status, active?, awaiting_human?, cost_usd, attempts? }`.

MCP (Prime): `list_runs {limit?, top_level?}` hides sub-runs by default (`top_level: true`); a run with sub-runs
has `sub_runs: "2 sub-runs"`, and with `top_level: false` a sub-run has `parent: {run_id, node}`. `get_run`
gives a sub-pipeline node `sub_run: "dev → sub-run <id> (dev-loop, running: review#2)"`, lists the run's
direct sub-runs as `sub_runs: [{run_id, pipeline, label, status, node, error}]`, and a sub-run's `parent`.

PipelineListItem / PipelineDetail are the existing shapes from `/api/pipelines`.

### Pipeline library (scopes, shared versions, project copies)

Design: docs/design/pipeline-library.md. A plain pipeline name resolves **project > shared > library > built-in**;
a reference can name a scope or a shared version: `project/x`, `shared/x` (the project's pin, else the latest
version), `shared/x@3` (exactly v3), `library/x`, `builtin/x`. Every place that takes a pipeline or component name
takes a reference (`pipeline:` / `component:` nodes, `POST /api/runs`, triggers, backlogs, MCP, REST); in a URL,
encode it (`shared%2Fx%403`).

```
PipelineEntry (list item) = PipelineListItem + {
  scope: "project" | "shared" | "library" | "builtin"; kind: "pipeline" | "component";
  canonical: string;                    // project/x, shared/x@3, library/x, builtin/x
  version?: number; latest?: number; pinned?: number;      // shared
  owner?: {project: string} | "forge";                     // shared
  effective: boolean;                   // a plain reference resolves to this entry
  shadowed_by?: scope;                  // not effective: the scope that wins
  problems: string[];
  compared_to_builtin?: {status: "same"} | {status: "defaults_only", inputs: string[], hint?: string}
                      | {status: "modified"};              // project copies of a built-in name
}
PipelineDetail gains { scope, canonical, version? }.
Run gains pipeline_source?: string     // canonical id of what ran; pipeline_name stays the base name

GET    /api/library?project=&scope=&kind=      -> { pipelines: PipelineEntry[] }   (viewer)
          without `project`: the neutral view (shared at latest, library, built-in). A shared name whose
          versions are all deleted is listed without `version` (not effective) until an admin purges it
GET    /api/library/shared/{name}              -> SharedMeta {name, kind, owner, latest, last_version,
                                                  versions: [{version, published_at, published_by: {kind, name,
                                                  project?}, notes, sha256}], pinned_by: [{project, version}]}  (viewer)
GET    /api/library/shared/{name}/{version}    -> PipelineDetail of that version   (viewer)
POST   /api/library/shared/{name} {yaml, kind?, notes?, shadow?, owner?} -> {name, canonical, version, unchanged,
          warnings, owner} (201)  (admin). Validated in the neutral view; 409 when the name would hide a built-in or
          library entry without `shadow`, is held by the other kind, or is reserved (investigate, consolidate,
          self-improve: 400). Text identical to the latest version: `unchanged: true`, no new version.
DELETE /api/library/shared/{name}[/{version}]?force=&purge= -> {name, versions, purged, mentioned_by}  (admin)
          without a version: every version (the name keeps its owner unless `purge`); 409 for versions a project
          pins unless `force`. `mentioned_by`: pipelines whose text names a deleted version.
PUT    /api/projects/{id}/pipelines/{name} {yaml} -> {saved, warnings}  (admin; the checks of MCP save_pipeline)
DELETE /api/projects/{id}/pipelines/{name}  -> {deleted}  (admin)
GET    /api/pipelines/{ref}, GET /api/projects/{id}/pipelines/{ref}: accept references. On the project route a
          plain name is the project's own copy; a reference resolves in the project's view.
PATCH  /api/projects/{id} also takes library: {pins?: {<name>: <version> | null}} (merged; null unpins; a pin to
          a version that doesn't exist is refused). Project.library = {pins}.
```

Who may change the shared scope: a name's **owner** is the project whose Prime first published it, or `forge`
(admins, the overseer). Prime publishes new names and new versions of its own names, deletes unpinned versions of
its own names, and can't use `shadow` or `owner`. Admins and the overseer publish to any name; only admins `force`
or `purge`. Each publish and delete by Prime posts a chat notice and a `library.published` / `library.deleted`
event in its project.

### Toolchain (build/test commands the built-in pipelines use)

```
Project.toolchain = {
  commands?: { build?, test?, test_full?, lint?, format?, typecheck? };  // absent = auto-detect, "" = none, else a bash command
  env?: { NAME: template };          // every run of the project ({{ worktree.* }}; FORGE_* reserved); worktree_env wins
  test_wrapper?: string;             // must contain {{ command }}; wraps build and test (settings or detected)
}
GET    /api/projects/{id}/toolchain  -> { settings: Toolchain, detected: {ecosystem, commands},
                                          effective: {commands: [{key, command, source: "setting"|"detected"|"none",
                                          wrapped}], ecosystem, env} }   (viewer; for the main workspace)
PATCH  /api/projects/{id} also takes toolchain: {commands?: {<key>: string | null}, env?, test_wrapper?}
          commands merged (null = back to auto-detect), env replaced, test_wrapper "" clears; 400 for unknown keys,
          a wrapper without {{ command }}, reserved or invalid env names, commands over 2000 chars
```

Detection is deterministic (no agent, no process): the repository root's files decide the first matching ecosystem
(cargo, package.json with npm/pnpm/yarn, python with uv/poetry, go, dotnet, gradle, maven, make); the table is in
docs/design/pipeline-library.md 3.3. Every node of a project run gets `FORGE_CMD_BUILD`, `FORGE_CMD_TEST`,
`FORGE_CMD_TEST_FULL`, `FORGE_CMD_LINT`, `FORGE_CMD_FORMAT`, `FORGE_CMD_TYPECHECK` (empty when none), `FORGE_TOOLCHAIN` (the ecosystem, or
`settings`) and `toolchain.env`, computed for the run's final folder (worktree or workspace); the root execution's
log gets one `toolchain: …` line. MCP (Prime): `get_toolchain {}` (the same object); `update_project {toolchain}`
returns `effective_toolchain`.

`test` is what a loop runs every round, ideally only what the change touches (for example `bash scripts/test-changed.sh`,
which selects tests from the git diff); `test_full` is the complete suite, run once at the end. The detector never fills
`test_full`; unset, it equals `test` (the loop then runs one command). The `test_wrapper` wraps `test_full` too. The built-in
`dev-loop` runs `test_full` (its input `full_test_command` wins, then `FORGE_CMD_TEST_FULL`, then the test command) as the final
`full_tests` task once the reviewer approved and build and tests are green, before the human review; a failure loops back into
the coder like a test failure (output `full_tests` holds its report). It is skipped when it equals the round's test command.

MCP (Prime): `list_pipelines {scope?, kind?}` -> `{pipelines: PipelineEntry[]}` (this project's view);
`get_pipeline {name: <ref>}` -> `{name, yaml, problems, scope, version, canonical, shadows, owner?, latest?,
versions?}`; `publish_pipeline {name?, yaml?, from_project?, kind?, notes?}` -> the publish result;
`delete_shared_pipeline {name, version}`; `update_project {library: {pins}}`.
MCP (overseer): `list_pipelines {scope?, kind?, project?}`, `get_pipeline {name, project?}`,
`publish_pipeline {name?, yaml, kind?, notes?, shadow?, owner?}`, `delete_shared_pipeline {name, version?}`.

### Screenshots

See [screenshots.md](screenshots.md) (security model, limits, troubleshooting). A capture renders a route of this Forge
as the caller's own identity and role, or a path of a ready app instance of the project; nothing else.

```
ShotMeta = { id, created_at, by, scope: "run:<id>" | <project> | "_overseer", exec_id?, turn?, rest?,
             target: {route} | {instance, path}, width, height, bytes, title?, blocked? }
POST /api/projects/{id}/screenshots   (operator)  body: the screenshot tool's arguments (below)
     -> 201 {shot: ShotMeta, url, blocked, console_errors, closed_targets}
        with Accept: image/png the PNG itself, the metadata in the X-Forge-Shot header
        422 invalid arguments, policy failures (unsupported target, foreign WebSocket, origin left), wait_for or
        navigation errors, too large; 429 quota; 503 no browser / capacity busy; 504 timeout (the phase);
        failures carry {error, blocked?, console_errors?, closed_targets?}
GET  /api/projects/{id}/screenshots?limit=   -> {screenshots: [{shot, url}]} newest first   (viewer)
GET  /api/projects/{id}/screenshots/{uuid}.png                                                (viewer)
GET  /api/runs/{id}/screenshots?limit=        -> {screenshots: [{shot, url}]}                 (viewer)
GET  /api/runs/{id}/screenshots/{uuid}.png                                                    (viewer)
GET  /api/overseer/screenshots/{uuid}.png                                                     (prime role)
```

Image responses are `image/png`, `cache-control: private, max-age=31536000, immutable`. REST captures default to
`max_height` 4000 and count against 200 per project and UTC day.

MCP (Prime, the overseer, pipeline agents): `screenshot {route? | instance? + path?, width?, height?, scale?,
wait_for?, wait_timeout_ms?, settle_ms?, actions?, hide?, crop?, full_page?, max_height?, title?}` (the overseer has no
`instance`). Success is two content blocks: `{"type": "image", "mimeType": "image/png", "data": …}` (the agent's copy,
≤ 1568 px long side, ≤ 1.15 MP, ≤ 400 KB) and a text with `{shot, url, width, height, bytes, final_url, blocked,
console_errors, agent_size?, agent_scale?, closed_targets?}`. Failures are a text with `isError: true` (busy, timeout
with the phase, policy, wait_for), with the partial results. The shot is stored in the run (agents) or the project /
overseer scope (Prime / overseer) and appears as a `screenshot` entry in the execution log or chat transcript:
`LogBody {kind: "screenshot", shot: ShotMeta, url}`.

Pins: `screenshot:<scope>/<uuid>` (scope `run:<id>`, a project id or `_overseer`; in a project also
`screenshot:<uuid>`) pins a shot; the text block of a capture carries it as `pin_ref`. A project's pins may point at its
own shots and its runs'; the pin's `href` is the image, `resolved` has `width`, `height`, `by`.

Event: `screenshot.taken` `{shot, run_id?, by, url}` (source `system`, name `screenshot`).

### App instances

```
Project.app = {
  start?: string;              // bash; must contain {{ port }}; absent = no app; builds nothing
  ready_path?: string;         // "/" ; GET must answer 2xx/3xx
  ready_timeout_secs?: number; // 60; 5..300
  env?: { NAME: template };    // FORGE_* allowed except Forge's run variables; no *TOKEN*, *MCP*
  seed?: string;               // bash, once after ready ({{ url }})
  seed_timeout_secs?: number;  // 120; 5..600
  cwd?: "worktree" | "workspace";   // default worktree (the caller's checkout)
  max_lifetime_mins?: number;  // 30; 1..480
  max_instances?: number;      // 2; 1..10 per project
}
templates: {{ port }}, {{ host }} (127.0.0.1), {{ url }}, {{ instance.id }}, {{ instance.dir }}, {{ worktree.path }}
PATCH /api/projects/{id} also takes app: {...}   every field optional; start/seed "" clears; env replaces; null resets
      a field; 400 for a start without {{ port }}, unknown fields, ranges, denied env names

Instance = { id: "ai-<8 hex>", project, owner: {kind: "exec", run_id, exec_id} | {kind: "chat", chat_id, turn} |
             {kind: "rest", username}, port, url, cwd, status: "starting" | "seeding" | "ready" | "stopped" | "failed",
             reason? (stopped), error? (failed, with the log tail), started_at, expires_at, pid?, log_url }
GET  /api/projects/{id}/app/instances            -> {instances: Instance[], ports: "<lo>-<hi>"}   (viewer)
POST /api/projects/{id}/app/instances            {cwd?, seed?} -> 202 Instance (status starting; owner = the user)
                                                 409 no app defined / at most N instances / no free port   (operator)
GET  /api/projects/{id}/app/instances/{iid}      -> Instance                                     (viewer)
GET  /api/projects/{id}/app/instances/{iid}/log?tail=  -> {id, lines}                            (viewer)
POST /api/projects/{id}/app/instances/{iid}/stop -> Instance                                     (operator)
```

MCP (Prime and pipeline agents; every call returns within 90 s):

| tool | args | result |
|---|---|---|
| `app_start` | `cwd?`, `seed?` (true), `wait_secs?` (0..90, 90) | Instance; `starting`/`seeding` when the wait ran out |
| `app_wait` | `id`, `timeout_secs?` (1..90, 60) | Instance |
| `app_stop` | `id` | `{id, status}` (agents: only their own; Prime: any of the project) |
| `app_list` | — | `{instances}` |
| `app_logs` | `id`, `tail?` (1..500, 100) | `{id, lines}` |

MCP (Prime): `update_project {app: {...}}` changes the setting (same rules as PATCH) and echoes `app`.
Prime's instances run in the workspace and stop when its chat turn ends; an agent's stop when its turn ends (and when
its run finishes). Events: `app.started`, `app.ready`, `app.stopped`, `app.failed` `{id, …}` (source `system`, name
`app`). `forge serve --app-ports <lo>-<hi>` (`FORGE_APP_PORTS`, default `21000-21999`) sets the port range.

### Usage hold (Claude usage limits)

See [design/usage-limits.md](design/usage-limits.md). One Forge-wide hold: while it is in force no agent session of
the `claude-code` runtime starts (task nodes keep running); after `until` one session probes and clears it.

```
GET  /api/usage-hold          -> HoldView                                   (viewer)
POST /api/usage-hold/resume   {} -> HoldView  ("Resume now": the hold lapses; no hold: 200, unchanged)   (prime_role)
PUT  /api/usage-hold          {until: RFC 3339, note?} -> HoldView  ("Pause agents until"; manual hold)  (prime_role)
          400: until in the past or more than 14 days ahead; 422: missing or malformed until

Local speech-to-text for page dictation (docs/speech.md, docs/design/page-speech-local.md):
GET  /api/speech              -> {local: {enabled, ready, problem?, model, models: [{name, size, installed, verified, recommended, english_only}],
                                  download?: {name, bytes, total, error?}, limits: {max_bytes, max_ms, per_minute}}}   (viewer; no paths)
                                  problem: disabled | no_binary | binary_fails | no_model | bad_model
POST /api/speech/transcribe?lang=<BCP 47 tag>   Content-Type: audio/wav (16 kHz mono 16-bit, 0.3-120 s, <= 4 MB)
                              -> {text, duration_ms, model}                                   (operator)
          400: not a valid WAV; 413: too short, too long or too large; 415: not audio/wav; 422: language not supported by the model;
          409 (code user_busy): one of yours is running; 429 (code rate_limited, Retry-After): 20 a minute; 503: code not_set_up
          (with problem) or code busy (queue full, Retry-After); 504: timed out; 502: the engine failed.
          The audio is processed in memory and dropped; errors never contain it or the text.
GET  /api/speech/settings     -> {enabled, binary, model, threads, gpu, binary_resolved, setup_problem, max_threads}   (admin)
PUT  /api/speech/settings     {enabled?, binary?, model?, threads?, gpu?} -> settings   (admin; 422: unknown model, threads out of 1..max)
POST /api/speech/models/{name}/download  {} -> 202   (admin; catalogue models only, SHA-256 checked; 404 unknown, 409 one is running)
DELETE /api/speech/models/{name}         -> {ok}     (admin; 404 not installed)

HoldView = { hold: Hold | null, probing: bool, lapsed: bool, waiting: {agent_nodes, chats}, summary: string }
Hold = { since, until, reason: "limit" | "manual", resets_at?, scope?: "five_hour" | "weekly" | "weekly_opus" |
         "weekly_sonnet" | "other", tz?, message, by?, hit_by?: {project?, run_id?, exec_id?, chat?}, failed_probes }
```

On runs: `Execution.usage_wait?: {since, until, session_id?, cumulative_cost_usd}` while an agent node waits (the
session it resumes, if the limit interrupted one); waits are recorded as `WaitKind` `usage_limit`;
`RunSummary.usage_held` (and `SubRunInfo.usage_held`) while a node waits for a hold in force; a run whose nodes only
wait for the hold is `parked`. Chats: `ChatStatus.held_until`; `PrimeInfo.held_turn` while a turn is paused.

MCP (Prime and overseer): `get_usage_hold {}` -> the HoldView (read-only). The overseer gets a notice when a hold
starts and a `[forge]` message when it ends. CLI: `forge serve --usage-limit-backoff <minutes>`
(`FORGE_USAGE_LIMIT_BACKOFF`, default 30): the hold's length when the CLI's reset time can't be read.

### Access grants (temporary file/folder access)

See [design/access-grants.md](design/access-grants.md). Agents ask; only the desktop grant helper's dialog decides and
applies. There is **no approve route and no approve tool**: Forge can make a request appear, deny it or ask for
removal, never add access.

```
GET    /api/grants?status=&project=   -> {grants: [Grant], helper: HelperStatus, denylist: [{project?, path, until}]}   (operator)
          status: pending | active | ended | an exact GrantStatus
GET    /api/grants/audit?project=&since=  -> {records: [Record]}   Forge's audit, oldest first (operator)
POST   /api/projects/{id}/grants      {path, mode?: "read"|"write", reason, minutes?} -> 201 {outcome: "requested", grant}
          | 200 {outcome: "pending" | "auto_denied" | "already_accessible", grant?, message?}   (admin; requester = the user)
          409 {code: "no_grant_helper"} while no helper polls
POST   /api/grants/{id}/deny          -> Grant   (admin; 409 when not pending)
POST   /api/grants/{id}/revoke        -> Grant   (operator; asks the helper to remove an active grant; 409 when not active)
POST   /api/grants/denylist/clear     {project?} -> {cleared, denylist}   (admin)
GET    /api/grant-helper              -> HelperStatus   (operator)
POST   /api/grant-helper/pairing      -> {key, note}  a new 32-byte pairing key (hex), shown once. Only an admin's browser
          session or the open-mode admin, always with X-Forge-Request; Basic and API tokens get 403
DELETE /api/grant-helper/pairing      -> {unpaired, revoking}   (admin) tools disappear, pending requests are withdrawn, active
          grants are asked to be revoked; the helper keeps its access to the channel until they are
POST   /api/grant-helper/pair/start   helper only (loopback, no login, not through a proxy) {commit: sha256(secret) hex}
          -> {code, display, expires_in: 600}; 429 over 6 codes a minute or 8 live codes
POST   /api/grant-helper/pair/poll    helper only (loopback) {code, nonce, proof} -> {status: "waiting"} | {status: "ok", ciphertext, mac}
          (the sealed key, once); 404 unknown, expired or used code; 401 wrong proof
POST   /api/grant-helper/pair/confirm {code, secret} -> {confirmed: true}   (admin, browser session + X-Forge-Request, like the key route)
          makes the pairing key and seals it under the secret for the helper that made the commit; 404 wrong, expired or used
          code (or secret), 429 after 10 failures a minute (docs/access-grants.md, "Install")
GET    /api/grant-helper/pending      helper only (MAC) -> {boot_id, server_time, pending: [GrantRequest] (≤50), revoke: [{id, trigger}], active: [id]}
POST   /api/grant-helper/report       helper only (MAC) {id, digest, outcome, resolved_path?, duration_s?, risk?, detail?, trigger?}
          -> {id, status}; 400 digest mismatch / invalid, 404, 409 transition does not fit (a refused `approved`: apply nothing)
          outcome: approved | applied | denied | failed | revoked | cleaned | cleanup_incomplete

HelperStatus = {paired, connected (verified poll within 30 s), retiring, last_poll_at?}
GrantRequest = {id: "G<n>", created_at, requester: {kind: prime|overseer|exec|user, project?, run_id?, exec_id?, node?, role?,
                worker?, user?}, access: {kind: fs_read|fs_write, path}, reason, ttl_s, scope: timed|run,
                risk: normal|elevated|dangerous|forbidden, pending_until, resolved_path?}
Grant = GrantRequest + {status, wait, risk_reasons?, detail?, decided_by?, decided_at?, duration_s?, helper_risk?, applied_at?,
        expires_at?, revoke_requested?, revoked_by?, ended_at?, still_accessible?}
GrantStatus = requested | auto_denied | withdrawn | unanswered | denied | approved | applied | failed | revoked | cleaned |
              cleanup_incomplete
Record = {at, id?, event: requested | auto_denied | withdrawn | unanswered | denied | approved | applied | failed |
          revoke_requested | revoked | cleaned | cleanup_incomplete | still_accessible | denylist_cleared, ...}
```

The helper channel: every helper request carries `X-Grant-Nonce` (32 hex digits), `X-Grant-Time` (Unix seconds) and
`X-Grant-Mac = hex(HMAC-SHA256(K, "helper\n" method "\n" path "\n" nonce "\n" time "\n" hex(sha256(body))))` with the
full path (`/api/grant-helper/pending`); Forge accepts ±60 s and refuses a nonce seen in the last 2 minutes. Every
response (also refusals) carries `X-Grant-Mac = hex(HMAC-SHA256(K, "forge\n" nonce "\n" status "\n" hex(sha256(body))))`.
Requests that came through a reverse proxy are refused. The key is kept in `<data>/grants/helper.key`, written with
a protected ACL for the Forge account, SYSTEM and Administrators only; Forge logs a warning at startup and after pairing
if anyone else can read it.

MCP, on the Prime, overseer and agent (`/mcp-human`) surfaces, **listed only while a helper is paired**:

```
request_access {path, mode?: read|write, reason, minutes?, scope?: timed|run (agents only), wait?}
access_status  {grant_id}
release_access {grant_id}
```

The requester comes from the endpoint's token. `wait` defaults to true for agents (the call blocks until the request is
settled, up to 30 minutes, and the node shows "waiting for you") and false for Prime and the overseer (the result
arrives as a message `[forge] access G<n>: …`). Paired but no verified poll within 30 s: `request_access` answers
"No grant helper is connected; …" and stores nothing. Forbidden paths are refused with the reason; an accessible path
answers "Already accessible: no request needed." Limits: 3 pending per requester, 10 requests per project and hour,
20 pending Forge-wide (above them: auto-denied, with at most one notice per 10 minutes in the project's or the
overseer's chat); two denials of a path in a project within 24 h refuse it for 24 h. A duplicate request of the same
caller returns the pending one; an abandoned blocking call withdraws it only when no other call waits on it. Scope `run` lasts until the
requesting execution ends (at most 2 h); a Forge restart revokes run-scoped grants and keeps timed ones. Events:
`grant.*` ([events.md](events.md)).

### Human reviews

See [design/human-review.md](design/human-review.md). A `human_review` pipeline step opens a review and waits
for a person's decision. `Review` = `{ id: "R<n>", project?, run_id, exec_id, root_run, backlog_item?, round,
title, summary, subject, policy: { policy, source }, feedback_open, merges, status, comments: ReviewComment[],
message?, converted?, question?, decided_by?, decided_via?, created_at, decided_at? }`:

- `subject`: `{ kind: "change", workspace, worktree?, branch?, base_commit, tree }` (the checkout against
  `base_commit`; `tree` is its fingerprint when the review opened) or `{ kind: "document", workspace, path?,
  snapshot }`.
- `policy.policy`: `always | until_waived | never`; `policy.source`: `{kind: "run"}` (the run family),
  `{kind: "input"}` (the step's `policy` input or an ancestor run's `human_review` argument),
  `{kind: "backlog", id}`, `{kind: "project"}`, `{kind: "default"}`.
- `status`: `open | approved | approved_forward | changes_requested | given_up | cancelled`.
- `feedback_open`: the loop can take another request for changes (else only approve or give up).
- `merges`: approving lets a backlog item merge (`merge: ask` doesn't ask again).
- `converted: "tree_changed"`: an approval became a request for changes because the files changed.
- `ReviewComment` = `{ id: "C<n>", path, line, side: "head" | "base", body, author, created_at, round }`; a
  comment with an empty `path` is about the review as a whole (e.g. a dismissed question's explanation).

```
GET    /api/reviews?status=open              -> { reviews: (Review + options, project_name)[] }   (prime_role)  every project's
GET    /api/projects/{id}/reviews?status=&run=   -> { reviews: (Review + options)[] }  (prime_role)  run: the run or its family
GET    /api/projects/{id}/reviews/{rid}      -> Review + { options: string[], files: ChangedFile[], rounds:
          [{id, round, status, message, comments, decided_by}], local_path, forge_instance }   (prime_role)
          ChangedFile = { path, old_path?, status: "A"|"M"|"D"|"R", binary, additions, deletions, symlink }.
          `local_path`: the checkout (or the document) on the Forge machine; `forge_instance`: this
          Forge's id, also written to `<checkout git dir>/forge-instance` (the VS Code extension
          compares the two to tell whether it sees the very checkout).
GET    /api/projects/{id}/reviews/{rid}/file?path=&side=base|head   -> text   (prime_role)
          one changed file (`path` must be in `files`); symlinks as their link text; 403 when the
          path resolves outside the checkout, 415 binary, 413 over 2 MB
GET    /api/projects/{id}/reviews/{rid}/diff -> text: the unified patch (untracked files as additions; ≤ 5 MB)
GET    /api/projects/{id}/reviews/{rid}/document?round=   -> text: the document snapshot of a round of this step
POST   /api/projects/{id}/reviews/{rid}/comments {path, line, side?, body}   -> { comment }   (open reviews; a
          change review's comments are on its changed files)
PATCH  /api/projects/{id}/reviews/{rid}/comments/{cid} {body}  -> { comment }   one's own, open reviews
DELETE /api/projects/{id}/reviews/{rid}/comments/{cid}         -> { ok }        one's own, open reviews
POST   /api/projects/{id}/reviews/{rid}/decision {decision: approve|approve_forward|request_changes|give_up,
          message?, via?: vscode|web}  -> { review, converted? }   (prime_role)
          409 with `code`: `not_open` (already decided), `not_offered` (request_changes without budget,
          give_up with budget, approve_forward outside until_waived), `tree_changed_no_budget` (the files
          changed and no request for changes is possible: revert the edits or give up)
PUT    /api/runs/{id}/review-policy {policy: always|until_waived|never|null}  -> { run, review_policy }   (operator)
          sets the run family's policy on its root run (null/"inherit" clears it)
GET    /api/runs/{id}                        -> also `review_policy: {policy, source}` (what a review step of
          this run gets now), `has_review_step` (the pipeline or a sub-pipeline has a human_review node), `root_run`
```

Run and RunSummary carry `parked` (Run: the scheduler checkpoint; RunSummary: a boolean): the run only waits
for a human and survives a restart. Run carries `review_policy?` (the family override, on a root run),
`backlog_item?` and `base_commit?`; an execution of a review step has `kind: "human_review"` and `review: "R3"`;
a sub-pipeline execution's `subrun` has `parked`. Backlog settings take `human_review` (`null`, `""` or
`"inherit"` = the project's), and a backlog item carries `awaiting_review?: "R3"` while its run is parked on a review.

MCP (Prime): `set_review_policy {scope: run|backlog|project, id?, policy: always|until_waived|never|inherit}`;
`update_project` takes `human_review`, backlog settings take `human_review`, and the built-in pipelines take a
`human_review` argument. Prime has no tool to decide a review: approving is a human act.

### Interactive pages

See [pages.md](pages.md). Pages of a project (`PageSummary` = `{ id, title, current_version, targets, created_by,
created_at, updated_at, share_path, last_event }`; `PageDetail` adds `source`, `state`, `versions`):

GET    /api/projects/{id}/pages                          -> { pages: PageSummary[] }
POST   /api/projects/{id}/pages {id,title,source,targets?}  -> PageDetail   (operator)
GET    /api/projects/{id}/pages/{page}                   -> PageDetail
DELETE /api/projects/{id}/pages/{page}                   (operator)
PUT    /api/projects/{id}/pages/{page}/source {source,title?} -> PageDetail (operator)
GET    /api/projects/{id}/pages/{page}/versions/{n}      -> { version, source }
POST   /api/projects/{id}/pages/{page}/rollback {version} -> PageDetail    (operator)
POST   /api/projects/{id}/pages/{page}/share/regenerate  -> PageDetail    (operator; revokes old links)
PATCH  /api/projects/{id}/pages/{page}/state {ops:[{op,path,value?}]} -> state (operator)
GET    /api/projects/{id}/pages/{page}/events            -> { events }
GET    /api/projects/{id}/pages/{page}/stream            (SSE: state, source, share, event, revoked)

Public, outside `/api` and session auth (authorized by the secret in the URL, CORS `null` origin only):
`GET /p/{project}/{page}/{secret}` (sandboxed HTML), `…/source`, `…/state`, `…/stream` (SSE), `POST …/events`.

### Backlogs

A live, editable graph of work items driven by Forge (see [design/backlog.md](design/backlog.md)). Reads need viewer, writes operator;
archived projects refuse writes (409). Errors: 400 validation (unknown dependency, cycle, template error, secret in text), 404, 409
(`expected_rev` mismatch, illegal state, limits). Every write returns `{rev, items}` (the new revision and the items it touched);
`expected_rev` in the body (or the query of DELETE) makes it fail with 409 when the backlog changed meanwhile.

```
GET    /api/projects/{id}/backlogs                      -> [{id,title,state,counts,cost_usd,rev,created_at,updated_at}]
POST   /api/projects/{id}/backlogs {id?,title,brief?,settings?}  -> Backlog + warnings   (201; id defaults to `main`)
GET    /api/projects/{id}/backlogs/{b}                  -> Backlog + derived_state, spent_usd and per item `ready`
PATCH  /api/projects/{id}/backlogs/{b} {title?,brief?,settings?,state?: active|paused|stopped,expected_rev?}
DELETE /api/projects/{id}/backlogs/{b}                  stopped or finished, nothing running
POST   /api/projects/{id}/backlogs/{b}/items {items:[ItemInput],expected_rev?}
PATCH  /api/projects/{id}/backlogs/{b}/items/{item} {title?,priority?,position?,lane?,on_failure?,merge?,success_when?,max_attempts?,work?,place?,deps?:{set?,add?,remove?},expected_rev?}
DELETE /api/projects/{id}/backlogs/{b}/items/{item}?force=&expected_rev=
POST   /api/projects/{id}/backlogs/{b}/items/{item}/{cancel|retry|skip|merge|keep}
POST   /api/projects/{id}/backlogs/{b}/reorder {order:[item ids],expected_rev?}
GET    /api/projects/{id}/backlogs/{b}/events           SSE: `snapshot`, then `event` {project,backlog,rev,items,state} per change
GET    /api/projects/{id}/backlogs/{b}/log?limit=       the audit log {rev,ts,actor,op,item,detail}
```

`ItemInput`: `{id?, title, pipeline + arguments | role + prompt + outputs (`worker` is accepted for `role`), place?, deps?, lane?, priority?, on_failure?, merge?,
success_when?, max_attempts?, context_input?}`; arguments and prompts are templates (`{{ items.<id>.outputs.x }}`), `place` is `main`,
`{new_worktree: {role, name?}}` or `{worktree: {id}}`. `merge` and `keep` decide an item that waits for the merge decision.

`settings` (in POST and PATCH; PATCH replaces only the keys given): `max_concurrency`, `lanes` (`{lane: n}`), `on_failure`, `merge`,
`base`, `budget_usd`, `max_worktrees`, `keep_open`, `notify` (`all|failures|none`), `yield_to_interactive`, `auto_resolve_conflicts`
(default true: when a merge hits rebase conflicts, a worker run of the item's role in its worktree tries once to resolve them before
the item becomes `merge_conflict` and the user is asked; the run is listed in the item's `resolutions` and its cost counts toward
`budget_usd`).

### Pins

Pinned resources (see [design/pins.md](design/pins.md)): a short shared list per project, and one for the overseer.
A `PinView` is the stored pin (`id, target, title, note?, labels, pinned_by, pinned_at, updated_at, meta?`) plus `href`
(the hash route or external URL), `missing` (the target is gone) and `resolved` (live facts; chat/log `excerpt` only on a
single pin). Writes are operator-only (overseer scope: the prime role); `pinned_by` is the logged-in user.

```
GET    /api/projects/{id}/pins?label=&kind=   -> { pins: PinView[] }
POST   /api/projects/{id}/pins {ref,title?,note?,labels?,position?} -> PinView   (operator; 201, or 200 when the target was already pinned)
GET    /api/projects/{id}/pins/{pin}          -> PinView (with excerpts)
POST   /api/projects/{id}/pins/{pin}/refresh  -> PinView   (operator; GitHub title/state through `gh`)
PATCH  /api/projects/{id}/pins/{pin} {title?,note?,labels?,position?} -> PinView  (operator; note "" clears it)
DELETE /api/projects/{id}/pins/{pin}          -> { ok: true }   (operator)
GET    /api/projects/{id}/pins/{pin}/file     -> the file of a file pin (viewer; by pin id; re-checked against the allowed roots on every request:
          403 not allowed, 404 missing, 400 folder or not a file pin). PDF/images inline, HTML/SVG inline under a sandbox CSP (no scripts),
          all else `attachment; filename*=UTF-8''<name>`; `?download=1` forces a download; `nosniff`, `no-store`.
GET|POST|PATCH|DELETE /api/overseer/pins[/{pin}][/refresh]   same shapes, prime role
```

`ref` is a URL (GitHub URLs become `github` pins), a Forge deep link (`…#/projects/p?msg=42`, `…#/runs/r?exec=e&msg=7`),
`run:<id>`, `exec:<run>/<exec>`, `log:<run>/<exec>#<seq>`, `page:<id>`, `note:<id>`, `question:<id>` (in the overseer's scope `page:<project>/<id>`, `note:<project>/<id>` or `note:global/<id>`, `question:<project>/<id>`), or `file:<path>[@rev][#L10-L20]` or a bare absolute path (project scope only: a file or folder, absolute or relative to the workspace or the attachments folder, canonicalised and allowed only inside the workspace, the attachments folder, folders of active access grants and the project's `pin_roots`; otherwise 400 naming the allowed roots; only the path is stored; see design/pins.md "File pins"). Links to pages (`#/projects/<id>/pages/<page>`) and notes (`#/projects/<id>/knowledge?note=<id>`, `#/knowledge?note=<id>`) work too. A page pin stores only its internal route, never its share link. Only questions of the project itself can be pinned from a project scope: questions asked inside a run (`run:<id>` scope) and the overseer's own questions can't (`question:` names a project question like `Q3`). Short forms are for agents. Errors: 400 bad ref, validation
or secret guard; 404 unknown pin or missing target (also a run of another project); 409 list full (200) or archived
project. A change notifies the project's watchers with reason `pins`.

MCP tools (`pin`, `unpin`, `list_pins`, `get_pin`): Prime (its project), the overseer (`project` argument, or its own list when
omitted) and pipeline agents/workers on `/mcp-human` (the run's project). Workers can't use `chat:` refs, use `log:<seq>`/`exec:`
for their own transcript, can't change a pin someone else made (a re-pin returns it unchanged with `created: false`) and only
unpin their own. Limits: 20 new pins per agent execution, 50 per Prime/overseer turn. Prime's and the overseer's prompts list
the pinned items (stored titles, notes, labels and a fixed-set state only).

GitHub metadata (design 3.2): if `gh` is on PATH and `gh auth status` succeeds (checked once, cached 10 minutes), a new
GitHub pin (issue, PR, discussion, commit) gets `meta {title, state, fetched_at, error?}` in the background (the `pins`
change notification announces it); `refresh` and `get_pin(refresh: true)` renew it, at most once per 10 minutes per pin.
`gh` runs as the Forge service account with that account's own login, with fixed arguments, no shell and a 10 s timeout.
Without `gh` pins simply stay unenriched. `meta.title` is text from GitHub: shown in the UI as plain text and by
`get_pin` marked `(from GitHub)`, never in Prime's prompt.
