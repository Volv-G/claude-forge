<p align="center"><img src="ui/public/icons/logo-512.png" alt="Claude Forge" width="160" /></p>

# Claude Forge

Claude Forge is a self-hosted harness that runs [Claude Code](https://docs.anthropic.com/en/docs/claude-code)
agents as **pipelines**: graphs of deterministic tasks and agent sessions, wired
together port to port, with conditionals and loops. Each **project** has a lead
agent, **Prime**, that you talk to in a chat; Prime designs, saves and runs
pipelines, follows them and reports back. Projects also have **roles**
(named agent definitions whose workers keep their memory across runs), an **overseer** that watches all
projects, **git worktrees** for parallel work, **triggers** (schedules, webhooks,
events), **interactive pages** that agents build for you, and a **knowledge base**
of notes agents keep instead of re-investigating. Everything streams to a live
web UI.

![A project in Claude Forge: the chat with Prime, a finished run, the pinned run, a backlog and the project's roles](docs/images/overview.png)

## Features

* **Pipelines as graphs**: `task`, `agent`, `if`, `any` and reusable `component` nodes; data flows only along typed wires; loops are cycles through an `any` node; retries and timeouts. The model follows [TangleML](https://github.com/TangleML/tangle), extended with agent nodes and loops. ([docs/graph-model.md](docs/graph-model.md))
* **Prime per project**: a Claude Code session behind a chat, with an MCP toolset to manage pipelines, roles, runs and worktrees; messages sent while it works steer the running turn.
* **Roles and workers**: `role: coder` on an agent node resumes the same session (the role's worker in that place) on every activation, across loop rounds and runs.
* **Worktrees**: roles own git worktrees (own branch), each with its own worker, so work runs in parallel, then merges back. ([docs/worktrees.md](docs/worktrees.md))
* **Ask a human**: any agent can ask you a question (choices, free text) and get the answer back. ([docs/ask-human.md](docs/ask-human.md))
* **Overseer**: one agent that watches and steers every project. ([docs/overseer.md](docs/overseer.md))
* **Triggers**: cron/interval schedules, signed webhooks and Forge events start runs or message agents. ([docs/triggers.md](docs/triggers.md), [docs/events.md](docs/events.md))
* **Interactive pages**: agents publish small React pages with a secret share link; page events go back to agents, agents update the page live. ([docs/pages.md](docs/pages.md))
* **Knowledge base**: Markdown notes with hybrid full-text + vector search, freshness checks and consolidation. ([docs/knowledge.md](docs/knowledge.md))
* **Live UI** with a React Flow run observer, transcripts, pause/cancel and messaging of running agents; multi-user auth with roles.
* **Self-deploy** (Windows, optional): Prime can rebuild and redeploy Forge itself. ([docs/self-deploy.md](docs/self-deploy.md))

## Concepts

* **Type**: a built-in template for an agent (`coder`, `reviewer`, `tester`, ...) with instructions, model, permissions and tools.
* **Role**: a named agent definition in one project (e.g. `coder`). It is usually linked to a type and adds project-specific extras; a custom role brings its own instructions. A role has no memory or labels of its own.
* **Worker**: a role at work in one place, either the main workspace or one worktree. Each worker has its own session memory, labels and busy state, so one role has several workers working in parallel.
* **Worktree**: a git worktree with its own branch, owned by a role (id `<role>/<name>`). Its work is merged back or abandoned.
* **Pipeline**: a YAML graph of task, agent and control nodes. An agent node with `role: <name>` runs as that role's worker in the run's place.
* **Run**: one execution of a pipeline, either in the main workspace or in one worktree.
* **Backlog**: a persisted graph of work items. Forge starts each item as a run once its dependencies and limits allow.
* **Pin**: an entry in the project's (or the overseer's) short list of what matters right now, such as a PR, a run, a message or a file.

```text
type coder  ->  role coder (project "shop", extra: "Your area: ui/")
                  ├─ worker coder (main workspace)          memory A, idle
                  └─ worker coder@coder/checkout  [cart]    memory B, working on a dev-loop run
```

## Requirements

* **Rust** (stable, 2021 edition) to build the backend.
* **Node.js** LTS (22.18+) and npm to build and test the UI.
* **Claude Code CLI**, installed and **logged in** as the account that runs Forge. Forge finds it on `PATH`, in `~/.local/bin`, or in a VS Code / Cursor / Windsurf extension; override with `--claude-bin` or `FORGE_CLAUDE_BIN`.
* **git** (needed for worktrees, the build commit and knowledge-note freshness).
* **A bash** for the example pipelines and tests (Git Bash on Windows).

Platform support, honestly: Forge is **developed and run in production on Windows**
(Windows 11 / Server). The Rust code has Unix branches for process handling
(`crates/forge-engine/src/process.rs`) and looks for `claude` instead of
`claude.exe`, and nothing in the core depends on Windows APIs, but **Linux and
macOS are not regularly tested**; expect rough edges and please report them. The
service/IIS/self-deploy tooling in `deploy/` is Windows-only (PowerShell, NSSM,
IIS, Scheduled Tasks). On Linux/macOS run `forge serve` under your own supervisor
(systemd, launchd, …).

## Installation (from source)

```sh
git clone https://github.com/Volv-G/claude-forge.git
cd claude-forge

# 1. the UI (served by the binary from ui/dist)
cd ui && npm ci && npm run build && cd ..

# 2. the backend
cargo build --release -p forge-app       # produces target/release/forge (forge.exe on Windows)
```

### First run

```sh
# create the first admin (prompts for a password, min. 8 characters)
./target/release/forge user add alice --role admin

# start the server and UI on http://127.0.0.1:7300
./target/release/forge serve
```

Open <http://127.0.0.1:7300> and sign in. State lives in the data directory
(`~/.claude-forge` by default; `--data-dir` or `FORGE_DATA_DIR` to change it).
`forge serve` looks for `ui/dist` in the current directory and next to the
checkout; pass `--ui-dir` if you moved it.

Without any users the server is open to **local requests only** and refuses
anything that arrived through a reverse proxy. Anything reachable from another
machine must have users (see [Security](#security)).

### Commands

| command | what it does |
|---|---|
| `forge serve` | start the API server and web UI |
| `forge run <pipeline> [-a name=value]… [-v]` | run a pipeline in the terminal (a file or the name of a library pipeline; no server) |
| `forge validate <file>` | check a pipeline file for errors |
| `forge user list \| add \| passwd \| role \| disable \| enable \| remove` | manage users in `<data-dir>/users.json` (a running server picks up changes) |
| `forge deploy-stage …` | used by the Windows self-deploy pipeline |

Key options (`forge serve --help` lists all):

| option | default | meaning |
|---|---|---|
| `--host`, `--port` (`FORGE_PORT`) | `127.0.0.1`, `7300` | listen address |
| `--data-dir` (`FORGE_DATA_DIR`) | `~/.claude-forge` | runs, projects, users, knowledge |
| `--pipelines DIR`, `--components DIR` | `./pipelines`, `./examples/pipelines`, … | library directories (repeatable) |
| `-w`, `--workspace DIR` | current directory | default working directory of runs |
| `--claude-bin PATH` (`FORGE_CLAUDE_BIN`) | auto-detected | the Claude Code CLI |
| `--max-agents N`, `--max-tasks N` | `3`, `8` | concurrent agent sessions / task processes |
| `--keep-api-key` | off | pass `ANTHROPIC_API_KEY` to agents (removed by default so Claude Code uses its own login) |
| `--require-auth` (`FORGE_REQUIRE_AUTH`) | off | refuse to start without users; use it for anything reachable from other machines |
| `--secure-cookies` | inferred | always mark the session cookie `Secure` |
| `--workspace-root DIR` | none | folders under which non-admins may pick run workspaces (repeatable) |
| `--inline-role`, `--prime-role` | `admin`, `admin` | minimum role to run pasted YAML / to create projects and chat with Prime |
| `--sessions-dir DIR` | none | extra folder searched for Claude Code sessions a project's Prime can resume (repeatable) |
| `--self-deploy` | off | let Prime redeploy Forge ([docs/self-deploy.md](docs/self-deploy.md), Windows) |
| `--dev-cors` | off | permissive CORS for the UI dev server |

Agent sessions run the regular `claude` CLI, so they use whatever login it has
(a Claude subscription, or Bedrock/Vertex environment variables).

Headless examples:

```sh
forge run hello-tasks -a name=Ada -v
forge run examples/pipelines/agent-hello.yaml -a topic="CRDTs"
forge validate my-pipeline.yaml
```

### Reverse proxy

Run `forge serve` on loopback and let a proxy terminate TLS. Forge detects
proxied requests (via `X-Forwarded-*` headers): with no users it refuses them,
and the MCP endpoints (`/mcp/…`, `/mcp-human`), which carry bearer tokens meant
for agents on the same machine, are refused when they arrive through a proxy.
Use `--require-auth` and, if your proxy does not set the scheme headers,
`--secure-cookies`. Forge can be served under a path prefix (the UI uses relative
URLs): `deploy/iis/web.config` is a working IIS example (URL Rewrite + ARR);
for nginx/Caddy proxy the prefix to `127.0.0.1:7300`, forward `X-Forwarded-For` and
`X-Forwarded-Proto`, and **disable response buffering** for the SSE endpoints
(`…/events`, `…/stream`).

### Running as a Windows service

`deploy/` contains PowerShell installers (run elevated, from the repo root):

```powershell
.\deploy\setup-iis.ps1         # optional: IIS application reverse-proxying to 127.0.0.1:7300
.\deploy\install-service.ps1   # build, stage, create the first admin, install the service (NSSM)
.\deploy\build.ps1             # later: rebuild + restage + restart
.\deploy\uninstall.ps1 [-Iis]
```

The service runs under a dedicated non-admin local account (not LocalSystem, not
your own account), with Modify on the workspace and the data dir only. Settings
live in `forge.env` (port, URL prefix, host, workspace, data dir). Optional
**self-deploy** lets Prime rebuild and swap in new builds without extra
privileges for the service: see [docs/self-deploy.md](docs/self-deploy.md) for
setup and its security model. Review the scripts before running them and adapt
the defaults (account name, folders) to your machine.

## Pins

A short, shared list of what matters right now: a pull request under review, the message where something was decided, the failing run, a page or note, a file in the workspace. Each project has one (the "Pinned" section of the project panel, also visible to Prime), and the overseer has one for cross-project items. Pin from the panel, from a chat message's ⋯ menu, from the run view, or let Prime and workers pin with the `pin` tools. GitHub links get a title and state through `gh` when it is installed and logged in. See [docs/design/pins.md](docs/design/pins.md).

## Backlogs

For work of several tasks, Prime (or you) can keep a **backlog**: a persisted, editable graph of work items with dependencies, lanes and limits. Forge starts each item as an ordinary run (a pipeline such as `dev-loop`, or one turn of a role's worker, in the main workspace or its own worktree) when it may, carries what finished items reported to the ones that follow, and survives restarts and self-deploys, which a single long run cannot. Items can be added, edited, reordered, cancelled and retried while it runs; failures can be retried, skipped, stop the backlog or ask you; worktrees are merged on success or after you say so. The project panel lists the backlogs; a backlog opens as a list, a graph (drag from one item to another to add a dependency) and a ledger of what finished. Budget, items at once, lanes, open worktrees and "leave room for interactive work" are settings. See [docs/design/backlog.md](docs/design/backlog.md) and the REST routes in [docs/projects-api.md](docs/projects-api.md).

![A backlog as a graph: finished items, a queued item and a blocked one](docs/images/backlog-graph.png)

## Self-improvement and model selection

Every role, project default and pipeline node can set a **model** and an **effort**; the project panel and the `GET /api/models` list show what is allowed. Set a model to `auto` to let Forge choose among the project's allowed models per turn (`off` by default; `advise` records the choice without using it; `auto` applies it). A pinned model is never changed. The advisor is a deterministic rule set, a one-shot Claude call, or a local OpenAI-compatible endpoint (server options `--model-advisor rules|claude|http:<url>`, `--model-advisor-timeout`), and every decision is logged and later evaluated against the outcomes.

The built-in `self-improve` pipeline (schedule it weekly) analyses recorded runs and chats, finds waste (repeated reads, long outputs, re-prompts, slow tests, model fit) and proposes changes to role instructions, models, pipelines and settings. **Only you approve a proposal**; applied proposals can be reverted and are measured before and after. See [docs/design/self-improvement.md](docs/design/self-improvement.md).

## Security

Forge runs commands and agents on the host. Treat access to it like shell access.
The threat model, deployment advice and how to report a vulnerability privately
are in [SECURITY.md](SECURITY.md).

* **Agents run with the service account's permissions.** Pipeline tasks run
  arbitrary commands; agent nodes, Prime, workers and the overseer run Claude
  Code, which can read, edit and execute whatever that account can (editing
  Prime and workers use `bypassPermissions`, restricted to a fixed tool list,
  because headless sessions have nobody to answer permission prompts). Run Forge
  as a dedicated unprivileged account, give it Modify only on the workspaces and
  data dir, and switch a project's Prime to *read-only* if that is too much
  trust.
* **Auth.** Users live in `<data-dir>/users.json` (PBKDF2-SHA256). Browsers get
  an HttpOnly `SameSite=Strict` session cookie (7 days; `Secure` over HTTPS) and
  state-changing requests need the `X-Forge-Request: 1` header (CSRF). Scripts
  can use HTTP Basic. 5 failed logins from one address for a user lock that pair
  out for 5 minutes; role changes, password resets and disabling a user end their
  sessions. Run it with `--require-auth` whenever other machines can reach it.
* **Roles.** `viewer` sees pipelines, runs, logs and transcripts. `operator`
  also starts library pipelines, pauses/cancels runs and messages agents, and
  can choose workspaces only under `--workspace-root`. `admin` also manages
  users, runs pasted YAML (`--inline-role`), creates projects and chats with
  Prime (`--prime-role`), and may use any workspace. Because Prime and inline
  YAML can run arbitrary commands, both default to **admin**.
* **Share links.** Interactive pages have a secret URL (`/p/<project>/<page>/<secret>`)
  that anyone holding it can open without a Forge account; they run in a sandboxed
  iframe with an opaque origin and no Forge session, with rate limits. Webhook
  triggers (`POST /hooks/<project>/<trigger>`) are public but protected by a
  per-trigger secret (optionally GitHub-signed). Regenerate a secret to revoke
  it. Details: [docs/pages.md](docs/pages.md), [docs/triggers.md](docs/triggers.md).
* **MCP endpoints** (`/mcp/<project>`, `/mcp/overseer`, `/mcp-human`) are
  loopback-only and need per-project / per-execution bearer tokens that Forge
  writes into the agent's own MCP config.
* **Session import.** Giving the service read access to your own Claude Code
  transcripts (`deploy\grant-sessions.ps1`, `--sessions-dir`) lets every agent
  it runs read them; do that deliberately.

## Quick tour

* **Projects and Prime.** A project is a workspace directory run by one Prime
  agent. Create one in the UI (the home page lists them), tell Prime what you
  want, and it designs a pipeline, saves it in the project, runs it, follows it
  (finished nodes are posted to the chat without spending tokens) and reports
  the outcome. Prime can edit files in the workspace for focused changes, but uses
  pipelines and roles' workers for multi-step loops and does not commit, push or deploy
  unless asked. A project can also start from an existing Claude Code session.
  API: [docs/projects-api.md](docs/projects-api.md).
* **Pipelines.** YAML graphs; see below and [docs/graph-model.md](docs/graph-model.md).
  Library pipelines live in `--pipelines` directories (see [`examples/`](examples)),
  project pipelines under `<data-dir>/projects/<id>/pipelines/`. Built in: `dev-loop`
  (coder, reviewer, build and tests until done), `design-loop` (designer and design
  reviewer until approved) and `feature`, which runs `design-loop` and then `dev-loop`
  as sub-pipelines, with an optional human approval of the design in between
  (`approve_design`, default off). A project's own copy of a built-in replaces it,
  also inside `feature`.
* **Types, roles, workers.** See [Concepts](#concepts). An agent node with `role: <name>`
  (alias `worker:`) runs as that role's worker in the run's place; nodes without `role:`
  are ephemeral. The project panel's "Roles" section shows one card per role (with its
  type badge) and, inside it, one row per worker: its place, labels, busy state and memory.
* **Turns.** Every agent turn ends with an `end_turn` status (`done`,
  `waiting_for_run`, `waiting_for_human`, `blocked`); Forge nudges agents that
  stop in the middle. [docs/turns.md](docs/turns.md).

A minimal pipeline: build, then an agent reviews, with a role that keeps its memory
(see [`examples/pipelines`](examples/pipelines) for more, including a
loop that runs until tests pass):

```yaml
name: build-and-review
inputs:
  - { name: build_command, type: string, default: cargo build }
nodes:
  build:
    task: { shell: bash, script: "{{ inputs.cmd }}", allow_failure: true }
    inputs: { cmd: pipeline.build_command }
  review:
    agent:
      role: reviewer                # permanent worker: the session is resumed on every activation
      permission_mode: plan
      allowed_tools: [Read, Glob, Grep]
      prompt: |
        The build exited with {{ inputs.code }}. Last output:
        {{ tail(inputs.log, 40) }}
        Summarise what you see in two sentences.
    inputs: { code: build.exit_code, log: build.stdout }
    outputs:
      - { name: summary, type: string }
output_values:
  summary: review.summary
```

Rules in one breath: nodes have named inputs and outputs, data moves only along
wires (`<node>.<output>`, `pipeline.<input>`), ordering comes only from wires,
a node can run many times (activations), `{{ }}` templates see only the node's
own `inputs`, and every cycle passes through an `any` node. `role:` agent nodes
need a project run (a `forge run` outside a project has no roles). The full
spec, the node kinds, expressions and semantics are in
[docs/graph-model.md](docs/graph-model.md).

![The run view: a task-only pipeline with a retry loop, one node's activation selected](docs/images/run-graph.png)

More docs: [ARCHITECTURE.md](ARCHITECTURE.md), [CONTRIBUTING.md](CONTRIBUTING.md) and [AGENTS.md](AGENTS.md) (contributors and coding agents),
[SECURITY.md](SECURITY.md) (threat model, reporting a vulnerability),
[docs/worktrees.md](docs/worktrees.md), [docs/ask-human.md](docs/ask-human.md),
[docs/overseer.md](docs/overseer.md), [docs/triggers.md](docs/triggers.md),
[docs/events.md](docs/events.md), [docs/pages.md](docs/pages.md),
[docs/knowledge.md](docs/knowledge.md), [docs/turns.md](docs/turns.md),
[docs/projects-api.md](docs/projects-api.md), [docs/self-deploy.md](docs/self-deploy.md).

## Development

```sh
cargo test --workspace       # unit + end-to-end engine/server tests (need bash and git)
cd ui && npm test            # UI unit tests (node --test)
cd ui && npm run build       # type-check + production build
cd ui && npm run dev         # Vite dev server on :5173, proxies /api to :7300 (use `forge serve --dev-cors` if needed)
```

Repository layout:

```
crates/
  forge-pipeline/  specs, wires, {{ }} templates and expressions, graph validation
  forge-engine/    scheduler, task/agent execution, Claude Code runtime, projects, roles/workers,
                   worktrees, Prime/overseer chats, questions, events, triggers, pages,
                   knowledge base, persistence
  forge-server/    HTTP API + SSE, auth, MCP endpoints, pages, deploy support, serves the UI
  forge-app/       the `forge` binary (CLI)
ui/                React + Vite web UI (run observer, project chat, pages runtime)
docs/              design docs and API references
deploy/            Windows service / IIS / self-deploy scripts
examples/          example pipelines and components
```

See [ARCHITECTURE.md](ARCHITECTURE.md) for how the pieces fit together and
[CONTRIBUTING.md](CONTRIBUTING.md) for how to contribute. Coding agents (Claude
Code, Codex, Cursor, Forge workers, ...) and humans working on the repository
follow [AGENTS.md](AGENTS.md): conventions, the definition of done and how to
regenerate the screenshots. Before
publishing or deploying your own copy, skim
[docs/open-source-checklist.md](docs/open-source-checklist.md).

## License

Licensed under either of

* Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE) or <http://www.apache.org/licenses/LICENSE-2.0>)
* MIT license ([LICENSE-MIT](LICENSE-MIT) or <http://opensource.org/licenses/MIT>)

at your option.

Redistributions (source or binary, modified or not) should keep the
[NOTICE](NOTICE) file: Claude Forge was originally created by Volv-G
(<https://github.com/Volv-G/claude-forge>).

### Contribution

Unless you explicitly state otherwise, any contribution intentionally submitted
for inclusion in the work by you, as defined in the Apache-2.0 license, shall be
dual licensed as above, without any additional terms or conditions.
