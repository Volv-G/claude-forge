# Restructuring plan: Claude Forge repo

Status: **executed** (all steps A1-C10; the UI steps C8 and C9 were done and merged separately). Deviations from the text below, as noted while executing:

- **A1:** `router_with` was made `pub`; the `route_policy` coverage test was edited in A9.
- **A2:** `NodeImplRef` instead of `ImplRef`.
- **A8:** the overseer's `str_list` stays local; the question handlers got distinct names.
- **A13:** the overseer SSE stream keeps its own loop.
- **A14:** `apply-staged.ps1` changed only in a comment.
- **B3:** `Engine::library()` returns a fresh copy per call.
- **B6:** `define_worker` keeps its workaround.
- **B7:** `RunRegistry::active_runs` is used instead of a new `active_runs_in`.
- **B9:** `TurnSink`'s `end_turn` match and the two output projections stay unmerged; `is_negative` is the shared predicate.
- **B14:** `ExecSink::update_agent` is kept.
- **B16:** the prime-busy guard is passed in by the adapters; the validation is split between the engine and the store, so the first error reported can differ when several fields are invalid; REST `create_project` resolves the resume session before the workspace check.
- **B17/B18:** `questions.rs` itself had no dedupe sets; the unbounded ones (chat `notified`, overseer `reported`) are bounded by `util::seen::SeenSet` (last 20,000 ids) instead.
- **B19/C10:** the layering table also forbids the upper layer (`chat`, `overseer`, `triggers`, `worker_runs`) to the stores and the engine; the scan skips only the item after each `#[cfg(test)]`.
- **C1:** overseer's `clip` and its run-duration format stay separate from chat's `truncate`/`fmt_duration` (unifying them would change output); `Asker::label()` is the overseer's wording, the chat transcript keeps its own `log_asker`.
- **C3:** two extra files, `chat/project_chat.rs` and `chat/watchers.rs`.
- **C4:** no overseer notice hook: the moved functions emit no overseer notices (the overseer coalesces them from engine events); started runs are shown in the chat through the `run_logger` callback.
- **C5:** the shared driver is `turn/driver.rs` (`TurnHost` with `attempt`/`reprompt`); a cancelled worker turn is recorded `Interrupted`, a cancelled chat turn stays `Unfinished`, as before.
- **C6:** the typed enums keep an `Other(String)` variant (open sets); `Question.status` was already an enum; the triage policy moved into the overseer's gate (`TriageGate`).
- **C7:** statuses are unchanged (`route_policy.rs`). To keep them, `send_user`/`compact` still map every error to 409, `stop` to 500 and a panicked blocking task to 400; these look like bugs and are left for a separate fix. `ProjectPatchError` became `ProjectError`; `ChatManager::validate_images` is a method of the chat manager (it was inline in `send_user`).

Original status: plan, ready to execute. Sources: the `codebase-map` page (x-monolith, x-engine-rs, f-runobs, x-cycles, x-mcp, x-ui, x-tests, x-serverlib, p-eng-1 and the six `au-*-plan` restructuring plans). Every claim was checked against `main` at 078af8a on 2026-12-03, and the in-flight list re-checked at 27c5484 after a restart.

Each step below is one task for a coder in a code → review → test loop.

- **Size:** about one module split or one file family.
- **Behaviour:** preserved. These are pure restructurings: no feature changes, no wire-format changes, no changed HTTP statuses.
- **Build:** green when the step ends.
  - Rust: `cargo test --workspace`.
  - UI steps: `npm test` and `npm run build` in `ui/`.
- **Public items keep their paths:** they stay reachable through `pub use` re-exports, so `forge-server`, `forge-app` and the integration tests compile unchanged unless a step says otherwise.

## 1. What changed since the audit

The audit numbers are partly stale. Current sizes in lines:

| file | audit | now |
|---|---|---|
| engine.rs | 2,950 | 2,638 |
| chat.rs | 2,259 | 2,503 |
| mcp.rs | 1,447 | 1,594 |
| server lib.rs | 795 / 84 routes | 804 / 89 routes |
| triggers.rs | – | 1,527 |
| projects.rs | – | 1,215 |
| knowledge/mod.rs | – | 1,084 |
| ProjectPanel.tsx | 1,014 | 1,110 |
| api/types.ts | 901 | 934 |
| ChatPanel.tsx | 812 | 851 |

forge-engine is 23.8k of 36.6k Rust lines.

**Already done; these steps are not repeated:**

- **Engine facade plan (p-eng-1), all 7 steps.**
  - `run_registry.rs`, `exec_sessions.rs` and `run_questions.rs` exist.
  - `start_run` is split into `plan_run` and `launch`.
  - `From<QuestionError> for EngineError` exists, and `worker_activity` lives in `activity.rs`.
- **Bug fixes from the audit plans:**
  - triggers.json data loss, and trigger firing off the async tasks (b2b17cc);
  - atomic busy checks in `remove_worker` and `reset_worker` (b2b17cc);
  - knowledge counters across schema bumps, the global batch claimed once, the wiki cap in the pre-check (215c372);
  - the UserStore race, stale Basic credentials, the page secret leak and viewers reading questions (a421b3a);
  - `AttemptOutcome` per chat turn (a0afe25).
- **The `mock/fixture.ts` question.** The file is still used by `api/client.ts`, so it stays.

**Still true** (each points to the step that handles it):

- **Module cycles** (x-cycles). Specific edges:
  - `projects` → `turn` (`TurnStatus`), `knowledge` (`KnowledgeConfig`, `KIND_INVESTIGATOR`), `worktree_cleanup` (`PendingCleanup`) and `worker_types`;
  - `worker_types` → `projects`;
  - `model` → `events` (`TriggerCause`);
  - `events` ↔ `deliveries` (`Target`);
  - `events` → `model`, `questions` (`emit_run_finished`, `emit_question`);
  - `turn` → `questions` → `projects` → `turn`;
  - `worktrees` is `impl Engine` (`worktrees.rs:244`);
  - `run_registry`, `exec_sessions`, `run_questions` and `activity` → `engine` (for `EngineError`, `invalid`, `GlobalEvent`), while `engine` → them;
  - `library` → `knowledge` (built-in pipeline constants).
- **`engine.rs` is still five modules in one file:** the facade, `ExecSink`/`RunCtx`, `Sched`, `drive_run`/`exec_node`, `run_task`, and `run_agent` with its MCP registration.
- **`mcp.rs` is one file with the Prime tools, the `mcp-human` endpoint and the shared helpers.**
- **`lib.rs` holds the router, the middleware and the user/run/pipeline handlers.**
- **Test placement is still mixed:**
  - `include!` is used in `knowledge/tests.rs:369` and `forge-server/src/knowledge_tests.rs:289`;
  - `knowledge_tests_v2.rs`;
  - `mcp.rs` has a misnamed `self_deploy_tests` module, plus `#[path]` sibling test files.

## 2. In-flight changes and how the order avoids them

| change | files |
|---|---|
| (a) cost accounting, worktree `coder/cost-fix` (commit c6dc278, not merged) | engine.rs (run_agent), model.rs, projects.rs, runtime/claude_code.rs, runtime/mod.rs, turn_tests.rs; the request also names chat.rs and activity.rs |
| (b) chat message-list scroll button, worktree `coder/chat-scroll` | ui/src/components/ChatPanel.tsx, ui/src/chat.css, ui/src/util/chatScroll.ts (new), ui/tests/chatScroll.test.ts (new) |

The earlier chat-header change (status line and project cost) is already merged (27c5484), so `api/types.ts` and `util/projectCost.ts` are no longer in flight.

The plan therefore has three phases with two gates:

- **Phase A (start now):** touches none of the files above. Its tracks are independent; one coder per track can run in parallel:
  - knowledge: A3-A6;
  - triggers: A7;
  - server: A1, A8-A14, in order;
  - UI: A15-A20, in order;
  - pipeline: A2.
- **Gate G1: (a) is merged to main.** Phase B touches engine.rs, projects.rs, model.rs and runtime/. Its steps run in the order given, because most of them touch `lib.rs` re-exports or `engine/`.
- **Gate G2: (b) is merged to main.** Phase C touches chat.rs and ChatPanel.tsx, so it comes last. If (a) still touches chat.rs or activity.rs when it merges, G1 covers that too.

Within a track, run the steps one after another; each one starts from the previous one merged. Across tracks, the only shared files are `crates/forge-engine/src/lib.rs` (the `mod` list) and `CLAUDE.md` ("Where things live"). Both are one-line conflicts, resolved by rebasing.

## 3. Crate split: no new crates in this plan

x-monolith suggests forge-knowledge, forge-runtime, forge-agents and forge-projects. I'm not doing this now:

1. **The build-time argument doesn't hold.** x-monolith says the heavy dependencies (fastembed/ONNX, rusqlite) "recompile with everything". Cargo builds external crates once and reuses them; an edit to forge-engine recompiles only forge-engine's own code. A split would shorten incremental builds of the engine crate a little. It would not avoid rebuilding fastembed.
2. **The upper layers are tightly entangled:**
   - chat → engine; overseer → chat and engine; triggers → chat and engine;
   - `worktrees` is `impl Engine`;
   - `ChatManager::start_worker_run` is used by triggers.

   Crate boundaries there need trait objects in many places. That is a large behaviour risk for a readability gain the directory modules below already give.
3. **The layering is enforced without crates.** After Phase B the module graph inside forge-engine has no cycles: the leaf `types/` and `error.rs`, then the stores, then the engine, then chat/overseer/triggers. Step B19 adds a check against regressions (a small test that greps `use crate::` edges against an allowed table).
4. **Knowledge is the only clean candidate.** After B1 and B17 it depends only on `projects` (store paths, workers, config), `questions` (approval answers) and `git`. If incremental builds become a problem later, extracting `forge-knowledge` is then a mechanical follow-up. It would need a small `KnowledgeHost` trait for those three dependencies and a leaf `forge-util` for `git.rs` and the B5 helpers. This plan doesn't do it.

## 4. Test convention (x-tests), applied in the steps that touch each file

- **Unit tests of private items:** `#[cfg(test)] mod tests;` with the tests in `<module>/tests.rs`, inside the module's directory once it has one, or inline `mod tests { … }` for small modules.
- **Integration tests through the public API:** `crates/<crate>/tests/*.rs`.
- **No `include!`.** No `_v2` names: files are named by topic. No `#[path]` siblings in `src/` once the module has a directory.

A1 writes the convention into CLAUDE.md. Each step that splits a module moves its tests to match.

## 5. Steps

The full task text of each step is below, in order. "Must not change" applies on top of the global rules above.

### Phase A: start now

**A1. Server safety-net tests and the test convention.**

- Add `crates/forge-server/tests/route_policy.rs`: one table of (method, path, role) → expected HTTP status covering every `/api` route in `lib.rs` (89 `.route(` calls).
  - Use the existing test-server helpers from `tests/access_control.rs`, or a shared `tests/common/mod.rs` if you extract them.
  - Assert the CURRENT statuses, including any inconsistencies; this test documents behaviour and must not change it.
- Add `tests/mcp_surfaces.rs`. It calls `tools/list` on the three MCP endpoints (Prime `/mcp/{project}`, `/mcp-human`, overseer) and asserts the exact sorted tool-name sets, plus the response shape of a single request and of a one-element batch for each endpoint.
- Add a "Tests" convention paragraph to CLAUDE.md (section 4 of `docs/design/restructuring.md`).

No production code changes.

Files: `crates/forge-server/tests/route_policy.rs` (new), `crates/forge-server/tests/mcp_surfaces.rs` (new), `crates/forge-server/tests/common/mod.rs` (optional, new), `CLAUDE.md`.

**A2. forge-pipeline: break the graph↔validate cycle.**

- **Move the library types.** `ComponentLibrary`, `EmptyLibrary` and the `impl ComponentLibrary for HashMap` move from `validate.rs` to a new `crates/forge-pipeline/src/library.rs`.
  - Keep `pub use crate::library::{ComponentLibrary, EmptyLibrary};` in `validate.rs`, so `forge_pipeline::validate::ComponentLibrary` still resolves.
  - `graph.rs` imports from `library`.
- **Add `NodeSpec::implementation() -> ImplRef`** in `spec.rs` (an enum borrowing the node's task/agent/component/if/any part). Use it in `graph::resolve_node` (around graph.rs:82-125) instead of the hand-written chain of `if let`s. The resolution order and the error messages stay exactly the same.
- **Fix the crate doc in `lib.rs`**, which doesn't describe the current modules.

Must not change: the path grammar of `expr`/`wire` (leave the `a.0.1` difference alone), `Diagnostic` and `is_blocking`.

Files: `crates/forge-pipeline/src/{lib.rs, library.rs (new), validate.rs, graph.rs, spec.rs}`.

**A3. knowledge: lock and error helpers.**

- **One poison-recovering lock helper** in `knowledge/` (e.g. `fn lock<T>(m: &Mutex<T>) -> MutexGuard<T>` that recovers a poisoned guard, as the code already does in places). Use it for `vecs`, `last_sync`, `bad`, `model`, `embedder`, `proposals` and `Freshness`.
- **Document the lock order** vecs → conn at `store.rs` (around :531).
- **Make `guard::clean_tags` and `guard::check_text` return `anyhow::Result`**, and remove the `map_err(anyhow!)` calls at their call sites. The error message strings must stay identical.
- **Split `db()` into `db_opt()`** (no create, `Option`) **and `db_create()`**, removing the four `.unwrap()`s.

Must not change: the behaviour or messages of the knowledge tools.

Files: `crates/forge-engine/src/knowledge/{mod.rs, store.rs, guard.rs, fresh.rs, consolidate.rs}`.

**A4. knowledge: dead code and the `ScopeStore` Deref.**

- **Delete the unused items:** `copy_counters`, `vector_len`, `project_has_investigator`, `ScopeStore::files()`/`index()`. Check each with `rg` across the workspace first; keep any that has a caller.
- **Replace the `NoteStore` trait** with an inherent `FileStore::history`.
- **Replace `impl Deref for ScopeStore`** with explicit delegating methods for what callers actually use. Make `ScopeDb::upsert`/`remove` `pub(super)`.

This removes `pub` items from `forge_engine::knowledge::{files, store, scope}`. Nothing outside forge-engine uses them (verify with `rg` in forge-server, forge-app and tests); if something does, keep that item.

Files: `crates/forge-engine/src/knowledge/{mod.rs, files.rs, store.rs, scope.rs}`.

**A5. knowledge tests: `Note::new` and a real test module.**

- **Add `Note::new(...)`** with the required fields and defaults. Replace the five `Note { … }` literals in the knowledge code and tests.
- **Replace `include!("tests_files.rs")` in `knowledge/tests.rs:369`** with `#[cfg(test)] mod tests_files;`, declared in `knowledge/mod.rs`. Shared fixtures move to `knowledge/test_support.rs` (`#[cfg(test)]`).
- **Temp-dir cleanup:** make every test delete only the unique temp dir it created, using a guard struct that removes its own dir on drop.

Test names and assertions stay the same.

Files: `crates/forge-engine/src/knowledge/{mod.rs, types.rs, tests.rs, tests_files.rs, test_support.rs (new)}`, the `Note` literal sites in `forge-server/src/knowledge_tests*.rs`.

**A6. knowledge: split `mod.rs`.**

Split `knowledge/mod.rs` (1,084 lines) into cohesive files. `impl Knowledge` is spread across them (several `impl Knowledge` blocks):

| file | contents |
|---|---|
| `registry.rs` | scope map, open/sync, `Knowledge::new` |
| `model.rs` | embedder state and `ModelInfo` |
| `query.rs` | `ListFilter`/get/list |
| `search.rs` | hybrid search, RRF |
| `recall.rs` | `auto_recall`, rating |
| `write.rs` | remember/update/promote/archive |
| `approval.rs` | `on_question`, proposals; plus the proposal/approval parts of `consolidate.rs` |

- **`mod.rs` keeps** the constants (`INVESTIGATE_PIPELINE*`, `CONSOLIDATE_PIPELINE*`, `KIND_INVESTIGATOR`, `MAX_AUTO_K`, …), `check_run_preconditions` and `pub use` re-exports, so every `forge_engine::knowledge::X` path still resolves.
- **`consolidate.rs`:** replace `use super::*` with explicit imports and make the items it needs `pub(super)`.
- **Locks:** do NOT change the lock order or what happens under which lock.

Files: `crates/forge-engine/src/knowledge/{mod.rs, registry.rs, model.rs, query.rs, search.rs, recall.rs, write.rs, approval.rs (all new), consolidate.rs}`.

**A7. triggers: `triggers.rs` → `triggers/` directory.**

Pure move of `triggers.rs` (1,527 lines) into:

| file | contents |
|---|---|
| `triggers/mod.rs` | `Triggers` struct and `pub use` of every current public item |
| `model.rs` | `Trigger`, `Source`, `TriggerTarget`, `Filter`, `Caps`, `Overlap`, `Outcome`, `HistoryEntry`, `TriggerError` |
| `schedule.rs` | `Cadence`, `parse_every`, `parse_cron`, `parse_tz`, `local_tz`, `Schedule` |
| `template.rs` | `parse_template`, `path_steps`, `lookup`, `render_*`, `validate_*template*` |
| `matching.rs` | `filter_matches`, `event_matches` |
| `webhook_auth.rs` | `ct_eq`, `hex_decode`, `github_signature_valid`, `Presented`, `verify_webhook`, `generate_secret`, `mask` |
| `store.rs` | load/save/mutate, `valid_id`, `slugify` |
| `firing.rs` | `FireInput`, fire/reserve/release |
| `loops.rs` | `event_loop`, `scheduler_loop` |

- **Tests:** `triggers_tests.rs` moves to `triggers/tests.rs` (`#[cfg(test)] mod tests;`).
- **Template engine decision:** add a module doc in `template.rs` explaining why triggers keep their own template engine instead of `forge_pipeline::template`: a single expression yields a typed JSON value, header lookups are case-insensitive, and the roots are `event`/`body`/`headers`/`query`. Do not unify them.
- **Behaviour:** no logic changes. Keep the `spawn_blocking` firing from b2b17cc exactly as is.

Files: `crates/forge-engine/src/triggers.rs` → `crates/forge-engine/src/triggers/{mod, model, schedule, template, matching, webhook_auth, store, firing, loops, tests}.rs`, `crates/forge-engine/src/triggers_tests.rs` (removed).

**A8. server: extract `support.rs`, `questions_api.rs` and `sessions_api.rs`.**

- **`crates/forge-server/src/support.rs`:**
  - `bearer_token`;
  - one `canonical_workspace` helper, replacing the two inline canonicalize-and-strip-`\\?\` copies (`projects_api.rs` `create_project`, `lib.rs` `normalize`/`check_workspace`);
  - image-ref validation;
  - `req_str`/`opt_str`/`str_list`/`strict_string_list`;
  - `tool()` (the MCP tool-definition builder);
  - the role helpers (`require_prime_role`, `require_admin`, `need_prime`), as one `require(s, p, Need::…, what)`. Keep exactly today's statuses and messages per call site (A1's table must stay green).
- **`questions_api.rs`:** move the question handlers for projects, runs (`run_questions`, `run_answer_question`, `run_dismiss_question`, `run_question_scope_of` from lib.rs) and the overseer.
- **`sessions_api.rs`:** session discovery (`list_sessions`).

This removes the `mcp` ↔ `overseer_api` and `lib` ↔ `projects_api` cycles. Routes and paths don't change.

Files: `crates/forge-server/src/{support.rs, questions_api.rs, sessions_api.rs (new), lib.rs, projects_api.rs, overseer_api.rs, mcp.rs, knowledge_api.rs, pages_api.rs}`.

**A9. server: split `lib.rs` into router assembly only.**

- **Move these out of lib.rs:**
  - `AppState` and its construction → `state.rs`, with an `AppState::new(…)` that the hand-built AppStates in `mcp.rs` tests and `knowledge_tests.rs` then use;
  - `ApiError`, `err`, `internal`, `not_found` → `error.rs`;
  - login/logout/me/change_password/users handlers → `users_api.rs`;
  - pipeline and run handlers (`list_pipelines`, `get_pipeline`, `validate`, `list_runs`, `start_run`, `get_run`, cancel/pause/resume, `cancel_execution`, `send_message`, `get_logs`, `run_events`, `snapshot_event`) → `runs_api.rs`.
- **Per-module routes.** Each `*_api.rs` gets a `pub(crate) fn routes() -> Router<AppState>`, and lib.rs merges them. Keep `lib.rs` to router assembly, middleware (`security_headers`, `guard`, `required_role`, `ui_cache_control`), `health` and `serve`.
- **Background services:** move the housekeeping/sweep/`Triggers::start` calls into a `start_background(&AppState)` function. `router()` still calls it, so `forge_server::router` behaves exactly as today.

Must not change: any route path, method, middleware order or role.

Files: `crates/forge-server/src/{lib.rs, state.rs, error.rs, users_api.rs, runs_api.rs (new), projects_api.rs, knowledge_api.rs, pages_api.rs, triggers_api.rs, overseer_api.rs, questions_api.rs, sessions_api.rs, mcp.rs}`.

**A10. server: one JSON-RPC layer for the three MCP endpoints.**

- **Add `crates/forge-server/src/mcp/rpc.rs`:** `pub(crate) trait ToolHost { fn tools(&self) -> Vec<Value>; async fn call(&self, name, args) -> ToolOut; }` and `pub(crate) async fn serve(host, headers, body, batch_mode) -> Response`, covering parse, initialize/tools/list/tools/call, notifications, errors and batches.
- **Port the three endpoints** to it: Prime `mcp_post`, `mcp_human_post`/`human_rpc`, and the overseer endpoint in `overseer_api.rs`.
- **Batch semantics:** they differ per endpoint today. Keep each endpoint's CURRENT behaviour through the `batch_mode` parameter; A1's `mcp_surfaces.rs` must stay green. Unifying them is a wire change and not part of this plan.
- **Layout:** `mcp.rs` becomes `mcp/mod.rs`.

Files: `crates/forge-server/src/mcp.rs` → `crates/forge-server/src/mcp/{mod.rs, rpc.rs}`, `crates/forge-server/src/overseer_api.rs`.

**A11. server: split `mcp/` by tool surface, with a ToolSet registry.**

- **New files:**

  | file | contents |
  |---|---|
  | `mcp/prime.rs` | the Prime `Ctx` and its project/worker/worktree/run tools |
  | `mcp/human.rs` | the per-execution endpoint |
  | `mcp/questions.rs` | `ask_human`, `cancel_question`, `end_turn` defs and impls |
  | `mcp/report.rs` | `run_report`, `log_line`, `clip`, `clip_value`, `worker_json` users |
  | `mcp/defs.rs` | tool definitions |

- **ToolSet registry.** Add `pub(crate) trait ToolSet { fn defs(&self) -> Vec<Value>; fn handles(&self, name) -> bool; … }`. Implement it for core, knowledge, pages, triggers and events. Each surface (Prime, human, overseer) declares the ToolSets it exposes. This replaces the parallel `TOOL_NAMES`/`READ_TOOLS`/`WRITE_TOOLS` lists.
- **New test:** tool names are unique per surface, and defs equal dispatch.
- **Tests:**
  - rename `self_deploy_tests` after what it tests (it tests `update_project`/deploy tools) and place the tests next to their ToolSet;
  - make `knowledge_tests.rs` a real module, replacing `include!("knowledge_tests_v2.rs")` with `mod <topic>;`;
  - rename `knowledge_tests_v2.rs` by topic;
  - move `mcp_human_tests.rs` to `mcp/human/tests.rs` or `mcp/tests_human.rs`, without `#[path]`.

Tool names, schemas and descriptions stay byte-identical; `mcp_surfaces.rs` stays green.

Files: `crates/forge-server/src/mcp/{mod, prime, human, questions, report, defs}.rs`, `crates/forge-server/src/{knowledge_api.rs, pages_api.rs, triggers_api.rs, overseer_api.rs, knowledge_tests.rs, knowledge_tests_v2.rs, mcp_human_tests.rs, overseer_tests.rs}`.

**A12. server: blocking discipline.**

- **Add `AppState::blocking(f)`,** a `spawn_blocking` wrapper that maps a join error to a 500, like the existing `internal()`.
- **Wrap these blocking calls in async handlers:** `Auth::login`, `change_password`, the Basic-auth cache-miss path in `guard`, image reads for chat uploads, session installs (`sessions::install_session_file`) and the manual trigger fire if it isn't already wrapped.
- **`SessionStore::persist`:** take a snapshot under the lock, then write outside it.

Results and statuses stay the same.

Files: `crates/forge-server/src/{state.rs, auth.rs, users_api.rs, projects_api.rs, sessions_api.rs, triggers_api.rs, lib.rs}`.

**A13. server: SSE helper.**

- **Add `support::snapshot_stream(initial_snapshot, receiver, map)`** and use it for the run, project-chat and overseer-chat SSE streams. The event names, the first-snapshot behaviour and the keep-alive interval stay identical.
- **Rename `Sse2` to `PageStream`.**
- **Move the `stream_counts` static** into `Pages` or `AppState`, so test routers stop sharing it. Keep the same per-page limits.

Files: `crates/forge-server/src/{support.rs, runs_api.rs, projects_api.rs, overseer_api.rs, pages_api.rs, state.rs}`.

**A14. Deploy staging moves to forge-app.**

- **Move** `Manifest`, `stage`, `verify_files` and `sha256_file` from `crates/forge-server/src/deploy.rs` to `crates/forge-app/src/deploy_stage.rs`; only the `deploy-stage` CLI command (`forge-app/src/main.rs`) uses them.
- **Keep** `check_allowed`, `report_last_deploy` and the built-in deploy pipeline in the server.
- **Tests:** move the staging tests along; `forge-server/tests/deploy_scripts.rs` stays if it tests scripts.

`forge_server::deploy::stage` disappears; its only caller is forge-app. The CLI behaviour stays identical.

Files: `crates/forge-server/src/deploy.rs`, `crates/forge-app/src/{main.rs, deploy_stage.rs (new)}`, `crates/forge-app/Cargo.toml` (if sha2 etc. are needed).

**A15. UI: shared primitives in `components/ui/`.**

- **Create `ui/src/components/ui/` with:**
  - `RowMenu.tsx` (`RowMenu`, `MenuItem`) and `rowLink.ts`, from `ProjectPanel.tsx` (around :206-276);
  - `PanelResizer.tsx` and `ViewSwitch.tsx`, from `pages/ProjectsPage.tsx`;
  - `Modal.tsx`, moved from `components/Modal.tsx`.
- **Move `useProjectName`** to `state/projectNames.ts`.
- **Update the imports** in PagesSection, TriggersSection, PageView, AgentView, OverseerPage, ProjectsPage and ProjectPanel.
- **Do NOT edit `ChatPanel.tsx` or `chat.css`** (in-flight change b). If it imports a moved item, leave a re-export at the old location; Phase C removes it.

No visual or behavioural change.

Files: `ui/src/components/ui/{RowMenu.tsx, rowLink.ts, PanelResizer.tsx, ViewSwitch.tsx, Modal.tsx}` (new), `ui/src/state/projectNames.ts` (new), `ui/src/components/{ProjectPanel, PagesSection, TriggersSection, PageView, AgentView, Modal}.tsx`, `ui/src/pages/{ProjectsPage, OverseerPage}.tsx`.

**A16. UI: centralise permissions.**

- **Add `canManagePrime` and `primeRole`** (derived booleans) to `AuthState` in `state/auth.tsx`.
- **Replace the inline role checks** (about 9; find them with `rg "role ===|hasRole\("`) in every file except ChatPanel.tsx. ChatPanel follows in C8.
- **Pass `canManage` into `PagesSection`** the same way TriggersSection gets it.

Must not change: what any role can see or do.

Files: `ui/src/state/auth.tsx`, `ui/src/components/{ProjectPanel, PagesSection, TriggersSection, AgentView, PageView}.tsx`, `ui/src/pages/{ProjectsPage, OverseerPage, Users, KnowledgePage}.tsx` (wherever the checks are).

**A17. UI: routing module.**

- **`ui/src/util/routes.ts`:**
  - `parseRoute(hash)`, replacing the if-chain in `App.tsx` (around :66-103) and `knowledgeRoute`;
  - href builders `projectHref`, `runHref` and `pageHref` (`agentHref` stays in `util/agents.ts`; re-export it).
- **`util/nav.ts`:** `navigate` and `useHashRoute`.
- **`util/panel.ts`:** the panel maths from `util/selection.ts`.
- **One `useNow`:** keep `format.ts`'s version; PageActivity uses it.
- **Tests:** add `ui/tests/routes.test.ts` covering every current route form.

Every URL resolves to the same view as before.

Files: `ui/src/App.tsx`, `ui/src/util/{routes.ts, nav.ts, panel.ts (new), selection.ts, format.ts, agents.ts}`, `ui/src/components/PageActivity.tsx`, `ui/src/pages/KnowledgePage.tsx`, `ui/tests/routes.test.ts` (new).

**A18. UI: shared hooks.**

- **Add:**
  - `ui/src/state/useAction.ts`: confirm → working → error → after;
  - `state/usePolling.ts`: alive guard, interval and immediate load. It also drops a stale response, the TriggersSection race; that is a correctness detail, not a feature;
  - `state/useDebouncedCallback.ts`;
  - `state/useOutsideClick.ts`;
  - `state/usePersistedPanel.ts` (keyPrefix).
- **Put the pure parts in `util/`** with tests.
- **Migrate these users** to the hooks:
  - ProjectPanel's five action wrappers;
  - OverseerPage;
  - RunView (keep `alert()`);
  - PagesSection, TriggersSection and AgentView;
  - `state/runQuestions.ts`;
  - ProjectsPage and OverseerPage panel state.
- **NOT ChatPanel** (C8).

Same confirm texts, same intervals, same persisted keys.

Files: `ui/src/state/{useAction, usePolling, useDebouncedCallback, useOutsideClick, usePersistedPanel}.ts` (new), `ui/src/util/*` (pure helpers + tests), `ui/src/components/{ProjectPanel, PagesSection, TriggersSection, AgentView}.tsx`, `ui/src/pages/{RunView, ProjectsPage, OverseerPage}.tsx`, `ui/src/state/runQuestions.ts`, `ui/tests/*`.

**A19. UI: split `ProjectPanel.tsx`.**

- **Move `ProjectPanel.tsx` (1,110 lines) into `ui/src/components/project/`:**
  - `ProjectList.tsx`, `ProjectDetails.tsx`, `ProjectActions.tsx`, `PrimeEditMode.tsx`;
  - `WorkersSection.tsx` (with `WorkerRow`, `WorkerMemory`, `WorktreeRow`, `AddWorkerModal`);
  - `GraphsSection.tsx` (with `PipelineModal`), `RunsSection.tsx`, `NewProjectModal.tsx`;
  - `ProjectPanel.tsx`, the composition. Keep a re-export at `components/ProjectPanel.tsx`, or update its importers.
- **Fewer props for `WorkerRow`:** group its label-editing props into one `{editing, onEdit, onSave, onCancel}` object.
- **Section order:** keep the current order (Pages above Workers, per c985bec).

Pure move: the DOM and CSS classes stay the same.

Files: `ui/src/components/ProjectPanel.tsx`, `ui/src/components/project/*.tsx` (new), `ui/src/pages/ProjectsPage.tsx`.

**A20. UI: one SSE client and run reducer tests.**

- **`api/client.ts`:**
  - add a generic `subscribeSse(url, handlers)`;
  - make `subscribeChat`, `subscribeRun` and `subscribeOverseer` thin wrappers with their exported signatures unchanged;
  - add `subscribePage` and use it in `PageView.tsx`, wired into the MOCK switch like the others.
- **Tests:** add `ui/tests/runReducer.test.ts` for `state/runState.ts`: seq gaps, out-of-order logs, snapshot replacement and `pickNewer`.

Same reconnect behaviour.

Files: `ui/src/api/client.ts`, `ui/src/components/PageView.tsx`, `ui/src/state/runState.ts`, `ui/tests/runReducer.test.ts` (new).

### Gate G1: the cost-accounting change (a) is merged to main

### Phase B: engine, projects, runtime

**B1. A leaf `types/` module and `error.rs`: break the data-layer cycles.**

- **Create `crates/forge-engine/src/types/`**, which depends on nothing in the crate:

  | file | contents |
  |---|---|
  | `types/turn.rs` | `TurnState`, `TurnStatus` and their impls that don't need questions |
  | `types/events.rs` | `EventSourceKind`, `EventSource`, `ActorKind`, `Actor`, `Target`, `TriggerCause` |
  | `types/knowledge.rs` | `KnowledgeConfig`, `KIND_INVESTIGATOR` |
  | `types/cleanup.rs` | `PendingCleanup` |

- **Re-export each from its old module** (`pub use crate::types::turn::{TurnState, TurnStatus};` in `turn.rs`, and so on), so every existing path still works.
- **Switch the internal users to `crate::types`:**
  - projects.rs, model.rs, deliveries.rs, worktree_cleanup.rs;
  - knowledge;
  - events.rs.
- **Create `error.rs`** with `EngineError`, `invalid`, `anyhow_not_found` and `From<QuestionError>`. engine.rs re-exports them. `run_registry`, `exec_sessions`, `run_questions` and `activity` import from `crate::error`.
- **Move `GlobalEvent` to `run_registry.rs`** (its producer), re-exported from `engine` and from the crate root.

Result:

- `projects` no longer imports `turn`, `knowledge` or `worktree_cleanup`.
- `model` no longer imports `events`.
- `deliveries` no longer imports `events`.

Nothing else changes; the serde shapes stay identical.

Files: `crates/forge-engine/src/{types/mod.rs, types/turn.rs, types/events.rs, types/knowledge.rs, types/cleanup.rs, error.rs (new), lib.rs, turn.rs, events.rs, deliveries.rs, model.rs, projects.rs, worktree_cleanup.rs, knowledge/types.rs, knowledge/mod.rs, engine.rs, run_registry.rs, exec_sessions.rs, run_questions.rs, activity.rs}`.

**B2. `worker_types`: registry vs. resolution.**

- **Keep the registry as a leaf in `worker_types.rs`:** `WorkerType`, `WORKER_TYPES`, `worker_type`, `type_ids`, `unknown_type_error`, with the role texts in `worker_types/*.md` (CLAUDE.md describes this layout).
- **Move the parts that need `Project`/`Worker`** to `worker_types/resolve.rs`, re-exported from `worker_types`: `ResolvedWorker`, `resolve`, `worker_json`, `project_json`, `summary_line`, `types_json`. The registry no longer imports `projects`; `projects` imports only the registry.
- **Tests:** move them along.

Resolution results and JSON stay identical.

Files: `crates/forge-engine/src/{worker_types.rs, worker_types/resolve.rs (new), projects.rs}`.

**B3. library: built-in pipelines injected, entries parsed once.**

- **`FileLibrary` no longer imports `crate::knowledge`.**
  - Add a `FileLibrary::new(pipeline_dirs, component_dirs, builtin: &'static [(&'static str, &'static str)])` constructor.
  - `Engine` passes the built-in list. The built-in `dev-loop`/`design-loop` from the worker-types change and knowledge's investigate/consolidate are assembled in one `engine`-side `builtin_pipelines()` function.
  - Keep the struct fields `pub`, and keep `BUILTIN_PIPELINES` as a re-export, so the struct literals in the knowledge tests still compile, or update those tests to `new`.
- **Parse each file once** per `FileLibrary` value: a lazily filled `OnceLock<Vec<entry>>` per instance, which is enough because `project_library()` builds a fresh instance per call.

Same pipeline list, same precedence (project dir, then config dirs, then built-ins), same diagnostics.

Files: `crates/forge-engine/src/{library.rs, engine.rs, knowledge/tests.rs, knowledge/tests_files.rs}`.

**B4. events: no reverse dependencies.**

- **Move `Events::emit_run_finished`** to the run-finalisation code (`finish_run`, still in engine.rs at this point, or `run_registry.rs`).
- **Move `Events::emit_question`** into `questions.rs` or `run_questions.rs`, next to where question status changes.
- **Keep thin forwarding methods on `Events`** for one release if forge-server calls them; check with `rg`.
- **Page-delivery bookkeeping:** take it out of `Events::publish` and record it in `Pages::emit` before publishing. Keep `Events::deliveries()` for the server.

`events.rs` then imports only `types`, `projects` (existence checks) and `deliveries`. The same events are emitted in the same order with the same payloads.

Files: `crates/forge-engine/src/{events.rs, engine.rs, run_registry.rs, questions.rs, run_questions.rs, pages.rs, deliveries.rs}`.

**B5. A shared `util` module.**

- **Create `crates/forge-engine/src/util/` with:**
  - `fsx.rs`: `write_atomic`;
  - `ids.rs`: `slugify(name, max, fallback)`, `valid_slug`;
  - `secrets.rs`: `generate_hex`/`generate_base64`, `ct_eq`;
  - `paths.rs`: `strip_verbatim`, `home_dir`;
  - `rate.rs`: `RateLimiter`.
- **Switch over** projects, triggers (`triggers/store.rs`, `webhook_auth.rs`), pages, sessions, worktrees, worktree_cleanup and `sessions/discovery.rs`. Each caller keeps its own limits and fallbacks: pass them as parameters, and don't harmonise them.
- **Keep** `pages::ct_eq`, `pages::new_secret` and `triggers::ct_eq` as `pub use` re-exports.

No output change; add unit tests for each helper with the old callers' cases.

Files: `crates/forge-engine/src/util/{mod, fsx, ids, secrets, paths, rate}.rs` (new), `crates/forge-engine/src/{projects.rs, pages.rs, sessions.rs, sessions/discovery.rs, worktrees.rs, worktree_cleanup.rs, triggers/store.rs, triggers/webhook_auth.rs, lib.rs}`.

**B6. ProjectStore: `try_update` and `exists`.**

- **Add `ProjectStore::try_update<T, E>(id, f: FnOnce(&mut Project) -> Result<T, E>)`.** It saves only on `Ok` and notifies as `update` does.
- **Add `ProjectStore::exists(id)`.**
- **Remove the `let mut err = None` workarounds** in `set_instance_labels`, `update_worker` and `add_worktree` (and any others), returning the same errors.
- **Use `exists`** in `Events::publish` and in the triggers' `project_exists`.
- **On `delete`, also drop the project's entries in `worker_locks`/`busy_workers`** (memory only; not observable).
- **Fix the doc comment** on `ProjectChange.reason` (projects.rs, around :320) to describe the current single reason. The notification behaviour stays the same.

Files: `crates/forge-engine/src/{projects.rs, events.rs, triggers/*.rs}`.

**B7. `WorktreeManager`: worktrees stop being `impl Engine`.**

- **Create `crates/forge-engine/src/worktrees/`:**

  | file | contents |
  |---|---|
  | `mod.rs` | free functions such as `resolve_identity`, `validate_worktree_env`, `run_env`, plus re-exports |
  | `manager.rs` | `WorktreeManager`, which owns the per-worktree locks, the status cache and the sweep times (today `static OnceLock`s at worktrees.rs:126-147); holds `Arc<ProjectStore>`, `data_dir` and an `Arc<RunRegistry>` for active runs |
  | `status_cache.rs` | status cache |
  | `housekeeping.rs` | housekeeping |

- **`Engine` keeps one-line delegating methods** with today's signatures, so forge-server and the tests don't change.
- **Locks:** `wt_lock` becomes `manager.lock(project, id)`; prune the lock entry in `remove_worktree_record`.
- **Merge the two "delete branch if merged" helpers.**
- **Active runs:** add `RunRegistry::active_runs_in(project, wt)` and use it instead of scanning `list_runs`.

`worktrees` then no longer imports `engine`. Merge, remove and housekeeping behave identically; `tests/worktrees.rs` and `tests/worktree_identity.rs` stay green unchanged.

Files: `crates/forge-engine/src/worktrees.rs` → `crates/forge-engine/src/worktrees/{mod, manager, status_cache, housekeeping}.rs`, `crates/forge-engine/src/{engine.rs, run_registry.rs, lib.rs}`.

**B8. `engine.rs` → `engine/` directory (pure move).**

Split engine.rs (2,638 lines) into:

| file | contents |
|---|---|
| `engine/mod.rs` | `EngineConfig`, `StartRunRequest`, `ValidationResult`, `RunPlan`, `Engine`/`Inner` and `impl Engine` (the facade), `dunce_canonicalize`, `coerce`, `uses_workers` |
| `engine/handle.rs` | `ExecSink` + `impl AgentSink`, `RunCtx`, `Outcome` |
| `engine/sched.rs` | `set_path`, `is_truthy`, `merge_stamp`, `Val`, `NodeRt`, `Src`, `Step`, `Sched`, `canonical_order`, and the `Sched` tests from the `tests` module |
| `engine/drive.rs` | `lost_activation`, `drive_run`, `finish_run`, `exec_node`, `run_impl`, `acquire` |
| `engine/task.rs` | `MAX_CAPTURE`, `pump`, `parse_output_text`, `env_key`, `resolve_dir`, `run_task` |
| `engine/agent.rs` | `run_agent`, `TurnSink`, `output_schema`, `is_missing_session_error`, `worker_system_prompt` |
| `engine/agent_mcp.rs` | `HUMAN_MCP_SERVER`, `HUMAN_TOOL`, `HUMAN_GUIDANCE`, `KNOWLEDGE_TOOLS`, `INVESTIGATOR_TOOLS`, `turn_guidance`, `knowledge_guidance`, `register_human_mcp` |

- **Re-export** the public items from `engine` (`forge_engine::engine::KNOWLEDGE_TOOLS` is used by forge-server tests).
- **Visibility:** use `pub(super)` or `pub(crate)` where the split needs it.
- **Tests:** move the remaining tests to `engine/tests.rs`.

Pure move: no logic edits, no renames other than visibility. Git should show the moves (copy the blocks verbatim).

Files: `crates/forge-engine/src/engine.rs` → `crates/forge-engine/src/engine/{mod, handle, sched, drive, task, agent, agent_mcp, tests}.rs`.

**B9. engine: small dedups and typed signals.**

- **Add `fn project_outputs(rn, outputs)`** and use it from both the `exec_node` finish path and `Sched::complete`. These are two copies of the same output-projection code; compare them and make sure they are identical before merging them.
- **Add `const END_TURN_TOOL`** (`mcp__forge-human__end_turn`) in `agent_mcp.rs` and use it in `TurnSink` and `register_human_mcp`.
- **Missing sessions:** add `AgentError::MissingSession`, detected in `runtime/claude_code.rs` where the error text is produced, and delete `is_missing_session_error` (engine) and `is_missing_session` (chat.rs). The chat.rs match on it is a one-line change; it is allowed despite the in-flight chat change, because that change is merged at G1. If G2 is not done yet, keep chat.rs's string check and leave a TODO for C1.
- **Lost activations:** replace the error-prefix check for lost activations with an `Outcome` flag or constructor (`Outcome::lost`).

`AgentError` gains a variant. External `AgentRuntime` implementers and test fakes that match exhaustively need a wildcard arm; fix the fakes in `turn_tests.rs`. The behaviour stays the same: the same retries on missing sessions and the same messages.

Files: `crates/forge-engine/src/engine/{drive.rs, sched.rs, agent.rs, agent_mcp.rs, handle.rs}`, `crates/forge-engine/src/runtime/{mod.rs, claude_code.rs}`, `crates/forge-engine/src/{chat.rs (one line, see above), turn_tests.rs}`.

**B10. engine: an `AgentSession` guard and `run_agent` in phases.**

- **Add an `AgentSession` RAII guard** in `engine/agent.rs`. On drop it does what `run_agent` now does by hand on every exit path:
  - set the worker not busy and release its instance;
  - revoke the token via `ExecSessions::end`;
  - delete the MCP config file;
  - clear `exec_ends`;
  - `questions.cancel_exec`.
- **Split `run_agent`** into:
  - `build_request(ctx, a, declared, scope) -> AgentRequest`;
  - `WorkerLease::acquire(...)`: worker lookup, the lock wait, defaults, resume, cwd and pending messages;
  - `enrich_with_knowledge(...)`: auto-recall;
  - `run_with_turn_enforcement(...)`: the attempt loop with reprompts;
  - `map_result(...) -> Outcome`.
- **Order:** keep the exact order of side effects, including the cost-accounting fields from change (a) (`prior_cost_usd`, `session_cost_usd`).
- **New test:** a fake runtime that panics; afterwards the worker is not busy and the token is revoked.

Files: `crates/forge-engine/src/engine/{agent.rs, agent_mcp.rs}`, `crates/forge-engine/src/exec_sessions.rs`, `crates/forge-engine/src/engine/tests.rs`.

**B11. engine: narrow `RunCtx`.**

- **Add an immutable `worktree: String` to `RunCtx`,** set at launch. This removes the `ctx.run.state.lock().worktree` read in `run_agent`.
- **Replace `RunCtx.inner: Arc<Inner>` with explicit collaborators:** `Arc<RunRegistry>` (controls), `Arc<ExecSessions>`, `Slots { agent: Arc<Semaphore>, task: Arc<Semaphore> }`, `Arc<ProjectStore>`, `Arc<Knowledge>`, `Arc<QuestionStore>`, `Arc<Store>`, `Arc<Events>` and a runtime lookup (`Arc<RwLock<HashMap<..>>>`).
- **Delete the free `issue_exec_token` wrapper** if it is still there.

No behaviour change; it is a compile-checked refactor.

Files: `crates/forge-engine/src/engine/{mod.rs, handle.rs, drive.rs, task.rs, agent.rs, agent_mcp.rs}`.

**B12. engine: side-effect-free `Sched`, and lock discipline in `RunHandle`.**

- **`Sched` without `&RunCtx`:** make `Sched::begin`/`skip`/`fire`/`resolve_unarrived` return the `Execution` records to insert (a `Vec<Effect>`) instead of taking `&RunCtx`. `drive_run` applies them in the same order.
- **New unit tests in `engine/sched.rs`** for skip, fire, exhaust and resolve_unarrived.
- **RunHandle:** change `emit` to take the held `&MutexGuard<Run>` and return the seq. `log()` uses the returned seq. Rename `emit_locked` to match.

Event order and seq numbers stay identical; the existing pipeline tests (`tests/pipelines.rs`) are the safety net.

Files: `crates/forge-engine/src/engine/{sched.rs, drive.rs}`, `crates/forge-engine/src/run_registry.rs`.

**B13. One shared persister instead of one thread per run.**

- **Replace the per-`RunHandle` `std::thread` persister** with one shared persister: a single thread fed by a channel of `(run_id, Persist)` messages. It must keep:
  - per-run log ordering;
  - snapshot coalescing, with the latest snapshot winning;
  - the flush on finish.
- **Loaded terminal runs:** don't start persistence work for them until they mutate.
- **Optional:** cache open log file handles per active run.
- **New test:** interleave logs and snapshots for two runs; the files on disk equal today's output.

Files: `crates/forge-engine/src/{run_registry.rs, store.rs}`, `crates/forge-engine/src/engine/handle.rs`.

**B14. Runtime and process helper dedup.**

- **Add `process::pump_lines(reader, on_line)`,** used by `engine/task.rs` `pump` and the stderr reader in `runtime/claude_code.rs`. Keep the capture limits.
- **Add `runtime::DEFAULT_RUNTIME = "claude-code"`** and replace the literals in the engine. chat.rs's literal follows in C1.
- **Keep one `CREATE_NO_WINDOW` const** in process.rs.
- **Drop `ExecSink::update_agent`** in favour of the `AgentSink` helper if they are equivalent; otherwise skip that part.
- **Add `Store::mcp_config_path(run, exec)`** and use it in `register_human_mcp`.

Files: `crates/forge-engine/src/{process.rs, store.rs}`, `crates/forge-engine/src/runtime/{mod.rs, claude_code.rs}`, `crates/forge-engine/src/engine/{task.rs, handle.rs, agent_mcp.rs}`.

**B15. triggers: lighter hot paths.**

- **Per-project trigger cache** in `Triggers`, filled by `store::load` and replaced in `mutate`. The event and scheduler loops read it instead of re-reading `triggers.json`.
- **Add `Engine::run_status(id)`,** backed by `RunRegistry`, and use it in `try_reserve` and `release_reservation`. Don't hold the `running` lock across engine calls.
- **Daily cap counters** live in memory, seeded from history on first use.
- **Per-project I/O locks.** Remove empty `running` keys.

Same firing decisions, caps and overlap results; `triggers/tests.rs` and `tests/triggers.rs` are the safety net.

Files: `crates/forge-engine/src/triggers/{mod, store, firing, loops}.rs`, `crates/forge-engine/src/{engine/mod.rs, run_registry.rs}`.

**B16. server: domain operations move into the engine.**

- **Add to forge-engine:**
  - `ProjectPatch` and `ProjectStore::apply_patch(id, patch) -> Result<Project, ProjectPatchError>`, holding today's validation of PATCH `/api/projects/{id}` and the MCP/overseer `update_project`, with the same messages;
  - `Engine::archive_project(id, archive, by)`, with the active-runs/Prime guard;
  - `Engine::create_project(NewProject{…, resume_file})`;
  - `RunRegistry::active_for_project(id)`.
- **Make REST, Prime MCP and overseer MCP thin adapters.** Replace the five `list_runs().filter(project_id == …)` scans (projects_api.rs, overseer_api.rs, mcp/prime.rs, the deploy guard) with `active_for_project`.
- **Deferred:** `ChatManager::validate_images` is chat.rs and waits for C7.

The public engine API gains items, which is additive. The statuses and messages stay the same (A1's `route_policy` is the safety net).

Files: `crates/forge-engine/src/{projects.rs, engine/mod.rs, run_registry.rs}`, `crates/forge-server/src/{projects_api.rs, overseer_api.rs, mcp/prime.rs, deploy.rs}`.

**B17. The knowledge approval workflow moves into the engine.**

- **Add an engine method** (on `RunQuestions` or `Engine`) that asks the approval question, links it to the proposal (`attach_approval`/`save_proposals`) and re-checks whether it was already answered, all under the existing claim-once mechanism from 215c372.
- **Make the server copies thin adapters:** `forge-server/src/knowledge_api.rs` (the approval paths around :304-341 and :591-630).
- **`knowledge/approval.rs`** depends on a small answer struct passed in, instead of `questions::Question` directly, where that is a pure signature change.

Same question texts, choices and outcomes.

Files: `crates/forge-engine/src/{run_questions.rs, knowledge/approval.rs, knowledge/mod.rs}`, `crates/forge-server/src/knowledge_api.rs`.

**B18. questions: per-scope locks.**

- **Split `QuestionStore`'s single lock** into per-scope locks: project, run and overseer scopes.
- **Do file I/O after unlocking:** take a snapshot, then write.
- **Document the lock order** in the module doc.
- **Bound the dedupe sets** (e.g. keep the last N ids per scope, N ≥ today's realistic maximum, so no dedupe decision changes in practice).

Same question ids, ordering and SSE events.

Files: `crates/forge-engine/src/questions.rs`, `crates/forge-engine/tests/questions.rs`.

**B19. Guard the module layering.**

- **Add a test in `crates/forge-engine/tests/layering.rs`.** It reads the `src/` files, collects the `crate::<module>` references per top-level module, and asserts they are a subset of an allowed table:
  - `types` and `error` depend on nothing upward;
  - `util`, `git` and `process` are leaves;
  - stores (`projects`, `questions`, `store`, `pages`, `deliveries`, `events`) don't import `engine`, `chat`, `overseer` or `triggers`;
  - `knowledge` imports only `types`, `util`, `git`, `projects` and `questions`;
  - `engine` doesn't import `chat`, `overseer` or `triggers`.
- **Keep the table in the test,** with a comment pointing to this document.
- **Update CLAUDE.md's "Where things live"** for the B-phase layout: `engine/`, `worktrees/`, `triggers/`, `types/`, `util/`, `error.rs`, `knowledge/` files.

Files: `crates/forge-engine/tests/layering.rs` (new), `CLAUDE.md`.

### Gate G2: the chat scroll-button change (b) is merged to main

### Phase C: chat and the remaining UI

**C1. chat: helpers, golden tests, small cleanups.**

- **Golden tests first:** pin today's output with golden tests for the chat/overseer notice lines, status strings and asker labels.
- **Add `crate::text`** (`truncate`, `first_line`, `fmt_duration` from chat.rs, used where duplicates exist), plus `as_str()` on the status enums and `Asker::label()`.
- **Cleanups:**
  - remove the dead line in overseer.rs (around :482);
  - log persist errors that are now ignored (warn only);
  - `ChatManager` watchers hold `Weak` references.
- **From earlier steps:**
  - `DEFAULT_RUNTIME` replaces the `"claude-code"` literal in chat.rs (from B14);
  - chat.rs's missing-session string check becomes `AgentError::MissingSession`, if B9 left it.

Output text stays byte-identical (the golden tests).

Files: `crates/forge-engine/src/{text.rs (new), chat.rs, overseer.rs, questions.rs, lib.rs}`.

**C2. chat: one `route()` and a `ChatKind` profile.**

- **One `route()`.** Merge `route_user` and the Forge-message routing into a single `route(st, msg) -> Delivery`. Same delivery decisions: steer, queue or start.
- **`ChatKind` profile.** Replace the `OVERSEER_ID` branches with a `ChatKind { Prime, Overseer }` profile struct (prompt, tool list, MCP endpoint, data paths), with one id constant.

Internal only.

Files: `crates/forge-engine/src/{chat.rs, overseer.rs}`.

**C3. `chat.rs` → `chat/` directory.**

Split chat.rs (about 2,500 lines) into:

| file | contents |
|---|---|
| `chat/mod.rs` | public types: `ChatStatus`, `ChatEvent`, `TurnEnd`, `TargetState`, `Delivery`, re-exports |
| `chat/manager.rs` | `ChatManager` |
| `chat/prime_store.rs` | `PrimeStore` |
| `chat/steer.rs` | `SteerMsg`, `SteerTrack`, `steer_line` |
| `chat/delivery.rs` | `route`, `Pending`, `deliver*` |
| `chat/images.rs` | `MAX_IMAGE_BYTES`, `sniff_image`, `valid_image_*` |
| `chat/recovery.rs` | `end_turn` handling, interrupted turns |
| `chat/sink.rs` | `ChatSink` |
| `chat/progress.rs` | `progress_line`, `runs_cost` |
| `chat/tests.rs` | tests |

- **`PRIME_PROMPT`/`OVERSEER_PROMPT`** keep their `include_str!` of the `.md` files at the crate root, by adjusting the paths.
- **Load transcripts outside the `chats` lock.** This is the only non-move change: read the file, then insert under the lock, with the same result.

Every `forge_engine::chat::X` path still resolves.

Files: `crates/forge-engine/src/chat.rs` → `crates/forge-engine/src/chat/*.rs`, `crates/forge-engine/src/lib.rs`.

**C4. Worker runs move out of `ChatManager`.**

- **Move `start_worker_run`, `start_worker_run_with_outputs` and `deliver_to_worker`** from `ChatManager` to an engine-side module, `crates/forge-engine/src/worker_runs.rs` (functions taking `&Engine` plus what they need). triggers and the server call them directly.
- **Keep forwarding methods on `ChatManager`** so the server compiles unchanged, then switch the server call sites to the new functions in the same step.
- **Overseer notices:** add an overseer notice hook, so overseer notices from triggers and runs go through the same coalescing path as now.

Same runs and the same labels.

Files: `crates/forge-engine/src/{worker_runs.rs (new), chat/manager.rs, chat/delivery.rs, triggers/firing.rs, overseer.rs, lib.rs}`, `crates/forge-server/src/{triggers_api.rs, mcp/prime.rs, overseer_api.rs}`.

**C5. One turn-enforcement driver for chat and workers.**

- **Extract the attempt loop** shared by `engine/agent.rs` (`run_with_turn_enforcement`) and the chat turn loop: run → check `end_turn` → reprompt/recover, up to the limits. Put it in `turn.rs` or a new `turn/driver.rs`, parameterised by a small trait for the parts that differ: sink, how to resume, what to record.
- **Keep the limits, prompts (`REPROMPT`, `recovery_prompt`) and recorded `TurnStatus`es identical.** `turn_tests.rs` must stay green unchanged.

Files: `crates/forge-engine/src/{turn.rs, turn/driver.rs (new, optional), engine/agent.rs, chat/manager.rs, chat/recovery.rs, turn_tests.rs}`.

**C6. Typed enums for stringly fields (wire-compatible).**

- **Replace the string fields with serde enums that serialize to exactly today's strings:**
  - `Triage`, `AskerKind`, `DeliveryHow` and `NoticeLevel` in chat, overseer and questions;
  - in `model.rs`: `Run.origin`, `Notice.level`, `Question.status` (if still a string);
  - the trigger `Outcome.status`.
- **Unknown values on read:** where a field has an open set today, add a `#[serde(other)]` or an `Other(String)` variant, so old files still load.
- **Move the triage policy** into the overseer gate.
- **New test:** round-trip every variant to its old string.

The Rust public API changes; only forge-server uses it, so update it.

Files: `crates/forge-engine/src/{model.rs, chat/*.rs, overseer.rs, questions.rs, triggers/model.rs}`, `crates/forge-server/src/*` (call sites).

**C7. server: typed errors.**

- **Add `ProjectError`, `PageError` and `ChatError` in forge-engine** (variants: NotFound, Invalid, Conflict, Internal), each with `From<_> for ApiError` in `forge-server/src/error.rs`.
- **Delete the string matching** in `page_err`, `reset_worker` and `internal()`.
- **Add a `ToolErr`** that converts to the MCP error string at the RPC boundary.
- **Move `ChatManager::validate_images`** into the engine (deferred from B16).
- **Statuses must equal A1's `route_policy` table.** Where a current status is clearly a bug (e.g. `stop_chat` returning 500 for a not-running chat), DON'T fix it here: keep it, and list it in the PR for a separate fix.

Files: `crates/forge-engine/src/{projects.rs, pages.rs, chat/*.rs}`, `crates/forge-server/src/{error.rs, projects_api.rs, pages_api.rs, mcp/*.rs, overseer_api.rs}`.

**C8. UI: chat reducer and `ChatPanel` split.**

- **Chat reducer:** move it to `ui/src/util/chatReducer.ts` and add `ui/tests/chatReducer.test.ts`.
- **Split `ChatPanel.tsx` into `ui/src/components/chat/`:**
  - `Transcript.tsx` (the entry renderers);
  - `Composer.tsx`, plus a `useDraft()` hook holding `textRef`, the selection and the caret logic over `util/selection.ts`;
  - `ChatPanel.tsx`.
- **Add a `ChatTarget` view-model** `{id, name, kind, archived, paused, who}`, replacing `project: Project` and `OVERSEER_AS_PROJECT`. Callers: ProjectsPage, OverseerPage.
- **Migrate ChatPanel** to `useAction`/`usePolling`/`useOutsideClick` (A18) and `canManagePrime` (A16).
- **Remove the temporary re-exports** left by A15.
- **Keep the merged chat header** (status line, project cost via `util/projectCost.ts`) and the scroll button from change (b) (`util/chatScroll.ts`) exactly as they are.

Same DOM and CSS classes.

Files: `ui/src/components/ChatPanel.tsx` → `ui/src/components/chat/{ChatPanel, Transcript, Composer}.tsx`, `ui/src/state/{chatState.ts, useDraft.ts (new)}`, `ui/src/util/chatReducer.ts (new)`, `ui/src/pages/{ProjectsPage, OverseerPage}.tsx`, `ui/src/components/{Modal, ProjectPanel}.tsx` (re-export cleanup), `ui/tests/chatReducer.test.ts` (new).

**C9. UI: split `api/types.ts` by domain.**

- **Split `ui/src/api/types.ts` (934 lines)** into `ui/src/api/types/{runs, projects, workers, chat, questions, knowledge, pages, triggers, overseer, auth}.ts`, with `types/index.ts` re-exporting everything. `import … from "../api/types"` keeps working.
- **Move the non-type helpers** (`hasRole`, `workerHasMemory`, `workerLastUsed`, …) to `ui/src/util/` and re-export them from the barrel for this step.

Pure move.

Files: `ui/src/api/types.ts` → `ui/src/api/types/*.ts`, `ui/src/util/{workers.ts, auth.ts}` (new or existing).

**C10. Docs: final layout.**

- **Update ARCHITECTURE.md and CLAUDE.md ("Where things live")** to the final layout: `chat/`, `worker_runs.rs`, `text.rs`, `mcp/`, `*_api.rs`, `components/{ui,project,chat}`, `api/types/`.
- **Extend B19's layering table** to `chat`, `overseer`, `triggers` and `worker_runs` (upper layer: they may import the engine, not the other way round).
- **Mark this document done.**

Files: `ARCHITECTURE.md`, `CLAUDE.md`, `crates/forge-engine/tests/layering.rs`, `docs/design/restructuring.md`.

## 6. Left out on purpose (behaviour or API changes)

The user approved executing all the audit plans, but these items change observable behaviour or the wire format, so they don't fit "pure restructuring". Each should be its own small dev-loop task, after the step named:

- **Git/IO failures in worktrees map to 500 instead of 400; `TriggerError::Internal`** (au-projects 4). After B7 and A7.
- **One batch semantic for all MCP endpoints** (au-server 6: `[x]` → `[r]`). After A10.
- **The `a.0.1` path grammar** (au-knowledge 10c). **`Diagnostic.severity` / removing `is_blocking`**, and **`forge validate` without `Engine::new` in a shared temp dir** (au-knowledge 11).
- **The `TurnStarted` log entry for `prime_activity`** (au-agents 11): it changes reported numbers.
- **UI items:**
  - bug fixes from au-ui 1: the `nodeOfExec` regex, the unused `initialFocus`, the first-fetch error, PageView `JSON.parse` (check first: some may be fixed);
  - `CardMenu` and the mobile chat menu on `RowMenu` with keyboard support (au-ui 5);
  - Modal-based confirm/prompt dialogs (au-ui 13).
- **Generated TS types with ts-rs** (a new dependency and a build change). **A `project_changed` SSE event** to drop the UI polls (au-ui 12).
- **`router()` without background services** (au-server 5): A9 keeps `router()` starting them.
- **Unifying the trigger and pipeline template engines** (au-projects 11): decided against in A7, with the reason documented there.
- **New crates** (x-monolith): see section 3.
