# Backlog: a live, editable graph of work items

Status: design, round 2 (addresses design review 1; changelog at the end). Grounded in `main` at 3cedee1. Scope: forge-engine (a new `backlog/` module above the engine), forge-server (REST, SSE, MCP), ui/ (backlog view), Prime and overseer prompts.

## 1. Problem

Today Prime runs larger work by hand. For each task it does three things:

1. `create_worktree`;
2. `start_run(dev-loop, worktree)`, or `run_worker` for a single worker turn;
3. it waits for the `[forge]` outcome message and decides what's next.

Ordering, parallelism and "what did item 3 find out" all live in Prime's context. That context compacts, resets and gets interrupted.

A **backlog** moves this into Forge:

- a persisted set of items with dependencies, lanes and limits;
- a driver that starts each item as an ordinary run when it may;
- a ledger that carries results forward to later items;
- an API to change all of it while it runs.

## 2. What exists and constrains the design

| fact | where | consequence |
|---|---|---|
| A run's graph is fixed when it starts. `Sched::build` computes nodes, upstream lists, ancestors and the canonical order once; `Run.spec` is the persisted, immutable spec. | `engine/sched.rs` `build`, `canonical_order`; `model.rs` `Run` | Adding nodes to a live run would touch every precomputed structure plus the wire format of `Run`. |
| The scheduler is a pure planner with effects (`Sched::plan` → `Step`, `fire`/`skip` → `Vec<Effect>`), applied by one loop (`drive_run`). | `engine/sched.rs`, `engine/drive.rs` | The pattern to copy: decide purely, apply in one place. |
| **Runs don't survive a restart.** `load_existing_runs` marks every running run `failed` ("interrupted: the server stopped…") and cancels its executions. | `engine/mod.rs` `load_existing_runs` | A backlog lives for hours or days and spans self-deploys (each one restarts Forge, `docs/self-deploy.md`). It can't be a single long run. |
| A pipeline can't call a pipeline: components are single-node only. | `docs/graph-model.md` "Components" | There is no subrun mechanism to extend. |
| Worker turns outside pipelines are already runs of a generated one-node pipeline, with declared structured outputs. | `worker_runs.rs` `start_worker_run_with_outputs` | A "worker item" is this function, unchanged. |
| Worktrees: create, merge (rebase + fast-forward, reports conflicts, refuses while runs are active or the tree is dirty), remove. One memory per (worker, worktree). | `docs/worktrees.md`, `worktrees/` | A dev-loop item = its own worktree + `start_run(worktree)` + a merge policy. |
| Run ends reach everyone: `GlobalEvent::Run` to subscribers; `run.finished/failed/cancelled` on the event bus; Prime gets `[forge]` reports only for `origin: prime` runs. | `chat/watchers.rs` `on_global`, `report_run_finished` | The driver subscribes to `GlobalEvent::Run`. Inner runs get their own origin so Prime isn't flooded. |
| Global agent concurrency is the `agent_slots` semaphore (`--max-agents`). Nodes queue on it. | `engine/mod.rs` `Inner` | The backlog's limits sit on top of the slots and must not hog them. |
| Questions with observers (the knowledge base listens for approvals). | `questions.rs`, `run_questions.rs` | The "ask" failure policy uses the same observer hook. |

## 3. Decision: a backlog object with its own driver (option a)

**Option (a): a new long-lived `Backlog` object.** It sits next to pipelines and runs. It has its own small scheduler, and every item runs as an **ordinary run**: a pipeline run, or a worker turn through `worker_runs`.

**Option (b): extend the pipeline engine.** Pipelines would get dynamic nodes and a `subrun` node kind, and the backlog would be one ever-running run.

| | (a) Backlog object | (b) Dynamic run + subrun nodes |
|---|---|---|
| Survives restarts and self-deploys | Yes. The state is item-level JSON; on start, in-flight items whose inner run was interrupted are retried. | No, not without making runs resumable in general (persisting `Sched` state, waves, stamps, in-flight agent sessions). That is a large change of its own. |
| Live mutation | Natural: items are a mutable list, and deps form a small DAG re-planned on every change. | Every mutation re-runs `build`-time work (upstream, ancestors, canonical order, exhausted wiring) on a live `Sched`, and edits the persisted `Run.spec`/`graph` while the UI renders them. |
| Semantics fit | An item is a job: priority, lane, retries, merge, ask-on-failure. It isn't dataflow. | Waves, stamps, `any`-loops and `enabled` skipping are dataflow semantics that a queue doesn't need and that would have to be defined for inserted nodes. |
| Nesting | None needed: inner runs are top-level runs with their own logs, cost, cancel, questions, worktree, all existing UI. | A new run-in-run tree: nested cancellation, nested questions, logs and cost roll-up, and how the run view shows a run inside a node. |
| Reuse | `start_run`, `worker_runs`, worktrees, `GlobalEvent`, questions, events, the `FlowGraph` UI component for the view. | Reuses the scheduler code, but changes its most delicate part. |
| Cost | One new module (≈1,200 lines incl. tests) + API + UI. | A core engine change with risk to every pipeline, plus the same API and UI. |

**Chosen: (a).** The deciding facts are restart survival and that a work queue isn't dataflow.

From (b) the design keeps the parts that matter:

- the backlog *is* a graph: items are nodes and dependencies and wires are edges, shown with the same graph component;
- it is driven by a pure planner with effects, like `sched.rs`, so its rules are unit-testable.

A `subrun` node kind for pipelines is a separate feature that nobody needs for this; it is not built here (section 15).

## 4. Data model

```rust
// crates/forge-engine/src/backlog/model.rs
pub struct Backlog {
    pub id: String,                  // slug, unique per project; most projects use "main"
    pub project: String,
    pub title: String,
    pub state: BacklogState,         // Active | Paused | Stopped   (Idle/Done are derived, see below)
    pub settings: BacklogSettings,
    pub brief: String,               // shared context, written by Prime/user, ≤ 4 KB
    pub items: IndexMap<String, Item>, // insertion order; display/start order = (priority, position)
    pub ledger: Vec<LedgerEntry>,    // append-only: what finished items reported (section 7)
    pub rev: u64,                    // bumped by every change; optimistic concurrency
    pub created_by: String, pub created_at: DateTime<Utc>, pub updated_at: DateTime<Utc>,
}

pub struct BacklogSettings {
    pub max_concurrency: u32,        // default 2; ≤ --max-agents is advised (warning otherwise)
    pub lanes: IndexMap<String, u32>,// lane -> max running in it (default 1 for lanes not listed)
    pub on_failure: FailurePolicy,   // default for items: Ask
    pub merge: MergePolicy,          // default for worktree items: Ask
    pub base: Option<String>,        // base branch for new worktrees (default: the workspace branch)
    pub budget_usd: Option<f64>,     // pause when the sum of item costs exceeds it
    pub max_worktrees: u32,          // unmerged backlog-created worktrees at once (default max_concurrency + 2)
    pub keep_open: bool,             // true (default): when empty, wait for new items (Idle) instead of Done
    pub notify: NotifyLevel,         // All (default, coalesced) | Failures | None
    pub yield_to_interactive: bool,  // default true: don't start while the agent slots are full (section 10)
    pub auto_resolve_conflicts: bool,// default true: a merge that hits rebase conflicts lets the item's role resolve them once (6.3)
}

pub struct Item {
    pub id: String,                  // slug (`valid_name`), given or derived from the title
    pub title: String,
    pub work: Work,
    pub place: Place,
    pub deps: Vec<Dep>,              // explicit dependencies (plus those implied by `items.<id>` references)
    pub lane: Option<String>,
    pub priority: i32,               // lower first; ties by position
    pub position: u32,               // manual order (reorder)
    pub on_failure: Option<FailurePolicy>, // None = backlog default
    pub merge: Option<MergePolicy>,
    pub success_when: Option<String>,      // expression over `outputs` (forge_pipeline expr), e.g. "outputs.done"
    pub max_attempts: u32,           // default 1 (interrupted attempts don't count, section 6.5)
    pub status: ItemStatus,
    pub attempts: Vec<Attempt>,      // {n, run_id, started_at, ended_at, status, error, cost_usd}
    pub resolutions: Vec<Attempt>,   // automatic conflict resolutions (6.3); n = the attempt whose merge they fixed
    pub outputs: Value,              // the last successful attempt's run outputs
    pub summary: Option<String>,     // ≤ 1 KB, see section 7
    pub worktree: Option<String>,    // set when the backlog created/assigned one
    pub question: Option<String>,    // open ask-policy question id
    pub created_by: String, pub created_at: DateTime<Utc>,
}

pub enum Work {
    Pipeline { name: String, arguments: Map<String, Value> },     // values may be templates (section 7)
    Worker   { worker: String, prompt: String, outputs: Vec<OutputSpec> }, // default outputs: summary (string)
}
pub enum Place {
    Main,
    NewWorktree { worker: String, name: Option<String> }, // name default: "<backlog>-<item>" (section 6.1)
    Worktree { id: String },                               // an existing worktree the user/Prime named explicitly
}
pub struct Dep { pub item: String, pub on_fail: DepFail }        // Wait (default) | Skip | Run
pub enum FailurePolicy { Stop, Skip, Ask, Retry { max: u32, then: Box<FailurePolicy> } }
pub enum MergePolicy { Never, OnSuccess, Ask }
pub enum ItemStatus {
    Queued, Blocked, Running, WaitingForHuman, Succeeded, Failed, Skipped, Cancelled, Merging, MergeConflict,
}
```

**Derived states:**

- **Item:** `Ready` = queued and every dependency satisfied. It isn't stored; the planner computes it.
- **Backlog:** `Idle` = active and nothing queued or running, with `keep_open`. `Done` = the same without `keep_open`. A new item reopens it.

**Persistence:**

| file | purpose |
|---|---|
| `projects/<id>/backlogs/<backlog>.json` | the snapshot, written atomically with `util` `write_atomic` after every applied change; small (hundreds of items at most, ledger entries ≤ 1 KB) |
| `projects/<id>/backlogs/<backlog>.log.jsonl` | an append-only audit log of mutations and item transitions: `{rev, ts, actor, op, item?, detail}`. It is for "who changed what" in the UI; it isn't replayed. |

Limits: 500 items per backlog; 20 backlogs per project; 4 KB of `brief`; ledger entries of 1 KB each, keeping the newest 200 in full and older ones as titles only.

**Layering.** `backlog/` is an upper module that may import `engine`, `worker_runs` and `chat`. `tests/layering.rs` today lists `worker_runs` (may not import chat/overseer/triggers) and `chat` (may not import overseer/triggers). It gets:

- `backlog` added to the forbidden lists of `engine`, `worker_runs` and `chat`, so none of them may import `backlog`;
- a `backlog` row forbidding `overseer` and `triggers`.

What the backlog needs from the layers it may not be imported by:

- **Prime's prompt line** (section 9) comes through a hook on `ChatManager`: `set_project_context(Arc<dyn Fn(&str) -> Vec<String> + Send + Sync>)`. The server wires the `BacklogManager` into it at startup, and `system_prompt` appends whatever lines it returns for the project. Later features (pins, improvements) can reuse the same hook.
- **Item notifications** are `ChatManager::notify_prime`, called by the backlog manager. The backlog holds an `Arc<ChatManager>`.
- **Worker items** call the engine-side `worker_runs::start_worker_run_with_outputs`, never the `ChatManager` wrapper in `chat/delivery.rs`. Their result therefore isn't routed to Prime as a delivery; the backlog reports it itself.

## 5. The driver and its consistency rules

### 5.1 One task per active backlog, one writer

`BacklogManager` (owned next to `ChatManager`, created by the server like it) keeps one `BacklogDriver` tokio task per backlog that is not `Stopped`/`Done`. The driver is the **only writer** of its backlog's state. Its loop:

```
loop {
    select! {
        cmd  = commands.recv()        => apply_command(&mut b, cmd) -> reply via oneshot,
        ev   = global_runs.recv()     => on_run_update(&mut b, ev),      // GlobalEvent::Run of our inner runs
        ans  = question_answers.recv()=> on_answer(&mut b, ans),         // ask policy
        _    = retry_timer.tick()     => {},                              // backoff for retries
    }
    loop {                                   // like drive_run: plan against one snapshot, apply, repeat
        let effects = plan(&b, &Env { free_agent_slots, running_by_lane, worktrees_open, spent });
        if effects.is_empty() { break }
        for e in effects { apply_effect(&mut b, e) }   // may start runs, create worktrees, ask, merge
    }
    if changed { b.rev += 1; persist(&b); broadcast(BacklogEvent::Changed{rev, items: changed_ids}) }
}
```

`plan` is pure (`backlog/sched.rs`). It returns effects in a deterministic order: by priority, then position, then id. The effects:

- `Start { item, attempt }`
- `Block { item, waiting_on }` / `Unblock { item }`
- `Skip { item, reason }`
- `Ask { item, question }`
- `Merge { item }`
- `PauseBacklog { reason }`
- `Finish`

Mutations and scheduling are serialized in one task, so the scheduler always plans against a state that already includes the latest edit. It never sees a half-applied change. This is the same guarantee `drive_run` gets from planning every node against one snapshot.

### 5.1a Never missing a run end

`GlobalEvent::Run` is a broadcast channel. A lagged receiver loses messages (`RecvError::Lagged`); the other watchers only warn (`chat/watchers.rs`, `overseer.rs`). A lost terminal event would leave an item `Running` forever, blocking its dependents and `Done`.

**Start order:**

1. The driver subscribes to `subscribe_global()` when it starts, before it launches anything.
2. `apply_effect(Start)` calls `start_run`/`start_worker_run_with_outputs`, then records `run id → (item, attempt)` and the item's `Running` state **before the loop handles the next message**.
3. The driver is one task, so an event for a very fast run (a planning failure, a task-only pipeline) waits in the channel until the mapping exists.
4. If `start_run` returns a run that is already terminal, the result is applied right away.

**Reconciliation** (`reconcile(&mut b)`) reads every `Running` (and `Merging`) item's inner run from the run registry, which holds all runs in memory, through `Engine::run_status`/`get_run`. It applies any terminal state that wasn't processed yet. It runs:

- on `RecvError::Lagged` (after which the receiver continues);
- right after load (section 5.3);
- every 60 s;
- after a start that returned a terminal run.

Applying a terminal state is idempotent per `(run id, attempt)`, so an event that arrives after reconciliation has already handled the run is ignored.

**Tests:**

- a run ends while the receiver is lagged (simulated by dropping its event); reconciliation completes the item and unblocks its dependents;
- a planning failure (unknown pipeline) is handled without an event;
- a duplicate terminal event changes nothing.

### 5.2 Mutation rules

Every mutation is a `Command` with an optional `expected_rev`. A mismatch gets 409, so the UI can refetch. Each command returns the new `rev` and the affected items.

| mutation | allowed when | effect on scheduling |
|---|---|---|
| append items (batch) | always; reopens `Idle`/`Done` | picked up in the same loop iteration |
| edit `title`, `priority`, `position`, `lane`, `on_failure`, `merge`, `success_when`, `max_attempts` | always | applies to future starts; a running item keeps its run |
| edit `work`, `place` | not `Running`/`Merging` (409 "cancel it first") | – |
| edit `deps` | always; **refused if it creates a cycle** (DFS over explicit + implied deps) and when naming an unknown item | a queued item can become blocked or ready immediately; a running item is unaffected (the new dep applies to its next attempt) |
| reorder (list of queued ids) | always | only items not yet started move |
| cancel item | any non-terminal status | `Running`: `engine.cancel_run(inner)`; the item becomes `Cancelled` when the run ends. Dependents follow their `DepFail`. |
| retry / skip item | `Failed`, `Cancelled`, `WaitingForHuman`, `MergeConflict` | `retry` → `Queued` (a new attempt); `skip` → `Skipped` |
| remove item | not `Running`/`Merging`; if others depend on it, needs `force`, which drops those edges | – |
| pause / resume backlog | always | paused: no new starts; running items continue (as run pause) |
| stop backlog | always | cancels running items, `state = Stopped`, the driver exits; `resume` restarts it |
| settings / brief | always | the new limits apply at the next plan |

**Planner rules:**

- Dependents of an item that ended `Failed`, `Cancelled` or `Skipped`:
  - `DepFail::Wait` → `Blocked` until that item is retried and succeeds, or the user skips it;
  - `Skip` → `Skipped`;
  - `Run` → run anyway; its template sees the dep's status.
- **`Done` waits:** a backlog is `Done` only when no item is queued, blocked, running or waiting. Blocked items keep it open, and the UI shows "blocked by #x".
- **One running item per checkout.** At most one item may run in a checkout at a time, where a checkout is the main workspace or one worktree id. This holds across **all backlogs of the project**: `plan`'s `Env` carries the checkouts occupied by every backlog's running and merging items, which the `BacklogManager` keeps. A ready item whose checkout is taken stays `Blocked: checkout busy (#x in backlog y)`. Otherwise two `Main` items, or a `Main` item and a `Worktree { id }` item pointing at the same worktree, could edit the same files at once up to `max_concurrency`.
  - Runs the user or Prime start by hand in that checkout **aren't seen** by this rule. That is accepted: the backlog doesn't own those checkouts, and the existing merge guards (merge refuses while runs are active or the tree is dirty, `docs/worktrees.md`) still protect merging.
  - A `NewWorktree` item's checkout is its (future) worktree id, so two items that would create the same worktree can't start together either.

### 5.3 Restart

`BacklogManager::load` runs after `load_existing_runs`:

1. Read every backlog file, start the drivers (each subscribes first, section 5.1a), then reconcile.
2. Every item recorded `Running` gets its inner run's state from the registry. After a restart that is `failed` with the "interrupted" error, so:
   - the attempt is marked `Interrupted`;
   - the item is re-queued **once without counting against `max_attempts`**;
   - its worktree and the worker's memory are still there, and the worker's turn was already marked `interrupted` (`projects.rs` `interrupt_worker_turn`), so it resumes with context.
3. A second interruption of the same attempt counts as a failure.
4. `Merging` items re-check the worktree (merged or not) and continue.
5. Open `WaitingForHuman` questions persist in the question store, so the observer reattaches.

## 6. Item execution (the "inner run" semantics)

### 6.1 Starting

1. **Workspace:**
   - `Place::NewWorktree`: the name defaults to **`<backlog>-<item>`** (e.g. `coder/main-api`), so the same item id in two backlogs, or a worktree Prime made by hand, can't collide.
     - If no worktree with that id exists: `engine.create_worktree_labeled(project, worker, name, base = settings.base, labels = ["backlog/<backlog id>"])`.
     - If it exists and carries the label `backlog/<backlog id>`, it is **adopted**. This is the normal case for retries and after restarts; the worktree is kept across attempts.
     - If it exists **without** that label, the attempt fails with "worktree `<id>` exists and isn't this backlog's; give the item another name or use `place: {worktree: <id>}`". A backlog never silently reuses someone else's worktree.
   - `Place::Worktree { id }`: an explicitly named existing worktree, allowed because the user or Prime asked for it. It must exist; the one-running-item-per-checkout rule (section 5.2) keeps it from colliding with other items.
   - Refused (item `Failed`, error recorded) when the workspace isn't a git repo.
2. **Arguments and prompt** are rendered (section 7).
3. **Run:**
   - `Work::Pipeline` → `engine.start_run(StartRunRequest { pipeline, arguments, project, worktree, label: "<backlog>/<item>", origin: RunOrigin::Backlog, created_by: "backlog:<id> (<actor who added the item>)" })`.
   - `Work::Worker` → the engine-side `worker_runs::start_worker_run_with_outputs` (not the `ChatManager` wrapper), with the same label and origin, `outputs` defaulting to `[{name: summary, type: string}]`, and `create_from_type: true`.
4. **Origin:** `RunOrigin::Backlog` is a new, additive enum value. Inner runs therefore don't trigger Prime's per-run `[forge]` report (it fires only for `origin: prime`). The backlog reports instead (section 9).
5. **Planning failures:** a start that fails at `plan_run` (unknown pipeline, invalid arguments) is a failed attempt with that error; it is not a crash.

### 6.2 Status, outputs and success

The driver follows `GlobalEvent::Run` for its inner run ids (a run-id → item map).

- On a terminal run status, the item's attempt records status, error and `cost_usd` (the sum of the agent executions' `cost_usd` in `run.executions`).
- **Success** = the run `Succeeded` **and** `success_when` evaluates truthy over `{outputs}`.
- **The default `success_when`:**
  - when the item's pipeline declares a boolean output named `done` and the item sets no `success_when`, it defaults to **`outputs.done`**;
  - otherwise it defaults to true.

  The built-in dev-loop declares `done`, and its loop can end with `done == false` when `max_activations` is exhausted. Without this default, a forgotten `success_when` would count an exhausted loop as success. The default is resolved when the item is added and shown in the item, so it is visible and editable.
- On success: `item.outputs = run.outputs`; `summary` is taken (section 7); the ledger is appended; then the merge policy applies.

### 6.3 Merge policy (worktree items only)

| policy | effect |
|---|---|
| `Never` | the worktree stays; Prime or the user merges or removes it |
| `OnSuccess` | `Merging` → `engine.merge_worktree(id, keep: false)`. Rebase conflicts → one automatic resolution first (below). Unresolved conflicts or a refusal (dirty, base checked out with changes) → `MergeConflict` + ask (retry merge / leave for manual / skip). |
| `Ask` (default) | a non-blocking question "merge `<branch>` (N commits) into `<base>`?" with options merge / keep / abandon; the item is `WaitingForHuman`, and dependents wait |

**Automatic conflict resolution** (`auto_resolve_conflicts`, default true). When a merge (any of the
policies above, or the `merge` operation) is refused because rebasing the branch onto its base hit conflicts,
the driver first tries once to have them resolved, before it asks:

- It starts a one-node worker run (`worker_runs::start_worker_run_with_outputs`, origin `backlog`, label
  `<backlog>/<item>`) of the item's role in the item's worktree. The role is the one of a role item, else the
  one of `NewWorktree`, else the owner of the worktree. The prompt asks it to rebase onto the base branch,
  resolve the conflicts keeping the intent of both sides, run the targeted tests of the touched parts, finish
  the rebase and leave the tree clean (no merge into the base, no push).
- The item stays `Merging`, so its checkout stays taken, and `blocked_by` says that the role is resolving.
  The run is recorded in `item.resolutions`. The driver doesn't wait for it: the run's end arrives like an
  attempt's (event, or reconciliation).
- Its cost counts toward `budget_usd` (live, like an attempt's), and no resolution starts once the budget is spent.
- When the run ends, a ledger entry without a status records the outcome. A successful run retries the merge
  once, without another resolution. If that merge still fails, or the run failed or was cancelled, the
  existing flow follows: `MergeConflict` and the question (retry merge / leave for manual / skip).
- At most one automatic attempt per merge. A later `retry merge` is a new merge and may try once more.
- Refusals that aren't rebase conflicts (a dirty checkout of the base, nothing to merge) go to the question at once.
- Cancelling the item cancels the run and the item. Stopping the backlog cancels the run, and the item becomes
  `MergeConflict` with the question.

**Dependents and merging:** with `OnSuccess`/`Ask`, an item counts as *satisfied* for its dependents only after the merge, so later items branch from a base that contains its work. With `Never`, it is satisfied on success, and the user is responsible for the base.

### 6.4 Failure handling

On failure the item's `on_failure` (or the backlog default) applies:

| policy | effect |
|---|---|
| `Retry { max, then }` | re-queue while `attempts < max`; the next attempt's template gets `item.last_error`; afterwards `then` |
| `Skip` | `Failed`; the backlog continues; dependents follow `DepFail` |
| `Stop` | `Failed` + `PauseBacklog("item x failed")` + a notice to Prime |
| `Ask` | a non-blocking question to the user: retry / skip / stop, with the run link and error. The item is `WaitingForHuman`; the answer arrives through a `QuestionStore` observer. |

**The asker.** `questions.rs` `AskerKind` has `Prime` and `Agent` today. It gets a new `Backlog` variant (additive on the wire), and the asker is shown as `backlog:<backlog id>/<item>`. The question lives in the **project's** question scope. It appears in the project's question dialog like a Prime question, with a link to the item in the backlog view. The UI renders the asker label and the link; answering works as for any question. The same asker is used for the merge `Ask` policy (6.3).

Prime can resolve the question too: the backlog tools (`backlog_item(action: retry|skip)`) cancel the open question, as `cancel_question` does.

### 6.5 Cancellation and retries

- **Cancelling an item** cancels its inner run (all its executions, as `cancel_run` does).
- **Retries** start a **new run**. The worktree, the worker memory and the item's earlier attempts are kept, so the run list shows every attempt.
- **Interrupted attempts** are the restart case of section 5.3.

## 7. Carrying information between items

Three mechanisms, from implicit to explicit:

**1. The ledger (implicit, always).** Every finished item appends `{item, title, status, summary, at}`. `summary`, in order of preference:

- the run output named `summary`;
- else for the dev-loop, `review` (≤ 1 KB);
- else the clipped JSON of `outputs`.

Inside a run, workers can add to it explicitly: a new `backlog_note(text)` tool on the `/mcp-human` surface, shown only to executions of a backlog inner run. It appends `{item, note}`, so a worker can record "for later items: the config loader moved to X".

**2. Context injection (implicit, on by default).** When an item starts, Forge builds a **context block**, at most 6 KB:

```
Backlog "<title>" — brief:
<brief>
Done so far (newest first, max 10): #<id> <title>: <summary>   ... and ledger notes
From your dependencies: #<dep>: <summary>, outputs: <clipped json>
```

- **Worker items:** the block is prepended to the prompt.
- **Pipeline items:** it is prepended to the pipeline input named by `context_input`. The default is the first required `string` input, e.g. dev-loop's `task`; `context_input: ""` turns injection off.

**3. Explicit wires (templates).** Item argument values and worker prompts are `forge_pipeline::template` strings, rendered with this scope:

```
backlog.brief, backlog.ledger (rendered text), item.id, item.title, item.attempt, item.last_error,
items.<id>.status | .summary | .outputs.<name>
```

- `{{ items.design.outputs.doc_path }}` wires one item's output into another's input.
- Any `items.<id>` reference **adds an implicit dependency** on `<id>`, unless that item is already a dependency. Unknown ids and cycles are refused when the item is added or edited.
- A template is rendered against the dep's **last successful** outputs.
- Rendering is the same engine runs use, so the escaping rules are known. User text passed as a value is never re-parsed: the prompt travels as a pipeline input, as in `worker_runs.rs`.

Together these give Prime what it otherwise keeps in memory: the brief is the plan, the ledger is the progress log, and the wires are the hand-offs.

## 8. REST API and MCP tools

### 8.1 REST

The path guard gives GET → viewer and writes → operator, which is the same level as starting a run (`POST /api/runs`).

```
GET    /api/projects/{id}/backlogs                         -> [{id, title, state, counts, cost, rev, created_at, updated_at}]
POST   /api/projects/{id}/backlogs                         {id?, title, settings?, brief?} -> Backlog (201)
GET    /api/projects/{id}/backlogs/{b}                     -> Backlog (+ derived: ready/blocked_by per item)
PATCH  /api/projects/{id}/backlogs/{b}                     {title?, brief?, settings?, state?: active|paused|stopped, expected_rev?}
DELETE /api/projects/{id}/backlogs/{b}                     refused unless stopped/done with nothing running
POST   /api/projects/{id}/backlogs/{b}/items               {items: [ItemInput], expected_rev?} -> {rev, items}
PATCH  /api/projects/{id}/backlogs/{b}/items/{item}        {fields..., deps?, expected_rev?}
DELETE /api/projects/{id}/backlogs/{b}/items/{item}?force=
POST   /api/projects/{id}/backlogs/{b}/items/{item}/{cancel|retry|skip|merge}
POST   /api/projects/{id}/backlogs/{b}/reorder             {order: [item ids], expected_rev?}
GET    /api/projects/{id}/backlogs/{b}/events              SSE: snapshot, then changes (support::snapshot_stream)
GET    /api/projects/{id}/backlogs/{b}/log?limit=          the audit log
```

- **Errors:** 400 for validation (unknown pipeline/worker, a template error, a cycle); 404; 409 for `rev` mismatches, illegal states and limits.
- **Archived projects:** they refuse writes (409). Archiving a project with an active backlog is refused, like with active runs (`check_can_archive`).
- **Tests:** every route gets `tests/route_policy.rs` rows.

### 8.2 MCP

**Prime** (`BacklogTools` ToolSet on its project). There are few tools; each one batches:

| tool | args |
|---|---|
| `backlog_create` | `id?, title, brief?, settings?` |
| `backlog_get` | `id?` (default `main`), `detail?: summary\|full`. Compact by default: counts, running/ready/blocked/waiting items with one line each, cost, last 5 ledger lines. |
| `backlog_add` | `id?, items: [{id?, title, pipeline?/arguments? \| worker?/prompt?, place?, deps?, lane?, priority?, on_failure?, merge?, success_when?, max_attempts?}], position?: end\|top\|after:<item>` |
| `backlog_edit` | `id?, item, ...fields, deps?: {set\|add\|remove}` |
| `backlog_item` | `id?, item, action: cancel\|retry\|skip\|merge\|remove, force?` |
| `backlog_control` | `id?, state?: pause\|resume\|stop, settings?, brief?, reorder?: [ids]` |

**Other surfaces:**

- **Overseer** (`/mcp/overseer`): `backlog_get` and `backlog_control` with a `project` argument. That is enough to see all backlogs and pause them, e.g. when the machine is busy.
- **Workers in an inner run** (`/mcp-human`): only `backlog_note` (section 7).
- **Tests:** `tests/mcp_surfaces.rs` gets the rows.

**Every mutating tool returns the new `rev` and a one-line result per item**, so Prime can chain calls without re-reading.

## 9. Events and notifications

**Event bus** (`docs/events.md`, new source kind `backlog`, `source.id` = `<backlog>`, actor system or the mutating user/agent):

| type | data |
|---|---|
| `backlog.item.started` | `backlog, item, title, attempt, run_id, worktree` |
| `backlog.item.succeeded` / `.failed` / `.cancelled` / `.skipped` | the above + `summary` (≤ 1 KB), `error`, `cost_usd` |
| `backlog.item.waiting` | `backlog, item, question_id, reason: failure\|merge` |
| `backlog.paused` / `backlog.resumed` / `backlog.idle` / `backlog.done` | `backlog, reason, counts, cost_usd` |

- **Loop guard:** item runs started by a backlog carry a `cause` only if the backlog mutation that created the item came from a trigger-started turn. The loop guard therefore keeps working, and a trigger on `backlog.item.failed` → "message Prime" is a normal trigger.
- **Not emitted:** plain edits emit nothing; the SSE stream and the audit log show them.

**Prime notifications** (`settings.notify`): the `BacklogManager` calls `ChatManager::notify_prime` with **one coalesced `[forge]` message per backlog per 30 s**, e.g.:

> backlog main: #auth-api succeeded (summary: …), #ui-login failed: tests red (attempt 2/2, asking the user) — 2 running, 4 queued, $3.10 spent.

- `Failures` sends only failures, waits and pauses; `None` sends nothing.
- `backlog.done`/`backlog.idle` is always reported (unless `None`).
- These replace the per-run reports Prime would get for `origin: prime` runs (6.1), so a 30-item backlog sends a handful of messages, not 30.

**Prime's prompt:** one line per open backlog goes into "## This project", e.g. `- backlog \`main\`: active, 2 running, 5 queued, 1 waiting for you, $4.20 of $20`. The text is ≤ 200 chars per backlog, and the details come from `backlog_get`. It arrives through the `set_project_context` hook (section 4, Layering); `chat` doesn't import `backlog`. `BacklogManager` answers it from its in-memory state.

## 10. Cost, concurrency and machine load

- **Concurrency:** `max_concurrency` and the per-lane limits count the backlog's own running items. Inner runs still queue on the global `agent_slots`/`task_slots`, so `--max-agents` stays the machine-wide cap. Setting `max_concurrency` above `--max-agents` is allowed with a warning in the response.
- **`yield_to_interactive` (default on):** the planner starts a new item only while the agent semaphore has free permits. `agent_slots` is private to the engine's `Inner`, so step 11 adds a read-only accessor `Engine::free_agent_slots() -> usize` (`available_permits()`). A user's or Prime's own runs started meanwhile aren't stuck behind a queue of backlog items. Running items are never preempted.
- **Disk:** `max_worktrees` caps unmerged backlog-created worktrees. Items that need a new worktree wait (`Blocked: worktree limit`) until one is merged or removed, because each worktree can carry a build folder of several GB (`worktree_cleanup`).
- **Budget:** `budget_usd` compares with the sum of the attempts' `cost_usd`, updated as executions report cost. When crossed: `PauseBacklog("budget")`, a notice, and the `backlog.paused` event. Running items finish; nothing new starts until the budget is raised.
- **Self-deploy:** `deploy_forge`'s guard (`deploy.rs`) already refuses while runs are active. It additionally reports active backlogs. Prime should `backlog_control(pause)` first; after the restart the backlog resumes as in section 5.3.
- **CPU sensing:** none. Machine load is controlled through the slots and limits above (section 15).

## 11. UI

**Project panel:** a "Backlogs" section (`components/project/BacklogsSection.tsx`). Each backlog is one row: title, state chip, a progress bar (done/running/queued/waiting), cost, and a link to the view.

**Backlog view** (`#/projects/<id>/backlogs/<b>`, `pages/BacklogView.tsx`, with the shared `SurfaceHeader`):

- **Header:** state, Pause/Resume/Stop (operators), concurrency `2/3`, cost `$4.20 / $20`, the brief (expandable, editable), settings.
- **List tab (default):** items grouped by status (Running, Waiting for you, Ready, Blocked, Queued, Done, Failed/Skipped), each row:
  - title, lane chip, deps ("after #a, #b"), attempt `2/3`;
  - the run link (live status of the inner run), worktree chip (ahead/dirty from `list_worktrees`);
  - the summary line.

  Operators can:
  - drag queued rows to reorder;
  - edit an item inline (side drawer: work, place, deps picker, policies);
  - use row actions: cancel / retry / skip / merge / remove.

  "+ Add item" opens the same drawer.
- **Graph tab:** items as nodes, deps and wires as edges, optionally lanes as horizontal bands. It is rendered with the existing `graph/FlowGraph.tsx` + `graph/layout.ts` from a small converter (`util/backlogGraph.ts`), with status colours as in the run view. Clicking a node opens the drawer; operators drag from node to node to add a dependency (cycles are refused by the server).
- **Ledger tab:** the ledger and the audit log, newest first.
- **Live updates:** the SSE stream, applied with a reducer (`util/backlogReducer.ts`, tested like `runReducer`).
- **Mobile:** the list tab only, with the graph behind a toggle; the drawer is full-screen.

**Run view:** inner runs show a crumb "backlog main / #auth-api (attempt 2)" linking back.

## 12. Security and permissions

- **Writes:** need operator (REST) or Prime/overseer (MCP). Workers can only append notes for their own item.
- **No secrets:** `brief`, prompts and arguments are stored in project data that viewers can read, like pipelines and chat. The tool and field docs say "no secrets"; `knowledge/guard.rs` `check_text` runs on brief, prompt and summary input, the same guard as notes.
- **Rendering stays in the inner run.** Templates render only the backlog scope (section 7). Inner runs then apply their own rules: workspace, worktree env, worker permissions. A backlog can't do anything a `start_run` by the same actor couldn't.

## 13. Implementation plan (dev-loop-sized steps)

Each step ends with `cargo test --workspace` (and the UI checks for UI steps) green.

1. **Model, store, pure planner:**
   - `backlog/{model, store, sched}.rs`: types, JSON persistence and the audit log, `plan(&Backlog, &Env) -> Vec<Effect>` for deps (explicit), `DepFail`, priority/position order, lanes, `max_concurrency`, **one running item per checkout across backlogs** (`Env.busy_checkouts`), cycle detection;
   - unit tests in the `sched.rs` style (a table of states → expected effects);
   - layering rows: `engine`, `worker_runs`, `chat` may not import `backlog`; `backlog` may not import `overseer`/`triggers`.
2. **Driver, start and finish:**
   - `BacklogManager`/`BacklogDriver`: commands channel, subscribe-before-start, `GlobalEvent::Run` following with the run-id map recorded before the next event, `Start` via `start_run` / engine-side `worker_runs::start_worker_run_with_outputs` with `RunOrigin::Backlog`;
   - **reconciliation** (on lag, after load, every 60 s, after a terminal start) with idempotent terminal handling;
   - success/`success_when` (incl. the `outputs.done` default), outputs, summary, ledger;
   - restart recovery (5.3);
   - engine tests with task-node pipelines (no agents), including the lagged-receiver, planning-failure and duplicate-event tests of 5.1a.
3. **Mutations:** append/edit/remove/reorder/deps/cancel/retry/skip/pause/resume/stop with `rev`, the rules of 5.2, and tests for every rule, including edit-while-running.
4. **Worktrees and merge:**
   - `NewWorktree` with the `<backlog>-<item>` default name, adoption only with the `backlog/<id>` label, refusal otherwise;
   - `max_worktrees`, the merge policies, `MergeConflict`;
   - tests against a temp git repo, like `tests/worktrees.rs`, including the unlabelled-worktree refusal.
5. **Failure policies and ask:** Retry/Skip/Stop/Ask, `AskerKind::Backlog` (`backlog:<id>/<item>`) with question observer wiring, the UI rendering of that asker, and `last_error`.
6. **Context:** brief, context injection (`context_input`), template scope with implicit deps, `backlog_note` on `/mcp-human`.
7. **REST + SSE + events:** routes, `route_policy` rows, `backlog.*` events, `docs/events.md`, `docs/projects-api.md`.
8. **MCP + Prime:**
   - `BacklogTools` (Prime, overseer subset), `mcp_surfaces` rows;
   - coalesced notifications via `ChatManager::notify_prime`, and the line in "## This project" via the new `ChatManager::set_project_context` hook, wired by the server;
   - a `prime_prompt.md` section ("Backlogs: when to use one, how to write items, success_when for dev-loop").
9. **UI list:** types, client, `BacklogsSection`, `BacklogView` list and drawer, reducer + tests.
10. **UI graph:** graph tab, drag-to-depend, ledger and audit tabs, run-view crumb.
11. **Limits:** `budget_usd`, `yield_to_interactive` with the new `Engine::free_agent_slots()`, the self-deploy guard report, the archive guard.

Steps 1-8 give a working backlog driven by Prime through MCP; 9-11 add the UI and the limits.

## 14. Example (what Prime would do)

```
backlog_create(title: "Login rework", brief: "Goal: …; constraints: …", settings: {max_concurrency: 2, merge: "on_success"})
backlog_add(items: [
  {id: "design",  worker: "designer", prompt: "Design the login rework; write docs/design/login.md", outputs: [{name: summary}, {name: doc_path}]},
  {id: "api",     pipeline: "dev-loop", arguments: {task: "Implement the API per {{ items.design.outputs.doc_path }}"},
                  place: {new_worktree: {worker: "coder"}}, success_when: "outputs.done", lane: "backend"},
  {id: "ui",      pipeline: "dev-loop", arguments: {task: "Implement the UI per {{ items.design.outputs.doc_path }}"},
                  place: {new_worktree: {worker: "coder"}}, success_when: "outputs.done", deps: ["api"], lane: "frontend"},
])
```

- `api` and `ui` depend on `design` implicitly; `ui` also explicitly depends on `api`.
- Later, Prime appends `{id: "docs", …, deps: ["ui"]}` while `api` runs; the backlog picks it up without a restart.

## 15. What NOT to build

- **No `subrun` node kind, no dynamic nodes in pipelines, no resumable runs:** section 3. Resumable runs would be good in general but are their own project.
- **No nested backlogs, no backlogs spanning projects.** The overseer only observes and pauses.
- **No automatic decomposition of a goal into items by Forge.** Prime writes the items; that's its job.
- **No CPU or memory load sensing.** Slots, limits and `yield_to_interactive` are the controls.
- **No editing of a running inner run's pipeline,** and no preemption of running items.
- **No scheduling by time** (deadlines, start-at). A trigger can append items on a schedule.
- **No event per edit;** the audit log and SSE cover edits.

## 16. Open questions

Both are for the user.

1. **Default merge policy:** `Ask` (proposed: safe, but every worktree item needs a click) or `OnSuccess` (fully automatic, but merges reviewer-approved, green work without a human look)? Prime can set either per backlog; the question is the default. *Design review recommendation: `Ask`.*
2. **Write permission:** operator (proposed; equal to starting runs) or `prime_role`? A backlog can spend a lot unattended; `prime_role` (default admin) would match who may drive Prime. *Design review recommendation: operator, since operators can already start runs of the same cost.*

## Changelog

**Round 2** (design review 1):

1. **Missed run ends** (section 5.1a):
   - subscribe before starting, and record the run-id map before the next event is handled;
   - reconciliation from the run registry on lag, after load, every 60 s and after a terminal start;
   - idempotent terminal handling, with tests.
2. **Layering** (section 4):
   - `backlog` may import `engine`, `worker_runs` and `chat`, and none of them may import it (`tests/layering.rs` rows);
   - Prime's prompt line comes through a `ChatManager::set_project_context` hook;
   - notices use `notify_prime`;
   - worker items use the engine-side `worker_runs::start_worker_run_with_outputs`.
3. **Checkouts and worktree names:**
   - at most one running item per checkout across all backlogs of the project, with by-hand runs not seen (accepted, section 5.2);
   - `NewWorktree` defaults to `<backlog>-<item>`, adopts only worktrees labelled `backlog/<id>` and refuses others (section 6.1).

Nits:
- `Engine::free_agent_slots()` (section 10, step 11).
- `AskerKind::Backlog` shown as `backlog:<id>/<item>` in the project's question dialog (section 6.4).
- `success_when` defaults to `outputs.done` when the pipeline declares a boolean `done` output (section 6.2).
