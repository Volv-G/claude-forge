# Self-deploy: Prime redeploys Forge

Prime can rebuild and redeploy Claude Forge itself (MCP tool `deploy_forge`),
without anyone running `deploy\build.ps1` by hand, and without giving the
service any extra privileges. It is **off** unless you set it up.

## Setup (once, elevated)

```powershell
.\deploy\install-self-deploy.ps1      # from the repo root; idempotent
```

(`install-service.ps1` calls it, so fresh installs get it.) It:

* creates `C:\ProgramData\ClaudeForge\staging` (`forge`: Modify),
* copies `deploy\self-deploy\apply-staged.ps1` to
  `C:\ProgramData\ClaudeForge\app\self-deploy\` (SYSTEM/Administrators: full
  control, `forge`: **read + execute only**),
* registers the Scheduled Task **`ClaudeForge Deploy`**: runs that script as
  SYSTEM, highest privileges, on demand only (no trigger),
* grants `forge` read+execute on that task (task security descriptor via the
  `Schedule.Service` COM API) - enough to *run* it, nothing else,
* adds `--self-deploy` to the service arguments and restarts the service.

Re-run it whenever `apply-staged.ps1` changes: a self-deploy deliberately cannot
update the privileged script. `forge` needs its own Rust toolchain
(`%USERPROFILE%\.cargo\bin`) and node/npm; the service account also needs to
read the project repo (it has Modify on the workspace).

The local dictation engine (`<data-dir>\speech\bin`) is installed only by `install-service.ps1` (or
`deploy\install-speech-engine.ps1`, see [speech.md](speech.md)); a self-deploy never downloads or touches it.

`deploy\build.ps1` (manual elevated deploy) keeps working and embeds the commit too.

## How a deploy goes

1. The user asks Prime to deploy (after the change is merged to `main` and
   tests are green). Prime tells them the restart interrupts running work.
2. `deploy_forge(ref = "main", force = false)` checks the **guard**: refused
   if a deploy is already running; refused unless `force` while any other run
   is active in any project or another project's Prime is busy (the reply lists
   what would be interrupted). Then it starts the built-in `forge-deploy`
   pipeline (embedded in the binary, not a project pipeline), as `forge`:
   * **checkout** - dedicated clone `data\deploy\src`, fetches `ref` from the
     project repo and resets to it; a dirty tree is refused,
   * **build** - `cargo build --release -p forge-app` with
     `CARGO_TARGET_DIR=%USERPROFILE%\forge-target-deploy`, then
     `npm ci && npm run build` in `ui` and in `extensions\vscode` (the VS Code
     extension, `dist\forge-vscode.vsix`),
   * **stage** - `forge deploy-stage` copies `forge.exe`, `ui\dist` and the
     `.vsix` (as `ui\vscode\forge-vscode.vsix`: the apply script's `ui\` rule
     covers it, and the user menu offers it for download) into
     `staging\` and writes `manifest.json`
     `{commit, built_at, requested_by_project, files: [{path, sha256}]}` last,
   * **trigger** - `schtasks /run /tn "ClaudeForge Deploy"`.
3. `apply-staged.ps1` (SYSTEM) takes a single-instance lock, validates the
   manifest, copies the files to a private work folder and verifies every
   sha256 there, waits ~8 s (so the Prime turn can finish its message), stops
   the service with nssm, backs up `app\forge.exe` + `app\ui` to `app\prev\`
   (one previous version), copies the new files in, starts the service and
   polls `http://127.0.0.1:<port>/api/health` for up to 60 s. The reported
   `commit` must equal the manifest's.
4. On any failure after the stop it restores `app\prev` and restarts
   (`rolled_back`). It always writes `data\deploy\last.json`
   `{status: deployed|rolled_back|failed, commit, previous_commit,
   requested_by_project, started_at, finished_at, error}`, appends to
   `data\deploy\deploy.log`, and clears staging.
5. The restart kills the deploy run itself and any Prime turn; that is
   expected. On startup the server compares `last.json` with the last outcome
   it reported and, if newer, posts a chat notice in the requesting project
   (`Forge redeployed: <prev> -> <commit>` / `Deploy of <commit> failed and was
   rolled back: <error>`) and sends Prime a `[forge]` message to tell the user.

The commit is embedded at build time by `crates/forge-app/build.rs`
(`git rev-parse --short HEAD`, `+dirty` if tracked files differ, `unknown`
without git; `FORGE_COMMIT` in the environment overrides it) and shown in
`/api/health` (`commit`, plus `self_deploy`) and the UI header.

## Security model

* **`forge` can only stage files and trigger the task.** It has Modify on
  `staging\`, read+execute on `app\self-deploy\` (it cannot change anything
  SYSTEM executes), read on `app\`, and the right to *run* the task. It cannot
  edit the task, its action or its script.
* **The task only copies verified files.** Nothing from staging is ever
  executed by the task. The script allows only `forge.exe` and files under
  `ui\`, refuses `..`, absolute/drive paths, links and reparse points, checks
  every sha256 against the manifest on a private copy (so staging can't be
  swapped after the check), never touches `claude.exe`, `nssm.exe` or `data`
  (except `data\deploy`), and deletes staging without following links.
* **A staged binary gains no privileges.** The service runs as `forge`, not
  admin: a malicious `forge.exe` would run with exactly the rights the service
  already has. The worst a compromised `forge` can do via this path is replace
  Forge with a different build of itself (and trigger the rollback logic).
  Residual risks: a hostile `forge` could swap a staged directory for a link
  between the check and the copy to read (not write) a file into `app\ui`,
  which it can read anyway; and it can fake `last.json` (only a chat notice).
* **SYSTEM never writes into a folder `forge` controls.** `forge` has Modify on `data\deploy`, so
  the script writes its log and `last.json` to a SYSTEM-only folder (`app\self-deploy\logs`) and only
  *publishes* copies into `data\deploy` at the end: it refuses if `data\deploy` is a junction/reparse
  point and deletes any existing target first (never writing through a link or hard link).
* The MCP tool exists only with `--self-deploy` and only for a project's Prime
  (which needs the Prime role, admin by default). Everything the deploy
  pipeline runs comes from the server; only `ref` comes from the model and it
  is restricted to `[A-Za-z0-9._/-]`, no leading `-`, no `..`.
* Remove everything with `deploy\uninstall.ps1` (also unregisters the task).

## Moving the build cache to another drive

The build cache (`CARGO_TARGET_DIR`) defaults to `%USERPROFILE%\forge-target-deploy` of the
service account. Use `forge serve --deploy-target-dir D:\forge-cache\target-deploy` (or env
`FORGE_DEPLOY_TARGET_DIR`) to put it elsewhere; the service account needs Modify there. The
installers take it as an optional parameter (`-DeployTargetDir`) on `install-service.ps1` /
`install-self-deploy.ps1`. The deploy checkout (`<data>\deploy\src`) stays where it is.
