# AGENTS.md

Instructions for every coding agent working on this repository (Claude Code, Codex, Cursor, Forge workers, ...),
and for humans too. This file is the single source; `CLAUDE.md` only points here. For the full overview read
`ARCHITECTURE.md`; `README.md` covers usage, `CONTRIBUTING.md` the contribution workflow.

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

`forge-pipeline` <- `forge-engine` <- `forge-server` <- `forge-app`, plus `ui/` and `extensions/vscode/`. `forge-grants` (pure) <- `forge-engine` and <- `forge-grant-helper` (the desktop helper: depends on `forge-grants` only, never on Forge).

- `crates/forge-pipeline`: the pipeline language (spec, graph, expressions, templates, validation, wire/view types). Pure: no I/O.
- `crates/forge-grants`: access grants (docs/design/access-grants.md): request types, digest, path policy and risk levels (the AppData exception rules in `appdata.rs`), limits, the
  helper channel MAC. Pure: no I/O, no clock reads; shared by Forge and the desktop grant helper, so it depends on nothing of Forge.
- `crates/forge-grant-helper`: the desktop grant helper (a client that runs as the interactive user: polls Forge, shows the approval dialog,
  applies and removes ACEs, cleans up what the forge account created). Library (`src/`: platform-independent logic behind traits `Security`,
  `Ui`, `ForgeLink`, `Clock`, `Audit`, tested with the in-memory `fake`) plus the Windows layer `src/win/` and the `forge-grant-helper` binary
  (`main.rs`, `app.rs`). `pairflow.rs` (pairing with a code against Forge `helper_pairing.rs`), `relaunch.rs` (elevated start: restart as the user) and `dpapi_repair.rs` (Windows key storage: self-test, diagnosis, repair planner, the fixed `repair-dpapi` action) are pure and tested in `tests/it/{pairflow,dpapi_repair}.rs`. `install.rs` is the self-install/uninstall logic (the `install` and `uninstall` commands, shared by the clone
  installer and a downloaded release) behind traits, tested in `tests/it/install.rs`; the release workflow
  `.github/workflows/grant-helper-release.yml` is checked by `forge-server/tests/it/release_workflow.rs`. Its dependencies are deliberately few (design 12): no `forge-engine`, `forge-server` or `forge-app`.
- `crates/forge-engine`: runs, runtimes, worktrees, stores, questions, knowledge, triggers, overseer, Prime chat.
- `crates/forge-server`: HTTP API, auth, MCP endpoints, pages, deploy; wraps the engine.
- `crates/forge-app`: the `forge` binary (`main.rs`): wiring, CLI, serving.
- `ui/`: React + Vite front end (`ui/src`, tests in `ui/tests`): `api/types/` (by domain), `components/{ui,project,chat,grants}/`, `util/`,
  `state/`, `pages/`.
- `extensions/vscode/`: the VS Code extension (TypeScript, esbuild, vsce; tests in `test/`). Modules that need no VS Code
  (`api`, `sse`, `context`, `mapping`, `thread`, `refs`, `markdown`, `review`) must not import `vscode`, so `node:test` can test them;
  `extension.ts`, `panel.ts`, `git.ts`, `codelens.ts`, `reviews.ts` and `media/panel.js` (the webview) are the VS Code layer. It talks to
  Forge over REST/SSE only.

Never make a lower crate depend on a higher one.

## Where things live (`crates/forge-engine/src`)

- `engine/`: the `Engine` facade (`mod.rs`) and its parts: `sched.rs` (scheduling), `drive.rs` (`drive_run`/nodes), `task.rs`
  (command nodes), `agent.rs` + `agent_mcp.rs` (agent nodes and their MCP registration), `approval.rs` (knowledge approval questions), `review.rs` (the human review step, policies, deciding reviews).
- `worktrees/`: git worktree handling (`manager.rs`, `housekeeping.rs`, `status_cache.rs`). `triggers/`: triggers (model, store,
  matching, schedule, firing, loops, webhook auth).
- `types/`: shared leaf types (turn, events, cleanup, knowledge config, usage limits). `util/`: small helpers (paths, ids, fsx, rate, secrets, time zones in `time.rs`).
  `error.rs`: the error types. `knowledge/`: the knowledge base (store, files, search, recall, write, approval, consolidation).
- Layering (guarded by `crates/forge-engine/tests/it/layering.rs`): `types`/`error`/`util`/`git`/`process`/`toolchain` are leaves; the stores
  (`projects`, `questions`, `store`, `pages`, `pins`, `deliveries`, `events`, `shared_library`, `usage_hold`) don't import `engine`, `chat`, `overseer` or `triggers`;
  `knowledge` and `reviews` import only `types`, `util`, `git`, `projects`, `questions`; `usage_hold` only `types`, `util`, `runtime`; `attachments` (a store) only `types` and `util`; `grants` (a store) only `types` and `util`;
  `allow_rules` (allow rules from denied tool calls) nothing; `advisor` only `types`, `util`, `runtime`, `projects`, `model`, `usage_hold` (it reads the hold, never waits); `screenshot` only `types`, `util`,
  `process`; `speech` only `util`, `process`; `app_setting` nothing; `app_instances` only `types`, `util`, `process`, `app_setting`, `projects`; `engine` doesn't import `chat`, `overseer` or `triggers`.
- `library.rs`: pipeline and component lookup by scope (`FileLibrary`: project > shared > library > built-in, refs like
  `shared/x@2`, canonical ids). `shared_library.rs`: the Forge-wide shared scope store (versions, owners, publish/delete);
  `engine/shared.rs` adds what needs the engine (shadowing, neutral-view validation, pins, events). `toolchain.rs`
  (a leaf): the project toolchain setting and the deterministic detector; `engine/toolchain.rs` computes it per run.
- `chat/`: Prime and overseer chats: `manager.rs` (`ChatManager`), `delivery.rs` (`route`, event/worker delivery), `steer.rs`,
  `recovery.rs` (`end_turn`, interrupted turns), `watchers.rs`, `sink.rs`, `prime_store.rs`, `progress.rs`; `ChatKind` in `mod.rs`. Image limits, sniffing and file names (chat and answer images) are in `util/images.rs`. File attachments (documents and other files of messages and answers): `attachments/` (`mod.rs` the store, `policy.rs` safe names, the type policy by extension AND content, limits; `render.rs` the text agents get); settings type in `types/attachments.rs`; routes in `forge-server/src/attachments_api.rs`.
- `worker_runs.rs`: worker turns outside a pipeline (a run of a one-node pipeline); engine side, used by triggers, event
  delivery and Prime's `run_worker`. `text.rs`: small text helpers. `turn.rs` + `turn/driver.rs`: turn status and the attempt
  loop shared by chats and workers.
- `run_registry.rs`: every run's live handle (state, events, persistence) and the controls on runs and executions.
- `exec_sessions.rs`: per-execution MCP tokens and the `end_turn` call an agent recorded.
- `run_questions.rs`: questions that runs, Prime and the overseer ask the human; answer delivery.
- `reviews/`: the human reviews store (`reviews.jsonl` per scope, comments, document snapshots) and
  `reviews/git.rs` (reading a checkout under review); the review step itself is `engine/review.rs`.
- `worker_types.rs` + `worker_types/*.md`: built-in types and their role texts (coder, reviewer, ...).
- `prime_prompt.md`, `overseer_prompt.md`: system prompts for Prime and the overseer.
- `process.rs`: spawning and killing child processes.
- `speech/`: local speech-to-text for page dictation (docs/speech.md, docs/design/page-speech-local.md): `SpeechService` (queue, limits, status), settings, the model catalogue and checksummed download, WAV validation, the `whisper-cli` argv and output cleanup, and the runner (one child process per clip, the audio only in a short-lived private temp file deleted when the run ends, never logged). Imports only `util` and `process`; routes in `forge-server/src/speech_api.rs`.
- `screenshot/`: headless-browser captures (browser discovery and launch, a minimal WebSocket and DevTools client, the
  origin policy, the fixed in-page functions, the shot store); `app_setting.rs` (a leaf) and `app_instances.rs`: the
  project setting `app` and throwaway app instances (docs/screenshots.md).
- `runtime/`: agent runtimes (e.g. `claude_code.rs`); `runtime/usage_limit.rs` recognises Claude usage-limit messages and their reset times.
- `grants/`: access grants, Forge's side (docs/design/access-grants.md): the event-sourced store (`<data>/grants/grants.jsonl`),
  limits, deny list, helper reports, expiry; `engine/grants.rs` wires it to runs, projects, events and delivery.
- `usage_hold.rs`: the Forge-wide usage hold (waits, the probe, persistence in `usage-hold.json`); agent nodes wait in
  `engine/agent.rs`, chats in `chat/manager.rs` `run_attempt` (docs/design/usage-limits.md).
- `crates/forge-server/src`: `*_api.rs` handlers by area, `mcp/` (Prime, overseer-adjacent and human endpoints), `error.rs`
  (typed engine errors -> HTTP), `support.rs` (shared helpers, `ToolErr`).
- Repo-root `docs/*.md` (outside that directory): design docs per subsystem (turns, events, worktrees, triggers, pages,
  knowledge, ...); `docs/design/` for larger designs. `ARCHITECTURE.md` at the root is the full overview.
- `deploy/`: the Windows install scripts (service, self-deploy, IIS, session folders); `install-grant-helper.ps1` builds and installs the grant helper from the user's own clone, with a `-CheckOnly` mode that `forge-server/tests/it/install_checks.rs` runs against fixtures (docs/access-grants.md). The installer is never run in tests.
- `scripts/`: maintenance scripts; `test-changed.sh` (tests only for what changed; `crates/forge-engine/tests/it/test_changed_script.rs`); `build-changed.sh` (cargo build of everything, the UI only when `ui/` changed or `ui/dist` is missing; same test file); `screenshots.ps1` (with `screenshots/fake-claude.*`) regenerates `docs/images/`.

## Testing

- Rust: `cargo test --workspace` (and `cargo build --workspace`).
- UI, in `ui/`: `npm test` and `npm run build`.
- VS Code extension, in `extensions/vscode/`: `npm test`, `npm run typecheck`, `npm run build` (produces
  `dist/forge-vscode.vsix`).
- Targeted runs while you work: `cargo test -p <crate> --test <file>` or `cargo test -p <crate> <name filter>`;
  `cargo check -p <crate>` for a fast compile check; `npm run typecheck` in `ui/`.
- `bash scripts/test-changed.sh` runs only the tests of what changed against the merge-base with `main` (or `$FORGE_BASE`),
  uncommitted files included: `cargo test -p` for each changed crate and the crates depending on it, `npm test` in `ui/` when
  `ui/` changed; it falls back to the whole workspace when `Cargo.toml`/`Cargo.lock` changed or detection fails, and `--dry-run`
  prints the choice. It is the intended `test` toolchain command; set `test_full` to the complete suite (`cargo test --workspace`),
  which the dev-loop runs once at the end.
- `bash scripts/build-changed.sh` builds the workspace (with its tests) and the UI only when `ui/` changed against the merge-base
  (or `ui/dist` is missing); it is the intended `build` toolchain command.
- Speed settings (rust-lld on Windows via `.cargo/config.toml`, line-tables-only debug info, seeding worktree build folders with
  `worktree_seed`): `CONTRIBUTING.md`, "Faster builds".
- Docs-only changes need no build.

### Tests (convention)

- **Unit tests of private items:** `#[cfg(test)] mod tests;` with the tests in `<module>/tests.rs`, inside the module's
  directory once it has one, or an inline `mod tests { … }` for small modules.
- **Integration tests through the public API:** one test binary per crate, `crates/<crate>/tests/it/main.rs`, with one
  module per topic (`tests/it/<topic>.rs`, declared in `main.rs`; shared helpers in `tests/it/common/mod.rs`, used as
  `crate::common`). A new topic is a new file plus a `mod` line; do not add `tests/<topic>.rs` (each such file is another
  binary that links the whole tree). Run a topic with `cargo test -p <crate> --test it <topic>`. Only a test that changes
  process-wide state (environment variables) gets its own file in `tests/` (`worktree_identity.rs`, `projects.rs`, forge-app's `app_instances.rs`).
- **No `include!`.** No `_v2` names: files are named by topic. No `#[path]` siblings in `src/` once the module has a directory.
- Opt-in suites that need a real Windows ACL (ignored by default): `FORGE_GRANT_WIN_TESTS=1 cargo test -p forge-grant-helper --test it win_acl -- --ignored`
  (no admin rights; also the spike probes S1 and S7, run with `--nocapture`); the ownership cases need an elevated shell and
  `FORGE_GRANT_ADMIN_TESTS=1` as well. Each works in its own temp folder and deletes only that.
- The grant helper installer's build-input checks: `cargo test -p forge-server --test it install_checks` (PowerShell `-CheckOnly` on fixture folders and saved `cargo metadata`; no git, network or build).
- Server safety nets: `forge-server/tests/it/route_policy.rs` (status of every `/api` route per role) and
  `tests/it/mcp_surfaces.rs` (tool sets and response shapes of the three MCP endpoints). A new route or MCP tool needs a row there.
- No test needs the Claude Code CLI, a login or the network: use the fake runtimes and local git repositories.

## Conventions

- Tests may delete only directories they created themselves (a unique subfolder), never a shared root such as the temp dir.
- Windows is the primary platform. Kill process trees only through `process.rs` (job objects / `taskkill /PID <pid> /T /F`),
  never by image name.
- Don't add dependencies lightly (Rust crates or npm packages); prefer the standard library and what is already used.
- Keep role and prompt texts of built-in types (`worker_types/*.md`, `prime_prompt.md`, `overseer_prompt.md`) project-agnostic:
  no paths, ports, accounts or tooling specific to one project. Project-specific rules belong in the project's
  `worker_context` setting.
- Keep built-in pipelines language-agnostic too: they take build/test commands from their inputs or the project's
  `toolchain` (`FORGE_CMD_*`), never hard-coded for one ecosystem. A project changes its commands with `toolchain`
  settings, not with a copy of a built-in.
- Keep changes focused; follow the existing style (`cargo fmt` for Rust). Don't refactor unrelated code.

## Definition of done

A change is done when all of this is true, in the same change (commit or pull request):

1. **Code and tests.** The behaviour is implemented and covered by tests (unit tests next to the module, integration tests
   in `crates/<crate>/tests/`, UI tests in `ui/tests/`). Fix what you broke.
2. **Targeted tests pass.** Run the tests of what you touched (see [Testing](#testing)); run the full suites
   (`cargo test --workspace`, `npm test`, `npm run build`) before asking for review if your setup doesn't run them for you.
   Inside a Forge pipeline that builds and tests for you (dev-loop), don't run builds or tests yourself: finish when the
   code is written and let the pipeline report failures.
   Report failures honestly, with the relevant output.
3. **Docs follow the code.** Update every document the change affects:
   - `README.md`: user-facing features, the feature list and its screenshots, Concepts, quick start / installation,
     commands and options.
   - `ARCHITECTURE.md`: structure, modules, crates and flows.
   - `docs/*.md` (and `docs/design/` when a design changes): the subsystem docs; `docs/projects-api.md` for REST routes,
     events and MCP tools.
   - `CONTRIBUTING.md`: build, test or tooling changes.
   - This file: new conventions, moved modules, new layering rules.
4. **Safety nets.** A new `/api` route gets a row in `crates/forge-server/tests/route_policy.rs`; a new or changed MCP tool
   gets one in `crates/forge-server/tests/mcp_surfaces.rs`.
5. **Screenshots.** When the UI of a screen shown in the README changes visibly, regenerate its screenshot; add one when a
   new featured screen deserves it (see [Screenshots](#screenshots)).
6. **No changelog notes.** There is no CHANGELOG; don't add release notes or "what changed" sections to docs. Docs describe
   the current state; history lives in git.

## Looking at UI changes (agents)

Forge's agents have a `screenshot` tool and app instances (`app_start`, …; docs/screenshots.md). Use them:

- **Coders**, after a visible UI change: build first (`cargo build -p forge-app`, `npm run build` in `ui/`;
  `app_start` builds nothing and starts what is there), then `app_start`, capture the changed screen (crop to it),
  look at it, and mention the shot in the `end_turn` summary.
- **Reviewers** of UI diffs: take a screenshot of the changed screen instead of guessing from the CSS.
- Forge's own pages are captured as your own role (workers see what a viewer sees); nothing else than this Forge and
  app instances it started can be captured.

## Screenshots

README screenshots live in `docs/images/` and come from a **throwaway demo instance**, never from a Forge with real data.
Regenerate them with `scripts/screenshots.ps1` (how it works and its options: `CONTRIBUTING.md`, "Screenshots"):

- Build first (`cargo build -p forge-app`, `npm run build` in `ui/`), then run
  `powershell -ExecutionPolicy Bypass -File scripts\screenshots.ps1` (`-Only <names>` for some images, `-Keep` and
  `-CaptureOnly` while adjusting crops).
- It starts its own Forge from your build on a free port (`-Port`, default 7391; never
  the port of a Forge you rely on) with a new data dir under your home directory and a demo workspace at `C:\work\demo-app`
  (`-WorkRoot`). Agents are played by `scripts/screenshots/fake-claude.ps1`: no Claude Code login, no API calls, no tokens.
- It seeds the project `demo-app` through the REST API (plus a few files that have no route: Prime's transcript, knowledge
  notes, an improvement report, the overseer chat), captures element crops through the demo Forge's
  `POST /api/projects/{id}/screenshots` route (headless Edge or Chrome, found on the machine or `-Browser`), stops exactly
  the PIDs it started and deletes only the folders it created.
- A new featured screen: seed what it needs and add a `Save-Shot` to `Invoke-Capture` in the script; reference the image in
  `README.md` with alt text.
- Check every image for private project names, absolute paths of your machine, hostnames, user or account names and
  secrets. Keep each PNG under 400 KB (the script warns).

## Commits

- One topic per commit or pull request; branch from `main`. Leave the working tree clean.
- Summary line prefixed with the area, in the style of the history (`engine: …`, `server: …`, `ui: …`, `docs: …`), then a
  body that says what changed and why.
- Commit only what belongs to the change: no build output, data directories, `forge.env`, local settings or editor files.
- Commit, push or deploy only when your task says so.

## Safety

- **No secrets and no machine-specific details** in the repository, tests, docs, commit messages or screenshots: no tokens or
  passwords, no absolute paths of your machine, hostnames, account names, or the port and service name of a real deployment.
  Use placeholders (`<data-dir>`, `C:/work/demo-app`, `127.0.0.1:<port>`).
- **Never touch a production Forge.** You may run as the same account as a running Forge service. Never stop, restart,
  reconfigure or send requests to it, and never use its port or data directory. Test servers get their own free port and
  their own data directory; record the PID you started and stop exactly that PID.
- Never kill processes by image name (no `taskkill /IM`, no `pkill <name>`), only by the PID of a process you started.
