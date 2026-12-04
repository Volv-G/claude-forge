# CLAUDE.md

Guidance for agents working on this repository. For the full overview read `ARCHITECTURE.md`; `README.md` covers usage.

## What this is

Claude Forge is a local orchestrator for coding agents. It runs agents (Claude Code and other runtimes) through
declarative pipelines (graphs of agent, command and control nodes) in git worktrees, keeps run state and events, lets agents
ask the human questions, and serves a web UI plus an HTTP/MCP API. It ships as a single `forge` binary with the UI embedded.

## Terminology

Use these words in the UI, MCP tools, REST, YAML, docs and prompts: a **type** is a built-in template (coder, reviewer, ...);
a **role** is a named definition in a project (instructions, model, tools; typed or custom); a **worker** is a role at work in one
place (the main workspace or one worktree) with its own session memory, labels and busy state. One role has several workers in
parallel. The Rust code keeps older names (`Worker` = role, `WorkerInstance`/`instances` = worker, `worker_type` = type);
don't rename them, and never write "instance" in user- or agent-facing text.

## Crates (dependency direction: left is depended on by right)

`forge-pipeline` <- `forge-engine` <- `forge-server` <- `forge-app`, plus `ui/`.

- `crates/forge-pipeline`: the pipeline language (spec, graph, expressions, templates, validation, wire/view types). Pure: no I/O.
- `crates/forge-engine`: runs, runtimes, worktrees, stores, questions, knowledge, triggers, overseer, Prime chat.
- `crates/forge-server`: HTTP API, auth, MCP endpoints, pages, deploy; wraps the engine.
- `crates/forge-app`: the `forge` binary (`main.rs`): wiring, CLI, serving.
- `ui/`: React + Vite front end (`ui/src`, tests in `ui/tests`): `api/types/` (by domain), `components/{ui,project,chat}/`, `util/`,
  `state/`, `pages/`.

Never make a lower crate depend on a higher one.

## Where things live (`crates/forge-engine/src`)

- `engine/`: the `Engine` facade (`mod.rs`) and its parts: `sched.rs` (scheduling), `drive.rs` (`drive_run`/nodes), `task.rs`
  (command nodes), `agent.rs` + `agent_mcp.rs` (agent nodes and their MCP registration), `approval.rs` (knowledge approval questions).
- `worktrees/`: git worktree handling (`manager.rs`, `housekeeping.rs`, `status_cache.rs`). `triggers/`: triggers (model, store,
  matching, schedule, firing, loops, webhook auth).
- `types/`: shared leaf types (turn, events, cleanup, knowledge config). `util/`: small helpers (paths, ids, fsx, rate, secrets).
  `error.rs`: the error types. `knowledge/`: the knowledge base (store, files, search, recall, write, approval, consolidation).
- Layering (guarded by `crates/forge-engine/tests/layering.rs`): `types`/`error`/`util`/`git`/`process` are leaves; the stores
  (`projects`, `questions`, `store`, `pages`, `deliveries`, `events`) don't import `engine`, `chat`, `overseer` or `triggers`;
  `knowledge` imports only `types`, `util`, `git`, `projects`, `questions`; `engine` doesn't import `chat`, `overseer` or `triggers`.
- `chat/`: Prime and overseer chats: `manager.rs` (`ChatManager`), `delivery.rs` (`route`, event/worker delivery), `steer.rs`,
  `recovery.rs` (`end_turn`, interrupted turns), `watchers.rs`, `sink.rs`, `images.rs`, `prime_store.rs`, `progress.rs`; `ChatKind` in `mod.rs`.
- `worker_runs.rs`: worker turns outside a pipeline (a run of a one-node pipeline); engine side, used by triggers, event
  delivery and Prime's `run_worker`. `text.rs`: small text helpers. `turn.rs` + `turn/driver.rs`: turn status and the attempt
  loop shared by chats and workers.
- `run_registry.rs`: every run's live handle (state, events, persistence) and the controls on runs and executions.
- `exec_sessions.rs`: per-execution MCP tokens and the `end_turn` call an agent recorded.
- `run_questions.rs`: questions that runs, Prime and the overseer ask the human; answer delivery.
- `worker_types.rs` + `worker_types/*.md`: built-in types and their role texts (coder, reviewer, ...).
- `prime_prompt.md`, `overseer_prompt.md`: system prompts for Prime and the overseer.
- `process.rs`: spawning and killing child processes.
- `runtime/`: agent runtimes (e.g. `claude_code.rs`).
- `crates/forge-server/src`: `*_api.rs` handlers by area, `mcp/` (Prime, overseer-adjacent and human endpoints), `error.rs`
  (typed engine errors -> HTTP), `support.rs` (shared helpers, `ToolErr`).
- Repo-root `docs/*.md` (outside that directory): design docs per subsystem (turns, events, worktrees, triggers, pages,
  knowledge, ...); `docs/design/` for larger designs. `ARCHITECTURE.md` at the root is the full overview.

## Testing

- Rust: `cargo test --workspace` (and `cargo build --workspace`).
- UI, in `ui/`: `npm test` and `npm run build`.
- Docs-only changes need no build.

### Tests (convention)

- **Unit tests of private items:** `#[cfg(test)] mod tests;` with the tests in `<module>/tests.rs`, inside the module's
  directory once it has one, or an inline `mod tests { … }` for small modules.
- **Integration tests through the public API:** `crates/<crate>/tests/*.rs`; shared helpers in `tests/common/mod.rs`.
- **No `include!`.** No `_v2` names: files are named by topic. No `#[path]` siblings in `src/` once the module has a directory.
- Server safety nets: `forge-server/tests/route_policy.rs` (status of every `/api` route per role) and
  `tests/mcp_surfaces.rs` (tool sets and response shapes of the three MCP endpoints). A new route or MCP tool needs a row there.

## Conventions

- Tests may delete only directories they created themselves (a unique subfolder), never a shared root such as the temp dir.
- Windows is the primary platform. Kill process trees only through `process.rs` (job objects / `taskkill /PID <pid> /T /F`),
  never by image name.
- Don't add dependencies lightly (Rust crates or npm packages); prefer the standard library and what is already used.
- Keep role and prompt texts of built-in types project-agnostic: no paths, ports, accounts or tooling specific to one
  project. Project-specific rules belong in the project's `worker_context` setting.
- Keep changes focused; follow the existing style. Don't put machine-specific deployment details in this repository.
