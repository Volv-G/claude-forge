//! Tool definitions of Prime's own tools and of the event tools.

use super::*;

pub(super) fn event_tool_defs() -> Vec<Value> {
    vec![
        tool(
            "list_events",
            "List this project's recent events (run.finished, run.failed, question.answered, page.*, webhook.received, …), oldest first. See docs/events.md.",
            json!({
                "limit": {"type": "integer", "description": "how many (default 20, max 100)"},
                "type_prefix": {"type": "string", "description": "only types starting with this, e.g. `run.` or `page.click`"},
            }),
            &[],
        ),
        tool(
            "emit_event",
            "Publish an event on this project's event bus (actor: you, source: manual). Events with `targets` are delivered to them; a target `prime` sends you the event as a message.",
            json!({
                "type": {"type": "string", "description": "dotted lowercase name, e.g. `deploy.done` (^[a-z][a-z0-9_]*(\\.[a-z0-9_]+)+$, max 64 chars)"},
                "data": {"description": "any JSON payload"},
                "targets": {"type": "array", "items": {"type": "string"}, "description": "optional recipients: `prime`, `worker:<role>` (the role's worker in the main workspace) or `worker:<role>@<worktree>`"},
            }),
            &["type"],
        ),
    ]
}

pub(super) fn worker_type_enum() -> Vec<&'static str> {
    forge_engine::worker_types::WORKER_TYPES.iter().map(|t| t.id).collect()
}

pub(super) fn worker_type_description() -> String {
    let list = forge_engine::worker_types::WORKER_TYPES.iter().map(|t| format!("{}: {}", t.id, t.summary)).collect::<Vec<_>>().join("; ");
    format!("optional built-in type to link the role to ({list}). Omitted = keep the current type; \"\" = detach (custom role, `role` is the full instruction text)")
}

/// Prime's own tools: pipelines, roles, worktrees and runs.
pub(crate) struct ProjectTools;

impl ToolSet for ProjectTools {
    fn defs(&self) -> Vec<Value> {
        let s = |d: &str| json!({"type": "string", "description": d});
        vec![
            tool(
                "list_pipelines",
                "List the pipelines (and components) this project can use, from every scope: `project` (its own copies), `shared` (Forge-wide, versioned), `library` (configured folders) and `builtin`. A plain name resolves project > shared (pinned or latest) > library > builtin; each entry says whether it is `effective` or `shadowed_by` another scope, and project copies say how they compare to the built-in (`compared_to_builtin`).",
                json!({
                    "scope": {"type": "string", "enum": ["all", "project", "shared", "library", "builtin"], "description": "only this scope (default all)"},
                    "kind": {"type": "string", "enum": ["pipeline", "component"], "description": "only this kind"},
                }),
                &[],
            ),
            tool(
                "get_pipeline",
                "Get a pipeline's YAML, problems, scope, version and canonical id. `name` is a reference: a plain name (resolved project > shared > library > builtin) or `project/x`, `shared/x`, `shared/x@2`, `library/x`, `builtin/x`. Shared ones include owner and versions.",
                json!({"name": s("pipeline reference, e.g. `dev-loop`, `builtin/dev-loop`, `shared/dev-loop@2`")}),
                &["name"],
            ),
            tool(
                "publish_pipeline",
                "Publish a pipeline or component to the Forge-wide shared library as a new version (versions never change; projects follow the latest unless they pin one). You may publish new names (your project becomes the owner) and new versions of names your project owns; names of built-in or library entries can't be shadowed. The text must validate without any project: publish referenced pipelines first.",
                json!({
                    "name": s("shared name (default: the YAML `name:`)"),
                    "yaml": s("the text to publish"),
                    "from_project": {"type": "boolean", "description": "publish this project's own copy of `name` instead of `yaml`"},
                    "kind": {"type": "string", "enum": ["pipeline", "component"], "description": "optional check of what the text is"},
                    "notes": s("what changed in this version"),
                }),
                &[],
            ),
            tool(
                "get_usage_hold",
                "Whether Forge is waiting for a Claude usage limit to reset: the Forge-wide hold (until when, scope, who hit it), whether one session is probing, and how many agent nodes and chats wait. Read-only.",
                json!({}),
                &[],
            ),
            tool(
                "get_toolchain",
                "This project's toolchain: the `settings` (update_project `toolchain`), what auto-detection finds in the workspace (`detected`: ecosystem and commands) and the `effective` commands runs get (FORGE_CMD_*), each with its source (setting, detected, none) and whether the test_wrapper applies.",
                json!({}),
                &[],
            ),
            tool(
                "delete_shared_pipeline",
                "Delete one version of a shared pipeline your project owns. Refused while a project pins that version. Returns the pipelines that still mention it.",
                json!({"name": s("shared name"), "version": {"type": "integer", "description": "the version to delete"}}),
                &["name", "version"],
            ),
            tool("validate_pipeline", "Validate pipeline YAML without saving it.", json!({"yaml": s("pipeline YAML")}), &["yaml"]),
            tool(
                "save_pipeline",
                "Validate and save a pipeline into this project (creates or replaces it). Not saved if it has errors.",
                json!({"yaml": s("pipeline YAML (its `name:` is the pipeline name)"), "name": s("optional; must match the YAML name if both are set")}),
                &["yaml"],
            ),
            tool("delete_pipeline", "Delete one of this project's pipelines.", json!({"name": s("pipeline name")}), &["name"]),
            tool("list_roles", "List this project's roles (name, type, resolved definition and, per place the role works in, its worker: labels, memory, busy).", json!({}), &[]),
            tool(
                "delete_role",
                "Delete a role (and the memory of all its workers). Refused while one of its workers is busy or the role still owns worktrees (remove or merge those first).",
                json!({"name": s("role name")}),
                &["name"],
            ),
            tool(
                "update_project",
                "Change this project's settings: Prime's model, the env vars for runs in worktrees, the description, the toolchain commands, the app setting (throwaway app instances), the shared library pins. Only the given fields change.",
                json!({
                    "prime_model": s("model for Prime (opus, sonnet, haiku or a full id like claude-opus-4-5; `auto` is not allowed for Prime); empty string = default; applies from its next session"),
                    "prime_effort": s("effort for Prime (low, medium, high, xhigh, max); empty string = default. Refused when the model doesn't support it (haiku supports none)"),
                    "models": {"type": "object", "properties": {"type_defaults": {"type": "object", "additionalProperties": {"type": ["object", "null"], "properties": {"model": {"type": "string"}, "effort": {"type": "string"}}}, "description": "per built-in type (coder, reviewer, ...) the project's default {model?, effort?}; MERGED into the current map, null or {} removes one. Beats the type's shipped model, loses to the role's own and a node's"}, "selection": {"type": "string", "enum": ["off", "advise", "auto"], "description": "the model optimizer's mode (default off)"}, "allowed": {"type": "array", "items": {"type": "string"}, "description": "models the optimizer may choose from, cheapest first (replaces the list; default haiku, sonnet, opus)"}}, "description": "the project's model settings"},
                    "worktree_env": {"type": "object", "additionalProperties": {"type": "string"}, "description": "env var templates for runs in a worktree (values may use {{ worktree.id|name|worker|slug|path }}; `worker` is the owning role); REPLACES the whole map, {} clears it"},
                    "worktree_seed": {"type": "array", "items": {"type": "object", "properties": {"from": {"type": "string"}, "to": {"type": "string"}}, "required": ["from"]}, "description": "build folders of NEW worktrees seeded by copying a template folder: [{from, to?}] (`to` is a path template over {{ worktree.* }}, default the CARGO_TARGET_DIR template of worktree_env); same validation as REST PATCH; REPLACES the list, [] turns it off (see docs/worktrees.md)"},
                    "pin_roots": {"type": "array", "items": {"type": "string"}, "description": "absolute folders file pins may point into besides the workspace, the attachments folder and folders of active access grants: existing folders, not a drive root, not the user profile folder, not a system, Forge data or program folder; REPLACES the list, [] clears it (see docs/design/pins.md)"},
                    "worktrees_dir": {"type": "string", "description": "absolute folder where NEW worktrees are created (<dir>/<project>/<role>/<name>), e.g. on another drive; \"\" = default under the data folder. Existing worktrees stay where they are. Refused: relative paths, inside the workspace, or a parent of the data folder/workspace/user profile"},
                    "worktree_cleanup": {"type": "array", "items": {"type": "string"}, "description": "folders (absolute path templates containing {{ worktree.slug }}, e.g. the worktree's CARGO_TARGET_DIR) that Forge deletes when a worktree is merged or removed; REPLACES the list, [] turns it off. Default when unset: the CARGO_TARGET_DIR template of worktree_env. Paths that are, or contain, the worktree, the data folder, the workspace or the user profile are refused"},
                    "git_identity": {"type": "object", "properties": {"name": {"type": "string"}, "email": {"type": "string"}}, "description": "committer identity {name, email} for commits Forge makes (rebase in merge_worktree); {} clears it. Default: the repo's git config, then the branch tip author, then Claude Forge <forge@localhost>"},
                    "description": s("project description (empty clears it)"),
                    "worker_context": s("deployment/operational rules added to EVERY worker's prompt (all roles) (max 4000 chars; empty clears it). Readable by every user of this Forge and part of the run logs: never put keys, tokens or passwords here"),
                    "knowledge": {"type": "object", "properties": {"auto_recall": {"type": "boolean"}, "k": {"type": "integer"}}, "description": "knowledge base settings: auto_recall (default true: relevant notes are added to every agent prompt and Prime turn) and k (notes per prompt, 1-10, default 3)"},
                    "library": {"type": "object", "properties": {"pins": {"type": "object", "additionalProperties": {"type": ["integer", "null"]}}}, "description": "shared library settings: `pins` maps a shared name to the version this project uses (MERGED; null unpins = follow the latest version)"},
                    "toolchain": {
                        "type": "object",
                        "properties": {
                            "commands": {"type": "object", "properties": {"build": {"type": ["string", "null"]}, "test": {"type": ["string", "null"], "description": "what the loop runs every round (ideally only what the change touches)"}, "test_full": {"type": ["string", "null"], "description": "the complete suite, run once at the end; empty = same as test"}, "lint": {"type": ["string", "null"]}, "format": {"type": ["string", "null"]}, "typecheck": {"type": ["string", "null"]}}, "description": "bash commands; MERGED: a string sets one (\"\" = explicitly none), null removes it (back to auto-detect)"},
                            "env": {"type": "object", "additionalProperties": {"type": "string"}, "description": "env vars for every run of the project (values may use {{ worktree.* }}); REPLACES the map. worktree_env wins where both set a variable"},
                            "test_wrapper": s("wraps the build and test commands, e.g. `bash scripts/slot.sh {{ command }}` ({{ command }} becomes the single-quoted command); \"\" clears it"),
                        },
                        "description": "how this project builds and tests: the built-in pipelines (dev-loop, feature) use these commands when their inputs are empty (runs get them as FORGE_CMD_BUILD/TEST/LINT/FORMAT/TYPECHECK). Unset commands are auto-detected from the repository (cargo, npm/pnpm/yarn, python, go, dotnet, gradle/maven, make). Prefer this over copying a built-in pipeline to change its commands. No secrets: readable by every user and in run logs. The reply includes the effective commands",
                    },
                    "app": {
                        "type": "object",
                        "properties": {
                            "start": s("bash command that starts the app; must contain {{ port }} (and should bind {{ host }}, 127.0.0.1); builds nothing; \"\" clears it"),
                            "ready_path": s("path that answers 2xx/3xx once the app is ready (default /)"),
                            "ready_timeout_secs": {"type": "integer", "description": "5..300, default 60"},
                            "env": {"type": "object", "additionalProperties": {"type": "string"}, "description": "extra env (templates: {{ port }}, {{ url }}, {{ instance.dir }}, {{ worktree.path }}); REPLACES the map; FORGE_* run variables and names with TOKEN or MCP are refused"},
                            "seed": s("bash command run once after ready (may use {{ url }}); \"\" clears it"),
                            "seed_timeout_secs": {"type": "integer", "description": "5..600, default 120"},
                            "cwd": {"type": "string", "enum": ["worktree", "workspace"], "description": "where it runs (default worktree: the caller's checkout)"},
                            "max_lifetime_mins": {"type": "integer", "description": "1..480, default 30"},
                            "max_instances": {"type": "integer", "description": "per project, 1..10, default 2"},
                        },
                        "description": "how agents start a throwaway instance of this project's app (app_start) for previews and screenshots; only the given fields change, null resets one. No secrets: readable by every user",
                    },
                    "human_review": s("the project's human review policy: always | until_waived | never; \"\" or inherit clears it (default never)"),
                }),
                &[],
            ),
            tool(
                "set_review_policy",
                "Set the human review policy (when a person must review a change or design before a run counts as done) of a run family, a backlog or this project. Use it when the user asks for it; deciding reviews is the user's own act.",
                json!({
                    "scope": {"type": "string", "enum": ["run", "backlog", "project"], "description": "run: the run family (its root run; beats every other level); backlog: a backlog's setting; project: the project's default"},
                    "id": s("the run id (scope run) or the backlog id (scope backlog, default `main`); not used for project"),
                    "policy": {"type": "string", "enum": ["always", "until_waived", "never", "inherit"], "description": "always: every review step asks; until_waived: asks, and \"approve going forward\" switches the scope to never; never: no human reviews; inherit: clear this level"},
                }),
                &["scope", "policy"],
            ),
            tool(
                "define_role",
                "Create or redefine a role (keeps the memory of its workers). Agent nodes use it with `role: <name>`. Prefer define_role(name, type) with a built-in type: instructions, model, permissions and tools come from the type and `role` is only extra instructions. Redefining replaces every field (extras and overrides) but keeps the type unless `type` is given; `type: \"\"` detaches (then `role` is the full instruction text: copy resolved.role from list_roles).",
                json!({
                    "name": s("lowercase role name, e.g. coder"),
                    "type": {"type": "string", "enum": worker_type_enum(), "description": worker_type_description()},
                    "kind": s("optional kind marker: `investigator` = the role that records knowledge (remember/promote) and is used by the `investigate` pipeline. Omitted = the type's kind (typed role) or unchanged (type: \"\" detach); \"\" = none. Linking an existing investigator to a type without that kind clears it unless you pass kind: \"investigator\""),
                    "role": s("standing instructions (system prompt) of the role. Required without a type; with a type it is only EXTRA instructions appended to the template role (e.g. an auditor's \"Your area: ...\")"),
                    "model": s("sonnet, opus, haiku, a full id like claude-opus-4-5, or `auto` (let the model optimizer pick, see the project's models.selection); optional: a typed role inherits the project's default for its type, then the type's"),
                    "effort": s("low | medium | high | xhigh | max (optional; refused together with a model that doesn't support it, e.g. haiku). Redefining replaces it: omit to clear"),
                    "permission_mode": s("default | acceptEdits | plan | bypassPermissions (optional)"),
                    "allowed_tools": {"type": "array", "items": {"type": "string"}, "description": "e.g. [Read, Edit, Write, Glob, Grep, Bash]"},
                    "disallowed_tools": {"type": "array", "items": {"type": "string"}},
                }),
                &["name"],
            ),
            tool(
                "label_worker",
                "Set the labels of one WORKER: a role's worker in one place (the main workspace or one of its worktrees). Labels say what that worker is dedicated to (e.g. coder@coder/triggers -> [trigger system]); a role itself has no labels.",
                json!({
                    "role": s("role name"),
                    "labels": {"type": "array", "items": {"type": "string"}, "description": "short tags, e.g. [trigger system]. Max 12, 40 chars each. Replaces the worker's labels; [] clears them"},
                    "worktree": s("optional: a worktree id (<role>/<name>); omitted or \"main\" = the main workspace"),
                }),
                &["role", "labels"],
            ),
            tool(
                "allow_role_tool",
                "Add one allow rule to a role's allowed tools (merged, no duplicates; the role's type tools are kept): the fix for a worker whose tool call was denied by permissions. Use the exact tool from the denial notice: `Write`, `Edit`, `mcp__...`, or for Bash a narrow `Bash(<program>:*)`. Broad rules (bare `Bash`, `Bash(*)`, `bypassPermissions`) are refused. With `retry_run` that run of the project is restarted (cancelled if running, started again with the same pipeline and arguments).",
                json!({"name": s("role name"), "rule": s("the allow rule, e.g. `Write` or `Bash(mkdir:*)`"), "retry_run": s("optional: id of a run of this project to restart")}),
                &["name", "rule"],
            ),
            tool(
                "reset_role",
                "Forget memory (the next use starts a fresh session). A role has one worker per place it works (the main workspace and each of its worktrees), each with its own memory. With `worktree` only that place's worker is reset; without it all of the role's workers are.",
                json!({"name": s("role name"), "worktree": s("optional: a worktree id (<role>/<name>) or \"main\" to reset only the worker in that place")}),
                &["name"],
            ),
            tool(
                "create_worktree",
                "Create a git worktree owned by a role (typically a coder) so its worker there can work in parallel with the role's other workers without touching the main workspace. Needs the project workspace to be a git repo. Branch `<role>/<name>` is created from `base` (default: the branch checked out in the workspace) under Forge's data folder. Run pipelines in it with start_run's `worktree`. Only the owner should edit in it; other roles (reviewers, testers) may work there too.",
                json!({"role": s("owning role"), "name": s("worktree name, e.g. feature-x (lowercase letters, digits, - _)"), "base": s("optional base branch"), "labels": {"type": "array", "items": {"type": "string"}, "description": "1-3 short labels describing what the owning role's worker in this worktree is for (e.g. [trigger system])"}}),
                &["role", "name"],
            ),
            tool(
                "list_worktrees",
                "List worktrees (id, role, name, branch, base, path, ahead/behind vs base, dirty file count, active runs). Also cleans up stale state (missing directories, merged leftovers); unmerged work is only reported, never deleted.",
                json!({"role": s("optional: only this role's worktrees")}),
                &[],
            ),
            tool(
                "merge_worktree",
                "Merge a worktree: rebase its branch onto its base and fast-forward the base branch. On success the worktree directory, its branch and the workers' sessions in it are removed (pass keep: true to keep them). On rebase conflicts the rebase is aborted, nothing changes and the conflicting files are reported. Refused if runs are active, the worktree has uncommitted changes, or the base is checked out in the workspace with uncommitted changes to the affected files.",
                json!({"id": s("worktree id <role>/<name>"), "keep": {"type": "boolean", "description": "keep the worktree and branch after merging (default false)"}}),
                &["id"],
            ),
            tool(
                "remove_worktree",
                "Remove (abandon) a worktree: deletes its directory, its branch and the workers' sessions in it. Refused while runs are active, or if there are uncommitted changes or commits not in the base (the reply says how many would be lost) unless force: true. Use merge_worktree instead to keep the work. `abandon_worktree` is an alias.",
                json!({"id": s("worktree id <role>/<name>"), "delete_branch": {"type": "boolean", "description": "default true"}, "force": {"type": "boolean", "description": "discard uncommitted changes and unmerged commits"}}),
                &["id"],
            ),
            tool(
                "abandon_worktree",
                "Alias of remove_worktree: throw a worktree away (directory, branch, worker sessions). Needs force: true when work would be lost.",
                json!({"id": s("worktree id <role>/<name>"), "delete_branch": {"type": "boolean"}, "force": {"type": "boolean"}}),
                &["id"],
            ),
            tool(
                "start_run",
                "Start a run in this project from a saved pipeline (`pipeline`) or inline `yaml`. Returns the run id immediately.",
                json!({
                    "pipeline": s("saved pipeline name"),
                    "yaml": s("inline pipeline YAML (instead of `pipeline`)"),
                    "arguments": {"type": "object", "description": "pipeline inputs"},
                    "label": s("short human label for the run"),
                    "worktree": s("optional worktree id (<role>/<name>): the run's workspace (every node's working directory) becomes that worktree"),
                }),
                &[],
            ),
            tool(
                "run_worker",
                "Delegate one task to a role's worker without writing a pipeline: starts a one-node run in which the worker of `role` in the given place (with its memory) handles `prompt`. Returns the run id immediately; the result arrives as a [forge] message and via get_run. Use it for investigations, file sweeps, analyses, edits and other one-off work instead of doing them yourself. `role` may be a built-in type name (e.g. coder, reviewer) that isn't defined yet: the role is created from the type. If that worker is busy the run waits for it; workers of the same role in different worktrees run in parallel.",
                json!({
                    "role": s("role name (or built-in type name)"),
                    "prompt": s("the task, self-contained: the worker doesn't see this chat"),
                    "worktree": s("optional worktree id (<role>/<name>) or \"main\": the place the worker works in; default the main workspace"),
                    "outputs": {"type": "array", "items": {"type": "object", "properties": {"name": {"type": "string"}, "type": {"type": "string", "enum": ["any", "string", "number", "integer", "boolean", "object", "array"]}, "description": {"type": "string"}, "optional": {"type": "boolean"}}, "required": ["name"]}, "description": "optional structured outputs the worker must return (shown in get_run outputs)"},
                }),
                &["role", "prompt"],
            ),
            tool(
                "list_runs",
                "List this project's recent runs. Sub-runs (the child runs of sub-pipeline nodes) are hidden unless `top_level` is false; a parent says how many it has.",
                json!({"limit": {"type": "integer"}, "top_level": {"type": "boolean", "description": "only runs without a parent (default true); false lists sub-runs too"}}),
                &[],
            ),
            tool("get_run", "Status, outputs and per-node results of a run, and its sub-runs.", json!({"run_id": s("run id")}), &["run_id"]),
            tool(
                "wait_for_run",
                "Wait until a run finishes (or the timeout passes) and return its state. Use only for short runs.",
                json!({"run_id": s("run id"), "timeout_secs": {"type": "integer", "description": "default 120, max 600"}}),
                &["run_id"],
            ),
            tool(
                "get_logs",
                "Transcript/output of one node of a run (node ids like `develop/2/review`).",
                json!({"run_id": s("run id"), "node_id": s("execution id from get_run"), "tail": {"type": "integer", "description": "last N lines (default 60)"}}),
                &["run_id", "node_id"],
            ),
            tool("cancel_run", "Cancel a running run.", json!({"run_id": s("run id")}), &["run_id"]),
            tool(
                "send_to_agent",
                "Send a follow-up message to a live agent node of a running run.",
                json!({"run_id": s("run id"), "node_id": s("agent execution id"), "text": s("message")}),
                &["run_id", "node_id", "text"],
            ),
        ]
    }
}

/// `set_status`.
pub(crate) struct StatusTools;

impl ToolSet for StatusTools {
    fn defs(&self) -> Vec<Value> {
        vec![tool(
            "set_status",
            "Set this project's one-line status (at most 140 characters): what the project is focused on or waiting for right now. Shown on the overseer's project cards and in the project panel. Update it at the end of a turn when the focus changed; an empty text clears it.",
            json!({"text": {"type": "string", "description": "e.g. `Fixing flaky login tests; waiting for CI`"}}),
            &["text"],
        )]
    }
}

/// `consolidate_now`.
pub(crate) struct ConsolidateTools;

impl ToolSet for ConsolidateTools {
    fn defs(&self) -> Vec<Value> {
        let s = |d: &str| json!({"type": "string", "description": d});
        vec![tool(
            "consolidate_now",
            "Start the knowledge consolidation (\"dreaming\") now: the `consolidate` pipeline run by the investigator role over one scope merges near-duplicate notes, re-verifies stale or wrong-rated ones and maintains the topic wiki pages. Global changes are proposed to the user in one batched question. Needs a role of kind investigator. To run it on a schedule, create a trigger with a schedule source and the `consolidate` pipeline as run target (inputs: scope).",
            json!({"scope": {"type": "string", "enum": ["project", "global"], "description": "default project"}, "role": s("investigator role (default `investigator`)")}),
            &[],
        )]
    }
}

/// `deploy_forge`: only listed when self-deploy is enabled.
pub(crate) struct DeployTools {
    pub(crate) enabled: bool,
}

impl ToolSet for DeployTools {
    fn defs(&self) -> Vec<Value> {
        if !self.enabled {
            return Vec::new();
        }
        let s = |d: &str| json!({"type": "string", "description": d});
        vec![tool(
            "deploy_forge",
            "Redeploy Claude Forge itself from a git ref of this project's repo (default main): builds it in a clean checkout, stages it and triggers the privileged apply task. Forge RESTARTS about 10 s after the build finishes, which kills every running run and Prime turn, so only call it when the user asked for or approved a deploy and the change is merged and tested. Refused (unless force) while other runs are active or another project's Prime is busy; the reply lists what would be interrupted. The outcome arrives as a [forge] message after the restart.",
            json!({
                "ref": s("branch, tag or commit of this project's repo (default main)"),
                "force": {"type": "boolean", "description": "deploy even though other runs / Primes are busy (they will be interrupted)"},
            }),
            &[],
        )]
    }
}

/// `list_events` and `emit_event`.
pub(crate) struct EventTools;

impl ToolSet for EventTools {
    fn defs(&self) -> Vec<Value> {
        event_tool_defs()
    }
}

/// The tools of Prime's endpoint, in the order of `tools/list`.
#[cfg(test)]
pub(crate) fn prime_surface(self_deploy: bool) -> Surface {
    prime_surface_with(self_deploy, false)
}

/// Prime's tools; the access-grant tools only while a grant helper is paired.
pub(crate) fn prime_surface_with(self_deploy: bool, grants: bool) -> Surface {
    Surface::new(vec![
        Box::new(ProjectTools),
        Box::new(QuestionTools),
        Box::new(StatusTools),
        Box::new(crate::sessions_api::SessionTools),
        Box::new(EventTools),
        Box::new(crate::knowledge_api::KnowledgeTools { writer: false }),
        Box::new(ConsolidateTools),
        Box::new(crate::pages_api::PageTools),
        Box::new(crate::pins_api::PinTools { overseer: false }),
        Box::new(crate::backlog_tools::BacklogTools { overseer: false }),
        Box::new(crate::triggers_api::TriggerTools),
        Box::new(crate::insights_api::ImprovementReadTools { overseer: false }),
        Box::new(crate::screenshot_api::ScreenshotTools { overseer: false }),
        Box::new(crate::app_api::AppTools),
        Box::new(DeployTools { enabled: self_deploy }),
        Box::new(crate::grants_api::GrantTools { enabled: grants, exec: false }),
    ])
}

#[cfg(test)]
pub(crate) fn tool_list(self_deploy: bool) -> Vec<Value> {
    prime_surface(self_deploy).defs()
}

#[cfg(test)]
pub(crate) fn tool_names() -> Vec<String> {
    tool_list(false).iter().filter_map(|t| t["name"].as_str().map(String::from)).collect()
}
