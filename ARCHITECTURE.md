# Architecture

An overview for contributors. It says where things live and how they fit
together; the design docs in [`docs/`](docs) have the details and are linked
rather than repeated. File names are given instead of line numbers, which rot.

## 1. Crates and dependency direction

```
forge-pipeline  <-  forge-engine  <-  forge-server  <-  forge-app  (the `forge` binary)
forge-grants    <-  forge-engine   (pure; shared with the desktop grant helper)
forge-grants    <-  forge-grant-helper   (the desktop helper binary; no dependency on Forge)
                                                          ui/      (separate; talks HTTP/SSE to forge-server)
                                                          extensions/vscode/  (separate; HTTP/SSE with an API token)
```

| crate | role | no dependency on |
|---|---|---|
| `forge-pipeline` | Pure data and logic: pipeline/component specs (`spec.rs`), wire syntax (`wire.rs`), node resolution (`graph.rs`), static validation (`validate.rs`), `{{ }}` templates and expressions (`template.rs`, `expr.rs`), a UI-friendly graph view (`view.rs`). No I/O, no async. | everything else |
| `forge-grants` | Pure access-grant logic (docs/design/access-grants.md): the request object and its digest (`request.rs`), lexical Windows path parsing (`path.rs`), the path policy and risk levels with the reference folders as input (`policy.rs`), durations and caps (`limits.rs`), the HMAC of the helper channel (`channel.rs`), text sanitising (`text.rs`). No I/O, no clock reads. | everything else |
| `forge-grant-helper` | The desktop grant helper (docs/design/access-grants.md, sections 5-9): `engine.rs` (the state machine: decisions bound to the digest, desired-state reconcile, TTL, run, boot-id and outage revocation, dialog caps, lockout watch), `security.rs` (the trait for ACLs and files; `fake.rs` is the in-memory backend of the tests), `tree.rs` (own subtree walker that never crosses reparse points), `cleanup.rs` (the ownership cleanup of 7.5), `inspect.rs`, `link.rs` (the MAC-checked channel with its caps), `dialog.rs` (plain-text dialog model), `pairflow.rs` (pairing with a code; `forge-grants/src/pairing.rs` is the protocol), `relaunch.rs` (restart of an elevated start as the user), `dpapi_repair.rs` (DPAPI self-test, diagnosis and repair planner; `win/repair.rs` the elevated `repair-dpapi`), `selfcheck.rs`, `config.rs`, `store.rs`, `audit.rs`; `win/` is the Windows layer (Win32 ACL backend, DPAPI, TaskDialog, credential prompt, tray); `main.rs`/`app.rs` the CLI. Runs as the interactive user; a client only, nothing listens. | `forge-engine`, `forge-server`, `forge-app` |
| `forge-engine` | The runtime: runs and the scheduler, task/agent execution, the Claude Code runtime, projects/roles/worktrees, Prime and overseer chats, questions, events, triggers, pages, knowledge base, file persistence. No HTTP. | axum, the server |
| `forge-server` | HTTP API (axum) with SSE streams, auth, the MCP endpoints agents call back into, public page/webhook endpoints, self-deploy support. Thin: it validates, authorizes and calls into the engine. | the CLI |
| `forge-app` | The `forge` CLI (clap): `serve`, `run`, `validate`, `user`, `deploy-stage`. Builds `EngineConfig` and `ServerOptions` from flags. `build.rs` embeds the git commit. | |
| `ui/` | React + Vite single-page app (run observer built on React Flow, project chat, pages runtime). Built to `ui/dist`, which `forge serve` serves. Mock data in `ui/src/mock` for UI-only work. | |
| `extensions/vscode/` | The VS Code extension (TypeScript, esbuild, packaged with vsce): asks Prime about code and shows the chat in a side panel. Pure modules (`api`, `sse`, `context`, `mapping`, `thread`, `refs`, `markdown`) with `node:test` tests; `extension.ts`, `panel.ts`, `git.ts`, `codelens.ts` talk to VS Code. See section 4, "A question from VS Code". | the crates (REST only) |

Rule of thumb: policy about *who may do what* lives in `forge-server` (`auth.rs`
and the handlers); everything about *what happens* lives in `forge-engine`, so the
engine is testable without HTTP (see `crates/forge-engine/tests/`) and the CLI
`forge run` needs no server.

## 2. Runtime pieces

### Engine and the run registry

`Engine` (`forge-engine/src/engine/mod.rs`; its parts are `sched.rs`, `drive.rs`, `task.rs`, `agent.rs`, `agent_mcp.rs`, `approval.rs`) is a cheap `Clone` handle around a shared
`Inner`. It owns the services below and exposes the control/observe API the server
and CLI use.

```
Engine
 ├─ Store            file persistence of runs (store.rs)
 ├─ FileLibrary      pipelines + components by scope: project > shared > library > built-in (library.rs)
 ├─ SharedLibrary    the Forge-wide shared scope: versions, owners, publish/delete (shared_library.rs)
 ├─ RunRegistry      live handles of all runs and controls on them (run_registry.rs)
 ├─ RunQuestions     asker/answer plumbing between runs and the question store (run_questions.rs)
 ├─ ExecSessions     per-execution MCP tokens + recorded end_turn (exec_sessions.rs)
 ├─ ProjectStore     projects, roles (+ their workers), worktrees (projects.rs, worktrees/)
 ├─ QuestionStore    "ask a human" questions (questions.rs)
 ├─ Events           the event bus (events.rs)
 ├─ Knowledge        notes + search (knowledge/)
 ├─ agent runtimes   name -> Arc<dyn AgentRuntime> ("claude-code")
 └─ semaphores       agent_slots (--max-agents), task_slots (--max-tasks)
```

* **`RunRegistry`** holds one `RunHandle` per run: the `Run` state (`model.rs`,
  also the API wire format), a sequence counter, a broadcast channel of
  `EventEnvelope`s (what SSE streams read), the pause flag, the run's
  cancellation token, per-execution controls (cancel token + input channel for
  follow-up messages) and a persistence channel. Persistence is a dedicated
  thread fed through `Persist::{Snapshot, Log, Raw}`, so the scheduler never blocks
  on disk. Cancel/pause/message/`exec_identity` live here.
* **`Engine::start_run`** = `plan_run` (resolve pipeline, validate, coerce
  inputs, check project/role preconditions, pick workspace or worktree: no side
  effects) + `launch` (build the `Run`, persist, register, `tokio::spawn(drive_run)`).
  A `RunPlan` is the checked product of the first half.
* On startup `load_existing_runs` reloads persisted runs; anything that was
  running is marked failed ("interrupted: the server stopped") and its live
  executions are cancelled, **except parked runs** (below).
* **Restarts and parked runs.** A run whose only live work is human waits (a
  `human_review` step in its wait, or a sub-pipeline node whose child is parked) and
  that has nothing ready is *parked*: `drive_run` writes `Run.parked`, a checkpoint of
  the scheduler (`Sched::checkpoint`: every value and every node's counters), and drops
  it as soon as anything moves. A parked run stays `running` across a restart;
  `Engine::resume_parked_runs` (called at startup after the backlogs load) rebuilds its
  scheduler from the spec, `restore`s the checkpoint and spawns the waiting nodes again
  with their ids (a review step picks up a decision made meanwhile; a sub-pipeline node
  re-attaches to its child). No agent session or process is ever resumed. The deploy
  guard doesn't count parked runs. See [docs/design/human-review.md](docs/design/human-review.md).

### The scheduler (`Sched`) and `drive_run`

`drive_run` (`engine/drive.rs`) is one tokio task per run. It builds a `Sched` from the
spec and loops:

1. `Sched::plan` decides for every node, in a canonical topological order, whether
   it is *ready*, *waiting*, *skipped* or *finished*, against one snapshot. The
   model is wire-driven: each output value carries a **stamp** (which loop
   iteration/"wave" produced it) and a sequence number; a node runs when an input
   is newer than what it last consumed, all inputs belong to the same wave, and no
   upstream node is running or about to act.
2. `Sched::fire` begins an **activation** (`<node>#<n>`), creating an `Execution`
   and spawning `exec_node` on a `JoinSet`.
3. `any` nodes (`plan_any`) fire on each fresh non-skipped arrival and count
   activations (`max_activations` guard, `exhausted` output); firing supersedes
   in-flight activations from older rounds.
4. When a task finishes, `complete`/`publish` write its outputs (or skipped
   outputs on failure) and the loop plans again. The run ends when nothing is ready
   or running; pausing only stops new starts.

Semantics: [docs/graph-model.md](docs/graph-model.md). The scheduler's unit
tests are in `engine/tests.rs`; end-to-end ones in
`forge-engine/tests/it/pipelines.rs`.

Built-in pipelines are embedded YAML (`forge-engine/src/pipelines/*.yaml` and the
knowledge pipelines), listed in `engine::BUILTIN_PIPELINES`; a project, shared or library
pipeline of the same name shadows them for plain names.

**Scopes and identity** (docs/design/pipeline-library.md). `FileLibrary` resolves a reference
(`forge_pipeline::library::PipelineRef`: `[scope/]name[@version]`) in a view:
`Engine::project_library(p)` = the project's folder, the shared scope at the project's pins
(else latest), the library folders, the built-ins; `Engine::library()` is the neutral view
without a project; `builtin_library()` only the built-ins. Every resolved entry has a canonical
id (`project/x`, `shared/x@3`, `library/x`, `builtin/x`): runs record it as `pipeline_source`,
`validate_component_as` seeds the sub-pipeline cycle check with it, and `RunParent.chain`
holds canonical ids so `check_child_nesting` sees through spellings (a child gets its id from
the parent as `StartRunRequest.resolved_source`). Checks keyed on a name (`self-improve`'s scope,
the knowledge preconditions) compare `base_name`. The shared scope's store is
`shared_library.rs` (owners, numbered versions, publish/delete rules); `engine/shared.rs` adds
shadow detection, neutral-view validation, pins and events.

**Toolchain.** `toolchain.rs` (a leaf) holds the project setting `toolchain` and the
deterministic detector. `start_run` calls `Engine::finish_placement` after the final
`resolve_placement` (`engine/toolchain.rs`), so `RunPlan.toolchain` matches the run's folder;
`launch` puts `FORGE_CMD_*`, `FORGE_TOOLCHAIN` and `toolchain.env` before the worktree env in
every node's `extra_env` and logs one `toolchain:` line on the root execution. The built-in
`dev-loop` reads them when its command inputs are empty. Server side: `forge-server/library_api.rs`
(the `/api/library` routes, project copy `PUT`/`DELETE`, and the helpers behind the Prime and
overseer library tools); UI: `pages/LibraryPage.tsx`, `components/project/ToolchainSection.tsx`. `feature.yaml` composes `design-loop` and
`dev-loop` as sub-pipelines (docs/design/subpipelines.md section 6) and wires only
inputs every dev-loop version has (`task`, `test_command`), because it is validated
against the project's copy when there is one. Its tests are in
`forge-engine/tests/it/feature_pipeline.rs`.

### `exec_node`, `run_task`, `run_agent`

`exec_node` renders inputs and dispatches on node kind (`run_impl`):

* **`run_task`**: renders the script/command, spawns it via `process.rs`
  (process-tree kill on cancel, Windows/Unix variants), pumps stdout/stderr into
  the execution log, reads declared outputs from files named by
  `FORGE_OUTPUT_<NAME>`, honours `allow_failure`, retries and timeouts. `if` nodes
  reuse it. It waits for a `task_slots` permit.
* **`run_agent`**: builds an `AgentRequest` (prompt, tools, permission mode,
  output JSON schema), waits for an `agent_slots` permit and drives the runtime.
  For a node with a **role** it additionally takes the per-(role, worktree) worker's
  lock (waiting if busy), merges the role's stored instructions/model/tools as
  defaults, resumes the worker's stored session id and `cwd`, injects messages that arrived
  while it was away, and writes the new session id back afterwards. It registers a
  per-execution `forge-human` MCP server (`register_human_mcp`) so the agent has
  `ask_human`, `end_turn` and the knowledge tools, and enforces the turn-status
  rules ([docs/turns.md](docs/turns.md)) for workers.
* **`any`** has no body; the scheduler handles it.

### `ExecSessions`

`exec_sessions.rs`: what lives as long as one agent execution's session: the
loopback MCP base URL, **per-execution bearer tokens** (`issue_token` ->
`resolve_token`, constant-time compare, revoked in `end`) and the `end_turn` call
the agent recorded (`end_turn` validates it against the run registry and question
store; the scheduler `take_end`s it when the session finishes).

### The Claude Code runtime

`runtime/mod.rs` defines the `AgentRuntime` trait and request/result/sink types;
`runtime/claude_code.rs` implements it by running `claude -p` with
`--input-format/--output-format stream-json`: the prompt and follow-up messages
are stream-json user messages on stdin, the transcript is parsed from stdout into
log entries, new sessions get a pre-assigned `--session-id`, and
`--json-schema` yields structured output. `detect` finds the binary (`PATH`,
`~/.local/bin`, editor extensions). By default `ANTHROPIC_API_KEY` is stripped
from the environment so Claude Code uses its own login. Other harnesses could be
registered through `Engine::register_runtime`; tests use fake runtimes. A session that
ends at a Claude usage limit returns `AgentError::UsageLimit` (see "The usage hold").

### ChatManager, Prime and the overseer

`chat/` (`ChatManager` in `manager.rs`) runs the **project chats**. Its files: `delivery.rs` (`route`, event and worker delivery), `steer.rs`, `recovery.rs` (`end_turn`, interrupted turns), `watchers.rs`, `sink.rs`, `prime_store.rs`, `progress.rs`; `ChatKind` (Prime or overseer) in `mod.rs`; the image helpers it shares with answers to questions are in `util/images.rs`; files attached to messages and answers live in the `attachments/` store (`mod.rs` store, `policy.rs` names, types and limits, `render.rs` the `<attached-files>` block agents get; a leaf: only `types` and `util`; design: docs/design/file-attachments.md). Worker runs outside a pipeline are started by `worker_runs.rs` (engine side); `text.rs` holds the small text helpers. One `ProjectChat` per
project (plus one for the overseer, id `_overseer`) holds the transcript
(`<project>/chat.jsonl`), a pending-message queue and turn state.

* A user message or Forge notification enters through `send_user` /
  `notify_prime` / `deliver`. `route` decides: **steer** (write it into the live
  session) if a turn is running, else queue. `send_user_with` also takes a
  `CodeContext` (`types/code_context.rs`: path, line ranges, selected code,
  branch/commit, from the VS Code extension) and the place the server resolved
  for it (workspace or worktree, its HEAD): the entry stores the question as typed
  plus the context, Prime gets the text `CodeContext::render_for_agent` makes.
* `turn_loop` drains the queue into a prompt and calls `run_turn` ->
  `run_attempt`: a `claude -p` invocation resuming Prime's session with Prime's
  MCP config (`mcp.json`, bearer token) and a fixed tool list. Transcript events are
  appended to the chat and broadcast as `ChatEvent`s (SSE).
* `watch_runs` follows runs Prime started (node completions become notices; the
  final status becomes a `[forge]` message); `watch_events` and `watch_projects`
  feed event deliveries and project changes in.
* `turn.rs` implements **turn status and keep-going enforcement** (the attempt loop shared by chats and workers is `turn/driver.rs`): a turn that
  ends without `end_turn` is re-prompted (max 2 retries), then marked
  `unfinished`; turns running at shutdown are marked `interrupted` and re-prompted
  once at startup (`recover_interrupted`). See [docs/turns.md](docs/turns.md).
* The **overseer** (`overseer.rs`, prompt in `overseer_prompt.md`) is the same
  machinery with kind overseer: it gets project cards, coalesced events and
  question triage, and its own MCP endpoint. See [docs/overseer.md](docs/overseer.md).
* Prime's standing instructions are `prime_prompt.md`.

### Questions ("ask a human")

`questions.rs` (`QuestionStore`) keeps questions per scope as append-only
`questions.jsonl` (last line per id wins): per project, per run, and for the
overseer. Observers fire on state changes (the knowledge base listens for global-note
approvals). `run_questions.rs` (`RunQuestions`) adds what only runs know: which
execution asked, whether the asker is still alive, the "waiting for you" flag on the
node, and delivery of answers to **non-blocking** askers as messages. Blocking
askers hold an open tool call (`Pending`) that is completed by the answer.
See [docs/ask-human.md](docs/ask-human.md).

### Human reviews

`reviews/` (`ReviewStore`) sits beside the questions: reviews per scope as append-only
`reviews.jsonl` (last line per id wins), document snapshots in `reviews/R<n>.md`, and
`reviews/git.rs` for reading a checkout under review (changed files, one file's content,
the patch, a tree fingerprint built on a copy of the index). The engine side is
`engine/review.rs`: the `human_review` step, policy resolution (run family > step input >
backlog > project > `never`), waivers, and `Engine::decide_review`, the one entry point
for REST, the review's Forge question and the VS Code extension. The backlog provides its
policy and merge setting through `ReviewPolicyHooks`. See
[docs/design/human-review.md](docs/design/human-review.md).

### The usage hold

A Claude usage limit belongs to the account Forge runs every session under, so it stops all agent work at once.
`runtime/usage_limit.rs` recognises the limit messages (anchored lead-ins, the reset clause with its IANA zone, unix
seconds) and `runtime/claude_code.rs` (`LimitWatch`: the `result` text, synthetic assistant messages, `rate_limit_event`)
turns such a result into `AgentError::UsageLimit { limit, partial }`. `usage_hold.rs` (`UsageHold`, beside the stores)
keeps one Forge-wide hold in `<data>/usage-hold.json`: `wait_not_held` (units that hold nothing yet), `wait_clear`
(right before a session; after `until` exactly one caller gets the probe) and `report` (Ok clears, a limit renews with
a growing floor, a failure hands the probe on). The two session loops wait in place: `WorkerTurn::attempt` (agent nodes,
so worker runs, triggers and backlogs too) restarts the attempt with the resume prompt on the same session, and
`ChatManager::run_attempt` waits before its setup and resumes the turn. Waiting agent nodes show `usage_wait`, park
their run (it survives restarts) and don't count against their timeout; backlogs start no items while
`blocks_new_work`. The server adds `/api/usage-hold`, the `get_usage_hold` MCP tool and the overseer's notices. See
[docs/design/usage-limits.md](docs/design/usage-limits.md).

### Screenshots and app instances

`screenshot/` (imports only `types`, `util`, `process`) drives a headless Edge or Chrome: `browser.rs` finds and
launches it through `process::spawn` with a fresh profile and the flags that keep it off the network, `ws.rs` is a
minimal WebSocket codec (no dependency), `cdp.rs` the DevTools connection with flattened sessions, `targets.rs` the
event side (Fetch interception decided by `policy.rs` on every target, auto-attached iframes and workers set up before
they run, service workers and popups closed, foreign WebSockets fail the capture), `page.rs` the fixed in-page
functions (wait, box, hide, click, scroll) called with JSON arguments, `mod.rs` the flow, the size limits and the
`Capturer` trait, `store.rs` the shots (`<scope>/shots/<uuid>.png` + `shots.jsonl`, quotas). The engine holds the
capturer (replaceable in tests) and the store and writes `LogBody::Screenshot` into execution logs; the chat manager
into transcripts. In the server, `screenshot_api.rs` has the one `take` function behind the REST routes and the
`screenshot` MCP tool (image content blocks via `rpc::with_image`); capture tokens (`auth::CaptureTokens`,
`AuthMethod::Capture`, read-only in `guard` before its early return) and the outermost `capture_marker` middleware,
which refuses any request from a capture browser (`ForgeCapture/<nonce>` in the UA) without its token.

`app_setting.rs` (a leaf) is the project setting `app`; `app_instances.rs` (`AppInstances`, store-like) starts an
instance on a free loopback port of `--app-ports`, pumps its log, waits for readiness, checks it isn't reachable on the
network address, runs the seed and stops it by its `KillGroup`. The engine stops an agent's instances when its
`AgentSession` drops and a run's in `finish_run`; the chat manager after each turn; `forge serve` on Ctrl-C.
`app_api.rs` has the REST routes and the `app_*` tools. See [docs/screenshots.md](docs/screenshots.md).

### Access grants

Agents can ask for temporary access to a folder or file the forge account can't reach (docs/design/access-grants.md).
The pure crate `forge-grants` holds the request type, its digest, the path policy and risk levels, the limits and the
helper channel MAC. `grants/` (`GrantStore`, a store) keeps `<data>/grants/grants.jsonl`, one record per change, and
folds it into the current state: requests, dedupe, rate limits, the deny list, auto-denial of forbidden paths, the
helper's reports (digest-checked, transitions validated), expiry and revocation requests. `engine/grants.rs` takes the
requester from the caller's identity, blocks a waiting agent node with "waiting for you", withdraws pending requests
and revokes run-scoped grants when their execution ends, ends the grants of paused, archived or removed projects,
revokes run-scoped grants at startup (timed grants keep their TTL), emits the `grant.*` events and delivers results to
non-blocking agents; the chat manager delivers them to Prime and the overseer. `forge-server/src/grants_api.rs` adds
the REST routes (list, audit, deny, revoke, deny list, user requests), the pairing key, the pairing-code flow (`helper_pairing.rs`: the helper starts and polls, an admin's session confirms; the key is sealed under the helper's secret) and the helper's MAC-checked
`pending`/`report` endpoints, and the MCP tools `request_access`, `access_status`, `release_access`, listed on the
three surfaces only while a helper is paired. There is no approve route or tool: Forge never adds access itself; the
desktop grant helper (`crates/forge-grant-helper`) decides and applies: it polls `pending`, re-derives what it approves from the raw
request (canonical path, its own classification), shows its own dialog, reports back with the request digest, and applies the ACEs only after
Forge accepted the decision.

The UI (`ui/src/components/grants/`, `pages/GrantsPage.tsx`, helpers in `util/grants.ts`, polling in `state/grants.ts`) shows and
denies but never approves: a request card in the project panel and the overseer panel (only Deny; "Approve on the desktop"),
the Active grants page (`#/grants`, from the account menu) with the helper pairing, active grants with a live countdown and
Revoke, incomplete cleanups, the auto-deny list and the audit tab, a grants section on each project page and the header
indicator.

The helper is installed by `deploy/install-grant-helper.ps1`, run as the approving user from that user's own clone (never the
Forge-writable checkout): diff of the build inputs, build-input checks (`-CheckOnly`: no cargo config in or above the clone, no
toolchain file, no `[patch]`/`[replace]`, every package from crates.io or the two helper crates), a scrubbed-environment build, binary
under `%LOCALAPPDATA%\Programs`, config, pairing, `HKCU\...\Run`, self-check. The last four steps are the helper's own `install` command (`install.rs`, behind the
`InstallPlatform` and `RunEntry` traits, tested with a temporary `LOCALAPPDATA` and a fake registry); a downloaded release runs the
same `install`, so a GitHub-built binary and a clone build end in the same state. The release binary is built by
`.github/workflows/grant-helper-release.yml` (tag `grant-helper-v*`, scrubbed environment, SHA256SUMS, build provenance attestation),
which makes GitHub CI the trust root of the download install (docs/access-grants.md). The optional admin step (`admin-setup`, elevated)
registers an at-startup SYSTEM task running `boot-cleanup` (removes the ACEs of every grant still in the helper's store) and the
event-log source. See docs/access-grants.md.

### Projects, roles, workers and worktrees

Terminology: a **type** is a built-in template (`worker_types.rs`); a **role** is a
named definition in a project (Rust: `Worker`, `project.json` `workers`); a **worker** is a
role in one place, the main workspace or one worktree, with its own session, labels and
busy state (Rust: `WorkerInstance`, `instances`). The code keeps the old names; the UI,
the MCP tools, the REST routes (`/roles`, `/workers` as an alias) and the pipeline YAML
(`role:`, `worker:` as an alias) use type/role/worker. A worker is written `<role>` (main
workspace) or `<role>@<worktree id>`, as in event targets (`worker:coder@coder/x`), question
askers and the run view. The project panel's "Roles" section shows the three levels: a type
badge, one card per role, and inside it one row per worker (place, busy state, memory with
reset, labels; a worktree the role owns adds its git state and merge/abandon). The agent view
(`#/projects/<id>/agents/<role>?place=main|<worktree id>`, `?instance=` still accepted) has one
card per worker.

`projects.rs` (`ProjectStore`): `project.json` per project (workspace, Prime info,
roles whose workers (one per place) have their own session memory, git identity, knowledge config, ...),
the project's own pipelines, change notifications. `worktrees.rs` creates git
worktrees owned by roles (`<role>/<name>` on its own branch), merges them
(rebase + fast-forward) and removes them; `worktree_cleanup.rs` deletes
per-worktree build folders and `worktree_seed.rs` seeds new ones from a template; `git.rs` wraps the git CLI with timeouts. Everything
there is blocking and called through `spawn_blocking`. See
[docs/worktrees.md](docs/worktrees.md). `sessions.rs` / `sessions/discovery.rs`
import existing Claude Code transcripts so a Prime can fork one.

### The event bus

`events.rs` (`Events`): a persisted, broadcast **`ForgeEvent`** stream shared by
producers (runs, questions, schedules, webhooks, pages, agents) and consumers
(triggers, pages, UIs, Prime). `publish` persists and broadcasts; `deliveries.rs`
tracks what happened to events sent to targets (`sent` -> `delivered` -> `working` ->
`done`). Contract: [docs/events.md](docs/events.md).

### Triggers

`triggers/` (`model.rs`, `store.rs`, `matching.rs`, `schedule.rs`, `firing.rs`, `loops.rs`, `webhook_auth.rs`): per-project `triggers.json` plus per-trigger history. Three kinds:
schedules (cron / `every 15m`, driven by a timer task), webhooks (the public
`POST /hooks/{project}/{trigger}` in `forge-server/triggers_api.rs`, secret
and optional GitHub signature), and event reactions (a subscriber on the bus with
filters). A fired trigger starts a run or messages Prime/a role's worker through
`ChatManager::deliver` / `worker_runs::start_worker_run`, with a loop guard (`cause.depth`).
See [docs/triggers.md](docs/triggers.md).

### Pages

`pages.rs`: agent-written React pages per project (`page.json`, `v<N>.tsx`
versions, `state.json`), secret share links, per-IP rate limits and connection
caps. `forge-server/pages_api.rs` serves them publicly under `/p/{project}/{page}/{secret}`
(sandboxed by CSP; `page.html` is the shell) and to the UI/MCP under
`/api/projects/{id}/pages`. Page events go onto the event bus. The in-browser
runtime is `ui/src/pages-runtime` (built by `vite.pages.config.ts`).
File uploads (docs/design/page-uploads.md): the sandboxed page can't upload, so the runtime (`pages-runtime/host.ts`)
posts the picked, pasted or dropped files to the Forge UI that frames it; `util/pageHost.ts` validates the message
(source, opaque origin, shape, limits), `state/usePageHost.ts` uploads through the user's session to
`POST /api/projects/{id}/pages/{page}/attachments` and answers with an opaque id and a thumbnail. Files are stored in
the project's `attachments/` store owned by the page (`PageOwner`: id + creation time; quotas, orphan sweeps, deleted
with the page); page events carry them as `ForgeEvent.files`, and `Engine::event_text` renders the `<attached-files>`
block for Prime, workers and triggers. Images are decoded (`image` crate) before they are stored.
Page diagrams (docs/design/page-diagrams.md): `pages-runtime/diagram/` is pure `.ts` (format and validation, the legacy converter, the Mermaid-like text form, kinds, layout, render model, SVG/PNG, edit operations, three-way merge, the pointer/keyboard state machine, the save controller and the React view written with `createElement`), exported to pages as `Diagram`, `useDiagram` and helpers in `forge`. Saving uses a new page → host message `state.patch` (answered by `state.patched`; `util/pageHost.ts`, `state/usePageHost.ts`), which the Forge UI sends through the existing operator route `PATCH …/state` with the signed-in session, and a new state op `test` (compare-and-set) in `pages::apply_ops` and `patch.ts`.
Dictation (docs/design/page-speech.md): same host channel; only the Forge UI touches the microphone. `util/pageSpeech.ts`
(pure: message parsing, the `SpeechSession` state machine with its limits, consent storage) is wired to the browser's
SpeechRecognition by `state/usePageSpeech.ts`; `components/PageSpeechBar.tsx` is the host-owned enable prompt and
recording indicator; the page gets `useSpeech` / `<Dictate>` in `forge` and recognised text only.
The local engine (docs/design/page-speech-local.md, docs/speech.md) is a second recogniser behind the same session:
`state/localRecogniser.ts` records after the user's click (`getUserMedia` + an AudioWorklet, samples in memory only),
`util/speechAudio.ts` (pure) makes the 16 kHz mono WAV, and `POST /api/speech/transcribe` sends it to
`forge-engine/src/speech/`: `SpeechService` (settings, a one-at-a-time queue with 2 waiting, one clip per user in flight,
20 a minute) runs `whisper-cli` as one child process per clip (audio on stdin, text on stdout, a Job Object with
`ActiveProcessLimit = 1`, a memory cap and below-normal priority through `process::spawn_limited`), so the model is
only in memory while a clip is transcribed. Models come from a pinned catalogue (`speech/catalog.rs`, SHA-256 checked
downloads in `speech/download.rs`). The session gains a `transcribing` state (microphone off); `speech_api.rs` has the routes.
See [docs/pages.md](docs/pages.md).

### Pins

`pin_files.rs` (file pins: allowed roots, `pin_roots`, re-checked resolution, content policy of the file route), `pins.rs` (a store: `pins.json` per project and `overseer/pins.json`, limits, dedup, guards, `pin.added`/`pin.removed` events), `pins/parse.rs` (typed refs and the GitHub URL parser), `pins/github.rs` (optional `gh` enrichment). `pin_resolve.rs` is the upper layer that checks targets against chats, runs, pages, notes and questions and builds the `PinView`s and the pinned block of Prime's and the overseer's prompts. `forge-server/pins_api.rs` has the REST handlers and the `pin`/`unpin`/`list_pins`/`get_pin` MCP tools. See [docs/design/pins.md](docs/design/pins.md).

### Backlogs

`backlog/` is a layer above the engine, `worker_runs` and `chat` (nothing below imports it; `tests/it/layering.rs`). `model.rs` and `store.rs` (a JSON snapshot and an audit log per backlog under `projects/<id>/backlogs/`), `sched.rs` (the pure planner: `plan(&Backlog, &Env) -> Vec<Effect>`, unit-tested as a table), `driver.rs` (one task per live backlog and its only writer: commands, run events, a 60 s reconciliation against the run registry, effects applied until the plan is empty, then persist and publish), `manager.rs` (`BacklogManager`: the drivers, mutations with `expected_rev`, notices to Prime coalesced per 30 s, the project-prompt lines) and `context.rs` (templates and the context block of an item). Items run as ordinary runs with origin `backlog`; failure and merge decisions are questions of asker kind `backlog`; progress goes on the event bus as `backlog.*`. `forge-server/backlog_api.rs` (REST, SSE, `backlog_note`) and `backlog_tools.rs` (Prime and overseer tools); UI in `pages/BacklogView.tsx` and `components/project/Backlog*`. See [docs/design/backlog.md](docs/design/backlog.md).

### Knowledge base

`knowledge/`: Markdown notes are the source of truth (`files.rs`, atomic writes),
with a rebuildable per-scope SQLite index (`store.rs`: FTS5 + embeddings +
counters), hybrid search with a local ONNX embedder (`embed.rs`),
secret/size guard (`guard.rs`), freshness against git (`fresh.rs`) and scheduled
consolidation through an embedded investigator pipeline (`consolidate.rs`,
`*.yaml`). Two scopes: global and per project. Only *investigator* roles write.
See [docs/knowledge.md](docs/knowledge.md).

### Auth, MCP and REST (`forge-server`)

* `lib.rs`: `serve`/`router` assemble the axum app: `/api/...` REST + SSE, the MCP
  routes, public routes, static UI. Middleware identifies the caller and enforces
  roles (`auth.rs`: users in `users.json`, PBKDF2, sessions in `sessions.json`,
  personal API tokens in `api_tokens.json` (`TokenStore`, SHA-256 only, `Authorization:
  Bearer forge_pat_...`, the user's current role), `viewer < operator < admin`, CSRF
  header for cookie requests, login lockout, "came through a proxy" detection).
* MCP (Streamable HTTP, JSON responses): `/mcp/{project}` for Prime (`mcp/`: `prime.rs`, `human.rs`, `rpc.rs`, `toolset.rs`, ...),
  `/mcp/overseer` (`overseer_api.rs`), `/mcp-human` for pipeline agents and
  workers (per-execution token). All **loopback only** and bearer-token
  protected; tools are scoped to the caller's project/execution. Tool
  implementations call straight into `Engine`/`ChatManager`.
* Handlers by area: `*_api.rs` (`projects_api.rs`, `runs_api.rs`, `sessions_api.rs`, `users_api.rs`, `questions_api.rs`,
  `overseer_api.rs`, `pages_api.rs`, `triggers_api.rs`, `knowledge_api.rs`, `workspaces_api.rs` (folder -> project/worktree
  for API clients, matching in `forge-engine` `worktrees/resolve.rs`), `vscode_api.rs` (the VS Code extension's
  `.vsix` download)); errors map through `error.rs`
  (engine `ProjectError`/`PageError`/`ChatError` -> `ApiError`). API reference:
  [docs/projects-api.md](docs/projects-api.md).
* `deploy.rs`: the server-side half of self-deploy (see §4).

### The module layering inside `forge-engine`

Leaves: `types/`, `error.rs`, `util/`, `text.rs`, `toolchain.rs`, `app_setting.rs`, `git.rs`, `process.rs`; `screenshot/` and `speech/` import
only types, util and process (`speech/`: util and process only), `app_instances` only those, `app_setting` and `projects`. Then the stores
(`projects`, `questions`, `store`, `pages`, `pins`, `deliveries`, `events`, `shared_library`, `usage_hold`), `knowledge/` and `reviews/` (import only types,
util, git, projects, questions), the `engine/`, and on top `chat/`, `overseer`, `triggers/`, `worker_runs` and `backlog/`, which may import the engine
and not the other way round. `crates/forge-engine/tests/it/layering.rs` guards this.

### The UI layout

`ui/src/api/types/` (types by domain, `index.ts` re-exports), `ui/src/components/{ui,project,chat,grants}/` (generic widgets,
the project panel parts, the chat panel: `ChatPanel`, `Transcript`, `Composer`), `ui/src/util/` (pure helpers such as
`chatReducer.ts`), `ui/src/state/`, `ui/src/pages/`.

### Self-improvement and model selection

Two modules beside the stores (layering in `tests/it/layering.rs`): `insights/` reads run files and chat transcripts directly (aggregation, deterministic detectors, reports and proposals with claim-once apply/revert through the store writers, measurement, excerpts for the analysis agent) and `advisor/` decides the model of an `auto` turn (trait `ModelAdvisor`; rules, Claude and local-HTTP implementations; decision log `projects/<id>/model_decisions.jsonl` and an in-memory history ring). The engine part is `engine/improvements.rs` (reports, the batched question, events) and `engine/advice.rs` (the advisor call of an agent node); the built-in `self-improve` pipeline calls `forge insights aggregate|measure|findings`. See [docs/design/self-improvement.md](docs/design/self-improvement.md).

## 3. Data on disk

Default data dir `~/.claude-forge` (`--data-dir` / `FORGE_DATA_DIR`).

```
<data-dir>/
  users.json                      users + PBKDF2 hashes (auth.rs)
  sessions.json                   login sessions
  api_tokens.json                 personal API tokens (hashes only)
  runs/<run-id>/
    run.json                      latest snapshot of the Run (written atomically)
    logs/<exec>.jsonl             log entries per execution
    raw/<exec>.jsonl              raw agent runtime output
    work/<exec>/                  task working/output files
    shots/                        screenshots agents of the run took (<uuid>.png, shots.jsonl, tmp/ profiles)
    questions.jsonl               questions asked in this run
    reviews.jsonl, reviews/       human reviews of a run without a project (+ document snapshots)
  projects/<project-id>/
    project.json                  workspace, Prime info, roles (`workers`, each with its per-place `instances`), settings
    chat.jsonl                    Prime chat transcript
    mcp.json                      Prime's MCP config (carries its token)
    pipelines/*.yaml              the project's pipelines (scope `project`)
    questions.jsonl               project-level questions
    reviews.jsonl, reviews/R<n>.md   human reviews of the project's runs and their document snapshots
    triggers.json, triggers/<id>.jsonl   triggers and their history
    events.jsonl (+ events.N.jsonl rotations)   the event bus log (events.rs)
    pages/<page>/                 page.json, v<N>.tsx, state.json
    backlogs/<id>.json, <id>.log.jsonl   backlogs: the snapshot (items, ledger, rev) and the audit log
    images/                       uploaded chat images
    attachments/                  files attached to messages and answers: <uuid>/<safe name> (read-only) + index.json; removed with the project
    shots/                        screenshots of Prime and REST callers (<uuid>.png, shots.jsonl, tmp/ profiles)
    knowledge/                    project notes (notes/<id>.md) + search index
    worktrees/<role>/<name>/    git worktrees (or under the project's worktrees_dir)
  overseer/                       overseer chat, state.json, questions.jsonl, images/, attachments/
  overseer/shots/                 the overseer's screenshots
  instances/ai-<id>/              throwaway app instances (app.log, tmp/; deleted 10 min after they stop)
  shared/pipelines/<name>/        the shared scope: meta.json (kind, owner, versions) + v<N>.yaml (never changed)
  knowledge/                      global notes + index
  models/                         local embedding model (FORGE_KNOWLEDGE_MODEL_DIR)
  deploy/                         self-deploy checkout, last.json, deploy.log (Windows)
  instance_id                     this Forge's id (written into a checkout under review as .git/forge-instance)
  usage-hold.json                 the Forge-wide Claude usage hold, while there is one (usage_hold.rs)
  grants/grants.jsonl             access grant requests and their lifecycle, one record per change (grants/)
```

Deleted projects are renamed `projects/.deleted-<id>-<time>`, not removed. The
exact set of files per component is documented at the top of its module.

## 4. Key flows

### A user message to Prime

```mermaid
sequenceDiagram
    participant UI
    participant S as forge-server (projects_api)
    participant C as ChatManager
    participant R as claude -p (Prime)
    participant M as /mcp/{project}
    participant E as Engine
    UI->>S: POST /api/projects/{id}/chat (role >= prime_role)
    S->>C: send_user(project, text, author, images)
    alt a turn is running
        C->>R: steer: write into the live session
    else idle
        C->>C: queue; turn_loop starts a turn
        C->>R: claude -p --resume <prime session> (+ MCP config)
    end
    R->>M: tool calls (save_pipeline, start_run, ...) with bearer token
    M->>E: plan_run / launch ...
    R-->>C: stream-json transcript -> chat.jsonl + SSE to UI
    R->>M: end_turn(status, summary)
    C->>C: turn.rs: accept, or re-prompt up to 2x, else `unfinished`
```

### A question from VS Code

The extension resolves its folder once (`GET /api/workspaces/resolve`: path, else git remote +
branch -> project, worktree, root, subdir), then for a question builds a `CodeContext` (path
relative to that root, line ranges, capped code, language, branch/commit/dirty, worktree id) and
sends `POST /api/projects/{id}/chat {text, context}` with its bearer token. The server validates
it, resolves the worktree (else the main workspace) and its HEAD into a `PlaceInfo`, and calls
`ChatManager::send_user_with`: the `user_message` entry keeps the question and the context (the UI
shows quote cards), Prime gets `[user] (from VS Code) about path:12-20 ...` with the code fenced.
The response carries the entry's `seq`; the extension follows the same chat over
`GET .../chat/events` and links each message to `#/projects/{id}?msg={seq}`.

### Starting a pipeline run

1. `POST /api/runs` (REST), an MCP `start_run`, a trigger or `forge run` builds a
   `StartRunRequest`.
2. `Engine::plan_run`: resolve the pipeline reference in the project's view (project >
   shared > library > built-in) and record its canonical id, check sub-run nesting by
   canonical id, validate it (`forge-pipeline`), coerce arguments to the declared input
   types, check that `role:` nodes have a project, resolve the workspace (default,
   allowed `--workspace-root`, or a worktree id) and `worktree_env`.
3. `Engine::finish_placement` (in `start_run`, after the worktree lock): the project's
   effective toolchain for the run's final folder.
4. `Engine::launch`: create the root `Execution` and `Run`, `RunHandle::new`
   (persists the first snapshot), publish `GlobalEvent::Run`, register it in the
   `RunRegistry`, `tokio::spawn(drive_run)`.
5. `drive_run` loops over `Sched` (above); each node activation runs in
   `exec_node`; events go to the run's broadcast channel; the persistence thread
   writes `run.json`/logs. SSE clients receive `snapshot` then `event`s.
6. `finish_run` sets the final status and emits the run's last events. For project
   runs `ChatManager::watch_runs` then publishes `run.finished` / `run.failed` /
   `run.cancelled` on the event bus (which can fire triggers) and sends Prime its
   `[forge]` outcome message.

### An agent node with a role

1. `run_agent` sees `role: coder`: `ensure_worker` (creates the role from the node's
   defaults on first use), takes `worker_lock(project, coder, worktree)`.
2. The role's stored instructions/model/tools fill in what the node left unset; the
   stored session id of its worker in this worktree becomes `--resume`; pending
   messages are prepended to the prompt.
3. `register_human_mcp` issues a token (`ExecSessions`) and writes an MCP config
   for `/mcp-human`; the agent session starts (after an `agent_slots` permit).
4. The agent works in the workspace/worktree, may call `ask_human`, knowledge tools
   and finally `end_turn`; the turn rules re-prompt it in the same session if it
   stops early.
5. The new session id and `last_used_at` are saved on the worker, the lock
   is released, the structured output becomes the node's outputs, and the token is
   revoked.

### `ask_human`

```mermaid
sequenceDiagram
    participant A as Agent (MCP /mcp-human, /mcp/{project}, /mcp/overseer)
    participant Q as QuestionStore
    participant RQ as RunQuestions
    participant UI
    A->>Q: ask_human(question, choices, blocking?)
    Q->>Q: append to questions.jsonl, publish question.* event
    Q-->>UI: SSE (dialog) / overseer triage
    alt blocking
        Note over A: tool call stays open (Pending)
    else non-blocking
        Note over A: agent continues / ends turn (waiting_for_human)
    end
    UI->>Q: answer or dismiss (+explanation)
    Q->>RQ: observers: clear "waiting for you" flag
    Q-->>A: complete Pending, or deliver as a message to the asker
```

### Self-deploy (Windows)

Details and the security model: [docs/self-deploy.md](docs/self-deploy.md).

1. Prime calls `deploy_forge(ref)` (only with `--self-deploy`); `deploy.rs` checks
   the guard (no deploy running, no other active work unless `force`).
2. The built-in `forge-deploy` pipeline runs as the service account: checkout of
   `ref` into `<data>/deploy/src`, `cargo build --release -p forge-app`,
   `npm ci && npm run build` in `ui/` and in `extensions/vscode/`, then `forge deploy-stage` copies
   `forge.exe` + `ui/dist` + the extension's `.vsix` (as `ui/vscode/forge-vscode.vsix`) to the
   staging folder and writes `manifest.json` (sha256 of every file) last.
3. The last step triggers the Scheduled Task `ClaudeForge Deploy` (the service
   account may only *run* it).
4. `deploy/self-deploy/apply-staged.ps1` runs as SYSTEM: validates the manifest,
   copies and re-verifies the files, stops the service, backs up the previous
   version, swaps in the new one, starts the service and polls `/api/health` for the
   expected commit; on failure it rolls back. It writes `last.json`.
5. After the restart the server reads `last.json` and tells the requesting project's
   Prime/chat what happened.

## 5. Conventions worth knowing

* **Blocking work off the async threads**: git, SQLite, embedding, file scans use
  `spawn_blocking` (the knowledge base exposes `run_blocking`).
* **Atomic file writes** (temp file + rename) for `run.json`, `project.json`, notes.
* **Wire types are model types**: `forge-engine/src/model.rs` types are serialized
  directly to the API; UI mirrors in `ui/src/api/types.ts`.
* **Tests**: unit tests sit beside the code; end-to-end engine tests in
  `crates/forge-engine/tests/` use deterministic task nodes (and fake agent runtimes in
  `turn_tests.rs`); server tests drive the axum router directly
  (`crates/forge-server/tests/`).
* **No behaviour in docs without a code reference**: when you change a flow above,
  update this file and the linked design doc.
