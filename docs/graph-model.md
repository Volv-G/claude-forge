# Graph model v2

Pipelines are graphs of **nodes** connected by **wires**. Data moves along
wires from one exact output to one exact input. Loops are **cycles** that
rejoin through an `any` node. The old model (loop containers, `depends_on`,
`when`, and `{{ nodes.x.outputs.y }}` templates) no longer exists.

## 1. Ports and wires

* Every node has named **inputs** and named **outputs**.
* A wire goes from `<node>.<output>` to one input. After the output name it may
  have a JSON path: `.field`, `[0]`, `["key with spaces"]`
  (`review.result.items[0].name`). `pipeline.<name>` reads a pipeline input.
* Short form: `inputs: { task: pipeline.task }`. Long form:
  `{ from: <wire>, required: bool, default: <value> }`.
* Inputs are **required** by default. A `required: false` input gets `default`
  (or `null`) when its source is missing or skipped.
* A literal value can be given instead of a wire: any non-string YAML value, or
  `{ value: "text" }` for a string.
* Pipeline outputs (`output_values`) are wires too: `name: node.output.path`.
  They read the latest value of the wire (`null` if it was never produced or
  was skipped).
* Templates (prompts, scripts, `cwd`, `env`, ...) can only reference the node's
  **own inputs**: `{{ inputs.x }}`, with a JSON path into them
  (`{{ inputs.x.items[0] }}`), plus the helper functions (`default`, `tail`,
  `upper`, `json`, `len`, ...). `{{ outputs.<name> }}` (the file path a task
  writes an output to), `{{ run.* }}` and `{{ node.* }}` are available too.
  Templates cannot reference other nodes.
* Ordering comes **only** from wires. There is no `depends_on`. A pure ordering
  edge is `enabled: <node>.enabled`.

```yaml
name: example
inputs:
  - { name: task, type: string }
nodes:
  review:
    agent:
      role: reviewer
      prompt: "Review the change for: {{ inputs.task }}"
    inputs:
      task: pipeline.task
    outputs:
      - { name: approved, type: boolean }
      - { name: comments, type: string }
      - { name: extra, type: string, optional: true }
  approved:
    if:
      shell: bash
      script: |
        [ "{{ inputs.ok }}" = "true" ] && echo true > "$FORGE_OUTPUT_PRIMARY" || echo false > "$FORGE_OUTPUT_PRIMARY"
    inputs:
      ok: review.approved
    outputs:
      - { name: primary, type: boolean }
  fix:
    agent:
      role: coder
      prompt: "Address: {{ inputs.comments }}"
    inputs:
      enabled: approved.negative
      comments: review.comments
      notes: { from: review.extra, required: false, default: "" }
output_values:
  comments: review.comments
```

## 2. Enabled and skipping

* Every node has a special input `enabled` (true when unwired). A falsy value
  means the node is **skipped**.
* Every node has a special output `enabled`: `true` if it ran, `false` if it
  was skipped (or failed).
* **Skip propagation:** a node is skipped if any *required* input (including a
  wired `enabled`) is wired to a *skipped* output.
* A skipped node's outputs are all skipped, except `enabled = false`, which is
  a real value.
* Optional inputs wired to skipped outputs get their default.

## 3. Node kinds

All kinds share section 1 and 2 (`inputs`, `enabled`, `retries`,
`timeout_secs`, `display_name`, `description`).

| kind | config | outputs |
| --- | --- | --- |
| `task` | `shell`/`script` or `command`, `cwd`, `env`, `stdin`, `allow_failure` | declared (files), `stdout`, `stderr`, `exit_code` |
| `agent` | `prompt`, `role` (alias `worker`), `model`, `allowed_tools`, `permission_mode`, `cwd`, ... | declared (structured output), `result`, `session_id`, `cost_usd` |
| `component` | `component: <name>` + `arguments` (wires or literals; `inputs:` is an alias) | the component's outputs |
| `pipeline` | `pipeline: <name>` + `inputs` (wires or literals; `arguments:` is an alias) | the inner pipeline's `output_values`, `run_id`, `status`, `cost_usd` |
| `if` | a `task` body | declared, `negative`, plus the task builtins |
| `any` | `any: { max_activations: N, exempt: [inputs], max_exempt: M }` | `value`, `source`, `count`, `exhausted` |
| `human_review` | `human_review: { subject: change\|document, title, summary, document, content }` | `approved`, `feedback`, `given_up` (each only for its decision), `decision`, `comments`, `review_id` |

* **component:** a library component with a single `task`, `agent`, `if` or
  `any` implementation. Its declared inputs are the node's inputs; unwired
  inputs use the component's default (or fail validation if required).
* **pipeline** runs another pipeline (a graph) as a **sub-run**: each
  activation starts a child run. See [Sub-pipelines](#sub-pipelines).
* **if** is a script node. Its **first declared output is the primary output**.
  The engine adds an output `negative`.
  * Primary value truthy: declared outputs carry their values, `negative` is
    **skipped**.
  * Primary value falsy: all declared outputs are **skipped** and `negative`
    carries `true` (so `enabled: x.negative` works).
* **any** (`max_activations` required, >= 1) fires **each time** any input
  receives a fresh, non-skipped value. Outputs: `value` (that value), `source`
  (the input name), `count` (1, 2, ...: the iteration number for prompts).
  Skipped arrivals are ignored; if every input is skipped (nothing can arrive
  any more) the `any` node is skipped. **Guard:** one arrival beyond
  `max_activations` fails the run, unless the `exhausted` output is wired, in
  which case `exhausted` fires (value `true`) instead and the run continues.
  * **`exempt`** names inputs (a human's feedback) whose firings start a fresh
    budget: `max_activations` then caps the non-exempt firings *since the last
    exempt one*, and `max_exempt` (default 20, >= 1) caps the exempt firings
    over the whole run. `count` still goes up on every firing. An arrival on a
    non-exempt input beyond `max_activations`, or on an exempt input beyond
    `max_exempt`, is the guard case above. Without `exempt` nothing changes.
* **human_review** waits for a person (see
  [the human review design](design/human-review.md)): the run's change
  (`subject: change`, the workspace or worktree against its base) or a
  document (`subject: document`: `document` is a path in the workspace,
  `content` the text itself; one is required) is reviewed in VS Code or on the
  run page, or answered as a Forge question. `title` and `summary` are
  templates over the node's inputs. The input `policy` (`always`,
  `until_waived`, `never`, or `""` to inherit) is reserved; the other inputs
  only feed the templates.
  * `approved` (`true`) is present when the person approved (or the policy
    skipped the step), `feedback` (text for an agent) when they requested
    changes, `given_up` (`true`) when they gave up. Absent ones are
    **skipped**, like a negative `if`'s declared outputs, so `feedback` can be
    wired straight into an `any` loop and `approved` can gate what follows.
  * `decision` is always set: `approved`, `approved_forward`,
    `changes_requested`, `given_up` or `skipped`.
  * The node never times out: `retries`, `timeout_secs` and declared
    `outputs` are refused.
* **Validation:** every cycle must pass through at least one `any` node.

## 4. Loops are cycles

```
pipeline.task -> work(any) -> code -+-> review -> approved?(if) -neg-> fix_review --+
                  ^   ^             +-> test  -> green?(if)    -neg-> fix_tests -+ |
                  |   +----------------------------------------------------------+ |
                  +----------------------------------------------------------------+
       approved.primary + green.primary -> done?(if: both true) -> output_values
```

## 5. Execution semantics

1. **Activations.** A node can run many times; each run is an activation
   numbered from 1. Execution ids are `<node>#<n>` (e.g. `code#3`). Snapshots,
   events, logs, messages, cancel, pause, retries and timeouts work per
   activation. Nodes with a `role` resume the session of that role's worker (in the run's place) on every activation.
   A skipped node also gets an execution (status `skipped`). Statuses:
   `pending`, `running`, `succeeded`, `failed`, `skipped`, `cancelled` and
   `superseded` (see 5.6).
2. **Values stick.** Each output keeps its latest value (or "skipped"). Values
   from outside a cycle (e.g. `pipeline.task`) stay available to every
   activation without re-firing.
3. **Waves (provenance).** Every value carries a stamp: for each `any` node it
   descends from, that activation's `count`. A node's output stamp is the merge
   of its inputs' stamps. A value is **stale** when its stamp for some `any`
   node is older than that node's current count.
4. **Readiness.** A (non-`any`) node is ready when
   * every required input has a value;
   * at least one input is newer than what the node last consumed;
   * for every `any` node A, all inputs that carry a stamp for A carry the
     **same** count (never mixing iterations), and it is A's **current** count
     (stale values wait for the new round) and not older than what the node
     already consumed;
   * none of its direct upstream nodes is running **or about to act in the same
     round** (a node never runs ahead of an upstream that is about to run).
5. **Skipping.**
   * A node whose *required* input is wired to a skipped output (or whose
     `enabled` is falsy) is skipped **at once**, even if another required input
     is still missing or from another round, provided the skipping value belongs
     to the current round of every `any` node it descends from. If it comes from
     an older round, the node waits for the new round's value. The same skip is
     not recorded twice.
   * An `any` node is skipped only when no input can deliver any more: every
     input is skipped **and** nothing upstream of it is running or about to
     act. It is never skipped early while a producer is still running.
   * Termination: when nothing is ready or running, nodes that never ran and
     still wait for a required input that nobody produced are **skipped**
     (reason "inputs never arrived"); normal skip propagation then resolves
     everything downstream. So no node silently stays unresolved. A pipeline
     output wired to something that was never produced (or was skipped) is
     `null`. A node that did run earlier but is stuck on inputs that never
     line up again is left as it is.
6. **Stale arrivals and superseding** (the dev-loop rule: the coder never edits
   under a running build or tester).
   * An `any` node **drops** arrivals whose stamp for that same node is older
     than its current count: they do not fire it and do not use a
     `max_activations` slot.
   * When an `any` node fires, activations still **running** on an older count
     of it are cancelled (the process or agent is killed like a cancel) and end
     with status `superseded`; their outputs are discarded. Example: the review
     fails first, so `work` fires again; the build's in-flight run on the old
     version is superseded, and both arms then check the coder's next version.
7. **Determinism.** Scheduling does not depend on the order nodes are written
   in. Each round plans every node against one snapshot of the state, in a
   canonical order (topological order of the graph without feedback edges,
   ties by node id), then applies the steps in that order.
8. **The guard.** After an `any` guard trips (an arrival beyond
   `max_activations` and `exhausted` not wired) no new activation is scheduled:
   everything in flight is cancelled and the run fails promptly with the guard
   error. With `exhausted` wired the run continues instead.
9. **Termination.** The run ends when no node is ready or running. Pipeline
   outputs read the latest values of their wires. The run succeeds unless a
   node failed (and was not `allow_failure`) or an `any` guard tripped. A
   failed node's outputs are treated as skipped. An activation whose executor
   task is lost (aborted or panicked) is marked failed with the error.

## Components

```yaml
name: run-command
inputs:
  - { name: command, type: string }
  - { name: cwd, type: string, optional: true }
outputs:
  - { name: passed, type: boolean }
task:
  shell: bash
  script: "{{ inputs.command }}"
```

Used as `lint: { component: run-command, arguments: { command: pipeline.cmd } }`.
Pipelines (graphs) cannot be used as components (`component: x` naming a
graph fails with "`x` is a pipeline: use `pipeline: x`"); use a sub-pipeline.

## References and scopes

`pipeline:` and `component:` (and a run's pipeline, triggers, backlog items) take a
**reference** (design: [design/pipeline-library.md](design/pipeline-library.md)):

```
ref     := [scope "/"] name ["@" version]
scope   := project | shared | library | builtin
version := 1, 2, ...        (shared only; "name@3" means shared/name@3)
```

* A plain `name` resolves **project > shared > library > built-in**: the
  project's own copy, else the Forge-wide shared library at the project's pin
  (or the latest version), else the `--pipelines` / `--components` folders, else
  the pipelines shipped with Forge. A pin whose version is gone is an error, not
  a fallback.
* `shared/x` (pin or latest), `shared/x@2` (exactly v2), `library/x`,
  `builtin/x` and `project/x` (only in a project) name one copy. A project copy
  of `dev-loop` can embed `builtin/dev-loop` without a cycle.
* References resolve in the **running project's view**, wherever the
  referencing pipeline came from: a shared or built-in pipeline that embeds plain
  `dev-loop` gets the project's copy if it has one.
* Each entry has a canonical id (`project/x`, `shared/x@3`, `library/x`,
  `builtin/x`): runs record it as `pipeline_source`, and the cycle checks compare
  canonical ids. Checks tied to a name (`self-improve`'s `scope`) apply to every
  spelling of that name.
* A bad reference (unknown scope, a version on a non-shared scope) is a node
  diagnostic.

## Sub-pipelines

A `pipeline:` node runs another pipeline by name. Each activation (and each
retry) starts a **sub-run**: a full child run of the inner pipeline, in the
parent's project, worktree (or workspace) and trigger. Design:
[design/subpipelines.md](design/subpipelines.md).

```yaml
nodes:
  dev:
    pipeline: dev-loop          # project copy, else shared (pin or latest), else library, else built-in
    inputs:                     # the inner pipeline's inputs (`arguments:` is an alias)
      task: compose.task
      test_command: { from: pipeline.test_command, required: false }
    retries: 0                  # each attempt is a new sub-run
    timeout_secs: 14400
```

* **Resolution.** The parent run keeps one snapshot of the pipelines it
  references directly. A sub-run resolves its own `pipeline:` nodes again when
  it starts, so a project copy changed in between applies there.
* **Inputs** are checked against the inner pipeline's `inputs`, like a
  component's. No templates and no `outputs:` on the node. An input whose value
  is `null`, or an optional input with no node default whose source is skipped
  or missing, is **left out** of the sub-run's arguments, so the inner default
  applies. An explicit value, `""` included, wins.
* **Outputs:** the inner pipeline's `output_values` (typed by its `outputs:`
  list, otherwise `any`; skipped inner outputs arrive as `null`), plus
  `run_id` (the sub-run), `status` and `cost_usd`. Those three names are
  reserved for inner outputs.
* **Validation** validates the inner pipeline too and names the copy used
  (project copy, shared vN, library or built-in) in contract errors. Reference cycles
  ("pipeline cycle: builtin/feature → project/dev-loop → builtin/feature", by canonical id) and nesting deeper than 4
  levels are errors; the engine checks both again when a sub-run starts.
  `self-improve` is refused unless `scope` is the literal `project`.
* **Outcome:** the node succeeds, fails ("sub-pipeline `dev-loop` failed: …",
  retried if `retries` allows) or is cancelled as its sub-run does.
* **Lifecycle.** Cancelling the parent, superseding the node or its
  `timeout_secs` cancel the sub-run, with the reason on the sub-run's log.
  Pause and resume reach the active sub-runs. The node holds no agent or task
  slot; only the sub-run's own nodes do.
* **State.** The parent's execution has `kind: subpipeline` and `subrun`
  (`run_id`, `pipeline`, `status`, `active` nodes, `awaiting_human`,
  `cost_usd`, earlier `attempts`). The sub-run has `parent` (`run_id`,
  `exec_id`, `depth`, `chain`), `origin: subpipeline` and the label
  "<parent> › <node>". Sub-runs emit no `run.*` bus events; the parent does.
* **API.** `GET /api/runs` hides sub-runs unless `top_level=false`;
  `GET /api/runs/{id}` lists the direct sub-runs as `children`. Prime's
  `list_runs` hides them too (`top_level`, default `true`) and `get_run` names
  each node's sub-run ([projects-api.md](projects-api.md)).

## Node options, templates and expressions

(Reference moved here from the README.)

**Task options:** `shell` (`bash`, `sh`, `powershell`, `pwsh`, `cmd`, `python`,
`node`, or an argv prefix) + `script`, or `command: [argv]`; `cwd`, `env`,
`stdin`, `allow_failure` (a non-zero exit does not fail the node, handy for test
steps inside loops). Declared outputs are read from files written to
`{{ outputs.<name> }}` / `$FORGE_OUTPUT_<NAME>` (JSON-parsed when possible).

**Toolchain env.** Every node of a project run (tasks and agents) gets the project's
toolchain commands: `FORGE_CMD_BUILD`, `FORGE_CMD_TEST`, `FORGE_CMD_TEST_FULL`, `FORGE_CMD_LINT`,
`FORGE_CMD_FORMAT`, `FORGE_CMD_TYPECHECK` (empty when there is none),
`FORGE_TOOLCHAIN` (the detected ecosystem, or `settings`) and the project's
`toolchain.env`; worktree runs add `FORGE_WORKTREE*` and `worktree_env`, which wins
over `toolchain.env`. They come from the project setting `toolchain`, or are
detected from the repository root when unset ([projects-api.md](projects-api.md),
"Toolchain"), for the run's own folder. A pipeline opts in by reading them, as the
built-in `dev-loop` does when its command inputs are empty:
`t="$TEST_IN"; [ -n "$t" ] || t="${FORGE_CMD_TEST:-}"`. Project-less runs have none.

**Agent options:** `prompt`, `system_prompt` (appended), `model`, `effort`,
`permission_mode`, `allowed_tools`, `disallowed_tools`, `cwd`, `resume`
(continue a session; empty means a new one), `fork`, `max_turns`,
`max_budget_usd`, `env`, `extra_args`, `role` (alias `worker`). Headless sessions deny anything
that would need an interactive permission prompt, so grant what the agent needs
with `permission_mode` / `allowed_tools`. Declared outputs come from structured
output (`--json-schema`).

**Node options:** `inputs`, `outputs` (declared), `retries`, `timeout_secs`,
`display_name`, `component: <name>` (use a library component instead of an inline
body; its inputs are given as `arguments`).

**Templates.** Strings may contain `{{ expr }}`. A string that is exactly one
`{{ }}` keeps the value's type (arrays, objects and numbers pass through). Scope:

* `inputs.*`: the node's own inputs, with JSON paths (`inputs.x.items[0]`)
* `run.id`, `run.workspace`, `node.id`, `node.workdir`, `outputs.<name>` (task output paths)

Other nodes cannot be referenced from templates: wire the value into an input.
`{{{{` produces a literal `{{`.

**Expressions:** `== != < <= > >= && || !`, parentheses, literals, and
`contains(a, b)`, `len(x)`, `empty(x)`, `default(x, fallback)`, `tail(text, n)`,
`trim`, `lower`, `upper`, `json`. Missing paths are `null`. Comparisons are
lenient about `"0" == 0` and `"true" == true`. Source: `crates/forge-pipeline/src/expr.rs`.

**Run controls.** Pausing a run stops new nodes from starting; running ones
finish. Cancelling kills running processes (the whole process tree) and stops
the run; cancelling a single node fails just that node. A live agent node can
receive follow-up messages (UI message box or
`POST /api/runs/{id}/executions/message`).
