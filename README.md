# Claude Forge

A general-purpose agentic harness on top of Claude Code. You describe a
**pipeline** — a graph of deterministic **tasks** and **agent** sessions,
nested **graphs** and **loops** — and Forge runs it, streams every step to a
live UI, and lets you pause, cancel, and talk to running agents.

The pipeline model follows [TangleML](https://github.com/TangleML/tangle)
(typed component inputs/outputs, graphs wired by referencing upstream outputs,
conditional execution, retries), extended with agent nodes and loops so that
"implement → test → fix until green" style agentic loops are first-class.

```
crates/
  forge-core     spec types, {{ }} templates, condition expressions, validation
  forge-engine   scheduler (graphs, loops, retries, timeouts, pause/cancel),
                 task execution, agent runtimes (claude-code), persistence,
                 projects/workers, Prime chats
  forge-server   HTTP API + SSE event streams, Prime's MCP endpoint, serves the UI
  forge-cli      the `forge` binary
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
cargo run -p forge-cli -- serve            # http://127.0.0.1:7300
```

Headless:

```sh
cargo run -p forge-cli -- run hello-tasks -a name=Ada -v
cargo run -p forge-cli -- run examples/pipelines/agent-hello.yaml -a topic="CRDTs"
cargo run -p forge-cli -- validate my-pipeline.yaml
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
  plan:
    agent:
      permission_mode: plan
      prompt: "Plan this change: {{ inputs.task }}"
    outputs:
      - { name: plan, type: string }
  build:
    arguments: { plan: "{{ nodes.plan.outputs.plan }}" }
    loop:
      max_iterations: 5
      until: nodes.test.outputs.exit_code == 0
      nodes:
        implement:
          agent:
            permission_mode: acceptEdits
            allowed_tools: [Read, Edit, Write, Glob, Grep, Bash]
            resume: "{{ loop.previous.nodes.implement.outputs.session_id }}"
            prompt: |
              Plan: {{ inputs.plan }}
              Last test output: {{ tail(loop.previous.nodes.test.outputs.stdout, 60) }}
        test:
          depends_on: [implement]
          task: { shell: bash, script: "{{ inputs.test_command }}", allow_failure: true }
output_values:
  iterations: "{{ nodes.build.outputs.iterations }}"
```

### Node kinds

| kind | what runs | outputs |
|---|---|---|
| `task` | a program: `command: [argv]` or `script:` + `shell:` (`bash`, `sh`, `powershell`, `pwsh`, `cmd`, `python`, `node`, or an argv prefix) | declared outputs read from files written to `{{ outputs.<name> }}` / `$FORGE_OUTPUT_<NAME>` (JSON-parsed when possible), plus `stdout`, `stderr`, `exit_code` |
| `agent` | a Claude Code session (`claude -p`, stream-json) | declared outputs via structured output (`--json-schema`), plus `result`, `session_id`, `cost_usd` |
| `graph` (or `nodes:` directly) | a sub-graph | `output_values` |
| `loop` | the body graph, repeated until `until` holds or `max_iterations` | `output_values` (from the last iteration), `iterations`, `converged` |

Task options: `cwd`, `env`, `stdin`, `allow_failure` (non-zero exit doesn't
fail the node — handy for test steps inside loops).

Agent options: `prompt`, `system_prompt` (appended), `model`, `effort`,
`permission_mode`, `allowed_tools`, `disallowed_tools`, `cwd`, `resume`
(continue a session; empty → new), `fork`, `max_turns`, `max_budget_usd`,
`env`, `extra_args`. Headless sessions deny anything that would need an
interactive permission prompt, so grant what the agent needs with
`permission_mode` / `allowed_tools`.

Node wiring: `arguments` (alias `with`), `when` (skip unless truthy),
`depends_on` (extra edges), `retries`, `timeout_secs`, `display_name`,
`component: <name>` (use a library component instead of an inline body).

Loop options: `until`, `max_iterations` (default 10), `on_exhausted`
(`fail` | `succeed`), `output_values`.

### Templates and expressions

Strings may contain `{{ expr }}`. A string that is exactly one `{{ }}` keeps
the value's type (arrays, objects, numbers pass through). Scope:

* `inputs.*` — the node's inputs (inline nodes inherit the enclosing graph's inputs)
* `nodes.<id>.outputs.*`, `nodes.<id>.status` — upstream results (inline nodes only;
  library components receive data through `arguments`)
* `loop.iteration`, `loop.max_iterations`, `loop.previous.nodes.<id>.outputs.*`
* `run.id`, `run.workspace`, `node.id`, `node.workdir`, `outputs.<name>` (task output paths)

Expressions: `== != < <= > >= && || !`, parentheses, literals, and
`contains(a, b)`, `len(x)`, `empty(x)`, `default(x, fallback)`,
`tail(text, n)`, `trim`, `lower`, `upper`, `json`. Missing paths are `null`.
Comparisons are lenient about `"0" == 0` and `"true" == true`.

### Semantics

* A node starts when all its dependencies (references + `depends_on`) have
  finished. If any dependency didn't succeed (failed, skipped, cancelled), the
  node is skipped. Independent branches keep running after a failure.
* `when` is evaluated against the graph scope just before the node would start.
* Pausing a run stops new nodes (and new loop iterations) from starting;
  running ones finish. Cancelling kills running processes (whole process tree)
  and cancels everything pending. Cancelling a single node fails just that node.
* Each agent node can receive follow-up messages while its session is live
  (UI message box or `POST /api/runs/{id}/executions/message`).

### Components

Reusable components live in `--components` directories, one YAML file each
(`name`, `description`, `inputs`, `outputs`, and one implementation). Use them
with `component: <name>` + `arguments`. Pipelines can also be used as
components.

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
  project worker. Its session is resumed every time (across loop iterations
  and runs), so a `coder` remembers what it built and a `reviewer` what it
  asked for. The worker's role/model/tools are the node's defaults; a worker
  runs in one node at a time. Nodes without `worker:` are ephemeral.
* **Progress**: while a run Prime started is going, each finished node and
  iteration is posted to the chat (e.g. `develop › iteration 2 › review
  succeeded — approved: false, …`) without spending tokens; when the run ends
  Prime gets a `[forge]` message and reports the outcome.
* Messages sent while Prime is working are queued and delivered together.
* **Continue a Claude Code session**: a new project can start from an existing
  Claude Code conversation (session id, or upload the session's `.jsonl` from
  `%USERPROFILE%\.claude\projects\<folder>\`; *attach session…* does the same
  for an existing project). Prime forks it (`--resume … --fork-session`), so the
  original is untouched. The service looks ids up in its own account's
  sessions and in `--sessions-dir` folders; your own sessions live in your
  profile, which the service account can't read, so upload the file.
* **Archive** makes a project read-only (no chat, no new runs) and moves it to
  the collapsed *Archived* list; **delete** (admin) removes it from Forge,
  keeping its folder on the server as `projects/.deleted-<id>-<time>`.

```yaml
# a node using a permanent worker
code:
  agent:
    worker: coder
    prompt: "Address the review: {{ loop.previous.nodes.review.outputs.comments }}"
```

Project data lives in `<data-dir>/projects/<id>/` (`project.json`,
`pipelines/`, `chat.jsonl`). Creating projects and chatting with Prime needs
`--prime-role` (default `admin`), because Prime can run arbitrary pipelines.
API: see [docs/projects-api.md](docs/projects-api.md).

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
