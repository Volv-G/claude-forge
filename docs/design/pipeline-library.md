# Shared pipeline library and project toolchain settings

Status: implemented (steps 1-8 of section 9; the migration of this project's `dev-loop` copy is Prime's, section 8).
Request: backlog item "Shared pipeline library, per-project build/test settings, human review in VS Code". This design
covers parts (1) and (2) of the brief. The brief has no details on "human review in VS Code", so that part is out of
scope here (section 11, Q1).

Where the implementation differs from the text below:

- `FileLibrary::list_pipelines` keeps returning one effective entry per name (what `GET /api/pipelines` and the project
  detail have always listed); the full list with `effective` / `shadowed_by` and components is `list_entries`.
- `dev-loop` keeps `given_cmd` as the gate and adds a plain `commands` task (section 3.5), because a negative `if`
  skips all its declared outputs.
- The migration's `classify` / `compared_to_builtin` landed with step 3, whose list response needs it.
- `library.published` / `library.deleted` events go to the publisher's project only; publishes and deletes by admins
  and the overseer have no project feed.
- Step 8's screenshots (a Library page image, a regenerated project details image) are not generated yet: they need a
  release build and the screenshot script, which this run did not do.

Words used in this document:

- **library**: only the read-only directories configured with `--pipelines` / `--components`.
- **shared**: only the new Forge-wide scope that this design adds.
- **built-in**: the pipelines shipped in the binary.

Step 2 renames code comments, UI text and docs that use "shared library" for the configured directories (e.g. the doc
comment of `Engine::library()`), so the two words never mix.

## 0. Summary

1. **Shared library.** A new Forge-wide **shared** scope under `<data-dir>/shared/`. Every publish makes a new numbered
   version that never changes afterwards. A plain name resolves **project > shared > library > built-in**. A reference
   can name a scope or a version explicitly: `shared/dev-loop@2`, `builtin/dev-loop`, `project/dev-loop`. A plain name in
   shared follows the latest version unless the project pins one (`library.pins`).
   - Each shared name has an **owner**: the project that first published it, or `forge` (admin/overseer).
   - Prime may publish new names, and new versions only of names its project owns.
   - Hiding a built-in or a library entry needs `shadow: true`, which only admins and the overseer may set.
2. **Toolchain settings.** A new project setting `toolchain: { commands: { build, test, lint, format, typecheck }, env,
   test_wrapper }`. When a command is not set, a deterministic Rust detector (no agent) fills it in, per ecosystem.
   - After the run's final placement, the engine resolves the effective commands and passes them to every node as
     `FORGE_CMD_*` env vars.
   - The built-in `dev-loop` uses them when its inputs are empty, and `feature` gets them through `dev-loop`.
   - The haiku "pick test command" agent remains only as the last resort.
3. **Identity checks.** Sub-pipeline cycle checks, both at validation and at run time, compare **canonical ids**
   (`project/x`, `shared/x@3`, `builtin/x`). Every check keyed on a pipeline's name compares the **base name** parsed from
   the reference, so a scoped reference can't bypass it.
4. **This project.** Prime moves its `dev-loop` copy into `toolchain` settings with `update_project`, checks the result
   and deletes the copy (section 8). No code step touches the data folder.

## 1. How things work today

| Fact | Where | Consequence for this design |
|---|---|---|
| `FileLibrary` reads pipelines from a list of directories plus `BUILTIN_PIPELINES`. **The first name found wins.** It has no notion of a version. | `crates/forge-engine/src/library.rs` (`entries`, `pipeline_entries`) | Scopes and versions go here. |
| `project_library(p)` = `[<data>/projects/<p>/pipelines] + config.pipeline_dirs + built-ins`. `library()` = configured dirs + built-ins; its doc comment calls them "the shared library". `project_pipelines(p)` = only the project's dir. | `engine/mod.rs` `project_library`, `library`, `project_pipelines` | The shared directory slots in between the project dir and the configured dirs. The doc comment gets renamed. |
| `config.pipeline_dirs` comes from `--pipelines`, or else `./pipelines` and `./examples/pipelines` of the cwd. Nothing in Forge writes there. | `forge-app/src/main.rs` `EngineArgs::config` | This stays the read-only **library** scope. |
| `ComponentLibrary::get(name)` and `origin(name)` (labels `project copy` / `library` / `built-in`) are what the pure crate uses to resolve `pipeline:` and `component:` refs. Diagnostics name the copy that was used. | `forge-pipeline/src/library.rs` | The pure crate stays pure. The engine's library parses the ref string. Origin gains `shared`. |
| **Validation cycle check:** `validate_component` seeds `Nesting.chain` with `spec.name` (the bare YAML name) and compares the **names** of nested refs. | `forge-pipeline/src/validate.rs` l.42, ~l.163–193 | With scoped refs it has to compare canonical ids, and the root has to be seeded with its own canonical id. |
| **Run-time cycle check:** `subpipeline.rs` pushes `run.pipeline_name` (bare) into `RunParent.chain`. `check_child_nesting(parent, name)` compares the child's **requested** string with those names. | `engine/subpipeline.rs` ~l.123–140, `engine/mod.rs` `check_child_nesting` (~l.882), `model.rs` `RunParent` | A requested `project/x` never equals the bare `x`, so the run-time check would miss cycles. It must compare canonical ids. |
| A child run's `plan_run` takes `req.resolved` (the parent's snapshot) and never looks the pipeline up. | `engine/mod.rs` `plan_run`; `subpipelines.md` §4.2 | The parent has to hand the child its canonical id (`resolved_source`). |
| **Checks keyed on a name:** the `self-improve` scope guard (`name == "self-improve"`), `knowledge::check_run_preconditions` (the investigate and consolidate names), `insights::scope::resolve_scope` (`pipeline != SELF_IMPROVE_PIPELINE`). | `validate.rs` l.176, `knowledge/mod.rs` l.79, `insights/scope.rs` l.20 | They must compare the base name of a ref, or `builtin/self-improve` would bypass them. |
| `uses_workers` resolves `component:` names through `library.get`. | `engine/mod.rs` l.911 | It is correct once `get` accepts refs; it needs only a test. |
| `start_run` calls `plan_run`, then, under the worktree lock, calls `resolve_placement` again, which may change `plan.worktree` / `plan.workspace`. `plan_run` "starts nothing" and is also used for dry checks. | `engine/mod.rs` `start_run` (~l.636–644), `RunPlan` (~l.858), `launch` (~l.773) | The toolchain has to be computed after the final placement and logged in `launch`. |
| A run snapshots its spec at `Sched::build`. Sub-pipeline specs are snapshotted one level deep, and each child resolves again at its own start. | `subpipelines.md` §3.2, §4.2 | A run that follows latest picks up a new version on the next run or child, never in the middle of one. |
| Only Prime writes project pipelines (MCP `save_pipeline` / `delete_pipeline`), plus improvement reports (`insights/apply.rs`). REST has only `GET /projects/{id}/pipelines/{name}`. | `mcp/prime.rs` `save_pipeline`, `projects.rs` `save_pipeline` | "Copy to project" needs a REST write route. |
| `engine/improvements.rs:132` treats "found in `library()`" as "shipped". | `engine/improvements.rs:132` | It must use the built-ins only once `library()` includes shared. |
| Human roles are Viewer < Operator < Admin. `PATCH /projects/{id}` is admin-only. | `forge-server/src/auth.rs`, `tests/route_policy.rs` l.58 | Library writes from the UI are admin-only. |
| `dev-loop` takes `test_command` and `build_command`. When `test_command` is empty, a haiku agent (`find_cmd`) picks one; an empty `build_command` skips the build. `feature` passes only `task` and `test_command`. | `crates/forge-engine/src/pipelines/dev-loop.yaml`, `feature.yaml` | Project copies exist mainly to bake in commands. |
| Every node of a run gets `extra_env` (`FORGE_WORKTREE*` and `worktree_env` in worktree runs). | `engine/handle.rs` `extra_env` | `FORGE_CMD_*` and `toolchain.env` ride on it. |
| A line diff exists in the UI. | `ui/src/util/improvements.ts` (`lineDiff`) | The diff views need no new dependency. Move it to `ui/src/util/diff.ts`. |
| The pipeline language is documented in `docs/graph-model.md`; sub-pipelines in `docs/design/subpipelines.md`. | `docs/` | Both get updated (step 8). |

## 2. Part 1: the shared library

### 2.1 Options considered

| Option | Pros | Cons | Verdict |
|---|---|---|---|
| A. A shared folder of plain files, last write wins | Smallest | One project's Prime silently changes every project. No rollback, no pinning. | Rejected |
| **B. A shared folder with numbered versions that never change, `latest` by default, per-project pins, an owner per name** | Rollback (pin, or delete a bad version). A run records exactly what it ran. The owner limits who can change a name. Small: files plus a `meta.json`. | Version folders to manage | **Chosen** |
| C. A git repository as the library | Full history | Git plumbing inside the data dir, merge conflicts, far more code | Rejected |
| D. Semver ranges | Expressive | Not needed for YAML graphs | Rejected |

### 2.2 Scopes, references, lookup order

A **plain name** is looked up in this order:

1. **project**: `<data-dir>/projects/<id>/pipelines/` (today's project copies; unversioned).
2. **shared**: `<data-dir>/shared/` (new; versioned), at the project's pin or else the latest version.
3. **library**: `config.pipeline_dirs` / `config.component_dirs` (read-only, as today).
4. **built-in**: `BUILTIN_PIPELINES`.

The reference grammar applies everywhere a pipeline or component name is accepted: `pipeline:` and `component:` nodes,
`StartRunRequest.pipeline`, trigger and backlog targets, MCP `get_pipeline`, and REST.

```
ref     := [scope "/"] name ["@" version]
scope   := "project" | "shared" | "library" | "builtin"
name    := [a-z0-9_-]{1,64}            (valid_name, unchanged)
version := [1-9][0-9]*                 (only with shared; "name@3" implies scope shared)
```

- `dev-loop` follows the order above.
- `shared/dev-loop` is shared only, at the pin or the latest version. `shared/dev-loop@2` is exactly version 2, and pins
  don't apply to it.
- `builtin/dev-loop` is the shipped one. A project copy named `dev-loop` can now wrap the built-in without making a cycle.
- `project/x` is only valid inside a project.
- Names never contain `/` or `@` (`valid_name`), so every existing name stays a valid plain ref.

**Canonical id** of a resolved entry: `project/<name>`, `shared/<name>@<v>`, `library/<name>`, `builtin/<name>`.

- It is recorded as `Run.pipeline_source` (new, optional; old runs load without it) next to `pipeline_name`, which stays
  the base name, so UI grouping and trigger matching don't change.
- It is used by both cycle checks (section 2.7) and shown in run headers ("dev-loop · shared v3").

**Base name.** `forge_pipeline::library::base_name(ref) -> &str` returns the `name` part of a ref (or the input unchanged
when it doesn't parse). Every check keyed on a pipeline name uses it (section 2.8).

**Sub-pipeline references across scopes.** Each `pipeline: <ref>` resolves in the **running project's view**, wherever the
referencing pipeline came from. This is the existing late-binding rule (`subpipelines.md` §3.2), now covering shared:

- The built-in `feature` embeds plain `dev-loop`. In a project, that is the project's copy if it has one, else its pinned
  or latest shared `dev-loop`, else the library's, else the built-in.
- A shared pipeline that embeds `dev-loop` is late-bound the same way. Authors who need an exact target write
  `shared/dev-loop@2` or `builtin/dev-loop`.
- Contract diagnostics keep naming the copy that was used, with `shared` as a fourth origin label: "pipeline `dev-loop`
  (shared v3) has no input `build_command`".

**Components and pipelines** share one namespace per scope, and a shared name holds exactly one kind. Inside the
**library** scope, the order stays as today (components before pipelines).

### 2.3 Storage

```
<data-dir>/shared/pipelines/<name>/meta.json
  { name, kind: "pipeline"|"component",
    owner: {project: "<id>"} | "forge",
    latest,
    versions: [{version, published_at, published_by: {kind: prime|overseer|user, name, project?}, notes, sha256}] }
<data-dir>/shared/pipelines/<name>/v<N>.yaml       text of version N (never changed)
```

- Components live in the same tree, marked `kind: "component"`, so there is one namespace and one code path.
- Writes are atomic (`util/fsx`) and happen under a `Mutex` in the new `SharedLibrary` store.
- The next version is `max + 1` and is never reused after a delete, so a recorded canonical id never means a different
  text later.
- Publishing text identical to the latest version (same sha256) is a no-op that returns the existing version.
- `latest` is the highest version that still exists.
- **Owner:**
  - It is set on the first publish: `{project: <id>}` when Prime publishes, `"forge"` when an admin or the overseer does.
  - Only admins and the overseer can change it, with the `owner` argument of publish.
  - It stays when all versions are deleted: the name keeps its meta file with an empty version list, so a name can't be
    taken over by deleting it. Admins and the overseer can remove a name completely with `delete … purge`.

### 2.4 Pins (per project)

New project field: `library: LibrarySettings { pins: IndexMap<String, u32> }`, mapping a shared name to a version.

- It is patched like `models`: `update_project { library: { pins: { "dev-loop": 2, "old": null } } }`. Entries are
  merged, and `null` removes one (back to following latest).
- A pin to a version that doesn't exist is refused when set.
- If a pinned version is deleted later (admin `force`), resolution **fails loudly** ("`dev-loop` is pinned to shared v2,
  which no longer exists"). It never falls back silently.
- A pin affects `dev-loop` and `shared/dev-loop` in that project, not `shared/dev-loop@N`.

### 2.5 Who may do what

| Action | Human (UI/REST) | Prime (MCP) | Overseer (MCP) | Pipeline agents |
|---|---|---|---|---|
| list / get (any scope) | viewer+ | yes (its project's view) | yes (neutral view, or a `project` arg) | no tools (unchanged) |
| save / delete a **project** pipeline | admin (new `PUT` / `DELETE`) | yes (unchanged) | no | no |
| publish a **new** shared name | admin | yes; the owner becomes its project | yes | no |
| publish a new version of an **existing** name | admin | only names its project **owns** | yes | no |
| change the owner (`owner` on publish) | admin | no | yes | no |
| publish with **`shadow: true`** (the name matches a built-in or a library entry) | admin | **no** | yes | no |
| **delete** a shared version | admin | only versions of names its project owns, and only versions no project pins | yes | no |
| `force` (delete a pinned version) / `purge` (remove a name and its owner) | admin | no | no | no |
| pin / unpin (project setting) | admin (`PATCH /projects/{id}`) | yes (`update_project`) | no | no |

Why it is safe by default:

- Prime can be steered by repository content. Under these rules it can't change any pipeline that another project or an
  admin owns, and can't hide a built-in or library entry.
- What one Prime publishes runs elsewhere only in projects that use that name. A name that belongs to a project and hides
  nothing can't replace anything another project relied on before it existed.
- A new name could still become a later pick-up in another project, through a plain `pipeline: x` reference that resolved
  to nothing before. Such references were errors anyway.
- Q5 asks whether Prime's publishes should additionally need a human approval.

**Reserved names.** `investigate`, `consolidate` and `self-improve` (the knowledge pipelines and the insights pipeline)
can't be published to shared at all, not even with `shadow`, because the engine depends on their exact contract. The check
uses `base_name`.

Every publish and delete posts a chat notice to the publisher's project (as `save_pipeline` does today) and an
overseer-feed event `library.published` / `library.deleted` (`events.rs`) with the canonical id and the publisher.

### 2.6 Validation on publish

`SharedLibrary::publish(PublishRequest { kind, name, text, notes, by: Publisher, shadow, owner })` refuses when:

1. The text doesn't parse, or the YAML `name:` differs from `name`.
2. The name is invalid or reserved, or is held by the other kind.
3. The caller may not publish to this name (owner rules, section 2.5).
4. The name matches a built-in or a library entry without `shadow: true`, or the caller may not set `shadow`.
5. The text is larger than 256 KB.
6. There are **blocking diagnostics** when validated in the **neutral view** (`shared > library > built-in`, no project)
   with `validate_component_as(spec, lib, Some("shared/<name>@<next>"))`. This includes the cycle and depth checks with
   canonical ids and the `self-improve` guard.
   - Plain refs must therefore resolve without any project. A ref that resolves only to the publisher's project copy gets
     "references `x`, which exists only in project `p`: publish `x` first or embed it".
7. Any `project/...` ref (meaningless in the global scope).

Non-blocking diagnostics are returned as warnings (as `save_pipeline` does today); a missing `description` is one of them.

### 2.7 Canonical identity in both cycle checks

**Validation (`forge-pipeline`).**

- New: `pub fn validate_component_as(spec: &ComponentSpec, lib: &dyn ComponentLibrary, root_id: Option<&str>) ->
  Vec<Diagnostic>`. It seeds `Nesting.chain` with `root_id`, or `spec.name` when `None`.
- `validate_component(spec, lib)` stays as a wrapper with `None`, so existing callers are unchanged.
- New defaulted trait method: `ComponentLibrary::canonical(&self, name: &str) -> Option<String>`, returning the canonical
  id `get(name)` resolves to. The default `Some(name.to_string())` keeps `HashMap` / `EmptyLibrary` behaviour.
- The nested check (`validate.rs` ~l.163–193) pushes and compares `lib.canonical(ref)` instead of the raw string. The
  trail shows canonical ids: "pipeline cycle: project/dev-loop → project/dev-loop".
- Engine callers pass the root id:
  - `Engine::validate_in_project(project, text)` passes `project/<yaml-name>`, the id the text would get once saved;
  - `FileLibrary::list_pipelines` / `pipeline` pass each entry's own canonical id;
  - publish passes `shared/<name>@<next>`.
- Result: a project copy `dev-loop` that embeds plain `dev-loop` (which resolves to itself) is reported at the first
  level, and `project/dev-loop` → `builtin/dev-loop` is not a cycle.

**Run time (`forge-engine`).**

- `RunParent.chain` holds canonical ids (doc comment updated). `subpipeline.rs` pushes `run.pipeline_source`, falling back
  to `pipeline_name` for runs without one.
- New `StartRunRequest.resolved_source: Option<String>` (`#[serde(skip)]`, never set by the server, like `resolved` and
  `parent`):
  - when the sub-pipeline node resolves its target, it sets `resolved` (the snapshot, as today) **and**
    `resolved_source = library.canonical(ref)`;
  - the child's `plan_run` copies it into `RunPlan.pipeline_source`;
  - top-level runs get theirs from the lookup in `plan_run`.
- `check_child_nesting(parent: &RunParent, child_id: &str)` compares canonical ids. Chain entries written before this
  change contain no `/`; for those, the check compares `base_name(child_id)`, so a run in flight across an upgrade is
  still guarded.
- `plan_run` passes `req.resolved_source`, or else the canonical id of `req.pipeline`, never the requested string.

### 2.8 Checks keyed on a name use the base name

These compare `base_name(ref)`, never the raw reference:

| Check | Where |
|---|---|
| `self-improve` `scope` guard on sub-pipeline nodes | `forge-pipeline/src/validate.rs` ~l.176 |
| knowledge pipeline preconditions (`investigate`, `consolidate`) | `knowledge/mod.rs` `check_run_preconditions` |
| insights scope | `insights/scope.rs` `resolve_scope` |
| reserved names on publish | `shared_library.rs` |
| `self-improve` with `scope: all` needs the prime role (REST start) | `forge-server/src/runs_api.rs` `start_run` |
| "is shipped" | `engine/improvements.rs:132` (switches to `builtin_library()`, see 2.9) |

- `uses_workers` (`engine/mod.rs` l.911) needs no comparison change: it resolves through `library.get(ref)`, which accepts
  refs. A test covers a `component: shared/x` that uses a role.
- Step 1 also greps for `== SELF_IMPROVE_PIPELINE`, `INVESTIGATE_PIPELINE_NAME`, `CONSOLIDATE_PIPELINE_NAME` and literal
  `"dev-loop"` / `"feature"` comparisons, and adds every match to this list in the same commit.

### 2.9 Engine changes

- `forge-pipeline/src/library.rs`:
  - add `ORIGIN_SHARED = "shared"`, `ComponentLibrary::canonical`, `PipelineRef::parse(&str) -> Result<PipelineRef,
    String>` (`{scope: Option<Scope>, name, version: Option<u32>}`) and `base_name`;
  - `validate.rs` reports bad ref syntax and unknown scopes as node diagnostics.
- `forge-engine/src/library.rs`:
  - `FileLibrary` gains `shared: Option<SharedView>` (the shared root plus the project's pins). Entries carry their scope
    and version.
  - `get` / `pipeline` / `origin` / `canonical` accept refs.
  - `list_pipelines` returns **all** entries with `scope`, `version`, `kind`, `effective` (a plain name resolves to it)
    and `shadowed_by`.
  - Lazy `OnceLock` loading stays.
- New `forge-engine/src/shared_library.rs`: the `SharedLibrary` store, with `list`, `meta(name)`, `text(name, v)`,
  `publish`, `delete(name, version: Option<u32>, DeleteMode { force, purge })` and `pinned_by(name, v)`. The engine passes
  the project pins in.
  - It is a store in the layering sense: it doesn't import `engine`, `chat`, `overseer` or `triggers`.
  - Add it to the store list in `tests/layering.rs` and in AGENTS.md.
- `engine/mod.rs`:
  - `project_library(p)` = `[project dir] + shared(pins of p) + config dirs + built-ins`;
  - `library()` is the **neutral view** (shared + library + built-ins), and its doc comment is renamed;
  - new `builtin_library()` = built-ins only;
  - `plan_run` resolves the ref and records `pipeline_source`.
- `projects.rs`: `Project.library` + `ProjectPatch.library` (validated against `SharedLibrary`, which the engine passes
  in).

### 2.10 MCP tools

Prime surface (`mcp/defs.rs` `ProjectTools`, `mcp/prime.rs`):

| Tool | Change |
|---|---|
| `list_pipelines {scope?: all\|project\|shared\|library\|builtin, kind?}` | Response `{pipelines: [{name, scope, version?, latest?, pinned?, owner?, effective, shadowed_by?, compared_to_builtin?, kind, description, inputs, problems}]}`. |
| `get_pipeline {name: <ref>}` | Accepts refs. Adds `scope`, `version`, `canonical`, `versions` and `owner` (shared), and `shadows`. |
| `save_pipeline`, `delete_pipeline` | Unchanged; project scope. |
| `publish_pipeline {name?, yaml?, from_project?: bool, kind?, notes}` (new) | Owner rules from section 2.5. `from_project` publishes the project's own copy of `name`. Returns `{canonical, version, warnings}`. No `shadow` and no `owner` arguments on Prime's surface. |
| `delete_shared_pipeline {name, version}` (new) | Owned names only, and only unpinned versions. Returns the pipelines that mention the canonical id. |
| `update_project` | New `library: {pins}` and `toolchain` (section 3.4). |
| `get_toolchain {}` (new) | Section 3.4. |

Overseer surface (`overseer_api.rs` `OverseerTools`):

- `list_pipelines {scope?, project?}`;
- `get_pipeline {name, project?}`;
- `publish_pipeline {name, yaml, kind?, notes, shadow?, owner?}`;
- `delete_shared_pipeline {name, version?}`.

Each new or changed tool gets a row in `tests/mcp_surfaces.rs`.

### 2.11 REST

| Route | Role | Purpose |
|---|---|---|
| `GET /api/library?project=<id>&scope=&kind=` | viewer | The same list as MCP `list_pipelines` (neutral view without `project`) |
| `GET /api/library/shared/{name}` | viewer | Meta (owner, versions) |
| `GET /api/library/shared/{name}/{version}` | viewer | The text, spec, graph and diagnostics of one version (`PipelineDetail`) |
| `POST /api/library/shared/{name}` `{yaml, kind?, notes, shadow?, owner?}` | admin | Publish |
| `DELETE /api/library/shared/{name}[/{version}]?force=&purge=` | admin | Delete |
| `PUT /api/projects/{id}/pipelines/{name}` `{yaml}` | admin | Save a project copy (same validation as MCP `save_pipeline`) |
| `DELETE /api/projects/{id}/pipelines/{name}` | admin | Delete a project copy |
| `GET /api/pipelines/{ref}`, `GET /api/projects/{id}/pipelines/{ref}` | viewer | Existing routes; they accept URL-encoded refs and return `scope` / `version` |
| `GET /api/projects/{id}/toolchain` | viewer | Section 3.4 |

Each route gets a row in `tests/route_policy.rs`, and all are documented in `docs/projects-api.md`. Diffs are computed in
the UI.

### 2.12 UI

- **Library page** `#/library` (nav entry "Library"; `ui/src/pages/LibraryPage.tsx`):
  - one table of all entries with a **scope badge**: `project`, `shared v3` (plus `pinned v2` / `latest`), `library` or
    `built-in`;
  - an "owner" column for shared entries;
  - markers "effective", "shadowed by project" and "shadows built-in/library";
  - a project selector (neutral view or a project's view) and filters for scope and kind.
- **Row and `PipelinePage` actions**, hidden below admin:
  - **Publish to shared**, on a project copy: asks for notes and shows warnings or errors.
  - **Copy to project**, on shared, library or built-in entries: `PUT`. If the project already has a copy, the diff is
    shown first.
  - **Diff against built-in**, plus **diff against** any other version or scope of the same name. Both use `lineDiff`,
    moved to `util/diff.ts`.
  - **Pin / follow latest**, on shared rows in a project's view.
  - **Versions** list (publisher, time, notes, Delete).
- **Project details `GraphsSection`** keeps listing only the project's copies, with a badge from section 6 ("same as
  built-in" / "only input defaults differ" / "modified") and a "Library →" link.
- **`RunView` header** shows `pipeline_source`.

## 3. Part 2: project toolchain settings

### 3.1 Options considered

| Option | Verdict |
|---|---|
| A. Per-project copies of `dev-loop` with baked-in defaults (today) | Rejected: copies drift from built-in fixes, and the brief asks to remove them. |
| B. Bind pipeline inputs to settings by name in `plan_run` | Rejected: hidden, name-based magic for every pipeline. |
| **C. Settings plus detection, resolved by the engine for each run and exposed as `FORGE_CMD_*`; the built-ins read them explicitly when their inputs are empty** | **Chosen**: explicit in the YAML, any pipeline can opt in, and the run records what it used. |
| D. Detection by a bash script inside the pipeline | Rejected as the mechanism: the UI must show the effective commands without a shell. The detector is a small pure Rust function: deterministic, unit-tested, no agent. The reviewer agreed; Q2 asks the human whether a CLI wrapper is wanted. |

### 3.2 Settings

New project field (`projects.rs`): `toolchain: Toolchain` (default empty; skipped when empty).

```yaml
toolchain:
  commands:            # each: absent = auto-detect; "" = explicitly none; otherwise a bash command
    build: "cargo build --workspace --tests"
    test: "cargo test --workspace"
    lint: ""            # off
    # format, typecheck absent -> detected
  env: { RUST_BACKTRACE: "1" }
  test_wrapper: "bash scripts/run-slot.sh {{ command }}"
```

- **`commands`**: the keys are `build`, `test`, `test_full`, `lint`, `format` and `typecheck`; unknown keys are refused. Each value is
  at most 2000 chars.
- **`env`**: follows the `worktree_env` rules (`validate_worktree_env`; values may use `{{ worktree.* }}`; `FORGE_*`
  names are reserved). It applies to **all** runs of the project, in the main workspace too. Where both set a variable,
  `worktree_env` wins, because it is more specific.
- **`test_wrapper`**: must contain `{{ command }}`.
  - The command is inserted **single-quoted** for bash (`'` escaped as `'\''`), so the wrapper gets it as one argument and
    runs it with `bash -c "$1"`.
  - It wraps `build` and `test` from **settings or detection**. It doesn't wrap commands given as pipeline inputs or
    picked by the fallback agent.
  - Despite the name (kept from the brief) it also wraps `build`: both are the heavy steps a slot exists for.
- **Patch** (`ProjectPatch.toolchain`, used by MCP `update_project` and REST `PATCH`): `{commands?: {<k>: string|null},
  env?: {...}, test_wrapper?: string}`.
  - `commands` is merged, and `null` removes a key (back to auto-detect).
  - `env` replaces the whole map.
  - `test_wrapper: ""` clears it.
- The settings are readable by every Forge user and appear in run logs. The field descriptions say: never put secrets here.

### 3.3 Detection (`forge-engine/src/toolchain.rs`, new leaf module)

`detect(dir: &Path) -> Detected { ecosystem: Option<&'static str>, commands: Commands }` looks at the **repository root
only**, using file checks plus reading `package.json` / `pyproject.toml` / `Makefile`. It runs no processes. The **first
matching ecosystem wins**, in this order:

| # | Marker | build | test | lint | format | typecheck |
|---|---|---|---|---|---|---|
| 1 | `Cargo.toml` | `cargo build --workspace --tests` | `cargo test --workspace` | `cargo clippy --workspace --all-targets` | `cargo fmt --all` | `cargo check --workspace --tests` |
| 2 | `package.json` (pm: `pnpm-lock.yaml` → pnpm, `yarn.lock` → yarn, else npm) | `<pm> run build` if `scripts.build` | `<pm> test` if `scripts.test` and it isn't npm's placeholder `no test specified` | `<pm> run lint` if `scripts.lint` | `<pm> run format` if `scripts.format` | `<pm> run typecheck` if `scripts.typecheck`, else `<pm> exec tsc --noEmit` if `tsconfig.json` |
| 3 | `pyproject.toml` / `setup.py` / `requirements*.txt` / `pytest.ini` / `tox.ini` (runner: `uv.lock` → `uv run `, `poetry.lock` → `poetry run `, else none) | – | `<run>python -m pytest` | `<run>ruff check .` if `[tool.ruff]` or `ruff.toml` | `<run>ruff format .` if ruff, `<run>black .` if `[tool.black]` | `<run>mypy .` if `[tool.mypy]` or `mypy.ini` |
| 4 | `go.mod` | `go build ./...` | `go test ./...` | `go vet ./...` | `gofmt -w .` | – |
| 5 | `*.sln` or `*.csproj` at the root (first sorted) | `dotnet build` | `dotnet test` | – | `dotnet format` | – |
| 6 | `gradlew` / `build.gradle(.kts)` (`./gradlew`, else `gradle`) | `<g> assemble` | `<g> test` | – | – | – |
| 7 | `pom.xml` | `mvn -q -DskipTests package` | `mvn -q test` | – | – | – |
| 8 | `Makefile` | `make build` if a `build:` target, else `make` if an `all:` target | `make test` if a `test:` target | `make lint` if a `lint:` target | `make format` / `make fmt` if a target | – |

- No dependency install is detected. Monorepos and repos where a Makefile is the canonical entry set their commands
  explicitly (Q3).
- `effective(settings, dir, ctx) -> EffectiveToolchain { commands: Vec<EffectiveCommand { key, command: Option<String>,
  source: Setting|Detected|None, wrapped }>, ecosystem, env: Vec<(String, String)> }`:
  - for each key, a setting wins (`""` → none), else detection fills it in;
  - the wrapper is applied to `build` and `test`;
  - `env` is expanded with the worktree context `ctx`.

### 3.4 How runs and agents see it

- **Where it is computed.** `RunPlan` gets `toolchain: Option<EffectiveToolchain>`.
  - New: `Engine::finish_placement(&self, plan: &mut RunPlan)` computes `effective` against the plan's **final** directory
    (`plan.worktree` path or `plan.workspace`), with the worktree context for `{{ worktree.* }}`.
  - `start_run` calls it right before `launch`, after the optional second `resolve_placement` under the worktree lock. So
    it always uses the final placement, with or without the lock.
  - `plan_run` stays free of side effects and does no detection; dry checks that only call `plan_run` don't pay for it.
  - Project-less runs get `None`.
- **What nodes see.** `launch` appends to the run's `extra_env`:
  - `FORGE_CMD_BUILD`, `FORGE_CMD_TEST`, `FORGE_CMD_TEST_FULL`, `FORGE_CMD_LINT`, `FORGE_CMD_FORMAT`, `FORGE_CMD_TYPECHECK` (empty string when
    none);
  - `FORGE_TOOLCHAIN` (the detected ecosystem, or `settings`);
  - the expanded `toolchain.env`, placed **before** the `worktree_env` entries, so those override it.
- **The log line.** `launch` writes one line on the root execution, e.g. "toolchain: test = `…` (setting), build = `…`
  (detected: cargo)". `launch` runs once per run, unlike `plan_run`.
- **Sub-pipeline children** start through `start_run` too, so they get their own `finish_placement` with the same
  project and worktree.
- **MCP `update_project`** accepts `toolchain` and returns the new effective commands (computed for the main workspace).
  The tool description says to prefer `toolchain` over copying a built-in pipeline to change its commands.
- **MCP `get_toolchain`** (Prime) and **REST `GET /api/projects/{id}/toolchain`** (viewer) return `{settings, detected:
  {ecosystem, commands}, effective}` for the main workspace. `PATCH /projects/{id}` (admin) accepts `toolchain`.
- **UI** (`ProjectDetails.tsx`, new `ToolchainSection.tsx`):
  - the five commands with the effective text, a source badge (`setting`, `detected · cargo`, `none`) and a "wrapped"
    marker;
  - below them, `env` and `test_wrapper`;
  - read-only, with a hint "Ask Prime, or PATCH `toolchain`".
- `prime_prompt.md` gets one sentence that names no particular project: "To change how a project builds or tests, set
  `toolchain` with `update_project`; don't copy a built-in pipeline for that."

### 3.5 `dev-loop` and `feature`

`dev-loop.yaml`:

- **`commands`** (new; display "build & test commands"). A plain bash task that resolves input first, then
  `$FORGE_CMD_*`, for test and build:
  - outputs `test`, `build`, `lint` (`$FORGE_CMD_LINT`), `checks` (`$FORGE_CMD_TYPECHECK` in backticks, or today's
    wording when unset) and `format` (a sentence naming `$FORGE_CMD_FORMAT`, or empty);
  - it is a plain task, not an `if`, because a negative `if` skips all its declared outputs, and build, lint and
    checks are needed whether or not a test command is known;
  - outside a project the env vars are unset, which behaves exactly like today.
- **`given_cmd`** (display "test command known?") stays as the gate: it reads `commands.test` instead of the input.
- **`find_cmd`** (the haiku agent) stays, gated on `given_cmd.negative`, as the last resort.
- **`build`** reads `commands.build` and `commands.lint`:
  1. If the build command is non-empty it runs. On failure the task reports the build failure and stops.
  2. If the build is green **or was skipped** (empty build command) and lint is non-empty, lint runs in the same task. A
     lint failure is reported as a build failure ("lint exit code N; last lines …").
  3. With both empty, the task reports "no build or lint command; skipped" and passes (as today).
- **`code` prompt**: "At most run a fast check: `{{ inputs.checks }}`" (today's wording when empty), and "run
  `$FORGE_CMD_FORMAT` before you finish if it is set".
- **The contract only grows**: inputs `task`, `test_command`, `build_command` and the optional `full_test_command`; outputs `done`,
  `rounds`, `review`, `build`, `tests` and `full_tests`. Project copies and `feature` stay valid (`subpipelines.md` §6).
- **Changed-only rounds, one full run (`test_full`).**
  - The `test` command is what every round runs, ideally only the tests of what changed (`scripts/test-changed.sh` does that
    from the git diff); `test_full` is the complete suite and is never detected, so unset it equals `test`.
  - `dev-loop`'s `commands` node resolves the full command: input `full_test_command`, else `FORGE_CMD_TEST_FULL`.
    The `full_tests` task falls back to the round's test command and runs after `checks_ok` (reviewer approved, build and tests
    green on the same version), before the `human` review step; `full_red` loops a failure back into `work` as `full` with the
    output tail. The next round runs the changed-only tests again, then the full suite again.
- **Final `commit` step.** After `full_red` is negative and before the `human` review, the `commit` task commits whatever the
  coder left uncommitted, so a backlog merge never meets a dirty worktree. Coders may still commit; it is optional.
  - Only in a worktree run (`FORGE_WORKTREE` set); in the main workspace it is skipped unless the input `commit_in_workspace`
    is `true`. A clean tree (or a non-git folder) is a no-op; the `commit` output is then the current `HEAD`.
  - `git add -A` (so `.gitignore` applies), then it refuses (unstages, reports, `commit_red` loops it back into `work` as
    `commit`) when a file is over `commit_max_file_kb` KiB (default 5120) or looks like a build artefact (`target/`,
    `node_modules/`, `dist/`, `build/`, `*.exe`, `*.dll`, `*.o`, `*.pyc`, ...). Note that this also refuses legitimate
    source directories named `build` or `dist`; the coder then has to commit those itself.
  - "Worktree run" means `FORGE_WORKTREE_PATH` is the step's own folder, so an `FORGE_WORKTREE*` inherited from an outer
    Forge run never makes the main workspace look like a worktree.
  - Message: the first line of the task, a blank line, the first line of the coder's summary. Identity: `FORGE_GIT_NAME` /
    `FORGE_GIT_EMAIL` (project setting, repository config, branch tip author, else `Claude Forge`; as `merge_worktree`).
  - Outputs `commit` (the hash) and `commit_report`.
  - The step is skipped (it reports so and passes) when the full command equals the round's test command: that already ran.
  - The `test_wrapper` wraps `test_full` like `test`.

`feature.yaml` needs **no change**. `dev` leaves `test_command` unset when the caller does, so the child's `commands` node
reads `FORGE_CMD_TEST` and `FORGE_CMD_BUILD` for the same project and worktree. `feature` deliberately doesn't wire
`build_command` or `full_test_command`, because a project copy of dev-loop without that input would break the contract.

Other pipelines can opt in by reading `$FORGE_CMD_*` in their task scripts. This is documented in `docs/graph-model.md`.

## 4. Data and types that change (summary)

| Item | Change |
|---|---|
| `forge-pipeline/src/library.rs` | `ORIGIN_SHARED`, `ComponentLibrary::canonical`, `PipelineRef`, `base_name` |
| `forge-pipeline/src/validate.rs` | `validate_component_as`; canonical chain; `base_name` in the `self-improve` guard; ref syntax diagnostics |
| `forge-engine/src/library.rs` | Scoped, versioned entries; `SharedView`; ref lookups; richer `PipelineEntry` |
| `forge-engine/src/shared_library.rs` (new) | `SharedLibrary` store (owner, versions, publish, delete) |
| `forge-engine/src/toolchain.rs` (new) | `Toolchain`, `detect`, `effective`, `wrap` |
| `forge-engine/src/projects.rs` | `Project.library`, `Project.toolchain`, `ProjectPatch.{library, toolchain}` |
| `forge-engine/src/model.rs` | `Run.pipeline_source: Option<String>`; `RunParent.chain` doc: canonical ids; `StartRunRequest.resolved_source` (serde skip) |
| `forge-engine/src/engine/mod.rs` | `project_library` / `library` (renamed doc) / `builtin_library`; `plan_run` records `pipeline_source`; `check_child_nesting` on canonical ids; `RunPlan.{pipeline_source, toolchain}`; `finish_placement`; `launch` env + log line |
| `forge-engine/src/engine/subpipeline.rs` | Pushes `pipeline_source` into the chain; sets `resolved_source` |
| `forge-engine/src/knowledge/mod.rs`, `insights/scope.rs`, `engine/improvements.rs` | `base_name`; `builtin_library()` |
| `forge-engine/src/events.rs` | `library.published`, `library.deleted` |
| `forge-engine/src/pipelines/dev-loop.yaml` | Section 3.5 (`feature.yaml` unchanged) |
| `forge-server/src/mcp/{defs,prime}.rs`, `overseer_api.rs` | Section 2.10 |
| `forge-server/src/library_api.rs` (new), `projects_api.rs` | Section 2.11 |
| `ui/src/pages/LibraryPage.tsx`, `components/project/ToolchainSection.tsx`, `util/diff.ts` (moved), `api/types/library.ts` | Sections 2.12, 3.4 |

## 5. Edge cases

- **A shared name equal to a project copy**: the project copy wins. The shared entry shows "shadowed by project" in that
  project's view.
- **A shared name equal to a built-in or library entry**: it needs `shadow: true` (admin or overseer only) and is badged
  "shadows built-in/library".
- **Prime publishing to a name another project owns**: refused, with the message naming the owner and telling it to ask
  the overseer or an admin.
- **All versions of a name deleted**: the meta stays with its owner, and plain refs fall through to library or built-in.
  Only `purge` frees the name.
- **Deleting the latest version**: `latest` falls back to the previous version. A running run keeps its snapshot.
- **Deleting a pinned version**: refused with the list of projects, unless an admin uses `force`. After a forced delete,
  the projects' runs fail at `plan_run` with a clear error.
- **References by `@N` to a deleted version**: they become validation errors. The delete response lists the pipelines that
  mention the id.
- **Concurrent publishes**: serialized by the store mutex.
- **Children that follow latest**: a child starting mid-parent may pick up a newer version, as with project copies today.
  A pin avoids it.
- **Cycles through scopes**:
  - `project/x` → `shared/x@3` → plain `x` (which resolves to `project/x`) is caught by validation at the third level, and
    by `check_child_nesting` at run time if a copy changes later.
  - `project/dev-loop` → plain `dev-loop` is caught at the first level.
- **Chains written before the upgrade**: `check_child_nesting` compares base names for entries without `/`.
- **Scoped refs to guarded pipelines**: `builtin/self-improve` / `shared/…` refs of reserved names get the same guards
  (and can't be published anyway).
- **Detection in an empty or unknown repo**: every command is none, and `dev-loop` falls back to the agent as today.
- **`commands.test = ""` with an empty input**: `dev-loop` uses the agent (Q4).
- **Empty build command, lint set**: lint runs (section 3.5).
- **Wrapper quoting**: commands containing `'` are escaped; a unit test covers it.
- **Project-less runs**: no `FORGE_CMD_*`, no pins, neutral view. Unchanged.
- **Archived projects**: library reads work. Pins can't change (`PATCH` already refuses archived projects).

## 6. Migration of today's project copies

Nothing moves automatically. Project copies keep winning until someone acts. Forge classifies them so a human, Prime or
the overseer can act:

- `classify(copy, builtin) -> Same | DefaultsOnly{inputs} | Modified`:
  - it compares the parsed specs as `serde_json` values, ignores `description`, and compares input `default`s
    separately;
  - when the inputs whose defaults differ are `test_command` / `build_command`, the hint is "move to `toolchain`
    settings".
- The result appears as the `GraphsSection` badge and as `compared_to_builtin` in `list_pipelines` / `GET /api/library`
  for project entries.
- Copies that are `Modified` but identical across several projects are candidates for `publish_pipeline` by the overseer
  (owner `forge`). This is a manual, reviewed step.

## 7. Testing

The tests use no Claude CLI and no network, with fake runtimes and temp dirs that the tests create themselves.

- **forge-pipeline**:
  - `PipelineRef::parse` and `base_name` on good and bad forms;
  - `validate_component_as`:
    - with root `project/dev-loop`, a library where plain `dev-loop` resolves to `project/dev-loop` reports a cycle at
      the first level;
    - `project/dev-loop` → `builtin/dev-loop` is not a cycle;
    - `x` → `shared/x` → `x` is a cycle;
  - a `shared` origin label in contract diagnostics;
  - `pipeline: builtin/self-improve` with `scope: all` is refused (and so is `self-improve@1`).
- **forge-engine `library.rs`**:
  - lookup order across the four scopes, and pins vs latest vs `@N`;
  - a missing pinned version gives an error;
  - `effective` / `shadowed_by` / `canonical`;
  - one namespace across kinds;
  - `uses_workers` through `component: shared/x`.
- **`shared_library.rs`**:
  - versions are monotonic and never reused;
  - identical text is a no-op;
  - owner rules: Prime of `a` can't publish to or delete a name owned by `b`; the overseer can; only admin/overseer may
    change the owner;
  - `shadow` is required for built-in **and** library names, and refused for Prime;
  - reserved names are refused, also via `shadow`;
  - delete with pins (refused, then `force`), and `purge`;
  - neutral-view validation errors (a project-only ref, `project/` refs).
- **Run-time cycle and identity** (`crates/forge-engine/tests/`):
  - `pipeline_source` is recorded for top-level and child runs (via `resolved_source`);
  - `RunParent.chain` holds canonical ids;
  - `check_child_nesting` refuses a child whose canonical id is in the chain, also when the request used another spelling
    (`project/x` vs plain `x`), in a test where a project copy is changed to self-reference after the parent started;
  - legacy chain entries without `/` are matched by base name;
  - `check_run_preconditions` and `resolve_scope` see through `builtin/…` refs.
- **`toolchain.rs`**:
  - one fixture dir per ecosystem row, plus precedence (Cargo + package.json → cargo);
  - npm's placeholder test script is ignored;
  - the pm is picked from the lockfile;
  - Makefile targets;
  - `effective` with settings / `""` / absent;
  - wrapper quoting;
  - `env` expansion with a worktree context.
- **Engine integration**:
  - `start_run` in a worktree: `FORGE_CMD_*` and `toolchain.env` come from the **final** placement, and `worktree_env`
    overrides `toolchain.env`;
  - `plan_run` alone does no detection;
  - the log line appears exactly once, on the root execution;
  - built-in `dev-loop` with fake coder and reviewer and `toolchain.commands.test = "exit 0"` passes without `find_cmd`;
  - an empty build with a failing lint loops back as a build failure;
  - a `feature` → `dev-loop` child gets the same env.
- **Server**:
  - `route_policy.rs` rows for every new route;
  - `mcp_surfaces.rs` rows for `publish_pipeline`, `delete_shared_pipeline`, `get_toolchain`, and the changed
    `list_pipelines` / `get_pipeline` / `update_project`;
  - MCP tests for the owner and `shadow` rules on the Prime and overseer surfaces.
- **UI** (`ui/tests`):
  - `LibraryPage` badges and filters;
  - `ToolchainSection` source badges;
  - `diff.ts` (moved tests);
  - role-gated buttons.

## 8. Replacing this project's `dev-loop` copy (done by Prime, after step 6 is deployed)

Prime follows these steps in its own project chat. The implementing coder never edits the data folder.

1. Call `get_pipeline {name: "project/dev-loop"}` and `get_pipeline {name: "builtin/dev-loop"}`, then compare them.
   `compared_to_builtin` says `DefaultsOnly` or `Modified`.
2. Write down the copy's test and build commands (input defaults, or the command lines hard-coded in its task scripts)
   and how it calls the build-slot script.
3. If the copy differs only in those, call:

   ```json
   update_project { "toolchain": {
     "commands": { "build": "<the copy's build command>", "test": "<the copy's test command>" },
     "test_wrapper": "<the slot script invocation with {{ command }}>" } }
   ```

   Other structural changes: keep the copy and report them to the human (as a proposal for the built-in). Don't delete it.
4. Call `get_toolchain` and check that the effective `build` / `test` are the wrapped commands with source `setting`.
5. Run `builtin/dev-loop` once on a trivial task in a worktree (or let the next backlog item do it). Check in the run log
   that the toolchain line names the same commands and that the build slot was used.
6. Call `delete_pipeline {name: "dev-loop"}`. `dev-loop` and `feature` in this project now resolve to the built-in.
   Backlog items and triggers that name `dev-loop` need no change.
7. Rollback: `save_pipeline` with the text from step 1, which Prime keeps in its reply.

## 9. Incremental plan (one commit each; tree clean after each)

| # | Commit | Content | Tests |
|---|---|---|---|
| 1 | `pipeline: scoped pipeline refs and canonical cycle chain` | `PipelineRef`, `base_name`, `ORIGIN_SHARED`, `canonical`, `validate_component_as`, canonical chain, `base_name` in the `self-improve` guard; the grep from section 2.8 | forge-pipeline unit tests |
| 2 | `engine: shared pipeline library store and scoped lookup` | `shared_library.rs` (owner, shadow, reserved), `FileLibrary` scopes / versions / pins, `project_library` / `library` / `builtin_library` with renamed comments ("library" vs "shared"), `Project.library` + patch, `Run.pipeline_source`, `StartRunRequest.resolved_source`, canonical `RunParent.chain` + `check_child_nesting`, `base_name` in `check_run_preconditions` / `resolve_scope`, the `engine/improvements.rs:132` fix, events, `layering.rs` | engine unit and integration tests (section 7) |
| 3 | `server: library REST and MCP tools` | `library_api.rs`, project pipeline `PUT` / `DELETE`, `GET`s that accept refs, Prime and overseer tools with the owner and `shadow` rules, `route_policy` / `mcp_surfaces` rows, `docs/projects-api.md` | server tests |
| 4 | `ui: library page with scopes, publish, copy, diff and pins` | `LibraryPage`, the `diff.ts` move, `GraphsSection` badges and link, `RunView` source | `npm test`, `npm run build` |
| 5 | `engine: project toolchain settings and detection` | `toolchain.rs`, `Project.toolchain` + patch, `RunPlan.toolchain`, `finish_placement` in `start_run`, env and log line in `launch`, `get_toolchain`, `update_project` field, `GET /projects/{id}/toolchain`, route and MCP rows, `prime_prompt.md` sentence | unit, integration and server tests |
| 6 | `engine: dev-loop reads the project toolchain` | `dev-loop.yaml` (section 3.5); migration `classify` + `compared_to_builtin` landed with step 3, whose list needs it | engine integration tests with fake runtimes |
| 7 | `ui: effective toolchain in project details` | `ToolchainSection`, types | UI tests |
| 8 | `docs: shared library and toolchain` | `README.md` (Concepts: scopes, refs, owners, toolchain; feature list), `ARCHITECTURE.md` (new modules, lookup and identity flow), `AGENTS.md` (new modules under "Where things live"; `shared_library` in the store layering list), `docs/graph-model.md` (ref grammar, scopes, `FORGE_CMD_*`), `docs/design/subpipelines.md` (canonical chain, `resolved_source`, refs, late binding including shared), `docs/projects-api.md` check; mark this design implemented. Screenshots: add the Library page and regenerate the project details shot (`scripts/screenshots.ps1`, seeding one shared entry through the new REST route). | – |
| – | (not a commit) | Prime migrates this project (section 8) after a deploy the human triggers | – |

Steps that add user-visible behaviour update the docs they touch in the same commit (definition of done). Step 8 covers the
cross-cutting docs and the screenshots.

## 10. What this deliberately does not do

- No semver, ranges, tags or channels. Versions are integers; pin or follow latest.
- No editing of a shared version in place and no "deprecate" flag. Rollback is pinning, deleting a version or republishing
  older text.
- No per-user or per-team visibility in shared. It is Forge-wide; owners only limit who may change a name.
- No automatic migration or deletion of project copies, and no automatic publishing.
- No dependency install in detection, and no detection below the repo root.
- No toolchain edit dialog in the UI. Prime sets it with `update_project`; admins can `PATCH`.
- No change to the pipeline language beyond the ref syntax, and no new node kinds.
- No "human review in VS Code" (Q1).

## 11. Open questions (for the human)

1. **Human review in VS Code.** The backlog title names it, but the brief describes only parts (1) and (2). Should it get
   its own design (e.g. answering approval questions and reviewing a worktree diff from the extension's panel)?
2. **Detection in Rust.** The design uses a pure Rust function instead of a shell script (the reviewer agreed). Should
   Forge also ship it as `forge toolchain detect <dir>` for use outside Forge?
3. **Makefile precedence.** Language markers rank before a Makefile. Should a Makefile with a `test:` target rank first?
4. **"Never run tests"** in `dev-loop`. `commands.test: ""` currently falls through to the agent. Should it instead mean
   "skip tests, treat as green"? That would weaken the loop's guarantee, so the design leaves it out.
5. **Prime's publishes.** With the owner rules, Prime can only publish new names or new versions of its own project's
   names, and can't hide built-in or library entries. Should those publishes additionally need a human approval question
   (`ask_human`, direct)?
