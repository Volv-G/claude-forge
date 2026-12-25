# Worktrees

Native git worktree support for parallel work in a project. Needs the project's
workspace to be a git repository.

## Model

* A worktree is **owned by a role** (typically a coder); a role can own many.
  Id: `<role>/<name>` (name: lowercase letters, digits, `-`, `_`).
* It lives at `<data>/projects/<project>/worktrees/<role>/<name>` (or below the project's `worktrees_dir`, see "Storage location"; outside the
  user's profile, so Claude Code's `acceptEdits` works there) on branch
  `<role>/<name>`, created from a **base** branch (default: the branch
  checked out in the project workspace).
* A role that owns worktrees can't be deleted until they are removed.
* Claude Code sessions are per directory, so a role has **one worker per place
  it works**, each with its own memory: `instances[""]` = main workspace, `instances["<worktree id>"]` = a
  worktree. Instructions, model and tools are the role's and shared; labels are per worker. Busy state and the "one
  node at a time" lock are per (role, worktree) worker: the same role's workers in
  two worktrees run in parallel, a worker never twice in the same place. Old `project.json`
  files (`session_id`/`cwd`/`last_used_at` on the role) migrate to the main workspace's worker (`""`).

## The `forge-instance` marker

When a human review of a change opens (docs/design/human-review.md), Forge writes its instance id
(`<data>/instance_id`) into the plain file `forge-instance` in the checkout's own git directory:
`.git/worktrees/<name>/forge-instance` for a worktree, `.git/forge-instance` for a run in the main
workspace, which is the user's own repository. The file is never committed and is not part of any
git config. The VS Code extension compares it with the review's `forge_instance` to tell the very
checkout from a same-path one of another Forge.

## Storage location (`worktrees_dir`)

By default new worktrees go to `<data>/projects/<project>/worktrees/<role>/<name>`.
To keep them off the system drive set the project's `worktrees_dir` to an absolute
folder (e.g. `D:\forge-worktrees`): new worktrees are then created at
`<worktrees_dir>/<project>/<role>/<name>`. Set it with `PATCH /api/projects/{id}`
(`{"worktrees_dir": "D:\forge-worktrees"}`; `""` clears it) or the MCP `update_project`
tool (`worktrees_dir`). The folder is validated and created: it must be absolute (no
`.`/`..`), not inside the project workspace, not be (or contain) the data folder, the
workspace or the user's profile root, and be writable by the service account.

Changing it only affects **new** worktrees. Every worktree's path is recorded in
`project.json` when it is created, and list, run (`FORGE_WORKTREE_PATH`), merge,
remove, build-folder cleanup, housekeeping and workers all use that stored
path, never the current setting. So existing worktrees stay where they are (move them
yourself with `git worktree move` + editing the record if you ever need to) and
housekeeping works across the default location and the configured one. Forge never
deletes the `worktrees_dir` folder itself, only the worktree directories it created.

## Running in a worktree

`start_run` (REST `worktree`, MCP `worktree`, "New run" page picker) makes the
worktree the run's workspace: every node's default cwd is the worktree, role
nodes use their worker's memory for it, and nodes get `FORGE_WORKTREE=<id>` and
`FORGE_WORKTREE_PATH`, plus `FORGE_GIT_NAME` / `FORGE_GIT_EMAIL` (the commit identity `merge_worktree` uses). The
built-in `dev-loop` ends with a deterministic `commit` step that commits any uncommitted changes in a worktree (so the
merge never fails on a dirty tree); see `docs/design/pipeline-library.md`. The project setting `worktree_env` (PATCH project) adds
env vars to runs in any worktree, templated with `{{ worktree.id }}`,
`{{ worktree.name }}`, `{{ worktree.worker }}` (the owning role), `{{ worktree.slug }}` (id with `/`
replaced by `-`) and `{{ worktree.path }}`, e.g.

```json
{"worktree_env": {"CARGO_TARGET_DIR": "C:\\Users\\me\\target-{{ worktree.slug }}"}}
```

Agent nodes of a run in a worktree may use **any** role (reviewers and testers
work in the coder's worktree). Only the owner should edit there.
Parallel work = the same pipeline started once per worktree.

## Build-folder cleanup

Every worktree usually gets its own build folder (`CARGO_TARGET_DIR` via `worktree_env`),
several GB each. The project setting `worktree_cleanup` lists path templates (same
variables as `worktree_env`) that Forge **deletes** when a worktree is merged (with
removal) or removed/abandoned:

```json
{"worktree_cleanup": ["C:\Users\me\target-{{ worktree.slug }}"]}
```

* **Default:** while `worktree_cleanup` is unset and `worktree_env` sets
  `CARGO_TARGET_DIR`, that template is the (implicit) cleanup path. `[]` turns cleanup off.
* **Validated** (PATCH project / `update_project`, 400 otherwise) and again before each
  deletion: a path must be absolute, without `..`, contain the worktree slug
  (every worktree needs its own folder), and must not be the worktree itself or a parent
  of it, nor the Forge data folder, the project workspace, the user profile root or a
  parent of any of them. Refused paths are reported, never deleted.
* Deletion is best effort and recursive, **never follows symlinks/junctions** (a link is
  removed, its target stays); read-only files are handled. The merge/remove reply has
  `cleaned` (folders), `freed_bytes` and `cleanup_errors`, and the chat notice says how
  much was freed.
* Housekeeping (server start and the periodic sweep) also deletes the cleanup folders of
  worktrees whose directory vanished, and retries folders that could not be deleted
  completely (locked files). Only the folders of those known worktrees are touched.

## Warm build folders

A fresh worktree builds cold. The project setting `worktree_seed` copies a template folder (typically the build
folder of the main checkout) into the new worktree's build folder when the worktree is created:

```json
{"worktree_env":  {"CARGO_TARGET_DIR": "C:\\ForgeCache\\target-{{ worktree.slug }}"},
 "worktree_seed": [{"from": "C:\\ForgeCache\\target-main", "to": ""}]}
```

* `from` is an absolute folder; `to` is a path template (same variables and safety rules as `worktree_cleanup`: absolute,
  contains the worktree slug, never the worktree, data folder, workspace or profile). An empty `to` means the
  `CARGO_TARGET_DIR` template of `worktree_env`. At most 10 entries; validated on PATCH (400 otherwise).
  Prime sets it with `update_project(worktree_seed)` (same validation, replaces the list, `[]` = off); the project page
  shows it read-only next to `worktree_env`.
* The copy runs in the background (`robocopy /MIR` on Windows, `cp -a` elsewhere); `create_worktree` returns at once and
  the first run in the worktree waits for the copy to finish.
* It is skipped when the source is missing, when it is larger than 30 GB, or when the destination already has files, and
  abandoned (partial copy deleted) after 15 minutes. A skipped or failed seed is logged and never fails the worktree.
* Cargo reuses the dependencies from the copy; workspace crates may still rebuild because their paths differ. The seeded
  folder is deleted with the worktree like any build folder (`worktree_cleanup`).

## Tools (MCP) and REST

`create_worktree(role, name, base?)`, `list_worktrees(role?)`,
`merge_worktree(id, keep?)`, `remove_worktree(id, delete_branch?, force?)`
(alias `abandon_worktree`), `reset_role(name, worktree?)`, `start_run(..., worktree)`.
REST: see `docs/projects-api.md`. `GET /api/workspaces/resolve` maps a client's folder (path,
or git remote + branch) to a project's workspace or worktree, for the VS Code extension
(`worktrees/resolve.rs`).

## Changing the workspace folder

A project's workspace can be changed later (project panel → workspace → change; `PUT /api/projects/{id}/workspace`;
the overseer's `set_workspace`; Prime cannot). Typical use: the workspace was a plain parent folder and becomes the
git repository inside it, so the coder can get worktrees. The checks, the confirmations and what is reset are in
docs/projects-api.md. In short: refused while runs, workers or Prime are busy; worktrees of the old workspace must be
merged or removed first (or explicitly abandoned by the human); every saved session (Prime, and each worker in the
main place and every worktree) is forgotten, because Claude Code sessions belong to a directory; role tool rules that
name the old folder are dropped. New worktrees take their base from the branch checked out in the new folder.

## Merging and cleanup

* **merge**: refuses while runs are active in the worktree, if it has uncommitted
  changes, or if the base branch is checked out in the project workspace with
  uncommitted changes to files the merge touches. Then the branch is rebased
  onto the base and the base is fast-forwarded (in the workspace checkout if the
  base is checked out there). The rebase needs a committer identity (the service
  account usually has none), passed per command and never written to a git
  config: the project's `git_identity`, else the repo's own `user.name`/`user.email`,
  else the author of the branch tip, else `Claude Forge <forge@localhost>`;
  each commit keeps its original author. `list_worktrees` shows the one that
  would be used (`merge_identity`) and the merge reply the one used (`identity`).
  On **rebase conflicts** the rebase is aborted, nothing changes and the
  conflicting files are reported (`conflicts in: ...`); any other rebase
  failure is reported as `rebase failed: <git's message>` (also aborted, nothing
  changed). On success the
  worktree folder, its branch and the workers' sessions there are removed
  (`keep: true` opts out); the reply says what was removed.
* **remove / abandon**: deletes folder, branch and sessions. Needs `force: true`
  for uncommitted changes or commits not in the base (the error says how many
  would be lost) and is refused while runs are active.
* **housekeeping** (server start, and every `list_worktrees`): worktrees whose
  folder is gone are pruned (`git worktree prune`) and dropped with their
  sessions; branches already merged into their base are deleted; leftover
  `<role>/<name>` branches without a worktree that are fully merged into the
  workspace branch are deleted; stale session entries for worktrees that no
  longer exist are dropped. **Unmerged work is never deleted automatically**,
  only reported.

Git calls have timeouts, and the status shown in the UI (ahead/behind, dirty
files) is cached for a few seconds, so a slow repository can't hang requests.
Project changes of kind `worktrees` are pushed on the chat stream so the
project panel updates live.
