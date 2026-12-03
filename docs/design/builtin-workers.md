# Built-in worker types

Status: design, round 2 (addresses design review 1: points 1-6 and both nits; see the changelog at the end). Scope: forge-engine (incl. chat.rs), forge-server (MCP and REST), ui/ ProjectPanel, prime_prompt.md.

## 1. Problem and how things work today

You create a worker by hand in each project. `define_worker` (`crates/forge-server/src/mcp.rs:245-264`) writes a `Worker` with `role`, `kind`, `model`, `permission_mode`, `allowed_tools` and `disallowed_tools` (`crates/forge-engine/src/projects.rs:18-50`). `ProjectStore::define_worker` overwrites those six fields and keeps `instances`, the sessions (`projects.rs:579-593`).

Other relevant behaviour today:

- **Implicit creation.** If a node names a worker that doesn't exist, the worker is created on the spot from the node's own `system_prompt`, `model` and tools (`engine.rs:2200-2216` → `ensure_worker`, `projects.rs:562-576`). If you run a shared pipeline in a fresh project, its `coder` gets an empty role.
- **How the worker's definition is applied** (`engine.rs:2235-2248`):
  - The system prompt is the worker's `role`, followed by the node's `system_prompt` if that is different.
  - The node's `model` and `permission_mode` win over the worker's.
  - The worker's tool lists apply only when the node sets none.
  - Each invocation passes the role again with `--append-system-prompt` (`runtime/claude_code.rs:110`). A changed role therefore takes effect on the next turn, and the resumed session is kept.
- **`kind` is the only special behaviour in code.** `normalize_kind` accepts only `investigator` (`projects.rs:222-229`). The kind is checked in:
  - `Knowledge::is_investigator` (`knowledge/mod.rs:1070-1073`). It gives the worker the writer tools `INVESTIGATOR_TOOLS` (`engine.rs:2090, 2134`) and the writer guidance (`engine.rs:2102-2108`).
  - `check_run_preconditions` (`knowledge/mod.rs:61-73`). `investigate` and `consolidate` refuse to start without an investigator.
  - The MCP knowledge endpoints (`mcp.rs:819`, `knowledge_api.rs:177`).
- **Built-in pipelines already exist.** `BUILTIN_PIPELINES` (`library.rs:18-21`) holds `investigate` and `consolidate`, embedded with `include_str!`. A project pipeline file with the same name wins (`library.rs:91-100`).
- **Prime learns about workers from static prose and one dynamic list.**
  - `prime_prompt.md:96-105, 277-282, 453-457` show `define_worker` calls with hand-written roles.
  - `Chat::system_prompt` (`chat.rs:840ff`) adds a generated "## This project" section. Its "workers:" list shows each worker's name, its memory state and the first line of its raw `role` (`chat.rs:852`).
- **Anyone signed in can read worker definitions.** `GET /api/projects/{id}` has no role check (`projects_api.rs:170`). Only `prime_role` may write them: `define_worker`, and `patch_worker` for `kind`.
- **The UI cannot create workers.** It lists, resets, deletes and labels them. Its empty state says "Prime defines permanent workers…" (`ProjectPanel.tsx:853`). `PATCH …/workers/{name}` changes only `labels` and `kind` (`projects_api.rs:447-485`).

### This project's workers

From `project.json` in `C:\ProgramData\ClaudeForge\data\projects\claude-forge`:

| worker | kind | model | perm | allowed | disallowed | role chars |
|---|---|---|---|---|---|---|
| coder | – | sonnet | bypassPermissions | Read Edit Write Glob Grep Bash | – | 1662 |
| reviewer | – | sonnet | – | Read Glob Grep Bash | Edit Write NotebookEdit | 561 |
| investigator | investigator | sonnet | bypassPermissions | Read Glob Grep Bash WebSearch WebFetch | Edit Write NotebookEdit | 868 |
| designer | – | opus | bypassPermissions | Read Glob Grep Bash Write Edit WebSearch WebFetch | – | 1350 |
| design-reviewer | – | opus | – | Read Glob Grep Bash | Edit Write NotebookEdit | 916 |
| audit-runtime, -agents, -projects, -knowledge, -server, -ui | – | opus | – | Read Glob Grep Bash | Edit Write NotebookEdit | ~1000-1150 each |

Each role has three parts:

1. **A generic job description.** "You review the current uncommitted changes… approve only when you'd merge it".
2. **Project facts.** "Rust backend in crates/…". These have already drifted: the coder role still names `forge-core` and `forge-cli`.
3. **Deployment rules.** "never touch port 7300", the cargo PATH, test ports 7390-7399.

The six auditors share about 80% of their text and differ only in one "Your area: …" paragraph.

Only part 1 can ship in code. The design below gives parts 2 and 3 their own homes.

## 2. Which built-in types (a)

The first release ships six types. A type should exist only if a built-in pipeline or a built-in rule depends on it.

| id | used by | default model | permission_mode | allowed_tools | disallowed_tools | kind |
|---|---|---|---|---|---|---|
| `coder` | dev-loop | sonnet | acceptEdits | Read Edit Write Glob Grep Bash | – | – |
| `reviewer` | dev-loop | sonnet | – | Read Glob Grep Bash | Edit Write NotebookEdit | – |
| `investigator` | investigate, consolidate | sonnet | – | Read Glob Grep Bash WebSearch WebFetch | Edit Write NotebookEdit | `investigator` |
| `designer` | design-loop | opus | acceptEdits | Read Glob Grep Bash Write Edit WebSearch WebFetch + `mcp__forge-human__{create_page,update_page_source,patch_page_state,get_page,list_pages}` | – | – |
| `design-reviewer` | design-loop | opus | – | Read Glob Grep Bash | Edit Write NotebookEdit | – |
| `auditor` | (Prime's ad-hoc audits; one worker per area) | opus | – | Read Glob Grep Bash | Edit Write NotebookEdit | – |

Notes on the defaults:

- **Permission defaults are the safe ones.** The coder and designer get `acceptEdits` with an explicit tool list, as in Prime's example at `prime_prompt.md:278-279`. They don't get `bypassPermissions`. This is enough for a headless run:
  - Every run adds `--permission-prompts none` unless the caller passes its own (`claude_code.rs:132-133`).
  - `Bash`, `Edit` and `Write` are pre-allowed in the template's tool list.

  A project that wants bypass sets it as an override, as this one does (section 7).
- **The designer lists the page tools.** `register_human_mcp` adds only `ask_human`, `end_turn` and the knowledge tools (`engine.rs:2127-2140`). Under `acceptEdits` the page tools would otherwise be denied. Today they work only because this project's designer runs with `bypassPermissions`.
- **Models are aliases** (`sonnet`, `opus`), so they don't go stale when model versions change.

**Not in the first release:**

- **`tester`.** dev-loop runs the test command as a plain task with no agent (`dev-loop.yaml`, node `tests`), so no built-in pipeline needs a tester. Prime's prose mentions one (`prime_prompt.md:101, 281`); that prose changes to "reviewer, or a coder for fixing tests".
- **`docs-writer`.** A coder with one line of extra instructions does the same job.

Either type can be added later without any schema change: it is one more entry in the registry.

## 3. Representation in code (b)

### 3.1 Registry

A new module `crates/forge-engine/src/worker_types.rs` holds a static registry. Role texts live in Markdown files next to it, in `crates/forge-engine/src/worker_types/<id>.md`, embedded with `include_str!`. This is the same pattern as `prime_prompt.md` (`chat.rs:38`) and `investigate.yaml` (`knowledge/mod.rs:47`), and it keeps role edits reviewable as prose.

```rust
pub struct WorkerType {
    pub id: &'static str,              // "coder"; also the default worker name
    pub display_name: &'static str,    // "Coder"
    pub summary: &'static str,         // one line, for the picker and list_workers
    pub role: &'static str,            // include_str!("worker_types/coder.md")
    pub model: Option<&'static str>,
    pub permission_mode: Option<&'static str>,
    pub allowed_tools: &'static [&'static str],
    pub disallowed_tools: &'static [&'static str],
    pub kind: Option<&'static str>,    // Some(KIND_INVESTIGATOR) for investigator
}
pub static WORKER_TYPES: &[WorkerType] = &[ /* six entries */ ];
pub fn worker_type(id: &str) -> Option<&'static WorkerType>;
```

There is no `version` field. Section 6 explains why the linked model doesn't need one.

### 3.2 Worker gains `type`

```rust
pub struct Worker {
    // ...existing fields...
    /// Built-in type this worker is linked to (see worker_types.rs). `None` = custom worker.
    #[serde(default, rename = "type", skip_serializing_if = "Option::is_none")]
    pub worker_type: Option<String>,
}
```

For a **typed** worker, the existing fields change meaning. They become project-level **overrides** on top of the template:

| field | custom worker (today, unchanged) | typed worker |
|---|---|---|
| `role` | the whole role | **extra instructions**, appended after the template role (often empty) |
| `model`, `permission_mode` | value or none | `None` = the template default |
| `allowed_tools`, `disallowed_tools` | list or empty | empty = the template default; non-empty replaces it |
| `kind` | as today | stored, and filled from the template whenever the definition is written without `kind` (see 3.3) |

One small, pure function resolves a worker against its template and the project. It lives in `worker_types.rs` and is unit-tested:

```rust
pub struct ResolvedWorker { role: String, model, permission_mode, allowed_tools, disallowed_tools }
pub fn resolve(w: &Worker, p: &Project) -> ResolvedWorker
```

`run_agent` calls `resolve` at `engine.rs:2231-2248`, where it now reads `w.role`, `w.model` and the other fields directly. The precedence rules after that point stay as they are: node values over worker values, then the node `system_prompt`, auto-recall and the guidance blocks.

The role is composed as:

```
<template role>                       (typed workers only)

## This project
<project.worker_context>              (if set; applies to every worker, typed or custom)

## Your assignment
<worker.role>                         (typed: the extras; custom: the whole role, without this heading)
```

If a worker names a type the running Forge doesn't know (for example after a downgrade), `resolve` treats it as a custom worker with no template text and logs a warning. The UI shows "unknown type `x`". Shipped type ids are never removed; at most they are renamed with an alias in `worker_type()`.

### 3.3 How `kind` relates to `type`

- **`kind` stays the one capability marker that code checks.** `is_investigator`, `check_run_preconditions` and `INVESTIGATOR_TOOLS` are unchanged.
- **`type` is a source of defaults.** It grants no rights of its own.
- **`kind` is stored on the worker, not linked.** A capability is part of the worker's identity, not a default that should change silently when Forge is upgraded.
- **Rules whenever a definition is written** (`ProjectStore::define_worker`, `ensure_worker`, `POST …/workers`):

  | the resulting worker | `kind` given | `kind` omitted |
  |---|---|---|
  | typed (type given, or kept because `type` was omitted) | the given value (`""` = none) | **the template's kind** (investigator → `investigator`; other types → none) |
  | detached (`type: ""`) | the given value | **the current `kind` is kept** (a detached investigator stays an investigator) |
  | custom (never typed) | the given value | none (as today, `projects.rs:584`) |

  Today `define_worker` assigns `w.kind = def.kind` unconditionally (`projects.rs:584`), and MCP passes `None` when `kind` is omitted (`mcp.rs:253`). Re-defining a typed investigator without `kind` would therefore clear its capability: it would lose `INVESTIGATOR_TOOLS`, and `investigate` would refuse to start. To prevent this, `WorkerDefaults.kind` becomes "given or not" (`Option<Option<String>>`, or a `kind_given` flag), and the store applies the table.
- **The combinations stay open.** A custom worker can still be `kind: investigator`, and a second, differently named investigator works as it does today.

This keeps the knowledge module untouched. The alternative, replacing `kind` with `type`, would force every knowledge check to go through the registry. It would also break custom investigators.

## 4. Project-agnostic roles and project additions (c)

There are three layers, each with its own home. No new templating language is added.

1. **Template role** (shipped). Generic job description plus working style. Examples:
   - coder: "implement the task, follow the existing style, add tests, run the project's tests before finishing, say BLOCKED: on the first line if you cannot make the change".
   - reviewer: "review the uncommitted diff against the task, approve only when mergeable, file:line fixes, verify your earlier comments were addressed".
   - Read-only types: "Bash is for read-only commands".
   - Every type: "never kill processes you did not start".

   The roles never name a language, a crate or a port.
2. **Repository facts belong in the workspace's `CLAUDE.md`.** This covers the layout, build and test commands and conventions. Forge passes only `--append-system-prompt` (`claude_code.rs:110`), so Claude Code still loads `CLAUDE.md` from the working directory by default. The facts get versioned with the code, so they stop drifting the way the coder's `forge-core` mention did. Human contributors to the open-source repo benefit from the same file. The templates tell workers to read `CLAUDE.md` and README first.
3. **Deployment and operational rules go in a new project setting, `worker_context: Option<String>`.** These are rules that must not be committed, such as "you run as the production service account; never touch port 7300; cargo PATH; test ports 7390-7399; CARGO_TARGET_DIR".
   - The setting goes into every worker's prompt (section 3.2), not into Prime's.
   - Prime sets it with `update_project(worker_context)`; the REST call is `PATCH /api/projects/{id}`, which requires `prime_role`.
   - Limit: 4000 characters.
   - **No secrets.** Like worker roles today, `worker_context` is readable by every signed-in user through `GET /api/projects/{id}` (no role check, `projects_api.rs:170`). It also ends up in run logs, as part of the system prompt. The Rust field docs, the `update_project` schema description and Prime's prose all say: "readable by every user of this Forge; never put keys, tokens or passwords here".
4. **Per-worker extras go in `worker.role`** on a typed worker. Example: the auditor's "Your area: crates/forge-engine/src/engine.rs except the Engine facade…".

**Template variables are not added.** Forge knows nothing about the workspace's language or test command; only Prime and the agents find that out. The few facts Forge does know (project name, workspace path) the agent already sees as its working directory. If a project-level `test_command` setting is ever added (section 8), it could become `{{ project.test_command }}`. That would be a later step.

## 5. Getting a worker from a type (d)

### 5.1 MCP `define_worker`

Schema changes in `mcp.rs:1010-1023`:

- **New field `type`.** It is an enum generated from `WORKER_TYPES`, and its description lists each id with its summary.
- **`role` becomes optional when `type` is given.** For a typed worker it means "extra instructions". The required list becomes `["name"]`, and `role` is checked in code: it is required when there is no type.

The rules:

| call | effect |
|---|---|
| `define_worker(name: "coder", type: "coder")` | new typed worker, everything from the template |
| `define_worker(name: "audit-ui", type: "auditor", role: "Your area: ui/…")` | typed worker with extras |
| `define_worker(name: "coder", type: "coder", permission_mode: "bypassPermissions")` | override one field |
| `define_worker(name: "coder", role: "…")` on an existing typed worker | `type` omitted = **keep** the existing type; this replaces the extras and overrides (same replace-all semantics as today, `projects.rs:583-588`) |
| `define_worker(name: "coder", type: "", role: "<full role>")` | **detach**: becomes a custom worker with the given role (`role` is required); `kind` is kept unless given |
| `define_worker(name: "investigator", type: "investigator", permission_mode: "bypassPermissions")` | typed; `kind` omitted, so it is set to `investigator` from the template (3.3) |

Unknown type: `unknown worker type "x" (built-in types: coder, reviewer, …)`.

To detach while keeping today's text, Prime copies `resolved.role` from `list_workers` into the `role` argument. Only Prime detaches; the UI has no detach action (5.4).

### 5.2 Lazy creation from the type name

`ensure_worker` (`projects.rs:562`) is called when a node names a worker that doesn't exist (`engine.rs:2200-2216`). It changes as follows:

- **If the missing name equals a built-in type id**, the new worker is created **typed**: `type` = that id, `kind` from the template, and `role`, `model`, `permission_mode` and the tool lists left empty (template defaults).
- **The node writes "created worker `coder` from the built-in type" to its own log** via `sink.system`, like the existing "waiting for worker" message (`engine.rs:2222`). `run_agent` has no direct way to post a chat notice. The new worker also appears in the panel through the normal "workers" change event (`projects.rs:497`).
- **Other names behave as today.**

Running the built-in `dev-loop` in a brand-new project then just works, with a real coder and reviewer.

**Behaviour change.** Suppose a project pipeline's node names a missing worker that matches a type, such as `coder`, and sets its own `system_prompt`.

- Before, the new worker's role was exactly that prompt.
- Now the worker is typed: its role is the template role, and the node's `system_prompt` is appended on every turn by the existing precedence (`engine.rs:2235-2239`).

This is intended. A project that wants exactly its own text names the worker differently, or defines it first with `type: ""`. It doesn't affect workers that already exist, because `ensure_worker` never touches them.

**The investigate preconditions** (`check_run_preconditions`, `knowledge/mod.rs:61-73`) follow the same rule:

- If the investigator worker is missing and its name is `investigator`, the check passes. The run then creates the worker from the type, which carries `kind: investigator`.
- If a worker with that name exists but isn't an investigator, the run is still refused. The error message suggests `define_worker(name, type: "investigator")`.

**Security: lazy creation of a kind-bearing worker is accepted.** Today only `prime_role` can give a worker `kind` (`define_worker`, and `patch_worker`, `projects_api.rs:471-484`). With lazy creation, any user allowed to start a saved pipeline can cause a `kind: investigator` worker to be created, and the built-in `investigate` is now present in every project. Another way to get there is a project pipeline that names `investigator`. This is accepted, for these reasons:

- Only the shipped investigator template can be created this way. The caller cannot choose its role, tools or permissions.
- Starting runs already lets that user drive any existing investigator, and therefore write notes through it.
- Notes stay in the project's own knowledge base. Changes to the global knowledge base still go through `submit_global_changes` and the user's approval.
- Limiting lazy creation to the `investigate`/`consolidate` pipelines would add a special case for no real protection.

### 5.3 New projects get no default set

New projects start with zero workers. They get them in three ways:

- lazily, from built-in pipelines (5.2);
- from Prime (section 9);
- from the UI picker (5.4).

A default set would clutter projects that never use some of the types. Every worker also costs attention in the panel. Lazy creation gives the same "works out of the box" result.

### 5.4 UI: "add worker" picker

New endpoints:

- `GET /api/worker-types` returns `[{id, display_name, summary, role, model, permission_mode, allowed_tools, disallowed_tools, kind}]`. Any signed-in user may call it.
- `POST /api/projects/{id}/workers {name, type, role?}` returns `Worker` with status 201. It requires `require_prime_role`, like the other worker writes (`projects_api.rs:453`). It returns 409 if the name already exists and 400 for a bad name or unknown type. It is a thin wrapper over `ProjectStore::define_worker`.

Changes in `ProjectPanel.tsx`, Workers section (`:844-856`):

- **"+ add" link in the section header**, shown when `canManage`. It opens a small modal:
  - A list of types: display name, summary, and the model and tools in small grey text. On mobile it is a plain vertical list.
  - **name**: pre-filled with the type id. If that name is taken, it gets `-2` appended, e.g. `auditor-2`.
  - **extra instructions**: optional textarea.
  - **Add** and **Cancel** buttons.
- **The empty-state text** (`:853`) becomes: "None yet. Built-in pipelines create the workers they need; or add one."
- **`WorkerRow`** (`:336-380`):
  - A small badge after the name: `coder` for a typed worker whose name differs from its type, `built-in` when they match, or `unknown type` when the type isn't known.
  - The role tooltip and the expanded role (`:340, :378`) show the **resolved** role.
  - Overridden fields are listed as e.g. `permission: bypassPermissions (built-in: acceptEdits)`.
  - The REST worker JSON and `worker_json` (`mcp.rs:858`) gain `type` and `resolved: {role, model, permission_mode, allowed_tools, disallowed_tools}`.

The UI's v1 scope is therefore: the picker, the type badge, and a read-only view of the resolved definition and its overrides. The following stay with Prime (`define_worker`, `update_project`), as all definitions are today:

- **Overrides and extras.** The UI gets no worker editor.
- **Detach.** The UI gets no detach action.
- **`worker_context`.** The UI gets no textarea. The `PATCH /api/projects/{id}` field still exists for scripts.

`ui/src/api/types.ts:445` gains `type?: string`, `resolved?: {...}` and `WorkerType`.

## 6. Upgrades (e)

**Typed workers are linked, not copied.** The template role and the defaults are read from the binary on every turn. A new Forge version therefore updates every typed worker's next turn, and its memory is kept, because the role is passed again on each invocation (`claude_code.rs:110`).

| | Linked (chosen) | Copied (rejected) |
|---|---|---|
| Fixes to the shipped roles reach projects | automatically | only if someone notices and re-applies them |
| Project customisation | in separate layers (CLAUDE.md, `worker_context`, extras, field overrides) that upgrades never touch | edits mixed into the copied text; merging upgrades needs a 3-way diff UI |
| Needs versioning / "newer template" badge | no | yes (version field, diff view, "update" action) |
| Surprise risk | a role changes under a worker with memory | none |

The surprise risk is managed in three ways:

- Template changes go through code review like any other change in `worker_types/*.md`, and releases list them in the changelog.
- **A field override always wins and is shown next to the built-in value** (5.4). Drift between an override and its template is therefore always visible, without any versioning.
- If you want to freeze a worker, detach it: Prime calls `define_worker(name, type: "", role: <resolved.role from list_workers>)`. A detached worker is a plain custom worker; it keeps its `kind` and its memory and never changes again.

This also answers "show that a newer template exists". For linked workers it cannot happen, because they always run the current template. For detached workers the user has deliberately opted out, so they get no signal. A "re-link" is just `define_worker(name, type: X)`.

## 7. Migrating this project (f)

The migration doesn't touch sessions. `ProjectStore::define_worker` only sets the definition fields and leaves `instances` alone (`projects.rs:582-588`). Every call below keeps each worker's memory in the main workspace and in its worktrees. The migration isn't automatic in code, because the old roles contain project text that shouldn't be thrown away silently. It is a one-time runbook that Prime runs after the deploy (or a user runs through the UI and Prime).

0. **Back up** `projects/claude-forge/project.json` to `project.json.pre-types`.
1. **`update_project(worker_context: …)`** with the deployment rules taken from today's coder role:
   - the production service account;
   - never kill processes by image name; only stop PIDs you started;
   - port 7300 and the ClaudeForge service are off limits;
   - test ports 7390-7399 and your own data dir under `$HOME`;
   - tests delete only their own folders;
   - cargo PATH via `$HOME`;
   - CARGO_TARGET_DIR (on D: in worktrees, otherwise `/d/ForgeCache/target-main`);
   - no commit, push or deploy unless the task says so.
2. **Add `CLAUDE.md` to the repo: a dev-loop task for the coder**, reviewed and committed like any other change. It contains the crate list (forge-pipeline, forge-engine, forge-server, forge-app, ui/) and the test commands (`cargo test --workspace`; in ui/: `npm test`, `npm run build`). This also fixes the stale crate names.
3. **Re-define each worker with a type.** This keeps today's effective model and permissions as overrides only where they differ from the template:

| worker | call |
|---|---|
| coder | `type: coder, permission_mode: bypassPermissions` |
| reviewer | `type: reviewer` |
| investigator | `type: investigator, permission_mode: bypassPermissions` (`kind` omitted, so it is set to `investigator` from the template, 3.3; passing `kind: "investigator"` explicitly also works) |
| designer | `type: designer, permission_mode: bypassPermissions, role: "You may only write under docs/design/. Reuse the codebase-map page's source as the template for design pages."` |
| design-reviewer | `type: design-reviewer` |
| audit-runtime … audit-ui | `type: auditor, role: "<the 'Your area:' paragraph of each current role>"` (six calls) |

4. **Check with `list_workers`.** Every worker should show `type` and `has_memory: true` where it had memory before. The investigator should still show `kind: investigator`. Compare each `resolved.role` with the old role for lost project rules. Then run `investigate` once with a trivial question, to confirm the knowledge tools still work.

Project pipelines keep working unchanged: `dev-loop`, `design-loop` and `module-audit` in `projects/claude-forge/pipelines/` shadow the built-ins by name (`library.rs:91-100`).

## 8. Built-in pipelines (h)

They ship the same way as `investigate` and `consolidate`. Generic versions of `dev-loop` and `design-loop` are added to `BUILTIN_PIPELINES` (`library.rs:18`), embedded from `crates/forge-engine/src/pipelines/*.yaml`.

**`dev-loop`** is the same graph as this project's version, with these changes:

- the `test_command` default is `""`, so the existing `find_cmd` agent picks one;
- no cargo or ui paths;
- `worker: coder` and `worker: reviewer`, which are created from types if missing (5.2).

**`design-loop`** is this project's version without project specifics. Its inputs are `request`, `make_page` and `doc_path`.

**`module-audit` doesn't ship.** Its six areas are this project's own. The generic part is the auditor type; Prime composes an audit pipeline per project, with one auditor worker per area.

`investigate` and `consolidate` stay as they are. Only their descriptions change, to "Needs an investigator worker (created from the built-in type if missing)".

**Projects override a built-in pipeline by saving one with the same name.** This mechanism already exists. Project-specific defaults, such as this project's long test command, live in the project's copy.

There is one more option: a project-level `test_command` setting that the built-in dev-loop would use as its default. It isn't in the first release. The project's own dev-loop file covers it today, and Prime passes `test_command` when it starts a run.

## 9. Prime prompt and MCP changes (g)

- **The types list is generated, not hand-written.** `Chat::system_prompt` (`chat.rs:840ff`) already builds the dynamic "## This project" section. It gains a block generated from `WORKER_TYPES`:

  ```
  - built-in worker types (define_worker(name, type)):
    - `coder`: implements tasks and addresses review/test feedback
    - `reviewer`: reviews uncommitted changes, read-only
    - …
  ```

  The list therefore cannot fall behind the registry, and no "every id appears in the prompt" test is needed.
- **Prime's worker summary uses the resolved meaning.** `chat.rs:852` currently prints the first line of the raw `w.role`. That line would be empty for a typed worker without extras, and for an auditor it would show only "Your area: …". The new rule:
  - **Typed worker:** `` `audit-ui` (has memory): auditor: <type summary> — <first line of the extras> ``. The part after the dash is omitted when there are no extras. Unknown type: `` <id> (unknown type) ``.
  - **Custom worker:** the first line of `role`, as today.
- **`prime_prompt.md` "Workers" section (`:96-105`)** only explains how to use types:
  - "prefer `define_worker(name, type)`: `role` then holds only extra instructions; one type can back several workers (e.g. `audit-ui`, `audit-server` both `type: auditor`)";
  - "`kind` follows the type unless you give it";
  - "detach with `type: ""` and the full role (copy `resolved.role` from `list_workers`)";
  - "repository facts belong in the workspace's CLAUDE.md; deployment rules go in `update_project(worker_context)`, which every user can read, so never secrets";
  - "built-in pipelines create a missing worker named like a type".
- **The example at `:277-282`** becomes `define_worker(coder, type: coder)` and `define_worker(reviewer, type: reviewer)`. The `tester` mention goes.
- **The knowledge section (`:455-457`) and the `check_run_preconditions` error** say `define_worker(name: "investigator", type: "investigator")`, or just "run `investigate`, which creates it".
- **No new tool, and no `types` field in `list_workers`.** Prime sees the types in its system prompt, and the schema enum below carries them too. `list_workers` gains only `type` and `resolved` per worker (5.4).
- **`update_project`** gains `worker_context` (`mcp.rs:997-1007`). Its description says it is readable by all users and must not contain secrets.
- **The `define_worker` schema** gets the changes from 5.1: `type` is an enum generated from `WORKER_TYPES`, and the `kind` description says "omitted = the type's kind (typed), or unchanged (detach)".

## 10. Data, API and file summary

- `crates/forge-engine/src/worker_types.rs` + `worker_types/*.md` (new): registry and `resolve`.
- `projects.rs`:
  - `Worker.worker_type` (`"type"` in JSON).
  - `WorkerDefaults.worker_type`: three states (not given = keep, `""` = detach, id = link).
  - `WorkerDefaults.kind`: "given or not".
  - `Project.worker_context`, with field docs saying "readable by all users; no secrets".
  - `ensure_worker` creates from the type.
  - `define_worker` keeps the type when it is omitted and applies the `kind` table (3.3) instead of `w.kind = def.kind` (`projects.rs:584`).
- `engine.rs:2200-2248`: build `WorkerDefaults` with the type when the name matches one; write the lazy-creation note with `sink.system`; apply `resolve`.
- `chat.rs:840-860`: the generated built-in types block; the typed-worker summary line instead of the raw first role line.
- `knowledge/mod.rs:61-73`: precondition passes when the investigator can be created from the type; message updated.
- `library.rs:18`: add `dev-loop` and `design-loop`.
- `forge-server`:
  - `mcp.rs`:
    - `define_worker`: `type` (enum); `kind` given/omitted is passed through; `role` is required only without a type.
    - `worker_json` adds `type` and `resolved`.
    - `update_project` adds `worker_context`.
  - `projects_api.rs`: `GET /api/worker-types`, `POST /api/projects/{id}/workers`, PATCH project `worker_context` (no UI for it).
- `ui/`: types; picker modal; WorkerRow badge, resolved role and overrides (read-only).
- Docs: `docs/projects-api.md` (Worker `type`, `resolved`, the new endpoints); `prime_prompt.md`.

Compatibility:

- Old `project.json` files have no `type`, so they load as custom workers with exactly today's behaviour.
- Old Forge versions reading a new file ignore `type`. A typed worker's `role` then holds only its extras, which is a degraded role but doesn't fail to load. A downgrade is rare, and the backup from section 7 covers it.

Tests:

- `resolve`: precedence, empty-list inheritance, the `worker_context` layer, unknown type.
- `define_worker` semantics: keep the type when omitted, override, detach (`role` required).
- `kind` (3.3):
  - Re-defining a typed investigator without `kind` keeps `kind: investigator`. `is_investigator` stays true, and `check_run_preconditions("investigate")` passes. This is the migration step 3 case.
  - Detaching an investigator without `kind` keeps `kind: investigator`.
  - An explicit `kind: ""` clears it on a typed worker.
  - Linking a custom worker to `coder` without `kind` sets none.
- `ensure_worker` from a type name: the worker is typed and the investigator gets its `kind`. A node `system_prompt` is appended to the template role, not used as the role.
- `check_run_preconditions` with a missing `investigator` (passes) and with an existing non-investigator `investigator` (refused).
- `Chat::system_prompt`: contains every `WORKER_TYPES` id with its summary in the "This project" section; a typed worker's summary line shows its type and its extras.
- Built-in pipelines validate (pattern at `knowledge/tests.rs:351`).
- MCP schema test like `mcp.rs:1143`: the `type` enum equals the registry ids; `role` is not in `required`.
- UI: picker name suffixing; overrides display.

## 11. What NOT to build (i)

- **No user-defined or project-defined types**, no type files in the data dir and no type inheritance. The six shipped types plus extras and overrides are enough. If a project wants its own template, it uses a custom worker.
- **No copy model**, no template version numbers, no "update available" badges and no 3-way merge of role text (section 6).
- **No template variables in roles** (section 4).
- **No default worker set in new projects** (5.3).
- **No automatic migration** of existing workers by name; that would risk losing project text (section 7).
- **No worker editor, no detach action and no `worker_context` textarea in the UI.** It gets add-from-type and a read-only view of the resolved definition; edits stay with Prime.
- **No `list_worker_types` tool and no `types` field in `list_workers`.** The types are in Prime's generated prompt and in the schema enum.
- **No limit on lazy creation of the investigator to particular pipelines** (5.2).
- **No `tester` or `docs-writer` types yet**, and no built-in `module-audit`.
- **No new capabilities** beyond `kind: investigator`. `type` never grants rights.

## 12. Open questions

None. None of the remaining decisions need the user. The three questions from round 1 are settled:

- **Coder default `permission_mode`: `acceptEdits`.** Headless runs pass `--permission-prompts none` (`claude_code.rs:132-133`), and Bash, Edit and Write are pre-allowed. This project keeps `bypassPermissions` as an override (section 7).
- **Scope of `worker_context`: workers only.** Prime's prompt has its own rules.
- **`CLAUDE.md` for this repo:** the dev-loop coder writes it (section 7, step 2).

## Changelog

**Round 2** (design review 1):

1. **`kind` rules on re-definition** (3.3 table, 5.1, migration step 3, tests). Typed workers get the template's kind when `kind` is omitted. Detaching keeps the current kind. An explicit value always wins.
2. **Prime's worker summary** for typed workers: type summary plus the first line of the extras (section 9, `chat.rs` in §10).
3. **The built-in types list is generated** into `Chat::system_prompt` from `WORKER_TYPES`. Dropped: the "id appears in prompt" test and `list_workers.types`. The schema enum stays.
4. **No detach in the UI.** Prime detaches using `resolved.role` (5.1, 5.4, 6).
5. **Security notes:**
   - (a) `worker_context` and roles are readable by all signed-in users, so no secrets (1, 4, 9).
   - (b) Lazy creation of a `kind: investigator` worker by anyone who can start a pipeline is explicitly accepted, with reasons (5.2).
6. **Open questions closed** (§12). The behaviour change of lazy creation for nodes with their own `system_prompt` is documented (5.2).

Nits: the lazy-creation note goes to the node log via `sink.system`. The `worker_context` textarea is cut from the v1 UI.
