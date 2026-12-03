# Claude Forge

A general-purpose agentic harness on top of Claude Code. You describe a
**pipeline** — a graph of deterministic **tasks** and **agent** sessions,
**if** and **any** nodes wired together, with loops as cycles — and Forge runs it, streams every step to a
live UI, and lets you pause, cancel, and talk to running agents.

The pipeline model follows [TangleML](https://github.com/TangleML/tangle)
(typed component inputs/outputs, graphs wired port to port,
conditional execution, retries), extended with agent nodes and loops so that
"implement → test → fix until green" style agentic loops are first-class.

```
crates/
  forge-pipeline  spec types, wires, {{ }} templates, graph validation
  forge-engine   scheduler (wire-driven graphs with cycles, retries, timeouts, pause/cancel),
                 task execution, agent runtimes (claude-code), persistence,
                 projects/workers, Prime chats
  forge-server   HTTP API + SSE event streams, Prime's MCP endpoint, serves the UI
  forge-app       the `forge` binary
ui/              React + Vite: project chat (Prime) + React Flow run observer/controller
examples/        pipelines/ and components/
```

## Running

Prerequisites: Rust (stable), Node 20+, and the Claude Code CLI (found on
`PATH`, in `~/.local/bin`, or inside the VS Code / Cursor extension;
override with `--claude-bin` or `FORGE_CLAUDE_BIN`). Examples use `bash`
(Git Bash on Windows).

```sh
cd ui && npm install && npm run build && cd ..
cargo run -p forge-app -- serve            # http://127.0.0.1:7300
```

Headless:

```sh
cargo run -p forge-app -- run hello-tasks -a name=Ada -v
cargo run -p forge-app -- run examples/pipelines/agent-hello.yaml -a topic="CRDTs"
cargo run -p forge-app -- validate my-pipeline.yaml
```

UI development: `cd ui && npm run dev` (port 5173, proxies `/api` to 7300).

Useful `serve`/`run` flags: `--pipelines DIR` / `--components DIR`
(repeatable; default `./pipelines`, `./examples/pipelines`, …),
`-w/--workspace DIR` (default working directory for runs), `--data-dir`
(default `~/.claude-forge`), `--max-agents 3`, `--max-tasks 8`,
`--keep-api-key`.

**Auth:** agent sessions run the regular `claude` CLI, so they use whatever
login it has (e.g. your Claude subscription, or Bedrock/Vertex env vars).
`ANTHROPIC_API_KEY` is removed from agent environments unless you pass
`--keep-api-key`, because in `-p` mode the key would otherwise take precedence
over your login.

## Pipelines

```yaml
name: implement-until-green
inputs:
  - { name: task, type: string }
  - { name: test_command, type: string, default: cargo test }
nodes:
  work:                          # a loop is a cycle that rejoins through an `any` node
    any: { max_activations: 5 }
    inputs: { start: plan.enabled, again: feedback.stdout }
  plan:
    agent:
      permission_mode: plan
      prompt: "Plan this change: {{ inputs.task }}"
    inputs: { task: pipeline.task }
    outputs:
      - { name: plan, type: string }
  implement:
    agent:
      permission_mode: acceptEdits
      allowed_tools: [Read, Edit, Write, Glob, Grep, Bash]
      prompt: "Round {{ inputs.round }}. Plan: {{ inputs.plan }} Last test output: {{ tail(inputs.feedback, 60) }}"
    inputs: { plan: plan.plan, round: work.count, feedback: work.value }
  test:
    task: { shell: bash, script: "{{ inputs.cmd }}", allow_failure: true }
    inputs: { cmd: pipeline.test_command, enabled: implement.enabled }
  green:
    if:                          # first declared output = primary; the engine adds `negative`
      shell: bash
      script: '[ "{{ inputs.code }}" = "0" ] && echo true > "$FORGE_OUTPUT_OK" || echo false > "$FORGE_OUTPUT_OK"'
    inputs: { code: test.exit_code }
    outputs: [{ name: ok, type: boolean }]
  feedback:
    task: { shell: bash, script: 'printf "%s" "$FORGE_INPUT_OUT"' }
    inputs: { enabled: green.negative, out: test.stdout }
output_values:
  rounds: work.count
```

The model (full spec: [docs/graph-model.md](docs/graph-model.md)):

* Every node has named inputs and outputs. Data moves only along **wires**
  `<node>.<output>` (optionally with a JSON path: `.field`, `[0]`,
  `["key with spaces"]`); `pipeline.<name>` reads a pipeline input. Long form:
  `{ from: <wire>, required: false, default: <value> }`. Pipeline outputs
  (`output_values`) are wires too.
* Ordering comes only from wires (no `depends_on`). Every node has an input
  `enabled` (falsy = skipped) and an output `enabled`; `enabled: x.enabled` is a
  pure ordering edge. A node is **skipped** when a *required* input is wired to
  a skipped output; optional inputs get their default instead.
* Templates (`{{ }}`) can only use the node's own inputs: `{{ inputs.x }}`.
* A node can run many times (**activations**): execution ids are
  `<node>#<n>`. Values stick; a node runs when an input is newer than what it
  consumed, all its inputs belong to the same loop iteration (wave), and no
  upstream node is running. The run ends when nothing is ready or running.

### Node kinds

| kind | what runs | outputs |
|---|---|---|
| `task` | a program: `command: [argv]` or `script:` + `shell:` (`bash`, `sh`, `powershell`, `pwsh`, `cmd`, `python`, `node`, or an argv prefix) | declared outputs read from files written to `{{ outputs.<name> }}` / `$FORGE_OUTPUT_<NAME>` (JSON-parsed when possible), plus `stdout`, `stderr`, `exit_code` |
| `agent` | a Claude Code session (`claude -p`, stream-json) | declared outputs via structured output (`--json-schema`), plus `result`, `session_id`, `cost_usd` |
| `component` | a library component (task/agent/if/any) with `arguments` (wires or literals) | the component's outputs |
| `if` | a script like `task`; its **first declared output** is the primary | declared outputs + `negative`: primary truthy → declared outputs carry values, `negative` skipped; falsy → declared outputs skipped, `negative` = `true` |
| `any` | nothing: fires **each time** one of its inputs gets a fresh, non-skipped value; `any: { max_activations: N }` | `value`, `source` (input name), `count` (1, 2, … the iteration), `exhausted` |

An arrival beyond `max_activations` fails the run, unless the `exhausted`
output is wired: then it fires (`true`) instead and the run continues. Every
cycle must pass through an `any` node.

Task options: `cwd`, `env`, `stdin`, `allow_failure` (non-zero exit doesn't
fail the node — handy for test steps inside loops).

Agent options: `prompt`, `system_prompt` (appended), `model`, `effort`,
`permission_mode`, `allowed_tools`, `disallowed_tools`, `cwd`, `resume`
(continue a session; empty → new), `fork`, `max_turns`, `max_budget_usd`,
`env`, `extra_args`, `worker`. Headless sessions deny anything that would need
an interactive permission prompt, so grant what the agent needs with
`permission_mode` / `allowed_tools`.

Node options: `inputs`, `outputs` (declared), `retries`, `timeout_secs`,
`display_name`, `component: <name>` (use a library component instead of an
inline body; its inputs are given as `arguments`).

### Templates and expressions

Strings may contain `{{ expr }}`. A string that is exactly one `{{ }}` keeps
the value's type (arrays, objects, numbers pass through). Scope:

* `inputs.*` — the node's own inputs, with JSON paths (`inputs.x.items[0]`)
* `run.id`, `run.workspace`, `node.id`, `node.workdir`, `outputs.<name>` (task output paths)

Other nodes can't be referenced from templates: wire the value into an input.

Expressions: `== != < <= > >= && || !`, parentheses, literals, and
`contains(a, b)`, `len(x)`, `empty(x)`, `default(x, fallback)`,
`tail(text, n)`, `trim`, `lower`, `upper`, `json`. Missing paths are `null`.
Comparisons are lenient about `"0" == 0` and `"true" == true`.

### Semantics

* A failed node's outputs are skipped, so its dependents are skipped.
  Independent branches keep running; the run fails at the end.
* Pausing a run stops new nodes from starting; running ones finish.
  Cancelling kills running processes (whole process tree) and stops the run.
  Cancelling a single node fails just that node.
* Each agent node can receive follow-up messages while its session is live
  (UI message box or `POST /api/runs/{id}/executions/message`).

### Components

Reusable components live in `--components` directories, one YAML file each
(`name`, `description`, `inputs`, `outputs`, and one implementation). Use them
with `component: <name>` + `arguments`. A component has a single `task`, `agent`, `if` or `any`
implementation (graphs cannot be used as components).

## Projects and Prime

The main page is a chat. A **project** is a workspace directory run by one
**Prime** agent: you tell Prime what you want, it designs a pipeline, saves it
in the project, runs it, follows it, and reports back. The right-hand panel
lists projects and, for the selected one, its workers, graphs (pipelines) and
runs; graphs open on their own pages as before.

* **Prime** is a Claude Code session resumed on every message (`New
  conversation` starts over). It reaches Forge through an MCP server
  (`/mcp/{project}`: loopback only, per-project bearer token) with tools to
  list/validate/save pipelines, define/reset workers, start/inspect/cancel
  runs, read node logs and message live agents. By default Prime can also
  edit files and run commands in the workspace for focused changes (it uses
  pipelines and workers for multi-step loops and long work, and doesn't
  commit, push or deploy unless asked). This is a per-project toggle in the
  project panel (`can edit` / `read-only`, or `prime_can_edit` on the API).
  Headless Prime has nobody to answer permission prompts, and Claude Code
  treats a workspace inside another Windows user's profile as sensitive under
  `acceptEdits`, so editing Prime runs with `bypassPermissions`, limited to
  its fixed tool list. Switch a project to read-only if that is too much trust.
* **Workers**: an agent node with `worker: <name>` runs as a *permanent*
  project worker. Its session is resumed on every activation (across loop
  rounds and runs), so a `coder` remembers what it built and a `reviewer` what it
  asked for. The worker's role/model/tools are the node's defaults; a worker
  runs in one node at a time per place. Nodes without `worker:` are ephemeral.
* **Worktrees**: if the workspace is a git repo, workers can own **git
  worktrees** (`<worker>/<name>`, own branch, outside your profile under the data
  folder) so work runs in parallel. A run started with `worktree: <id>` works in
  it, workers keep a separate memory per worktree, and `merge_worktree` rebases and
  fast-forwards the base branch, then cleans the worktree, branch and sessions up
  (`remove_worktree` abandons). See [docs/worktrees.md](docs/worktrees.md).
* **Ask a human**: any agent (Prime, pipeline agents, workers) can ask you a
  question with the `ask_human` tool; a dialog shows it (choices, "Other…", or
  dismiss with an explanation) and the answer goes back to the asker, blocking
  or as a message. See [docs/ask-human.md](docs/ask-human.md).
* **Triggers**: automation per project: a schedule (cron or `every 15m`), a
  public webhook protected by a secret (optionally GitHub-signed) or a Forge
  event (`run.failed`, …) starts a run or messages Prime or a worker. The
  *Triggers* section of the project panel manages them; Prime can propose and
  create them (`create_trigger`). See [docs/triggers.md](docs/triggers.md).
* **Progress**: while a run Prime started is going, each finished node
  activation is posted to the chat (e.g. `review #2 succeeded — approved:
  false, …`) without spending tokens; when the run ends
  Prime gets a `[forge]` message and reports the outcome.
* Messages sent while Prime is working **steer** the running turn: they are
  written into Prime's live session (marked *steered* in the chat; pasted images
  go along) instead of waiting for the turn to end. Only if the turn is just
  finishing, or the session ends without answering them, are they queued for the
  next turn; Forge's own `[forge]` notifications always queue.
* **Images**: paste (or drop) an image into the message box. It is uploaded at once
  (big screenshots are downscaled to 2000px first), shown as a thumbnail above the box,
  and `[image-1]` is inserted at the cursor. Prime sees the images; in the chat the marker
  is replaced by the image (click to open it full size). Stored under
  `projects/<id>/images/`.
* **Continue a Claude Code session**: a new project can start from an existing
  Claude Code conversation (session id, or upload the session's `.jsonl` from
  `%USERPROFILE%\.claude\projects\<folder>\`; *attach session…* does the same
  for an existing project). Prime forks it (`--resume … --fork-session`), so the
  original is untouched. The service looks ids up in its own account's
  sessions and in `--sessions-dir` folders; your own sessions live in your
  profile, which the service account can't read, so either upload the file
  (up to 256 MB) or, to use ids, run `deploy\grant-sessions.ps1 -Folder
  <...\.claude\projects\folder>` (elevated): it gives the service account
  read-only access to that one folder, adds it to `--sessions-dir` and restarts
  the service (`-Remove` undoes it). **Security:** anything running as the
  service account (Prime, workers, agents) can then read every transcript in
  that folder. To expose a user's WHOLE projects folder (future sessions
  included) run `deploy\grant-sessions.ps1 -AllProjects [-User <name>] [-Yes]`
  (elevated; `-Remove` undoes it). **WARNING:** then every agent running as the
  service account (Prime, the overseer, workers with bypassPermissions) can read
  ALL Claude Code transcripts in that folder, including anything sensitive that
  appeared in a session; it asks for confirmation unless `-Yes` is given.
  The readable folders are shown in the new-project form.
  *find session…* (and the overseer / Prime tool `list_sessions`, `GET /api/sessions`) searches those folders by workspace, title or first message; see docs/overseer.md §7.
* **Archive** makes a project read-only (no chat, no new runs) and moves it to
  the collapsed *Archived* list; **delete** (admin) removes it from Forge,
  keeping its folder on the server as `projects/.deleted-<id>-<time>`.

```yaml
# a node using a permanent worker
code:
  agent:
    worker: coder
    prompt: "Address the review: {{ inputs.comments }}"
  inputs:
    comments: review.comments
```

Project data lives in `<data-dir>/projects/<id>/` (`project.json`,
`pipelines/`, `chat.jsonl`). Creating projects and chatting with Prime needs
`--prime-role` (default `admin`), because Prime can run arbitrary pipelines.
API: see [docs/projects-api.md](docs/projects-api.md).

### Interactive pages

Agents can create React pages pinned to a project, each with its own secret
share link ("anyone with the link can open it"). Page elements send events to
agents (a question, a click, a form) and agents update the page's shared state or
source **live** in every open viewer. Pages run in a sandboxed iframe (opaque
origin, no Forge session). See [docs/pages.md](docs/pages.md): source format
(`useForgeState`, `emit`, `<Ask>`, `<Button>`), security model, tools
(`create_page`, `patch_page_state`, …) and REST API.

## Access control

Forge runs commands and agents on the host, so anything reachable from other
machines must have users.

```sh
forge user add alice --role admin        # prompts for the password (min 8 chars)
forge user add bob --role operator
forge user list | passwd <u> | role <u> <role> | disable <u> | enable <u> | remove <u>
```

Users live in `<data-dir>/users.json` (PBKDF2-SHA256 hashes, ExampleApp-compatible
format); a running server picks up edits. Admins can also manage users in the
UI (Users page).

| role | can |
|---|---|
| `viewer` | see pipelines, runs, logs, transcripts |
| `operator` | + start library pipelines, pause/resume/cancel runs and nodes, message agents; choose a workspace only under `--workspace-root` dirs |
| `admin` | + manage users, run pasted YAML (`--inline-role` to change), create projects and chat with Prime (`--prime-role`), any workspace |

* Browsers sign in on the login page and get an HttpOnly `SameSite=Strict`
  session cookie (7 days; `Secure` when served over HTTPS). State-changing
  requests also need the `X-Forge-Request: 1` header (CSRF).
* Scripts can use HTTP Basic: `curl -u alice:… https://host/forge/api/runs`.
* 5 failed logins for a user from one address lock that pair out for 5 minutes.
* Role changes, password resets and disabling a user end their sessions.
* Runs record `created_by`; pause/resume/cancel/messages are logged with the
  acting user.
* With **no users**, the server is open to local requests only and refuses
  anything that came through a reverse proxy. `--require-auth` refuses to
  start without users (the service always uses it).

## Deploying behind IIS (Windows)

Same layout as ExampleApp: IIS terminates TLS and reverse-proxies (URL Rewrite + ARR)
an Application under an existing site to the forge service on 127.0.0.1.

```powershell
# elevated PowerShell, from the repo root
.\deploy\setup-iis.ps1            # Default Web Site/forge -> 127.0.0.1:7300 (host from ExampleApp's settings)
.\deploy\install-service.ps1      # builds, stages to %ProgramData%\ClaudeForge\app, creates the first admin,
                                  # installs the 'ClaudeForge' NSSM service running as local user 'forge'
.\deploy\build.ps1                # later: rebuild + restage + restart (the update command)
.\deploy\uninstall.ps1 [-Iis]
```

The service runs as a dedicated, hidden, non-admin local account (`forge`,
random password managed by the script) rather than LocalSystem or your own
account: pipelines run arbitrary commands, so they get only Modify on the
workspace and the data dir (`%ProgramData%\ClaudeForge\data`, readable by
`forge`, SYSTEM and Administrators only). Agent nodes authenticate with a
Claude token (`claude setup-token`; personal use only) or an Anthropic API key
(required if other people run agents), stored in the service environment;
rerun with `-ResetClaudeAuth` to change it. Rerunning the script updates the
service in place. Settings are kept in `forge.env` (port, prefix, host,
workspace, data dir). Logs: `<data-dir>\logs\service.log`. Manage users from
an elevated shell with
`C:\ProgramData\ClaudeForge\app\forge.exe user … --data-dir C:\ProgramData\ClaudeForge\data`,
or in the UI.

**Self-deploy.** Prime can redeploy Forge itself (`deploy_forge`): the
unprivileged `forge` account builds a clean checkout and stages it; a SYSTEM
scheduled task that `forge` may only trigger verifies the files, swaps them in,
health-checks the new commit and rolls back on failure. One-time setup:
`.\deploy\install-self-deploy.ps1` (elevated; `install-service.ps1` runs it
too). Details and the security model: [docs/self-deploy.md](docs/self-deploy.md).
`/api/health` and the UI header show the commit the running binary was built
from.

## API

```
GET  /api/health
GET  /api/pipelines                 GET /api/pipelines/{name}
POST /api/validate {yaml}
GET  /api/runs                      POST /api/runs {pipeline | yaml, arguments, workspace, label}
GET  /api/runs/{id}                 GET  /api/runs/{id}/events   (SSE: `snapshot`, then `event`)
POST /api/runs/{id}/cancel | pause | resume
POST /api/runs/{id}/executions/cancel  {execution_id}
POST /api/runs/{id}/executions/message {execution_id, text}
GET  /api/runs/{id}/logs?execution_id=…
```

Runs are stored under `<data-dir>/runs/<id>/` (`run.json`, per-execution
`logs/*.jsonl`, raw agent output in `raw/`, task work dirs in `work/`).

## Tests

```sh
cargo test           # unit tests + end-to-end engine tests (deterministic nodes; need bash)
cd ui && npm run build
```
