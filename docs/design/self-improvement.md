# Self-improvement loop and model selection

Status: design, round 2 (addresses design review 1; changelog at the end). Grounded in `main` at 69ec0c0. Two parts:

- **(B) Model configuration and selection.** The manual configuration comes first.
- **(A) A self-improvement loop.** It analyses recorded sessions and proposes changes, which are applied only after the user approves them.

(A) also evaluates the model selection of (B). The implementation order is B1-B3, then A, then B4-B6 (section 9).

## 1. What exists today

### 1.1 Models and effort

| level | model | effort | set by | code |
|---|---|---|---|---|
| pipeline agent node | `agent.model` | `agent.effort` | pipeline YAML | `forge-pipeline/src/spec.rs` (`effort` field); `engine/agent.rs` passes both into `AgentRequest` |
| worker | `Worker.model` | **missing** | `define_worker(model)` (MCP); no UI editing (the worker row shows `resolved.model`) | `projects.rs`, `worker_types/resolve.rs` |
| worker type default | `WorkerType.model` (coder/reviewer/investigator `sonnet`; designer/design-reviewer/auditor `opus`) | **missing** | shipped in code | `worker_types.rs` |
| project default per worker type | **missing** | **missing** | – | – |
| project Prime | `PrimeInfo.model` | **missing** | `update_project(prime_model)` (Prime itself), overseer `update_prime(id, model, can_edit)`, REST PATCH; UI only through a `prompt()` on the overseer page (`OverseerPage.tsx`); the project panel shows it read-only (`ProjectDetails.tsx`) | `chat/manager.rs` builds `AgentRequest { model: prime.model, .. }` and never sets effort |
| overseer | `PrimeInfo.model` in `overseer/state.json` (`chat/prime_store.rs`) | **missing** | **no API, tool or UI** | – |

**Precedence today** (`engine/agent.rs`, worker branch): the node's `model`/`permission_mode` win over the worker's, and the worker's win over Claude Code's default. Effort comes only from the node. The runtime passes both as `--model`/`--effort` (`runtime/claude_code.rs`).

### 1.2 Recorded data for analysis

| source | path | contents | gaps |
|---|---|---|---|
| run snapshot | `runs/<id>/run.json` | executions: node, kind, status, `started_at`/`ended_at`, `agent {model, num_turns, cost_usd, worker, last_turn {status, retries, recovery}}`, task `exit_code` | no token counts, no wait times |
| execution log | `runs/<id>/logs/<exec>.jsonl` | `LogEntry {seq, ts, body}`: `UserMessage`, `AgentText`, `AgentThinking`, `ToolUse {name, input}`, `ToolResult {content ≤16 KB, is_error}`, `AgentResult {num_turns, cost_usd (per turn), cumulative_cost_usd}`, `System` (e.g. "waiting for worker …", slot waits) | waits are free text; no usage |
| raw runtime output | `runs/<id>/raw/<exec>.jsonl` | every stream-json line of `claude -p`, including `message.usage` per assistant message (`input_tokens`, `output_tokens`, `cache_read_input_tokens`, `cache_creation_input_tokens`; `context_tokens_of` in `claude_code.rs` already reads them) and the `result` event's usage | large; only for runs (Prime has none) |
| Prime/overseer transcript | `projects/<id>/chat.jsonl`, `overseer/…` | the same `LogBody` entries, `AgentResult` per turn with cost deltas (the cost fix, `CostFold`), notices incl. reminders/re-prompts, `TurnStatus` on the Prime | no usage tokens, no raw file |
| Claude Code session files | `~/.claude/projects/<cwd>/<session>.jsonl` of the service account (`sessions/discovery.rs` already finds them) | the full transcript with usage per message | outside the data dir and per directory; used only as a fallback (section 4.1) |
| events | `projects/<id>/events.jsonl` | `run.*`, `question.*`, `trigger.fired` | – |

### 1.3 The pattern to copy: consolidation ("dreaming")

The embedded `consolidate` pipeline (`knowledge/consolidate.yaml`) works like this:

1. A deterministic tool (`consolidation_candidates`) computes the candidates.
2. An agent of a special worker kind decides.
3. Changes that need approval go to the user as **one batched question** (`submit_global_changes`), with claim-once application (`knowledge/approval.rs`).
4. Scheduling is an ordinary schedule trigger (`docs/knowledge.md`).

Part A uses the same four pieces.

## 2. Part B1: complete the manual configuration

### 2.1 Data model

- **`Worker.effort: Option<String>`**: typed workers inherit it from the type (new `WorkerType.effort`, `None` for all shipped types).
- **`PrimeInfo.effort: Option<String>`**: used by project Primes and, through the same struct, the overseer.
- **New project setting `models: ModelSettings`:**

```rust
pub struct ModelSettings {
    /// Per built-in worker type, the project's default (overrides the type's shipped model).
    pub type_defaults: IndexMap<String, ModelChoice>,   // e.g. {"coder": {model: "opus"}}
    /// The optimizer's mode for this project (section 7): off (default) | advise | auto.
    pub selection: SelectionMode,
    /// Models the optimizer may choose from, cheapest first (default: haiku, sonnet, opus).
    pub allowed: Vec<String>,
}
pub struct ModelChoice { pub model: Option<String>, pub effort: Option<String> }
```

**Validation:**

- A model is a known alias (`haiku`, `sonnet`, `opus`), the special `auto` (section 7), or a full model id matching `^claude-[a-z0-9.-]+$`.
- Effort must be one of the const `EFFORT_LEVELS` (`low`, `medium`, `high`, `xhigh`, `max`), which is what `claude --help` lists for `--effort`. Model aliases are `haiku`, `sonnet`, `opus` and `fable`.
- **Model and effort compatibility.** One const table, `EFFORT_SUPPORT: &[(model alias or id prefix, &[effort])]`, says which efforts a model supports. Unknown full ids are assumed to support all. Like `EFFORT_LEVELS`, it is checked against the installed Claude Code in step B1.
  - **Where the pair is known when it is saved** (`define_worker` with both model and effort, `update_project`, a type default, the pickers), an unsupported pair is **refused**, e.g. "effort `high` isn't supported by `haiku` (supported: none)".
  - **Where the pair only comes about at resolution** (e.g. a project type default of `haiku` plus a worker's own effort, or an advisor choosing `haiku` for a worker with effort set), the effort is **dropped**. `AgentInfo.effort_dropped = true` records it and the execution panel shows "effort dropped: not supported by haiku". A turn never fails because of it.
- Bad values give a 400 listing what is allowed.
- **`auto`** (section 7) is valid in v1 only for workers, type defaults and pipeline nodes. It is refused for the project Prime and the overseer (open question 1).

### 2.2 Resolution (one function, recorded)

`worker_types::resolve` gets a `model_of(worker, project, node) -> ModelResolution { model, effort, source }`:

1. **model**: node `model` > worker `model` > project `type_defaults[worker.type]` > type template model > `None` (Claude Code's default).
2. **effort:** the same chain.
3. **source:** `node` | `worker` | `project_type_default` | `type` | `default`, plus `advisor` when section 7 decided.

`AgentInfo` gains `effort`, `effort_dropped`, `model_source` and (section 7) `advice_id`. The run view shows them, and A's metrics then know which level chose the model.

The Prime and overseer chain is shorter: `PrimeInfo.model/effort` > default. `chat/manager.rs` passes `effort` into `AgentRequest`.

### 2.3 API and tools

| surface | change |
|---|---|
| MCP `define_worker` | `effort` (plus the existing `model`) |
| MCP `update_project` | `prime_effort`; `models` (`type_defaults`, `selection`, `allowed`) |
| overseer `update_prime` | `effort` |
| overseer, new `set_overseer_model(model?, effort?)` | the overseer's own model (stored in `overseer/state.json`); `prime_role` only, like the overseer endpoint itself |
| REST `PATCH /api/projects/{id}/workers/{name}` | `model`, `effort` (`""` clears); today it takes only labels/kind (`projects_api.rs` `patch_worker`) |
| REST `PATCH /api/projects/{id}` | `prime_effort`, `models` |
| REST `PATCH /api/overseer` | `model`, `effort` |
| REST `GET /api/models` (viewer) | `{aliases: ["haiku", "sonnet", "opus"], efforts: EFFORT_LEVELS, default_note}` for the pickers |

Every route needs a `route_policy.rs` row and every tool an `mcp_surfaces.rs` row.

### 2.4 UI

- **Worker row** (`components/project/WorkersSection.tsx`): the model chip becomes a small picker for users with `canManagePrime`: model alias, free id, or "inherit (sonnet from type)", plus effort. The tooltip shows the source ("from project default for coder").
- **Prime** (`ProjectDetails.tsx`): the same picker next to the Prime name, replacing the overseer page's `prompt()` (`OverseerPage.tsx` then uses the picker too).
- **Overseer page:** a picker for the overseer's own model.
- **Project settings:** a "Models" block with per-type defaults (the six built-in types), the optimizer mode and the allowed list.
- **Run view:** the execution panel shows `model · effort (source)`.

## 3. Part A: overview

```
schedule trigger (weekly) ─► pipeline `self-improve` (built in)
   1 aggregate   (task)  forge insights aggregate   → usage report (JSON, deterministic)
   2 detect      (task)  forge insights findings    → candidate findings with evidence + savings estimates
   3 analyse     (agent) worker type `optimizer`    → ranked findings + typed proposals
                         submit_improvement_report  → stored; one batched approval question
user approves (question or UI) ─► Forge applies each approved proposal (typed, reversible)
later runs of `self-improve`    ─► measure: before/after for every applied proposal
```

The aggregation and the detectors are plain Rust (`crates/forge-engine/src/insights/`). They are testable, cheap and identical every run. The agent only ranks, explains and writes proposals.

**Module placement** (`tests/layering.rs` gets both rows):

| module | layer | may import | may not import | used by |
|---|---|---|---|---|
| `insights/` (aggregate, findings, report store, apply) | beside the stores | `model`, `store` (run path helpers and parsers), `projects`, `types`, `util`, `text` | `engine`, `chat`, `overseer`, `triggers`, `worker_runs` | the forge-app CLI (`forge insights …`) and the server's MCP tools and REST handlers. It reads run files (`runs/<id>/…`) and chat transcripts (`chat.jsonl` parsed as `LogEntry` lines) directly; it doesn't go through `ChatManager`. |
| `advisor/` (section 7) | lower, beside the stores | `runtime`, `projects`, `types`, `util`, `model` | `engine`, `chat`, `insights`, upper modules | `engine/agent.rs` (and in a later version, chat) |

`insights/apply.rs` needs to write roles, settings and pipelines. It does so through `ProjectStore` methods (`define_worker`, the patch API, `save_pipeline`), which are stores, not through the engine.

## 4. Part A: data and metrics

### 4.1 Capture gaps to close first (A1)

1. **Token usage per turn.** `LogBody::AgentResult` gains `usage: Option<Usage {input, output, cache_read, cache_creation, by_model}>`, parsed in `claude_code.rs` from the `result` event (`usage`, `modelUsage`). The field is additive. Prime and overseer chats get it too, because they log the same `AgentResult`, and analysis no longer needs the raw files.
2. **Structured waits.** `Execution` gains `waits: Vec<Wait {kind: worker_lock | agent_slot | task_slot | human, ms}>`, recorded where the `System` lines are written today (`engine/agent.rs` lock wait, `acquire`), and from `awaiting_human` on/off.
3. **Tool timing.** It is derived, not stored: `ToolUse.ts` → matching `ToolResult.ts` (same `tool_use_id`).
4. **Fallbacks:**
   - **Raw files** (`raw/<exec>.jsonl`) are read only for runs recorded before step 1.
   - **Claude Code session files** are not read by default. The aggregator may use them (opt-in `--sessions`) for Prime turns recorded before step 1, through `sessions/discovery.rs`, which already knows where they are.

### 4.2 Metrics

Metrics are computed per execution, per Prime/overseer turn and per session, then grouped by project, pipeline, node, worker, worker type, model and week:

| metric | from |
|---|---|
| turns, wall time, model time vs tool time vs waits | `num_turns`, timestamps, `waits` |
| cost per turn (delta), per execution, per session | `AgentResult.cost_usd` |
| tokens in/out, **cache hit ratio** = cache_read / (input + cache_read + cache_creation), max context | `usage`, `context_tokens` |
| tool calls by name; errors | `ToolUse`, `ToolResult.is_error` |
| **repeated reads**: the same `Read`/`Grep` target ≥2× in one session, with estimated wasted tokens (result size / 4) | `ToolUse.input.file_path`, result sizes |
| **long tool outputs**: results > 8 KB, top commands | `ToolResult` length (capped at 16 KB in the log; marked "≥16 KB") |
| **reminders**: `TurnStatus.retries`, unfinished turns, recovery turns | `last_turn` |
| **review rounds**: `any` activations of loop nodes (e.g. dev-loop `work.count`), reviewer rejections | executions, outputs |
| **slow tasks**: task nodes by duration, e.g. test commands | task executions |
| **idle waits**: worker lock, slots, human | `waits` |
| **prompt size**: system prompt + first user message length per worker and node | `UserMessage`, the role length from the worker definition |
| model per execution and its source; outcome (succeeded, retries, rounds) | `AgentInfo` |
| advisor decisions vs outcomes (section 7.5) | the decision log |

### 4.3 Deterministic detectors (`insights/findings.rs`)

Each detector emits candidate findings of the form `{kind, subject, evidence: [refs], metric values, estimated_savings {usd_per_week, minutes_per_week, basis}, confidence}`. Evidence refs are deep links: run/exec/seq, in the link format of `docs/design/pins.md` section 5.

| detector | rule (initial thresholds) | proposal kind it suggests |
|---|---|---|
| repeated reads | same file read ≥3× in a session, ≥20 KB wasted per week | role addendum ("keep notes of files you read"), a knowledge note |
| long tool outputs | a command whose output is >8 KB, ≥10× per week | role/pipeline: use `--quiet`, `tail`, filters |
| oversized context | median context >100k tokens or cache hit ratio <50% for a worker | split the worker, `/compact` advice, a shorter role |
| reminder churn | >20% of a worker's turns need `end_turn` re-prompts | role addendum (end_turn discipline), check the prompt |
| redundant review rounds | dev-loop median rounds ≥3 with reviewer rejections about the same files | reviewer role, a clearer task template, `test_command` |
| slow tests | test task p50 >5 min, or >30% of loop wall time | `test_command` narrowing, caching (`worktree_env`) |
| idle waits | lock/slot waits >15% of wall time | concurrency settings, more worktrees, `--max-agents` |
| model fit (up) | failures/retries much higher on a cheaper model for the same node | raise the model/effort |
| model fit (down) | an expensive model on short, low-tool, always-succeeding nodes (e.g. "pick test command") | lower the model |
| prompt length | role or system prompt >4 KB with low variance across turns | shorten (agent drafts the text) |
| worker split/merge | a worker with ≥3 labels/worktrees of unrelated work and a huge context; or two workers always run in sequence on the same files | advice only |

**Savings estimates** are explicit arithmetic: wasted tokens × the price per token (from the observed cost / tokens of that model in the same window, so no price table is needed), and minutes × occurrences. They carry `basis` text, so the report can show how each number was obtained.

## 5. Part A: the pipeline, agent and report

### 5.1 The built-in pipeline `self-improve`

It is embedded like `consolidate` (`BUILTIN_PIPELINES`).

- **Inputs:** `scope` (`project`, or `all` = every project, overseer only), `since` (default `7d`) and `max_budget_usd` (default 2).
- **Enforcing `scope: all`.** `scope` is an ordinary input, and operators can start built-in pipelines in their project, so it is enforced in three places:
  - **(a) Start precondition.** Next to `check_run_preconditions` (`knowledge/mod.rs`, called from `Engine::plan_run`), a rule for `self-improve`:
    - `scope: all` is accepted only for a run **without a project**, started by the overseer (MCP) or by a `prime_role` user through REST (`POST /api/runs`, checked in the handler with `support::require(Need::Prime)`);
    - a project run with `scope: all` is refused with 400 ("`scope: all` needs a project-less run by the overseer or a prime-role user"), and a non-prime caller gets 403;
    - the plan records the resolved scope on the run (`Run.insights_scope: Option<InsightsScope>`, never taken from the request body).
  - **(b) The project list is never free text.** `plan_run` resolves it from the validated scope: the run's project, or every non-archived project for an authorised `all` run. The engine passes it to task nodes as `FORGE_INSIGHTS_PROJECTS` (comma-separated ids), set by the engine like `FORGE_RUN_ID`, so pipeline inputs or templates can't override it. `forge insights aggregate` reads its projects **only** from that env var and refuses to run without it. The CLI has no `--projects` flag in pipeline use; `--projects` exists only for an admin running the CLI by hand.
  - **(c) `get_excerpt` checks the project.** It resolves the ref's run (or chat) and refuses refs whose project is not the calling run's project, unless the calling run carries `insights_scope: all`.
  - **Tests:** an operator starting `self-improve(scope: all)` in a project is refused (route test plus engine precondition test); a project run's `get_excerpt` for another project's run is refused; an authorised `all` run may read both.
- **Node `aggregate`** (task): `"$FORGE_EXE" insights aggregate --since … --out "$FORGE_OUTPUT_REPORT"`. Task nodes get two new env vars, `FORGE_EXE` (`std::env::current_exe`) and `FORGE_DATA_DIR`, plus `FORGE_INSIGHTS_PROJECTS` for `self-improve` runs. The CLI subcommand is in forge-app and calls `forge_engine::insights::aggregate`. It only reads: JSON/JSONL files, streamed.
- **Node `detect`** (task): `forge insights findings --report … --out …`.
- **Node `analyse`** (agent, `worker: optimizer`, created from a new built-in type `optimizer` if missing):
  - **Role:** read-only (Read/Grep/Glob; no Edit/Write/Bash), with `max_budget_usd` from the input.
  - **Input:** the clipped report (≤30 KB) and candidate findings (≤40).
  - **Tools:** `get_excerpt(ref)` (a log excerpt ≤1,500 chars, redacted, section 6) and `get_definition(kind, name)` (the current role, pipeline YAML or settings that a proposal would change).
  - **Output:** it calls `submit_improvement_report(report)` once and ends its turn.

  Both tools are on the `/mcp-human` surface, only for `optimizer` workers, as `INVESTIGATOR_TOOLS` are for investigators.

**Implementation notes (A5).**

- The shipped pipeline is `crates/forge-engine/src/pipelines/self-improve.yaml`. The two tasks pass files through `<data>/insights/<run id>/` (the report can be larger than an environment variable); the `detect` task also writes the clipped report (at most 30 KB, `forge insights findings --digest-out`) and the findings (at most 40).
- `max_budget_usd` is an input the optimizer is told about; the node's own cap is a fixed 2 USD, because a node's budget can't be templated.
- A run over `all` has no project, so there is no stored role for the optimizer: the engine uses the built-in `optimizer` type as it is (read-only, no session), and the report tools check the run's `insights_scope` instead of the role's kind.
- `FORGE_INSIGHTS_PROJECTS` is set last on every task of every run (a project run gets its own project, a project-less run an id that is no project), so no pipeline's `env:` can widen its scope.
- The overseer has no tool that starts a run today, so an `all` analysis is started through `POST /api/runs` by a prime-role user (the route refuses everybody else with 403); the engine flag `insights_all` is how a later overseer tool would authorise one.
- The Prime chat notice for an applied or reverted proposal is posted by the chat manager when it sees the `improvement.applied` / `improvement.reverted` event, so it works for answers to the batched question too.

### 5.2 Report and proposals

```rust
pub struct ImprovementReport {
    pub id: String, pub scope: String, pub window: (DateTime<Utc>, DateTime<Utc>),
    pub run_id: String, pub created_at: DateTime<Utc>, pub cost_usd: f64,   // what the analysis itself cost
    pub headline: Value,                                                     // totals: spend, turns, top costs
    pub findings: Vec<Finding>,      // ranked: {rank, title, kind, evidence refs, metrics, savings, confidence, explanation}
    pub proposals: Vec<Proposal>,
}
pub struct Proposal {
    pub id: String, pub finding: String, pub title: String, pub rationale: String,
    pub change: Change, pub risk: String,
    pub expected: Expected,          // which metric should move where: {subject filter, metric, direction, estimate}
    pub status: ProposalStatus,      // proposed | approved | rejected | applied | apply_failed | reverted | superseded
    pub captured: Captured,          // the target's value at submit (stale check), see below
    pub before: Option<Value>,       // the value replaced (for revert), set when applied; None = created a project copy of a built-in pipeline
    pub measurement: Option<Measurement>,
}
pub enum Change {
    WorkerRole   { worker: String, extras: String },                 // typed workers: the extra instructions
    WorkerModel  { worker: String, model: Option<String>, effort: Option<String> },
    TypeDefault  { worker_type: String, model: Option<String>, effort: Option<String> },
    PrimeModel   { model: Option<String>, effort: Option<String> },
    WorkerContext{ text: String },                                   // project worker_context
    Pipeline     { name: String, yaml: String },                     // full new text; validated (validate_in_project)
    Setting      { field: SettingField, value: Value },              // allowlist: knowledge.k/auto_recall, models.selection, backlog limits, ...
    Advice       { text: String },                                   // not applicable automatically (e.g. split a worker)
}
```

**Captured values.** `submit_improvement_report` records, for every proposal, the target's current value:

| change | captured |
|---|---|
| `WorkerRole` | the worker's role extras |
| `WorkerModel`, `TypeDefault`, `PrimeModel` | model and effort at that level |
| `WorkerContext` | the `worker_context` text |
| `Pipeline` | the project's pipeline text, or `BuiltIn` when the project has no copy |
| `Setting` | the setting's value |
| `Advice` | nothing |

**Built-in pipelines.** A `Pipeline` change whose target is a built-in pipeline the project has no copy of (e.g. `dev-loop`) would create a project pipeline that shadows the built-in from then on (`library.rs`: project files win by name).

- **The proposal says so:** "creates a project copy of built-in `dev-loop`: future fixes to the shipped `dev-loop` won't reach this project". The UI shows this as a warning on the proposal.
- **`before` is `None`,** and **revert deletes the project copy** (`delete_pipeline`), so the built-in applies again.
- Proposals for a pipeline the project already has a copy of behave as before: `before` holds the old text, and revert writes it back.

**Storage:** `projects/<id>/improvements/<report-id>.json` (atomic writes) plus `index.json`. The scope `all` goes to `data/improvements/`. The newest 20 reports are kept.

**Validation at submit:**

- Every change is checked against the current state: the worker exists, the pipeline YAML validates, the setting is allowlisted, the text passes the `knowledge/guard.rs` secret guard.
- Changes to built-in worker types' shipped role text aren't possible. Only project-level extras, `worker_context`, models and settings can change, so the CLAUDE.md rule that built-in roles stay project-agnostic holds.

### 5.3 Approval and application

1. **The question.** `submit_improvement_report` stores the report and asks **one batched question** in the project's scope (overseer scope for `all`), listing the proposals with their savings. Its choices are "approve all", "review in the UI" and "reject all"; that is the consolidation pattern.
2. **Per-proposal decisions** happen in the UI (section 5.4) or by answering. **Only a human approves.** Prime and the overseer can list and explain proposals (`list_improvements`, `get_improvement_report`), but there is no tool for them to approve one.
3. **Application** is done by the engine (`insights/apply.rs`) through the existing writers:
   - `define_worker` semantics for worker changes;
   - `patch_project` for settings, `worker_context` and Prime model;
   - `save_pipeline` for pipelines.

   Each application records `before`, so **revert** is the same writer with `before`, or a delete of the project copy when `before` is `None` (built-in pipelines, above).

   **Stale check for every change kind:** before applying, the current value of the target is compared with `captured`. If it differs (someone changed the role, model, setting or pipeline since the report), the proposal becomes `apply_failed: stale` and nothing is overwritten. The same check runs before a revert, against the value the apply wrote.
4. **Approval is claim-once,** like `knowledge/approval.rs`.
5. **Prime is notified** when proposals are applied: a notice in the chat.

### 5.4 UI

`#/projects/<id>/improvements` (and an overseer tab for `all`):

- the report list;
- the report view:
  - the headline numbers;
  - ranked findings with evidence links (open the run or chat entry at the message);
  - proposals with a diff (role, pipeline, settings), estimated savings, risk and Approve/Reject buttons;
  - the applied proposals' measurement cards (before → after, sample sizes, "insufficient data" when needed) with Revert.

Writes need `prime_role`, because proposals change roles and pipelines, which is Prime-level power.

## 6. Privacy and size limits

- **Nothing new leaves the machine except the analysis agent's own call.** The agent is a Claude Code session like any worker, so the clipped report and excerpts go to the model provider as any agent's context does.
- **Aggregation is local.** The report holds counts, sizes, durations, tool names, file paths and command names. It holds no tool output contents.
- **Excerpts:**
  - only through `get_excerpt`, ≤1,500 chars each and at most 40 per run;
  - redacted by the `knowledge/guard.rs` secret patterns (keys, tokens, passwords), replaced by `[redacted]`;
  - never from chat images;
  - only from the calling run's project, unless the run is an authorised `scope: all` run (section 5.1 (c)).
- **Visibility:** reports are project data, visible like runs (viewers can read runs and chats today). `all`-scope reports are `prime_role` only. An `all` run is project-less, so its log, which contains excerpts from every project, isn't shown in any project. It is visible in the run list only to `prime_role` users (the same check as the overseer's runs).
- **Limits per analysis:** a 7-day window by default, 30 days max; at most 5,000 executions and 500 MB of log scanned (streamed, `spawn_blocking`). Beyond that the report notes the truncation.
- **Retention:** 20 reports per scope. The decision log (section 7.5) rotates at 90 days.
- **Cost:** `max_budget_usd` per analysis, reported in the report.

## 7. Part B2: the model-selection optimizer (prototype)

### 7.1 Opt-in and safety

- **A model value of `auto`** on a worker, a type default, the Prime or a node means "let the advisor pick". Everything else is a **pinned** choice the advisor never touches. That includes an unset model resolving to the type's shipped default: it isn't `auto`, so it's pinned too.
- **`models.selection`** decides the mode for the project:

  | mode | effect |
  |---|---|
  | `off` (default) | `auto` resolves to `allowed`'s middle entry (default `sonnet`) |
  | `advise` | **shadow mode**: the advisor runs and its decision is recorded, but the model that would have been used without it is used |
  | `auto` | the advisor's choice is applied |

- **Bounds:** the advisor chooses only from `models.allowed`, never below an optional floor (`type_defaults[type].min`, e.g. the reviewer never below `sonnet`), and never changes effort below the floor's effort.
- **The investigator and the optimizer** are never `auto` in v1: knowledge writing and self-analysis stay on fixed models. Implemented in B1: a type default of `auto` is refused for the `investigator` type (`apply_models_patch`); a worker's own model can still be `auto`.
- **Prime and the overseer** have no advisor in v1: `auto` is refused for their model (section 2.1), and their turns make no advisor call (open question 1).
- **Session stickiness:**
  - The prompt cache is per model, so switching a resumed session to another model makes the next turn re-read the whole context.
  - The advisor therefore keeps the session's current model unless its estimate differs by ≥2 difficulty levels, or the session is new.
  - The decision records `switched` so A can price the cache miss.
- **Timeouts per advisor,** configurable with `--model-advisor-timeout <secs>`:

  | advisor | default timeout | why |
  |---|---|---|
  | rules | none (deterministic, microseconds) | – |
  | http (local model) | 3 s | one local HTTP round trip |
  | claude | 20 s | `claude -p` starts a CLI process and makes an API round trip; on Windows the process start alone is often 2-5 s |

- **Shadow mode never waits.** In `advise` mode the turn starts at once with the model it would use without the advisor (the `off` resolution). The advisor runs in a detached task (`spawn_blocking` with the timeout), and its decision is appended to the log when it arrives, linked to the execution through `advice_id`, which is assigned before the turn starts. Shadow mode therefore adds **no latency** to any turn, and every advisor, including Claude, produces real decisions for B6 to evaluate.
- **Only `auto` waits.** The turn waits for the advice up to the timeout. The **accepted worst-case added latency per turn** in `auto` is the advisor's timeout: about 0 for rules, 3 s for http, 20 s for claude.
  - `auto` with the Claude advisor suits worker turns that take minutes (a dev-loop coder round), not quick turns.
  - Rules or a local HTTP model is the low-latency choice.
  - Stickiness (above) also means most turns of an existing session skip the call: the advisor is asked only for new sessions, retries and loop rounds ≥2.
- **Failure:** on timeout, an error or bad JSON, the fallback is the `off` resolution, logged with reason `fallback`. A turn never fails because of the advisor.

### 7.2 Interface

```rust
// crates/forge-engine/src/advisor/mod.rs
pub struct AdviceRequest {
    pub task: String,             // the prompt / message, clipped to 4 KB
    pub kind: AdviceSubject,      // WorkerTurn{worker, type} | NodeTurn{pipeline, node} | PrimeTurn
    pub role_summary: String,     // first line of the resolved role
    pub attempt: u32, pub round: Option<u32>,  // retries / loop round (a failing round 3 suggests escalating)
    pub session_model: Option<String>,
    pub history: Vec<PastOutcome>,// last outcomes of this subject: {model, effort, ok, retries, cost} (see below)
    pub allowed: Vec<String>, pub floor: Option<String>,
}
pub struct Advice { pub difficulty: u8 /*1-5*/, pub model: String, pub effort: Option<String>, pub confidence: f32, pub reason: String }
pub trait ModelAdvisor: Send + Sync {
    fn name(&self) -> &str;
    fn advise(&self, req: &AdviceRequest) -> anyhow::Result<Advice>;   // blocking; called in spawn_blocking with a timeout
}
```

**Where `history` comes from.** An in-memory ring per subject (`advisor::History`, the last 20 entries, keyed by project and worker or pipeline/node) is filled at two moments:

- when a decision is recorded;
- when its outcome arrives: the engine reports the execution's end (status, retries, cost) for executions with an `advice_id`.

At startup the ring is seeded once from the tail of each project's `model_decisions.jsonl` (the last 1 MB). No file is scanned per turn.

**Placement.** `advisor/` is a lower module (section 3). `ClaudeAdvisor` is constructed by the engine with an `Arc<dyn AgentRuntime>` handle (the `claude-code` runtime), so it runs its one-shot request through the runtime trait without importing the engine.

**Implementations,** selected by a server option `--model-advisor rules|claude|http:<url>` (default `rules`):

| advisor | how it decides |
|---|---|
| `RulesAdvisor` | Deterministic, no model. Prompt length, subject history (escalate after a failure on the current model, de-escalate after 5 successes with short runs), loop round, node kind. The baseline, and always the fallback. |
| `ClaudeAdvisor` | `claude -p --model haiku --json-schema <Advice> --max-turns 1` with no tools and a fixed short system prompt, through the existing runtime (`AgentRuntime`), so no new dependency. Its cost is recorded in the decision. |
| `HttpAdvisor` | A **local** OpenAI-compatible `POST <url>/v1/chat/completions` (llama.cpp server, Ollama, LM Studio) with a JSON response format. The URL must be loopback or an explicit `--model-advisor-allow-remote`. It uses `ureq`, which is already in `Cargo.lock` through fastembed's model download, so the build gains no new crate, only a direct dependency. |

### 7.3 Where it runs

- **`run_agent`** (`engine/agent.rs`) calls it after the worker defaults are merged, before the request is built, when `model_of(...)` resolves to `auto`.
- **Not in v1:** Prime and overseer turns (`ChatManager::run_turn`). They are conversational, mostly need the strongest model, and are the least promising place for an advisor (open question 1).

### 7.4 Recording decisions

Every advice (including `advise` mode and fallbacks) appends to `projects/<id>/model_decisions.jsonl`:

```
{id, ts, advisor, mode, subject, run_id?, exec_id?, inputs: {task_len, attempt, round, session_model},
 advice: {difficulty, model, effort, confidence, reason}, applied: {model, effort, source}, switched, latency_ms, advisor_cost_usd, fallback?}
```

`AgentInfo.advice_id` links an execution to its decision, so outcomes come from the run data without duplication.

### 7.5 Evaluation by Part A

The aggregator joins decisions with outcomes and the report gets an **"Model selection"** section:

- per advisor, mode and difficulty: success rate, retries and rounds, cost and duration;
- for `advise` (shadow) decisions: how often the advice was cheaper than what ran, and how the cheaper model fared where it actually was used (same subject and difficulty, from `auto` projects or past history);
- an **estimated saving with an interval** if the advice had been followed;
- cache costs of `switched` decisions.

It suggests a `Setting` proposal to move a project from `advise` to `auto` **only** when, over ≥30 decisions, the estimated success rate under the advice isn't lower than the actual one by more than 5 points and the saving is positive. The same rule suggests reverting to `advise`.

## 8. Scheduling and integration

- **No new scheduler.** Prime (or the user) creates a trigger: `{name: "Weekly self-improvement", source: {kind: schedule, cron: "0 4 * * 1"}, target: {kind: run, pipeline: "self-improve"}}`. The overseer's `all` scope is the same with `scope: all`. `prime_prompt.md` gets a short "Self-improvement" paragraph: what the pipeline does, the trigger example, that approval is the user's, and how to explain a report.
- **Prime's prompt** gets one line when proposals are waiting: `- improvements: report <date>, 4 proposals awaiting your user's decision`.
- **Events:**
  - `improvement.report` (`report_id, findings, proposals, estimated_savings`);
  - `improvement.applied` / `improvement.reverted` (`proposal_id, change kind`).

  They use a new source kind `improvement`, documented in `docs/events.md`.

## 9. Implementation plan (dev-loop-sized steps)

B's manual configuration comes first, then A, then the optimizer. Every step ends with `cargo test --workspace` (and the UI checks for UI steps) green.

**B: manual configuration**

1. **B1 Engine model/effort:**
   - `Worker.effort`, `WorkerType.effort`, `PrimeInfo.effort`, `Project.models` (`type_defaults`, `selection`, `allowed`);
   - `EFFORT_LEVELS` and `EFFORT_SUPPORT` validation, both checked against the installed Claude Code: refuse unsupported pairs when saved, drop the effort at resolution (`effort_dropped`);
   - `model_of` resolution with `source`;
   - `run_agent` and chat turns pass effort;
   - `AgentInfo.effort`/`effort_dropped`/`model_source`;
   - unit tests for precedence and both compatibility paths.
2. **B2 API and tools:**
   - `define_worker(effort)`, `update_project(prime_effort, models)`, overseer `update_prime(effort)`, `set_overseer_model`;
   - REST PATCH worker/project/overseer, `GET /api/models`;
   - `route_policy` and `mcp_surfaces` rows; `docs/projects-api.md`; prime/overseer prompt lines.
3. **B3 UI pickers:** worker rows, Prime, overseer, project "Models" block, execution panel source.

**A: self-improvement**

4. **A1 Capture:** `AgentResult.usage` from the result event, `Execution.waits`; tests with recorded stream-json fixtures.
5. **A2 Aggregation:**
   - `insights/aggregate.rs` (metrics of section 4.2 over runs, chats and overseer), reading files directly;
   - the `insights` layering row;
   - CLI `forge insights aggregate`, projects only from `FORGE_INSIGHTS_PROJECTS`;
   - `FORGE_EXE`/`FORGE_DATA_DIR` for task nodes;
   - fixture-based tests (synthetic run dirs).
6. **A3 Detectors:** `insights/findings.rs` with the table of section 4.3, savings arithmetic, CLI `forge insights findings`; a test per detector.
7. **A4 Reports and proposals:**
   - the store, `Change` validation, `captured` values;
   - the `submit_improvement_report`/`get_excerpt` (project check)/`get_definition` tools (optimizer only);
   - the batched question;
   - claim-once apply/revert through the store writers, the stale check for every change kind, project copies of built-in pipelines (revert = delete);
   - `improvement.*` events.
8. **A5 Pipeline and worker type:**
   - the embedded `self-improve` pipeline and the `scope: all` precondition (`Run.insights_scope`, `FORGE_INSIGHTS_PROJECTS`), with its route and precondition tests;
   - the `optimizer` worker type;
   - the Prime prompt paragraph and trigger example;
   - `list_improvements`/`get_improvement_report` for Prime and overseer;
   - an engine test with a fake runtime.
9. **A6 UI:** reports page, findings and evidence links, proposal diffs, approve/reject/revert. It also adds the overseer tool that starts the all-projects analysis (`insights_all` is the flag it sets), so the weekly `scope: all` run can be scheduled.
10. **A7 Measurement:** `Expected` filters, before/after windows (default 7 days or ≥5 executions each side), measurement cards, "consider reverting" findings.

**B: optimizer**

11. **B4 Advisor core:**
   - the lower module `advisor/` with its layering row;
   - the `ModelAdvisor` trait, `RulesAdvisor`, the `auto` model value (workers, type defaults and nodes only), modes off/advise/auto, floors, stickiness;
   - per-advisor timeouts and fallback; detached shadow-mode advice;
   - the decision log and the in-memory `History` ring (seeded from the log tail), `AgentInfo.advice_id`;
   - tests: pinned models are never changed, the floor is respected, fallback on timeout, `advise` doesn't delay the turn, `auto` is refused for Prime.
12. **B5 Advisors:** `ClaudeAdvisor` (haiku through an `Arc<dyn AgentRuntime>` handle) and `HttpAdvisor` (loopback OpenAI-compatible, `ureq`), the server options incl. `--model-advisor-timeout`; tests with a fake runtime and a local test HTTP server on a free loopback port.
13. **B6 Evaluation:** the "Model selection" report section and the graduation rule (section 7.5) in A's aggregation and detectors.

## 10. What NOT to build

- **No automatic application** of any proposal, and no approval by Prime or the overseer.
- **No edits to the shipped role texts** of built-in worker types (CLAUDE.md rule). Proposals change project-level extras, `worker_context`, models, pipelines and allowlisted settings only.
- **No model switching inside a running turn,** no per-tool-call model routing, and no automatic mid-session switching against the stickiness rule.
- **No training or fine-tuning** of the local classifier, and no shipped local model. The user brings an endpoint.
- **No telemetry** across installations; everything stays in the data dir.
- **No reading of Claude Code session files by default,** and no editing of them ever.
- **No real-time dashboards** beyond the reports. The aggregator runs on demand or on schedule.

## 11. Open questions

1. **An advisor for Prime and overseer turns.** v1 has none: `auto` is refused for their models, and their turns make no advisor call. That makes step B4 smaller. Prime turns are conversational, mostly need the strongest model, and are the least promising place for an advisor. Should a later version add one, for example in shadow mode only, once B6 has shown how the advisor does on worker turns? *Designer and design review both recommend leaving it out of v1.*

2. **A hosted structured-output advisor (deferred).** TypeSafe's Jev (hosted only, no local weights; typed outputs with confidence scores, ~70-500 ms) would fit the `Advisor` interface as a third backend next to `ClaudeAdvisor` and `HttpAdvisor`. It sends task prompts to a third party, so it would be opt-in with its key in the server environment. Deferred by the owner; not part of B5.

(Round 1's question 2, who approves proposals, is settled by the code. Every question endpoint requires the prime role (`questions_api.rs`), the same as the UI writes in section 5.4.)

## Changelog

**Round 2** (design review 1):

1. **Advisor latency** (section 7.1):
   - per-advisor timeouts (rules none, http 3 s, claude 20 s, `--model-advisor-timeout`);
   - shadow mode runs the advisor detached and adds no latency;
   - only `auto` waits, with the stated worst case per advisor.
2. **`scope: all` enforced** (sections 5.1 and 6):
   - a start precondition: project-less, overseer or `prime_role`;
   - the project list comes from the validated run through `FORGE_INSIGHTS_PROJECTS`, never from inputs;
   - `get_excerpt` checks the project;
   - tests.
3. **Layering** (sections 3 and 7.2):
   - `insights/` and `advisor/` sit beside the stores, with layering rows;
   - `ClaudeAdvisor` takes an `AgentRuntime` handle;
   - `history` comes from an in-memory ring seeded from the log tail.
4. **Proposals** (sections 5.2 and 5.3):
   - a copy of a built-in pipeline is flagged, has `before: None`, and revert deletes it;
   - `captured` values give a stale check for every change kind.

Nits:
- "Answered privately" is dropped.
- The model/effort compatibility table: unsupported pairs are refused when saved and dropped at resolution (`effort_dropped`).

Open questions: Q2 is removed (settled by `questions_api.rs`). Q1 is reframed: v1 has no Prime/overseer advisor.
