# Sub-pipelines and the built-in `feature` pipeline

Status: design, round 2 (addresses design review 1; changelog at the end). Grounded in `main` at 4fa8dea, with the in-flight dev-loop split (worktree `coder/devloop-split`) taken into account. Two parts:

1. A node kind that runs another pipeline by reference.
2. A built-in `feature` pipeline built with it (design-loop, then dev-loop).

## 1. What exists and constrains the design

| fact | where | consequence |
|---|---|---|
| Node kinds are `task`, `agent`, `if`, `any` and `component`. A component must be a single task/agent/if/any: `resolve_node` refuses a graph ("component `x` is a graph; only task/agent/if/any components can be used as nodes"). | `forge-pipeline/src/spec.rs` `NodeSpec`, `NodeImplRef`; `graph.rs` `resolve_node` | There is no nesting today. The new kind is a new `NodeImplRef` variant, resolved next to components. |
| `ComponentLibrary::get` already returns **pipelines** as well as components (the engine's `FileLibrary` chains `component_entries` and `pipeline_entries`), with project pipelines first and built-ins last. | `forge-pipeline/src/library.rs`, `forge-engine/src/library.rs` | Resolution needs no new lookup. Project copies shadow built-ins, as everywhere. |
| A run's graph is fixed at start: `Sched::build` resolves every node once (`Arc<ResolvedNode>`), and the run persists its `spec` and `graph` view. | `engine/sched.rs`, `model.rs` `Run` | Resolving a referenced pipeline at `build` time snapshots it for the whole run. |
| `exec_node` runs every activation with its own cancel token (a child of the run's token), retries `rn.retries` times, applies `timeout_secs`, and dispatches on `NodeImpl` in `run_impl`. Superseding an `any` round cancels that token. | `engine/drive.rs` | A sub-pipeline executor plugs into `run_impl` and gets cancellation, retries, timeouts and superseding for free. Its job is to propagate them to the inner work. |
| Runs don't survive restarts (`load_existing_runs` marks them failed). Run ends reach watchers through the broadcast `GlobalEvent::Run`; a lagged receiver loses messages. | `engine/mod.rs`, `chat/watchers.rs` | Either way of nesting is interrupted by a restart. Following a child run needs a reconciliation fallback (the lesson from `docs/design/backlog.md`). |
| `check_run_preconditions` guards `investigate`/`consolidate`/`self-improve(scope: all)` **by pipeline name**, and inline YAML runs skip it. | `knowledge/mod.rs`, `engine/mod.rs` `plan_run` | A child run must be started *by name*, or embedding would bypass the guards (section 4.2). |
| `ExecKind::Pipeline` already names the run's root execution. | `model.rs` `ExecKind` | The new execution kind needs another name: `subpipeline`. |
| UI: `FlowGraph` handles node click and select only. `PipelineGraphView` (definition) is shown in a modal (`components/project/GraphsSection.tsx` `PipelineModal`) and on New Run. `RunView` has `?focus=<node>&exec=`; `RunCrumb` renders "Project › Runs › …". | `ui/src/graph/*`, `ui/src/pages/RunView.tsx`, `ui/src/components/RunCrumb.tsx` | Pipeline definitions have no route yet; one is needed for "open the inner pipeline" (section 7.2). |
| design-loop outputs `design` (text), `approved`, `review`, `rounds`, `page`. The dev-loop split adds a `build_command` input and a `build` output, next to `task` and `test_command` / `done`, `rounds`, `review`, `tests`. | `crates/forge-engine/src/pipelines/*.yaml`, worktree `coder/devloop-split` | `feature` uses only the long-standing parts of these interfaces (dev-loop: `task`, `test_command` / `done`, `rounds`, `review`), never the loops' internals. It is therefore independent of the split and of how it restructures dev-loop's graph (section 6). |

## 2. Decision: a child run per activation, not an inlined graph

| | **Child run** (chosen) | Inlined graph |
|---|---|---|
| Model | The node starts an ordinary run of the referenced pipeline, linked to the parent execution, and waits for it. | `Sched::build` copies the inner nodes into the parent graph under prefixed ids (`dev/code`, `dev/review`) and rewires `pipeline.<input>` / `output_values`. |
| Loops and superseding | The inner pipeline's `any` loops run in their own `Sched` with their own waves. If the outer node is superseded, its token cancels the whole child run. | Inner `any` nodes would have to live inside the outer waves: stamps across nested loops, an outer round superseding a partial inner loop. That is new semantics in the most delicate code. |
| Run state, logs, questions, cost | Reused unchanged: the child is a normal run in the run list, with its own logs, questions, cost and run view. | The parent's executions grow by every inner node; questions and logs mix; the run view needs grouping. |
| "Open the inner pipeline" in the UI | Open the child run: an existing page. | Needs a collapsed and expanded view of one run's graph. |
| Retries | `retries: n` starts a new child run per attempt; earlier attempts stay inspectable. | Re-running an inlined subgraph needs resetting its node state. |
| Cost | A new executor (~300 lines) plus model fields; scheduler untouched. | Changes in `Sched::build`, wires, outputs and the run graph view. |
| Downside | One more run per activation in the run list (grouped under the parent in the UI, section 7.3). Two run snapshots to look at. | – |

**Chosen: child runs.** The scheduler stays as it is, and every existing tool (run view, logs, questions, cancel, cost, insights) works on the inner pipeline unchanged.

## 3. Spec syntax and resolution

### 3.1 YAML

```yaml
nodes:
  dev:
    pipeline: dev-loop                 # a reference: project copy, else shared (pin or latest), else library, else built-in
    inputs:                            # the inner pipeline's inputs (`arguments:` is an alias, as for components)
      task: compose.task
      test_command: pipeline.test_command
      enabled: go.value                # the usual skip input
    retries: 0                         # each attempt = a new child run
    timeout_secs: 14400
    display_name: implement
```

- `pipeline:` is mutually exclusive with `task`/`agent`/`if`/`any`/`component`; `NodeSpec::implementation` gets `NodeImplRef::Pipeline(&str)`.
- A `component:` that names a graph keeps failing, now with "`x` is a pipeline: use `pipeline: x`".
- **No `outputs:` on the node.** The outputs come from the inner pipeline (3.2), as for components.
- **Unset inputs fall back to the inner default.** An input is **left out** of the child's `arguments`, so the inner pipeline's own default applies, when:
  - its value is `null`, whether a literal `null` or a wired value that is `null`;
  - **or** it is optional (`required: false`), the node gives no `default` for it, and its source is skipped or missing.

  An explicit value, **including `""`**, always wins. Without this rule, a wrapper that declares `test_command` with default `""` and wires it through would always replace the inner pipeline's default, e.g. a project's own dev-loop copy with a long project-specific test command. The pattern for pass-through inputs is an optional outer input with no default, wired as `{from: pipeline.<input>, required: false}`.
- **No templates on the node.** Inputs are wires or literals. Text that must be composed from several values is built by a small task (see `feature`, section 6). Section 9 explains why templated inputs aren't added.

### 3.2 Resolution (`forge-pipeline`)

- **New `NodeKind::Pipeline`** (serde `pipeline`) and `NodeImpl::Pipeline { name: String, spec: Box<ComponentSpec> }`. The **resolved inner spec is part of the resolved node**, so the parent run uses one snapshot of the **directly referenced** pipelines for its whole life.
  - **The snapshot is one level deep.** The snapshot's own `pipeline:` nodes aren't resolved by the parent. Each child resolves them again when it starts (its own `Sched::build`), against the library at that moment.
  - A project copy can therefore change between validation, the parent's start and a child's start. That is why section 4.2 adds a runtime cycle and depth guard on top of validation.
- **Which copy is used.** `pipeline: <ref>` resolves like every pipeline reference, in the **running project's view**, wherever the referencing pipeline came from: **the project's own copy first**, then the shared library (the project's pin, else the latest version), then the configured library, then the built-ins; `shared/x@2`, `builtin/x` or `project/x` name one copy exactly ([pipeline-library.md](pipeline-library.md) 2.2). That is intended: it makes a project's own dev-loop apply inside `feature` too (project-specific commands now belong in the project's `toolchain` settings instead of a copy). It has a consequence for built-ins (section 6): **a built-in that references another pipeline by name should wire only long-standing inputs and read only long-standing outputs**, because it is validated against whatever copy the project has.
- **Inputs** are checked against the inner pipeline's `inputs` with the component rules (`resolve_node`'s component branch):
  - unknown input → error;
  - missing required input (no default, not optional) → error;
  - types come from the inner `InputSpec`;
  - `enabled` is always allowed.
- **Outputs:**
  - **declared** = the inner pipeline's `output_values` names, typed by its `outputs:` list when it declares one, otherwise `any`;
  - **builtins** = `run_id` (string, the child run of this activation), `status` (string, the child's final status), `cost_usd` (number, the child's total agent cost) and `enabled`;
  - `run_id`, `status` and `cost_usd` are reserved and can't be inner output names; validation says so.
- **`graph_view`:** `GraphNode` gains `pipeline: Option<String>`, the referenced name, so the UI can render and open it. `config` carries the inner pipeline's description and input and output lists.

### 3.3 Validation and cycles

`validate_component` gets, for pipeline nodes:

1. The referenced pipeline must exist and have a graph body.
2. **The inner pipeline is validated too.** Its blocking diagnostics are reported on the node as "pipeline `dev-loop` (node `dev`) is invalid: …".
   - **Contract errors name the copy that was used,** so the user knows whether to fix their project copy or the built-in, e.g. "pipeline `dev-loop` (project copy) has no input `build_command`" or "output `rounds` of pipeline `dev-loop` (built-in) doesn't exist (read by `output_values.dev_rounds`)".
   - The copy label is `project copy`, `shared vN`, `library` or `built-in`. `FileLibrary` knows where each entry came from, so `ComponentLibrary` gains a defaulted `origin(name) -> Option<&str>`.
3. **Cycle detection:** a DFS over pipeline references with a stack of **canonical ids** (`ComponentLibrary::canonical`; `validate_component_as` seeds the root with its own id). A pipeline that reaches itself is an error showing the path, e.g. "pipeline cycle: project/dev-loop → project/dev-loop"; a project copy that embeds `builtin/dev-loop` is not a cycle.
4. **Depth limit:** nesting deeper than **4** levels is an error, against runaway composition and to bound the UI crumb.
5. **Refused targets:**
   - `self-improve` (any spelling: `builtin/self-improve`, `self-improve@1`) with `scope` wired to anything but the literal `project`, because `scope: all` must stay a project-less, prime-role run (`docs/design/self-improvement.md` 5.1);
   - pipelines whose preconditions can't be checked statically are fine; they are checked again at start (4.2).

Validation resolves against the library at validation time. The run resolves again at start (`Sched::build`) and the child run at its own start. Section 4.2 adds a runtime cycle and depth check, because a project copy can change between validation and start.

## 4. Run model

### 4.1 Linking

```rust
// model.rs
pub struct RunParent { pub run_id: String, pub exec_id: String, pub depth: u8, pub chain: Vec<String> /* canonical ids (project/x, shared/x@3, builtin/x), outermost first; older runs: bare names */ }
pub struct Run      { ..., pub parent: Option<RunParent> }           // also on RunSummary
pub enum  ExecKind  { ..., Subpipeline }                             // serde "subpipeline"
pub struct SubRunInfo {                                              // Execution.subrun, like agent/task
    pub run_id: String, pub pipeline: String, pub status: RunStatus,
    pub active: Vec<String>,        // names of the child's running nodes (≤ 5), e.g. ["review#2", "tests#2"]
    pub awaiting_human: bool,       // any child execution waits for a human
    pub cost_usd: f64,
    pub attempts: Vec<String>,      // child run ids of earlier attempts (retries)
}
pub enum RunOrigin { ..., Subpipeline }                              // additive
```

All fields are additive and optional on the wire.

### 4.2 Starting the child

`run_impl` gets an arm `NodeImpl::Pipeline { name, spec } => run_subpipeline(...)` (`engine/subpipeline.rs`). `RunCtx` gains `children: Arc<dyn ChildRuns>`, implemented by the engine over a `Weak<Inner>`, so the engine module starts runs without a reference cycle. It exposes `start(req) -> Run`, `subscribe(run_id)`, `status(run_id)`, `cancel(run_id, reason)` and `set_paused(run_id, bool)`.

1. **The request:** `StartRunRequest { pipeline: Some(name), arguments: <the node's inputs, minus the unset ones (section 3.1)>, project: parent.project, worktree: parent.worktree, workspace: parent.workspace (project-less runs), created_by: parent.created_by, origin: Subpipeline, trigger: parent.trigger, label: "<parent label or pipeline> › <node display name>" }`, plus two new server-never-sets fields: `resolved: Some(spec)` (the snapshot) and `parent: Some(RunParent)`.
2. **`plan_run`** treats `resolved` as the spec but keeps `pipeline_name = name`, so:
   - **preconditions run by name** (`check_run_preconditions`: investigate/consolidate need an investigator; `self-improve` with `scope: all` is refused for any run with a parent);
   - arguments are coerced to the inner input types as for any run;
   - the worktree and `worktree_env` resolve as for the parent.
3. **Runtime guard:** `plan_run` refuses a child whose `parent.chain` already contains its **canonical id** or whose `depth > 4`. The parent hands the id of its snapshot over as `resolved_source` (never set by the server); the child records it as `pipeline_source` and the parent pushes its own `pipeline_source` into the chain, so `project/x` and plain `x` are one pipeline. Chain entries without `/` (runs from before canonical ids) are compared by base name. Validation alone isn't enough, because the snapshot is one level deep (section 3.2): a grandchild is resolved only when its parent child starts, after a project copy may have changed.
4. **No slot is held.** The sub-pipeline execution acquires neither an agent nor a task slot; only the child's own nodes do. Otherwise a parent holding a slot while its child waits for one could deadlock under `--max-agents 1`.
5. **Workers:** child nodes take the (role, worktree) locks themselves. A role has one worker per place, so the `coder` role's worker in that worktree is shared by the parent's and the child's nodes, with one memory. That is intended: in `feature`, design-loop's designer and dev-loop's coder each keep their worker's context for the worktree across the whole feature.

### 4.3 Following the child (status and outputs)

- **Subscribe before start** (`children.subscribe` on `GlobalEvent`), then start and record the child id in `Execution.subrun` before handling events. A very fast child can't end unseen.
- **Mirroring:** on child events the executor updates `subrun` (status, `active`, `awaiting_human`, `cost_usd`), throttled to one update per second. The parent execution's own `awaiting_human` mirrors `subrun.awaiting_human`, so the parent graph shows "waiting for you" on the node.
- **Reconciliation:** on `RecvError::Lagged` and every 30 s, the executor reads the child's status from the registry, so a lost terminal event can't hang the node.
- **Outcome when the child ends:**

  | child status | node outcome | node outputs |
  |---|---|---|
  | `succeeded` | succeeded | the child's `outputs` (its `output_values`) plus `run_id`, `status`, `cost_usd` |
  | `failed` | failed, error "sub-pipeline `dev-loop` failed: <child error>" (retried if `retries` allows) | – |
  | `cancelled` | cancelled | – |

  Inner outputs that were skipped arrive as `null`, as for a run's own outputs (`Sched::outputs`).

### 4.4 Cancellation, superseding, timeouts, pause, retries

| parent event | effect on the child |
|---|---|
| the attempt's cancel token fires: run cancelled, execution cancelled, **superseded** by a newer `any` round, or `timeout_secs` | `children.cancel(child, reason)`, with the reason logged on the child's root ("cancelled: parent `feature` node `dev` was superseded by round 3", "… timed out after 4h", "… cancelled by <user>"). The node waits for the child to report terminal (bounded by 30 s), then returns. |
| parent paused / resumed | `RunRegistry` propagates pause to the active children of the run (children are found through a `parent_run → children` index in the registry), recursively. A child started while the parent is paused starts paused. |
| `retries: n` and the child failed | a **new** child run for the next attempt (the label gets "(attempt 2)"); the earlier run id moves to `subrun.attempts` |
| child cancelled or paused directly by a user | cancelled → the node is cancelled (the parent continues by its own graph semantics); paused → the parent node simply keeps waiting |
| server restart | both runs are marked interrupted by `load_existing_runs`; nothing special |

### 4.5 Events, notifications and cost

- **Bus events:** child runs (`origin: subpipeline`) emit **no** `run.finished/failed/cancelled` on the bus. Their parent emits its own, so existing triggers like "run failed → tell Prime" don't fire twice. The child's `run_id` is in the parent node's outputs and in `SubRunInfo` for anyone who needs it.
- **Prime reports:** Prime gets no separate report, because Prime's `[forge]` run reports fire only for `origin: prime` runs. The project chat's progress lines (`chat/progress.rs`) show the parent node as "dev (dev-loop): review#2, tests#2".
- **Cost:** the parent execution has no `AgentInfo`; the cost lives in the child's agent executions. Cost aggregations (`activity.rs`, `insights/`), which sum `AgentInfo.cost_usd`, therefore don't double-count. `cost_usd` on the node is an output value only. The parent run's displayed total adds its children's totals (UI, section 7.3).
- **Backlog items** may use a pipeline with sub-pipelines unchanged. The backlog follows the outer run.

## 5. How it appears in run state

- **Parent run:** one execution per activation of `dev`, `kind: subpipeline`, with `subrun` filled in, inputs and outputs as usual.
- **Child run:** a full run with `parent {run_id, exec_id, depth, chain}`, `origin: subpipeline`, the label "<parent> › <node>", and the same project and worktree.
- **REST:**
  - `GET /api/runs` returns child runs with `parent` set. The new query parameter `top_level=true` (the UI's default) hides them.
  - `GET /api/runs/{id}` returns `children: [RunSummary]` (direct children).
- **MCP:**
  - `get_run` on a parent shows each sub-pipeline node as "dev → sub-run <child id> (dev-loop, running: review#2)" and lists the parent's sub-runs.
  - `list_runs` gains `top_level`, **default `true`** like the UI, so Prime's run list doesn't fill up with child dev-loops. `top_level: false` lists every run. Each parent entry shows "N sub-runs". There are no new tools. The changed result shapes get updated rows in `tests/mcp_surfaces.rs`; the new query parameter gets a `route_policy.rs` row check (same route, same roles).

## 6. The built-in `feature` pipeline

Embedded next to `dev-loop` and `design-loop` (`crates/forge-engine/src/pipelines/feature.yaml`, `BUILTIN_PIPELINES`).

```yaml
name: feature
description: >
  Design first, then build: design-loop (designer + design reviewer until approved),
  optionally a human approval of the design, then dev-loop (coder, reviewer, build and
  tests until done) with the approved design as the task.
inputs:
  - { name: request, type: string, description: "The feature to design and build" }
  - { name: doc_path, type: string, description: "Where the designer writes the design doc (in the run's workspace/worktree)" }
  - { name: approve_design, type: boolean, default: false, description: "Ask a human to approve the design before building" }
  - { name: test_command, type: string, optional: true, description: "Overrides dev-loop's own test command; unset = dev-loop's default" }
outputs:                                                  # typed, so backlog's success_when default (outputs.done) applies
  - { name: done, type: boolean }
  - { name: doc_path, type: string }
  - { name: design_approved, type: boolean }
  - { name: human_approved, type: boolean, optional: true }
  - { name: design_rounds, type: integer }
  - { name: dev_rounds, type: integer, optional: true }
  - { name: review, type: string, optional: true }
nodes:
  design:
    pipeline: design-loop
    display_name: design
    inputs: { request: pipeline.request, doc_path: pipeline.doc_path }
  design_ok:                               # stop here unless the design reviewer approved
    display_name: "design approved?"
    if: { shell: bash, env: { A: "{{ inputs.approved }}" }, script: 'echo "$A" > "$FORGE_OUTPUT_PRIMARY"' }
    inputs: { approved: design.approved }
    outputs: [{ name: primary, type: boolean }]
  need_human:                              # primary = approve_design (only after an approved design)
    display_name: "human approval wanted?"
    if: { shell: bash, env: { H: "{{ inputs.h }}" }, script: 'echo "$H" > "$FORGE_OUTPUT_PRIMARY"' }
    inputs: { h: pipeline.approve_design, after: design_ok.primary }
    outputs: [{ name: primary, type: boolean }]
  approve:                                 # a small agent whose only job is a blocking ask_human
    display_name: "human approval"
    agent:
      model: haiku
      prompt: |
        Ask the user with the ask_human tool (blocking, options: approve, reject) whether the design in
        `{{ inputs.doc_path }}` may be implemented. Summary of the design review: {{ inputs.review }}
        Return approved (true only for "approve") and the user's comments.
    inputs: { doc_path: pipeline.doc_path, review: design.review, gate: need_human.primary }
    outputs: [{ name: approved, type: boolean }, { name: comments, type: string }]
  human_ok:
    display_name: "approved by human?"
    if: { shell: bash, env: { A: "{{ inputs.a }}" }, script: 'echo "$A" > "$FORGE_OUTPUT_PRIMARY"' }
    inputs: { a: approve.approved }
    outputs: [{ name: primary, type: boolean }]
  go:                                      # either path starts the build, at most once
    any: { max_activations: 1 }
    inputs: { auto: need_human.negative, human: human_ok.primary }
  compose:                                 # the dev-loop task, built from the request and the design doc
    display_name: "task for dev-loop"
    task:
      shell: bash
      stdin: |
        Implement the approved design in `{{ inputs.doc_path }}` (read it first; it is the spec).
        Original request:
        {{ inputs.request }}
        {{ inputs.comments }}
      script: 'cat > "$FORGE_OUTPUT_TASK"'
    inputs:
      doc_path: pipeline.doc_path
      request: pipeline.request
      comments: { from: approve.comments, required: false, default: "" }
      start: go.value
    outputs: [{ name: task, type: string }]
  dev:
    pipeline: dev-loop
    display_name: build
    inputs:
      task: compose.task
      test_command: { from: pipeline.test_command, required: false }   # unset -> left out -> dev-loop's own default
output_values:
  done: dev.done
  doc_path: pipeline.doc_path
  design_approved: design.approved
  human_approved: approve.approved
  design_rounds: design.rounds
  dev_rounds: dev.rounds
  review: dev.review
```

**Notes:**

- **The design travels as a file,** not as text in a wire. The designer writes `doc_path` in the run's workspace or worktree, and the dev-loop coder reads it. That avoids large prompt inputs (and Windows' 32 KB environment limit on env-passed text; `compose` uses `stdin`). `doc_path` is therefore a required input of `feature`.
- **Paths:**
  - **Design not approved** after the design loop's rounds: `design_ok` is negative, so everything downstream is skipped. `done` is `null` and `design_approved` is false; a backlog's `success_when` treats this as failure.
    *As built (step 7):* the built-in design-loop doesn't return `approved: false` after its last round; its `round` guard fails the child run. The `design` node then fails, `design_ok` and everything after it are skipped, and the `feature` run fails with nothing built (`done` and `design_approved` unset). The outcome for a backlog is the same. Wiring `round.exhausted` in design-loop would give the path above; that is a change to design-loop, not to `feature`.
  - **`approve_design: false`:** `need_human.negative` fires `go`.
  - **`approve_design: true`:** `approve` asks; approve → `human_ok.primary` fires `go`; reject → skipped, so `done` is `null`, `human_approved` is false, and the comments are in `approve`'s outputs.
- **The human approval** is an agent node because `ask_human` is an agent tool. It has no project role and uses `haiku`, so the cost is a few cents. Its question appears in the parent run's questions and in the project's question dialog like any run question. A dedicated `ask` node kind would avoid the agent but is out of scope (section 9).
- **Inputs pass through to dev-loop's defaults:** `test_command` is optional with no default and wired with `required: false`. When the user doesn't give one, it is left out of the child's arguments (section 3.1), so **dev-loop's own default** applies. In a project with its own dev-loop copy, that is the copy's project-specific test command. An explicit value, even `""` (which makes dev-loop's agent pick a command), wins.
- **The contract with dev-loop, and the dev-loop split:** `pipeline: dev-loop` resolves to the project's copy when there is one (section 3.2), so `feature` is validated against whatever dev-loop the project has. `feature` therefore wires only inputs **every dev-loop version has**: `task` and `test_command`. It reads only the outputs `done`, `rounds` and `review`.
  - It **doesn't wire `build_command`**, the input the in-flight split adds. Wiring it would make `feature` invalid ("unknown input") in every project whose dev-loop copy predates the split, this project included. dev-loop finds or defaults its build command itself.
  - `feature` is thereby independent of the split's internal graph (code, then review in parallel with build and tests) and of when it merges.
  - This is the general rule for built-ins that reference other pipelines (section 3.2). If a project copy breaks the contract (e.g. removes `test_command`), validation reports it on the node as "pipeline `dev-loop` (project copy) has no input `test_command`".
- **Worktree:** `feature` started in a worktree runs both children there. The design doc ends up in the same branch as the implementation, reviewed by dev-loop's reviewer as part of the diff. That is intended: the doc belongs to the feature.

## 7. UI

### 7.1 The node in a graph

- **`FlowGraph`** renders `kind: pipeline` nodes as a stacked card with the referenced name (`dev-loop`) under the display name, plus an "open" affordance (↗) in the corner. Ports are the inner inputs and outputs.
- **Double-click** a pipeline node opens the inner pipeline: the definition in definition views, the child run in the run view. **Touch devices** have no double-click, so the node inspector (`NodeInspector`) gets an **Open** button that does the same.
- **The run view** colours the node by `subrun.status`. The node shows `subrun.active` as a subtitle ("review#2 · tests#2") and a "waiting for you" badge when `awaiting_human`.

### 7.2 Opening the definition (editor view)

- **A new route** `#/projects/<id>/pipelines/<name>` (and `#/pipelines/<name>` for the global library): a `PipelinePage` with `SurfaceHeader`, the graph (`PipelineGraphView`), the YAML and diagnostics. It replaces the body of `PipelineModal`; the modal's "open" link goes to the page.
- **Double-click** on a pipeline node in a definition graph navigates to the inner pipeline's page with a trail: `#/projects/p/pipelines/dev-loop?via=feature`. Deeper levels append to `via=feature,…`.
- **The page's crumb** renders "Project › Pipelines › feature › dev-loop". Each segment is a link back, and the browser's back button works as well.
- **On New Run** (unsaved YAML preview), double-click opens the inner pipeline's page in a new tab, so the form isn't lost.

### 7.3 Opening the child run (run view)

- **Double-click** a sub-pipeline execution opens `#/runs/<child>`. For a node with several activations or attempts, it opens the selected activation's child; `?exec=` selects as today.
- **`RunCrumb`** walks `run.parent` (up to 4 levels, from the summaries the UI already loads): "Project › Runs › feature (run) › build (dev-loop)".
- **The back action** is the parent crumb, linking to `#/runs/<parent>?focus=<node>&exec=<exec>`, which focuses the node it came from.
- **Run list:** children are hidden by default (`top_level=true`). A parent row shows a "2 sub-runs" chip that expands an indented list. The parent's cost column adds its children's costs, marked "incl. sub-runs".
- **Components:** all new UI uses `SurfaceHeader` and the `components/ui` primitives.
- **Wording** follows CLAUDE.md's terminology:
  - "sub-pipeline" for the node and "sub-run" for its child run (inspector: "Sub-run: <id> · dev-loop · running review#2"; run list chip: "2 sub-runs"; crumb: "… › build (sub-run, dev-loop)");
  - "role" and "worker" where people appear (e.g. "waiting for worker `coder` in `coder/x`");
  - never "instance" in UI text or in `prime_prompt.md`.

## 8. Implementation plan (dev-loop-sized steps)

Each step ends with `cargo test --workspace` (and `npm test` + `npm run build` for UI steps) green.

1. **forge-pipeline: the node kind.**
   - `NodeSpec.pipeline`, `NodeImplRef::Pipeline`, `NodeKind::Pipeline`, `NodeImpl::Pipeline { name, spec }`;
   - inputs checked against the inner pipeline; outputs from `output_values`/`outputs` plus `run_id`, `status`, `cost_usd`;
   - `GraphNode.pipeline`; a clear error for `component:` naming a graph;
   - validation: nested validity, contract errors naming the copy used (`ComponentLibrary::origin`: project copy / library / built-in), the cycle DFS with path, depth ≤ 4, the `self-improve` scope refusal;
   - table tests in `validate.rs` and `graph.rs`.
2. **Engine model and start:**
   - `Run.parent`/`RunSummary.parent`, `RunOrigin::Subpipeline`, `ExecKind::Subpipeline`, `Execution.subrun`;
   - `StartRunRequest.resolved/parent` (never set by the server);
   - `plan_run` by name with the resolved spec (preconditions apply), runtime cycle and depth guard;
   - the registry's `parent → children` index;
   - tests: preconditions are enforced for children; a cycle created after validation is refused.
3. **Engine executor:** `engine/subpipeline.rs` with the `ChildRuns` handle on `RunCtx`:
   - subscribe-before-start, mirroring, reconciliation;
   - unset inputs left out of the child's arguments (section 3.1);
   - outcome mapping; cancel/supersede/timeout propagation with reasons; retries as new child runs; no slot held; pause propagation in `RunRegistry`;
   - no `run.*` bus events for child runs.
   
   Engine tests in `tests/pipelines.rs` with task-only inner pipelines:
   - success outputs, failure + retry;
   - cancel parent → child cancelled, an outer `any` supersede → child cancelled, pause propagation;
   - `--max-agents 1` no deadlock, a lagged-event reconciliation;
   - **defaults:** an unset outer value → the inner default is used; an explicit outer value (incl. `""`) wins; an optional input wired to a skipped source → the inner default.
4. **Server and MCP:**
   - `top_level` on `GET /api/runs` and `list_runs` (default `true` in both), `children` on `GET /api/runs/{id}`, `get_run` text for sub-pipeline nodes;
   - `route_policy.rs`/`mcp_surfaces.rs` rows;
   - docs: `docs/graph-model.md` (node kinds table, a sub-pipelines section), `docs/projects-api.md`.
5. **UI run view:** the pipeline node rendering and status, the inspector's Open button and child info, double-click → child run, the `RunCrumb` parent chain with back-to-focus, run list grouping and cost incl. sub-runs; tests for the crumb chain and grouping helpers.
6. **UI definition page:** the `#/projects/<id>/pipelines/<name>` and `#/pipelines/<name>` routes (`parseRoute` tests), `PipelinePage` replacing the `PipelineModal` body, double-click navigation with the `via` trail and crumb, New Run opening a new tab.
7. **The built-in `feature` pipeline:**
   - `feature.yaml`, wiring only dev-loop's `task` and `test_command` (optional pass-through);
   - validation tests against the built-in dev-loop **and** against a minimal project copy that has only `task` and `test_command`, like this project's;
   - an engine test with a fake runtime covering the three paths (not approved, auto, human approve/reject), and that an unset `test_command` reaches dev-loop's default;
   - a short paragraph in `prime_prompt.md` (when to use `feature` vs `dev-loop`; "role"/"worker" wording), README/ARCHITECTURE mentions.

Steps 1-4 deliver the mechanism over API and MCP; 5-6 add the UI; 7 depends on 1-3 only and can run in parallel with 5-6.

## 9. What NOT to build

- **No inlined graphs** (section 2), and no editing of a child run's graph from the parent.
- **No templated inputs on pipeline nodes.** They would add a second way to compose values beside tasks and agents, and would make wire-level type checks impossible. `feature` shows the task pattern.
- **No dedicated `ask` node kind** for human approval: the small `haiku` agent node does it today. It is worth its own design if more pipelines need gates.
- **No resumable sub-runs across restarts** (runs in general aren't resumable).
- **No cross-project sub-pipelines.** A child always runs in its parent's project, worktree and workspace.
- **No feedback loop from a rejected human approval back into design-loop** in v1. It would need a `feedback` input on design-loop; a later `feature` version can add it.
- **No bus events for child runs** (section 4.5).

## 10. Open questions

Both are for the user.

1. **Run list default.** Should child runs be hidden behind their parent (proposed), or listed flat with a "sub-run of" chip? Hiding keeps the list readable; listing flat makes long-running dev-loops visible at a glance. *Design review recommendation: hide them under their parent, with the "N sub-runs" chip.*
2. **`approve_design` default.** `false` (proposed: fully automatic, the design reviewer is the gate) or `true` (a human looks at every design before money goes into building it)? *Design review recommendation: keep `false`.*

## Changelog

**Round 2** (design review 1):

1. **Unset inputs fall back to the inner default** (sections 3.1 and 4.2). `null` values, and optional inputs with no node default whose source is skipped or missing, are left out of the child's arguments; an explicit value (incl. `""`) wins. `feature`'s `test_command` is an optional pass-through. Engine tests are added (step 3).
2. **Built-ins are validated against project copies** (sections 3.2, 3.3 and 6):
   - built-ins that reference pipelines wire only long-standing inputs and outputs;
   - `feature` no longer wires `build_command`;
   - contract errors name the copy used (project copy / library / built-in);
   - step 7 adds a test against a minimal project copy.

Nits:
- **The snapshot is one level deep** (section 3.2), which motivates the runtime guard (section 4.2).
- **MCP `list_runs` defaults to `top_level: true`** (section 5).
- **Terminology:** sub-pipeline and sub-run, role and worker, never "instance" (sections 4.2 and 7, step 7).
