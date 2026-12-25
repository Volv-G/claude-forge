<p align="center"><img src="ui/public/icons/logo-512.png" alt="Claude Forge" width="160" /></p>

# Claude Forge

Claude Forge is a self-hosted harness that runs [Claude Code](https://docs.anthropic.com/en/docs/claude-code)
agents as **pipelines**: graphs of deterministic tasks and agent sessions, wired
together port to port, with conditionals and loops. Each **project** has a lead
agent, **Prime**, that you talk to in a chat; Prime designs, saves and runs
pipelines, delegates to **roles** whose workers keep their memory, follows the
runs and reports back. Around that: **git worktrees** for parallel work,
**backlogs** that drive many runs to the end, an **overseer** across all
projects, **triggers**, **interactive pages** agents build for you, a
**knowledge base** agents keep instead of re-investigating, and
**self-improvement** proposals that only you approve. Everything streams to a
live web UI.

![A project in Claude Forge: the chat with Prime and its runs on the left; pinned items, a backlog, a page and the project's roles on the right](docs/images/overview.png)

## Quick start

You need Rust (stable), Node.js 22.18+, git, a bash (Git Bash on Windows) and the
[Claude Code CLI](https://docs.anthropic.com/en/docs/claude-code), logged in as the
account that runs Forge (details: [Requirements](#requirements)).

```sh
git clone https://github.com/Volv-G/claude-forge.git
cd claude-forge
cd ui && npm ci && npm run build && cd ..        # the web UI
cargo build --release -p forge-app               # the `forge` binary

./target/release/forge user add alice --role admin   # first admin (asks for a password)
./target/release/forge serve                         # http://127.0.0.1:7300
```

Open <http://127.0.0.1:7300>, sign in, create a project for a folder (a git
repository if you want worktrees) and tell Prime what you want, for example:

> Run the tests, then add input validation to the sign-in form with dev-loop.

Prime picks or writes a pipeline, starts it and reports when it is done. More on
installing, options and running as a service: [Installation](#installation-from-source).

## Concepts

* **Type**: a built-in template for an agent (`coder`, `reviewer`, ...) with instructions, model, permissions and tools.
* **Role**: a named agent definition in one project (e.g. `coder`). It is usually linked to a type and adds project-specific extras; a custom role brings its own instructions. A role has no memory or labels of its own.
* **Worker**: a role at work in one place, either the main workspace or one worktree. Each worker has its own session memory, labels and busy state, so one role has several workers working in parallel.
* **Worktree**: a git worktree with its own branch, owned by a role (id `<role>/<name>`). Its work is merged back or abandoned.
* **Pipeline**: a YAML graph of task, agent and control nodes. An agent node with `role: <name>` runs as that role's worker in the run's place.
* **Scope**: where a pipeline comes from: the **project**'s own copies, the Forge-wide **shared** library (numbered
  versions, each name owned by a project or by `forge`), the read-only **library** folders (`--pipelines`) or the
  **built-ins**. A plain name resolves in that order; `shared/dev-loop@2` or `builtin/dev-loop` names one exactly.
* **Toolchain**: a project's build, test, lint, format and typecheck commands. The built-in pipelines use them when
  their inputs are empty; unset ones are detected from the repository.
* **Run**: one execution of a pipeline, either in the main workspace or in one worktree.
* **Backlog**: a persisted graph of work items. Forge starts each item as a run once its dependencies and limits allow.
* **Pin**: an entry in the project's (or the overseer's) short list of what matters right now, such as a PR, a run, a message or a file.
* **Human review**: a pipeline step (`human_review`) where a person approves a change or a design document, or requests changes that go back to the agents. Policies (`always`, `until_waived`, `never`) per run, backlog or project decide when one is asked.

```text
type coder  ->  role coder (project "shop", extra: "Your area: ui/")
                  ├─ worker coder (main workspace)          memory A, idle
                  └─ worker coder@coder/checkout  [cart]    memory B, working on a dev-loop run
```

## Feature tour

* [Prime: chat and delegation](#prime-chat-and-delegation)
* [Pipelines as graphs](#pipelines-as-graphs)
* [Sub-pipelines and the feature pipeline](#sub-pipelines-and-the-feature-pipeline)
* [Pipeline library: shared pipelines and project toolchains](#pipeline-library-shared-pipelines-and-project-toolchains)
* [The run view](#the-run-view)
* [Roles, workers and worktrees](#roles-workers-and-worktrees)
* [Backlogs](#backlogs)
* [Pins](#pins)
* [Interactive pages](#interactive-pages)
* [Knowledge base and consolidation](#knowledge-base-and-consolidation)
* [Triggers](#triggers)
* [The overseer](#the-overseer)
* [Models, effort and the advisor](#models-effort-and-the-advisor)
* [Claude usage limits](#claude-usage-limits)
* [Screenshots and app previews](#screenshots-and-app-previews)
* [Self-improvement reports and proposals](#self-improvement-reports-and-proposals)
* [Questions to the human](#questions-to-the-human)
* [Human reviews](#human-reviews)
* [VS Code extension: ask Prime about code](#vs-code-extension-ask-prime-about-code)
* [Self-deploy](#self-deploy)

### Prime: chat and delegation

Every project is a workspace folder (changeable later: docs/worktrees.md, "Changing the workspace folder") run by one Prime agent: a Claude Code
session behind a chat, with an MCP toolset for pipelines, runs, roles,
worktrees, backlogs, triggers, pages and pins. Prime makes focused edits itself
but hands multi-step work to others: `start_run` runs a pipeline (saved in the
project, from the library or built in), `run_worker` gives one task to a role's
worker without writing a pipeline. Prime follows what it started: finished nodes
appear in the chat without spending tokens, and when a run ends Prime gets a
`[forge]` message and reports the outcome. Messages you send while it works
steer the running turn. It doesn't commit, push or deploy unless you ask.

> Have the reviewer check the open changes in src/api for error handling, and tell me what it finds.

Prime turns that into a tool call such as:

```json
{ "tool": "run_worker", "arguments": { "role": "reviewer", "prompt": "Review the uncommitted changes in src/api for error handling. List concrete problems with file and line." } }
```

Messages (and answers to questions) can carry images and files: paste, drop or
pick them with the paperclip. Documents, data, code and zip archives show as
chips; Forge stores them per project under its data directory (never in the
repository or workspace), and the agent gets each file's local path, type, size
and, for small text files, an excerpt, framed as untrusted data. Executables and
scripts (exe, msi, bat, ps1, ...) are refused unless an admin allows the type;
files are checked by extension and content (images are also decoded), within per-file
(25 MB), per-message and per-project limits. The project panel lists them with download, preview and
delete; deleting the project deletes them
([docs/projects-api.md](docs/projects-api.md#file-attachments)).

A project can also start from an existing Claude Code session (its transcript is
forked, the original stays untouched). Every turn ends with an `end_turn` status
(`done`, `waiting_for_run`, `waiting_for_human`, `blocked`); Forge reminds agents
that stop in the middle ([docs/turns.md](docs/turns.md)). REST and MCP reference:
[docs/projects-api.md](docs/projects-api.md).

Long chats stay fast: the chat (Prime and overseer) shows the latest 200 entries and a **Load earlier (N more)** button adds 200 more without moving what you are reading; a `?msg=` link to an older message loads back to it. Bursts of stream events (routine run notices) are applied together every 250 ms. In a dev build, `window.__renders()` in the browser console lists how often each chat row component rendered.

### Pipelines as graphs

A pipeline is YAML: `task` (shell), `agent`, `if`, `any` and reusable
`component` nodes with named, typed inputs and outputs. Data and ordering flow
only along wires (`<node>.<output>`, `pipeline.<input>`), a node can run many
times (activations), and a loop is a cycle through an `any` node. Retries,
timeouts and `allow_failure` are per node. The model follows
[TangleML](https://github.com/TangleML/tangle), extended with agent nodes and
loops; the full spec is in [docs/graph-model.md](docs/graph-model.md).

The built-in **`dev-loop`** is the workhorse: the coder writes, then the
reviewer and a deterministic build check the change in parallel, the tests run
once the build is green, and review comments, build or test failures loop back
into the same coder (same session, so it remembers) until the reviewer approves
and build and tests pass on the same version, then runs the complete test suite once (the
`full_tests` step; rounds only run the test command, ideally just the tests of what changed):

![The middle of a dev-loop run graph: the code node (worker coder, 2 activations) feeds review and build in parallel; build feeds the 'build: red?' check and then 'run tests'; the blue wires on the left are the loop back into the coder's feedback input](docs/images/dev-loop-run.png)

A minimal pipeline of your own (build, then an agent reviews; the `reviewer`
role keeps its memory across activations and runs):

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

Library pipelines live in `--pipelines` directories (see [`examples/`](examples)),
project pipelines under `<data-dir>/projects/<id>/pipelines/`, shared ones under
`<data-dir>/shared/pipelines/`; a project's own copy of a built-in replaces it in
that project (see [Pipeline library](#pipeline-library-shared-pipelines-and-project-toolchains)). `forge validate my-pipeline.yaml` checks a file,
`forge run hello-tasks -a name=Ada -v` runs one in the terminal without a server
(`role:` nodes need a project run). `{{ }}` templates see only the node's own
`inputs`.

### Sub-pipelines and the feature pipeline

A `pipeline:` node runs another pipeline as a **sub-run**, in the same project
and workspace (or worktree). The built-in **`feature`** pipeline is built that
way: `design-loop` (designer and design reviewer until approved, then an
optional human review of the design), then `dev-loop` with the approved design
as the task (and an optional human review of the change). Its `human_review`
input sets the review policy for both (`approve_design: true` still asks for the
design review only).

```yaml
nodes:
  dev:
    pipeline: dev-loop          # project copy, else shared (pin or latest), else library, else built-in
    inputs:
      task: compose.task           # the approved design, composed into a task
      test_command: { from: pipeline.test_command, required: false }
```

Double-click a sub-pipeline node in the run view (here `design`; further right,
`dev` runs `dev-loop` the same way) to open its sub-run; the breadcrumb leads
back. Design: [docs/design/subpipelines.md](docs/design/subpipelines.md).

![The start of a feature run graph: the design node is a sub-pipeline (design-loop, with the sub-run icon), followed by 'design approved?' and 'human approval wanted?'; the human approval node is greyed out because approve_design was off](docs/images/feature-run.png)

### Pipeline library: shared pipelines and project toolchains

A pipeline that is useful beyond one project can be **published to the shared library**: Prime's
`publish_pipeline`, the overseer, or an admin on the **Library** page (nav entry). Every publish
makes a new numbered version that never changes; projects follow the latest version unless they
**pin** one (`update_project {"library": {"pins": {"review": 2}}}`). A name belongs to the project
that first published it (or to `forge` for admins and the overseer): Prime can only publish new
names and new versions of its own, and only admins and the overseer may shadow a built-in or
library pipeline. A plain name resolves **project > shared > library > built-in**; a reference can
be exact: `shared/review@2`, `builtin/dev-loop`, `project/dev-loop` (so a project copy can wrap
the built-in without a cycle). Runs record what they ran (`pipeline_source`, shown in the run
header). The Library page shows every entry with a scope badge, its owner, which one is effective
and what it shadows, how a project copy differs from the built-in, and offers "publish to shared",
"copy to project", diffs and pins.

The built-in pipelines work in any language without a project copy: a project's **toolchain**
settings give the commands, and whatever is unset is detected from the repository root (cargo,
npm/pnpm/yarn, python with uv/poetry, go, dotnet, gradle, maven, make; a small deterministic
detector, no agent). `dev-loop` (and `feature` through it) uses them when its `test_command` /
`build_command` inputs are empty, runs the lint command after the build and tells the coder the
typecheck and format commands. Every project run gets them as `FORGE_CMD_BUILD`, `FORGE_CMD_TEST`, `FORGE_CMD_TEST_FULL`,
`FORGE_CMD_LINT`, `FORGE_CMD_FORMAT` and `FORGE_CMD_TYPECHECK`, so your own pipelines can use them
too. `test` is what `dev-loop` runs every round (for example `bash scripts/test-changed.sh`, which tests only what the
diff touches); `test_full` is the complete suite, which it runs once at the end, before the human review, and a failure
loops back into the coder (unset: same as `test`, one command). Ask Prime, or patch the project:

```bash
curl -u admin -X PATCH http://127.0.0.1:7300/api/projects/demo-app -H 'Content-Type: application/json' \
  -d '{"toolchain": {"commands": {"test": "npm test -- --run", "lint": ""},
       "env": {"CI": "1"}, "test_wrapper": "bash scripts/slot.sh {{ command }}"}}'
```

The project details show the effective commands and where each comes from (setting, detected,
none). Design: [docs/design/pipeline-library.md](docs/design/pipeline-library.md); API:
[docs/projects-api.md](docs/projects-api.md).

### The run view

Every run streams live into a React Flow graph: node status, activation counts
and the wires that carried data. Click a node for its details: id, activation,
start time and duration, command or agent (worker, session, model and why it was
chosen, turns and cost), its **inputs** (with the wire each came from), its
**outputs** and its log. Agent nodes show the transcript with every tool call,
its result and how long it took. Runs can be paused, resumed and cancelled, and
you can message a running agent. Click the background for the run itself.

![Part of a task-only CI run graph with a retry loop: build feeds the 'attempt' any-node, the test check ran twice (x2), the skipped retry node is greyed out, and the blue wire loops the attempt count back into test](docs/images/run-graph.png)

![The details pane of the test node's second activation: id, start time, duration, command, working directory, exit code, its three inputs with the wires they came from, its outputs and its log](docs/images/node-details.png)

![An agent node's transcript in the run view: Read, Grep, Edit and Bash calls with their durations, then end_turn and the turn's result and cost](docs/images/agent-transcript.png)

### The project panel

Every section of the project panel (the project itself at the top, access, pins, backlogs, pages, workers, runs, ...) collapses with its chevron (`aria-expanded`; the title and count stay visible) and reorders by dragging its handle or with Move up / Move down in the section menu. The Projects list is a section too, with `+ New` in its header and the project count as badge, on the Projects page (first section of the project panel) and on the overseer page (its own panel with its own layout). The layout is kept per user in the browser for all projects; new sections are appended at the end, and Reset layout in the menu restores the default.

The whole side panel (overseer and Projects pages share `PanelResizer`) collapses too: the chevron on the splitter edge or in the panel header, or Ctrl+ (Cmd+), hides it and the chat uses the freed space; dragging the splitter narrower than 200 px snaps it collapsed. The chevron has `aria-expanded` and reopens the panel at its previous width. Width and collapsed state are kept per user in localStorage (`...PanelWidth` and `...PanelWidthCollapsed`). Narrow screens keep their stacked / Chat | Project layout and ignore the collapsed state.

### Roles, workers and worktrees

A type (`coder`, `reviewer`, `designer`, `tester`, `investigator`, ...) is a
template; a project adds it as a **role**, optionally with extra instructions
("Your area: src/"); the role has one **worker** per place it works in, each
with its own session memory, labels and busy state. An agent node with
`role: coder` resumes that worker's session on every activation, across loop
rounds and runs; nodes without `role:` are ephemeral.

Roles own **git worktrees** (`<role>/<name>`, each on its own branch). A run in a
worktree uses that worktree's workers, so the same role works on several things
in parallel; afterwards the worktree is merged back (rebase, then fast-forward)
or abandoned. Worktrees can live on another drive (`worktrees_dir`) and get their
own environment, e.g. a build folder per worktree. Details:
[docs/worktrees.md](docs/worktrees.md).

```sh
curl -X POST http://127.0.0.1:7300/api/projects/demo-app/worktrees \
  -H 'Content-Type: application/json' -H 'X-Forge-Request: 1' \
  -d '{"worker": "coder", "name": "checkout", "labels": ["cart", "payments"]}'
```

![The Roles section of a project: the coder role (type coder, model auto) with three workers, in the main workspace and in the worktrees coder/checkout and coder/search, each with its labels; below it the reviewer, designer and design-reviewer roles](docs/images/roles.png)

### Backlogs

For work of several tasks, Prime (or you) keeps a **backlog**: a persisted,
editable graph of work items with dependencies, lanes and limits. Forge starts
each item as an ordinary run (a pipeline such as `dev-loop`, or one turn of a
role's worker, in the main workspace or a new worktree) when its dependencies
and the limits allow, passes what finished items reported on to the ones that
follow (`{{ items.api.outputs.summary }}`), and survives restarts and
self-deploys, which a single long run cannot.

* **Live editing**: add, edit, reorder, cancel, retry and skip items while it
  runs; in the graph, drag from one item to another to add a dependency.
* **Failures** retry, skip, stop the backlog or ask you.
* **Merging**: a worktree item is merged when it succeeds, after you say so, or
  never (`merge: on_success | ask | never`); its dependents start from a base
  that contains its work. When a rebase hits **conflicts**, a worker of the
  item's role tries once to resolve them in the worktree; if that fails you are
  asked (retry the merge, leave it for manual work, or skip).
* **Settings**: budget, items at once, lanes, open worktrees and "leave room for
  interactive work".

```sh
curl -X POST http://127.0.0.1:7300/api/projects/demo-app/backlogs/release-0-2/items \
  -H 'Content-Type: application/json' -H 'X-Forge-Request: 1' \
  -d '{"items": [{"id": "settings", "title": "Settings page", "pipeline": "dev-loop",
       "arguments": {"task": "Settings page using the API client"}, "deps": ["api"],
       "place": {"new_worktree": {"role": "coder"}}}]}'
```

![A backlog as a list: the failed end-to-end tests wait for your decision, the release notes are blocked by them, and the sign-in form, API client and settings page are done, each merged from its own worktree](docs/images/backlog-list.png)

![The same backlog as a graph: sign-in form and API client, then the settings page, the preview deploy, end-to-end tests and release notes](docs/images/backlog-graph.png)

The project panel lists the backlogs (those that need you first). Design:
[docs/design/backlog.md](docs/design/backlog.md); REST:
[docs/projects-api.md](docs/projects-api.md#backlogs).

### Pins

A short, shared list of what matters right now: a pull request under review, the
message where something was decided, the failing run, a page or note, a file in
the workspace. Each project has one (visible to Prime too), and the overseer has
one for cross-project items. Pin from the panel, from a chat message's ⋯ menu or
the run view, or let Prime and workers pin with the `pin` tool. Chat messages,
runs, nodes and log lines are pinned by their deep links
(`#/projects/demo-app?msg=42`, `#/runs/<id>?exec=review%232`); GitHub links get a
title and state through `gh` when it is installed and logged in.

```json
{ "tool": "pin", "arguments": { "ref": "https://github.com/example/demo-app/pull/42", "title": "PR #42: API client", "labels": ["review"] } }
```

![The Pinned section of a project: a file, a page, a GitHub pull request, a chat message and the last green CI run with a note](docs/images/pins.png)

A **file pin** points at a file or folder by path (`C:\Users\me\GitHub\site\cv\draft.pdf`, or `file:cv/draft.html`
relative to the workspace or the project's attachments folder); only the path is stored, the file is never copied.
Pins may point only into the workspace, the attachments folder, folders of active access grants and the project's
`pin_roots` setting (`update_project {"pin_roots": ["C:\Users\me\GitHub\site"]}`); the path is checked again on every
access. **Open** serves the file through Forge (login required): PDFs and images in a new tab, HTML sandboxed without scripts,
everything else as a download that the browser hands to its default program. **Open in VS Code** and **Copy path** are
secondary actions.

Design: [docs/design/pins.md](docs/design/pins.md).

### Interactive pages

Agents publish small React pages (TSX that imports only `react` and `forge`)
with a secret share link that works without a Forge account. Page events (a
button, an answer) go back to an agent; agents update the shared state, and the
page changes live. Pages are versioned and can be rolled back.
Pages can take voice input too (`<Dictate>`; the page only gets the text, after the user opts in). The private option is a local engine (whisper.cpp) that turns speech into text on the Forge machine, so no audio leaves it and dictation works in Firefox too; an admin sets it up under *Dictation settings* ([docs/speech.md](docs/speech.md)). Chrome and Edge can use their own recognition instead.
Pages can hold editable diagrams too: `<Diagram path="diagram">` is a small SVG editor (boxes, arrows, groups, undo, SVG/PNG export) whose document is plain JSON in the page state, so an agent can draw one, read the user's edits back or turn it into text for a prompt ([docs/pages.md](docs/pages.md#diagrams)).
Pages can take files and images too: `<AttachBox>` (paste, drop, attach) hands them to
Forge, which uploads them for the signed-in user into the same attachments store
and gives the agent their local paths in the page event (the share-link view has
the control disabled; deleting a page deletes its files).

```tsx
import { useForgeState, Button } from "forge";

export default function Page() {
  const votes = useForgeState<number>("votes", 0);
  return <div>{votes} votes <Button event="vote" data={{}}>Ship it this week</Button></div>;
}
```

![An interactive page: the live status of a release with two buttons, beside its share link, versions, recent events and shared state](docs/images/page.png)

Details: [docs/pages.md](docs/pages.md).

### Knowledge base and consolidation

Agents record non-obvious findings as small Markdown notes (with the files and
commit they refer to) and `recall` them before investigating again. Search is
hybrid: full-text plus vectors from a local embedding model, downloaded once.
Notes whose referenced files changed are marked stale; agents rate what helped.
A scheduled **consolidation** (the built-in `consolidate` pipeline, run by an
investigator role) merges duplicates, re-verifies stale or disputed notes and
writes short topic pages. Notes are per project or global; global changes need
your approval.

```json
{ "tool": "recall", "arguments": { "query": "how does a worktree get merged back?" } }
```

![The knowledge page of a project: a search box and four notes with their tags, author, referenced files and recall counts](docs/images/knowledge.png)

Details: [docs/knowledge.md](docs/knowledge.md).

### Triggers

Triggers start runs or message an agent: **schedules** (cron or interval),
**webhooks** (a secret URL, optionally verified as GitHub-signed) and **Forge
events** (a run failed, a question was asked, a page event, ...), with overlap
rules and rate caps. Prime creates them with its trigger tools, or you do in
the project panel.

```json
{ "name": "Look into failures",
  "source": { "kind": "event", "type": "run.failed" },
  "target": { "kind": "prime", "message": "Run {{ event.data.run_id }} failed: {{ event.data.error }}" } }
```

![The Triggers section of a project: a nightly CI schedule, an event trigger that tells Prime about failed runs, and a webhook that starts dev-loop in a worktree](docs/images/triggers.png)

Details: [docs/triggers.md](docs/triggers.md), [docs/events.md](docs/events.md).

### The overseer

One agent above all projects, with its own chat and pins. It receives compact
events from every project (runs finished or failed, questions, pauses), can
look into any project, message its Prime, pause and resume projects, and
triages questions: it answers what it can and passes the rest on to you with a
note. A project with open questions waiting for you (not those the overseer still triages) shows a **"2 questions"** chip in the project list and on its overseer card; clicking it opens the questions. The state badge next to a project reflects the whole project (waiting for you, paused, working / running N, blocked, failed, then done), not only Prime's last turn: see docs/turns.md. A count on **Projects** (top bar and the overseer page) shows how many projects are working right now. Next to every project name (card, list, chat header) a small menu copies the name or id, or quotes `[project name id:…]` into the visible chat input (copied with a toast when none is visible).

> Anything that needs me today?

![The overseer: its chat with a summary of the demo project, and the project card with costs and open questions](docs/images/overseer.png)

Details: [docs/overseer.md](docs/overseer.md).

### Models, effort and the advisor

Every role, project default per type, Prime and pipeline node can set a
**model** and an **effort**; the most specific setting wins (node, role,
project default for the type, the type's own, Claude Code's default). Set a
model to **`auto`** to let Forge choose among the project's allowed models per
turn: `off` by default, `advise` records the choice without using it, `auto`
applies it. A pinned model is never changed. The advisor is a deterministic
rule set, a one-shot Claude call, or a local OpenAI-compatible endpoint
(`--model-advisor rules|claude|http:<url>`), and every decision is logged and
later compared with the outcome.

```sh
curl -X PATCH http://127.0.0.1:7300/api/projects/demo-app \
  -H 'Content-Type: application/json' -H 'X-Forge-Request: 1' \
  -d '{"models": {"selection": "auto", "type_defaults": {"reviewer": {"model": "sonnet", "effort": "medium"}}}}'
```

![The Models section of a project: the model and effort of each built-in type in this project, the selection mode and the allowed models](docs/images/models.png)

### Claude usage limits

A Claude subscription has usage limits (a 5-hour window, weekly limits, model limits). When a session hits one, the
Claude Code CLI ends it with an ordinary result such as `You've hit your 5-hour limit · resets 1pm
(America/Los_Angeles)`. Forge recognises that, reads the reset time and holds all agent work Forge-wide, because the
limit belongs to the one Claude account every session runs under:

* No new agent session starts until the reset (plus a minute); task nodes keep running. When the reset time can't be
  read, the hold lasts `--usage-limit-backoff` minutes (default 30).
* Nothing fails or is counted: an agent node waits and then resumes its own session, without using a retry, a
  reminder or a dev-loop round; a Prime or overseer turn is paused (your message is kept, messages sent meanwhile
  queue) and resumes; backlogs start no new items. Node timeouts leave the wait out.
* At the reset exactly one session checks whether the limit is gone; if not, the hold is renewed. Nothing polls.
* The hold survives a restart, and so do runs that only wait for it.
* A banner under the top bar shows the hold. Users with the prime role can **Resume now** (e.g. after upgrading the
  plan) or **Pause agents until…** a time of their choice (user menu). Prime and the overseer read the hold with
  `get_usage_hold`; the overseer is told when a hold starts and ends.

Details: [docs/design/usage-limits.md](docs/design/usage-limits.md).

### Screenshots and app previews

Agents can look at what they build. A coder that changed a screen starts a throwaway instance of the project's app,
takes a screenshot of the changed page and sees it; a reviewer looks at the UI of a diff instead of guessing from CSS;
Prime shows you the page it means.

* **`screenshot`** (Prime, the overseer, pipeline agents; `POST /api/projects/{id}/screenshots` for people) renders a
  page of this Forge, as the caller's own identity and role, or a path of a running app instance, in headless
  Microsoft Edge or Google Chrome. Options: viewport size and scale, wait for a selector, click or scroll first, hide
  elements, crop to the elements matching a selector, full page. The agent gets the image; the full-resolution PNG
  (≤ 400 KB) is stored with the run or chat and shows up as a thumbnail in the run log or transcript.
* **App instances** (`app_start`, `app_wait`, `app_stop`, `app_list`, `app_logs`): the project setting `app` says how
  to start the project's app (a command with `{{ port }}`, a readiness path, env, an optional seed). Forge starts it on
  a free loopback port, waits until it answers, checks it isn't reachable from the network, and stops it when the
  agent's turn ends, on request, after its lifetime or when Forge stops. For Forge itself the setting starts this
  checkout's `forge serve` with a fresh data dir.
* **Only these two targets.** No API takes a URL: every request to another origin is blocked inside the browser, the
  capture token is read-only and short-lived, and Forge refuses any request from the capture browser that doesn't carry
  it.

![A screenshot in Prime's chat: a thumbnail of the Triggers section of the project, with its caption, size and who took it](docs/images/screenshot-entry.png)

Details, limits and the security model: [docs/screenshots.md](docs/screenshots.md).

### Self-improvement reports and proposals

The built-in `self-improve` pipeline (schedule it weekly with a trigger)
analyses recorded runs and chats, finds waste (repeated reads, long outputs,
re-prompts, slow or duplicate test runs, model fit) and proposes concrete
changes to role instructions, models, pipelines and settings, each with the
expected effect. **Only you approve a proposal**; applied proposals can be
reverted and are measured before and after.

```sh
curl -X POST http://127.0.0.1:7300/api/runs \
  -H 'Content-Type: application/json' -H 'X-Forge-Request: 1' \
  -d '{"project": "demo-app", "pipeline": "self-improve", "arguments": {"since": "7d"}}'
```

![An improvement report: two findings with estimated savings, and two proposals with their diffs, each waiting for approve or reject](docs/images/improvements.png)

Details: [docs/design/self-improvement.md](docs/design/self-improvement.md).

### Questions to the human

Any agent (Prime, a pipeline agent, a worker, a backlog) can ask you a question
with choices or free text, blocking until you answer or carrying on meanwhile.
Open questions pop up in the UI (minimize them to a pill), the answer goes back
to the asker, and questions of workers whose run already ended reach them in
their next turn. Like a chat message, a free-text answer can carry images and
files (paste, drop or attach them); the asker sees images as images and gets
files as local paths with a short description.

```json
{ "tool": "ask_human", "arguments": { "question": "Ship release 0.2 today?", "options": ["yes", "wait for the e2e fix"], "allow_free_text": true } }
```

![A question from a backlog: the end-to-end tests failed, retry, skip or stop the backlog?](docs/images/question.png)

Details: [docs/ask-human.md](docs/ask-human.md).

### Human reviews

`dev-loop`, `design-loop` and `feature` can wait for a person before a run counts
as done: after the reviewer agent approved and build and tests are green, the
change waits for a **human review** (`design-loop`: the design document). The
request opens in VS Code through the Forge extension (the diff against the
base, line comments, approve or request changes), and shows as an ordinary
Forge question with a link to the run page otherwise. Requested changes and
line comments go back to the coder (or designer) with a fresh round budget; the
reviewer agent, build and tests check the result again before the next human
round. Editing the checkout during a review turns an approval into "request
changes", so nothing untested is approved.

* **Policies:** `always`, `until_waived` (offers "approve — no more reviews for
  this run / backlog / project") or `never` (the default). The most specific
  level that is set wins: the run (run view menu, or Prime's
  `set_review_policy`), the run's `human_review` argument, the backlog's
  setting, the project's setting. The run and backlog views show the policy in
  effect.
* **Backlogs:** an item waiting for its review keeps its worktree but frees its
  concurrency slot; approving it ("Approve (merges)") merges it without the merge
  question.
* **Restarts:** a review never times out, and a run that only waits for one
  survives restarts and self-deploys.
* Forge writes its instance id into the reviewed checkout's git directory
  (`.git/forge-instance`, or `.git/worktrees/<name>/forge-instance` for a
  worktree; for runs in the main workspace that is your own repository's `.git`)
  so the extension can tell whether it sees the very checkout. The file is never
  committed or part of the git config.

Design: [docs/design/human-review.md](docs/design/human-review.md).

### VS Code extension: ask Prime about code

Select lines in VS Code, press `Ctrl+Alt+Q` (or right-click → **Forge: Ask Prime
about this**; a whole file from the explorer or the editor tab) and type the
question. Prime gets the path and lines relative to its workspace or worktree,
the selected code, your branch, commit and local changes, and reads the file
itself; the message shows up in the project's chat with the code quoted. The
answer streams into a **Prime** side panel in VS Code, where `path:line`
references open the file and each message links back to Forge. The extension
maps the open folder to the project (or worktree) by path, or by repository and
branch when Forge runs on another machine, and signs in with a personal API
token (user menu → **API tokens**) kept in VS Code's secret storage.

> (from VS Code) about `src/retry.rs:12-20`: why does this retry twice?

Install: in Forge, user menu → **VS Code extension** → **Download** (the dialog
also lists the setup steps and this Forge's URL to sign in with), then in VS Code
**Extensions → … → Install from VSIX…** and run **Forge: Sign in (API token)**.
Alternatively take the `forge-vscode-vsix` artifact from CI or build it
(`cd extensions/vscode && npm ci && npm run build`). Details:
[extensions/vscode/README.md](extensions/vscode/README.md).

### Access grants

When an agent needs a folder or file the `forge` service account can't reach (a Documents folder, a session folder, a
tool), it asks for temporary access (`request_access`) instead of you running `icacls`. **You approve on the desktop,
never in the browser:** a small helper (`forge-grant-helper`, running as you) shows its own dialog with the resolved
path, the access (read, or modify including delete), the duration (15 min to 24 h) and the risk. Forge's UI only shows
requests and active grants (Access grants in the account menu), denies and revokes. Access is removed when the time is
up, when you revoke it, when the run ends, or when the helper stops; after a write grant the helper cleans up what the
forge account created. Everything is audited. Install the helper once, as your normal user: either without building it (download the release of this repository, check
its hash or build attestation, run `forge-grant-helper.exe install`; the UI shows the link and the commands) or from a clone
you made yourself, the auditable alternative: [docs/access-grants.md](docs/access-grants.md) (install, optional admin step, uninstall) and the full design
[docs/design/access-grants.md](docs/design/access-grants.md). The older `deploy\grant-sessions.ps1` remains only for a
*permanent* read-only session folder; prefer a grant.

### Self-deploy

On Windows, Prime can rebuild and redeploy Forge itself (optional, off by
default): `deploy_forge` checks that nothing else would be interrupted, builds a
clean checkout of the ref, stages the result and lets a scheduled task swap it
in and restart the service, with a health check and automatic rollback. The
service account needs no extra privileges.

> main is merged and green: deploy it.

Setup and security model: [docs/self-deploy.md](docs/self-deploy.md).

## Requirements

* **Rust** (stable, 2021 edition) to build the backend.
* **Node.js** LTS (22.18+) and npm to build and test the UI.
* **Claude Code CLI**, installed and **logged in** as the account that runs Forge. Forge finds it on `PATH`, in `~/.local/bin`, or in a VS Code / Cursor / Windsurf extension; override with `--claude-bin` or `FORGE_CLAUDE_BIN`.
* **git** (needed for worktrees, the build commit and knowledge-note freshness).
* **A bash** for the example pipelines and tests (Git Bash on Windows).
* Optional: **Microsoft Edge or Google Chrome** for screenshots (found on the machine, or `--browser`).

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

# 3. optional: the VS Code extension, offered for download in the UI (user menu → VS Code extension)
cd extensions/vscode && npm ci && npm run build && cd ../..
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
checkout; pass `--ui-dir` if you moved it. It serves the VS Code extension from
`<ui-dir>/vscode/forge-vscode.vsix` (where `deploy\build.ps1` and self-deploy put
it) or else `extensions/vscode/dist/forge-vscode.vsix` of the checkout; without
it the download answers 404 and says how to build it.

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
| `forge insights aggregate \| findings \| measure` | analyse recorded runs and chats (used by the `self-improve` pipeline; read-only) |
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
| `--model-advisor` (`FORGE_MODEL_ADVISOR`), `--model-advisor-timeout` | `rules` | who picks the model of `auto` turns: `rules`, `claude` or `http:<url>` (a local OpenAI-compatible endpoint) |
| `--usage-limit-backoff MIN` (`FORGE_USAGE_LIMIT_BACKOFF`) | `30` | how long agent work waits after a Claude usage limit whose reset time can't be read ([usage limits](#claude-usage-limits)) |
| `--browser PATH` (`FORGE_BROWSER`) | found | Edge or Chrome for screenshots ([screenshots](#screenshots-and-app-previews)) |
| `--app-ports LO-HI` (`FORGE_APP_PORTS`) | `21000-21999` | loopback ports of throwaway app instances |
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
.\deploy\install-service.ps1   # build, stage, create the first admin, install the service (NSSM), fetch the dictation engine (-NoSpeechEngine skips it)
.\deploy\build.ps1             # later: rebuild (forge, UI, VS Code extension) + restage + restart
.\deploy\uninstall.ps1 [-Iis]
```

The service runs under a dedicated non-admin local account (not LocalSystem, not
your own account), with Modify on the workspace and the data dir only. Settings
live in `forge.env` (port, URL prefix, host, workspace, data dir). Optional
**self-deploy** lets Prime rebuild and swap in new builds without extra
privileges for the service: see [docs/self-deploy.md](docs/self-deploy.md) for
setup and its security model. Review the scripts before running them and adapt
the defaults (account name, folders) to your machine.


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
  can use HTTP Basic or a **personal API token** (user menu → *API tokens*; sent
  as `Authorization: Bearer forge_pat_...`), which acts as its user with the
  user's current role, is stored only as a SHA-256 hash, can expire (30/90/365
  days or never) and is revoked in the same dialog. Removing or disabling a user
  stops their tokens; password and role changes keep them. A token can't create
  more tokens. 5 failed logins from one address for a user lock that pair
  out for 5 minutes; role changes, password resets and disabling a user end their
  sessions. Run it with `--require-auth` whenever other machines can reach it.
* **Roles.** `viewer` sees pipelines, runs, logs and transcripts. `operator`
  also starts library pipelines, pauses/cancels runs and messages agents, and
  can choose workspaces only under `--workspace-root`. `admin` also manages
  users, runs pasted YAML (`--inline-role`), creates projects and chats with
  Prime (`--prime-role`), and may use any workspace. Because Prime and inline
  YAML can run arbitrary commands, both default to **admin**. Writing the
  shared library and project pipeline copies over REST is admin-only too, and
  Prime can only change shared names its own project owns.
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
  it runs read them; do that deliberately. Prefer a temporary access grant (approved on the desktop, expires by itself).
* **Access grants.** A grant exposes a folder to everything running as the service account until it ends; the dialog on
  your desktop is the only approval. The helper is built from a clone only you can write (the forge account must not be
  able to change what you build or run): [SECURITY.md](SECURITY.md) and [docs/access-grants.md](docs/access-grants.md).

## Development

```sh
cargo test --workspace       # unit + end-to-end engine/server tests (need bash and git)
cd ui && npm test            # UI unit tests (node --test)
cd ui && npm run build       # type-check + production build
cd ui && npm run dev         # Vite dev server on :5173, proxies /api to :7300 (use `forge serve --dev-cors` if needed)
cd extensions/vscode && npm test        # VS Code extension unit tests (node:test)
cd extensions/vscode && npm run build   # type-check, bundle, package dist/forge-vscode.vsix
```

The README screenshots are generated by `scripts/screenshots.ps1` (Windows,
Microsoft Edge): it starts a throwaway Forge on its own port and data dir, seeds
a demo project with agents played by a stand-in for the Claude Code CLI (no
login, no API calls), captures the screens and cleans up. See
[CONTRIBUTING.md](CONTRIBUTING.md#screenshots).

Repository layout:

```
crates/
  forge-pipeline/  specs, wires, {{ }} templates and expressions, graph validation
  forge-grants/    access grants: request types, path policy, limits, helper channel MAC (pure)
  forge-grant-helper/  the desktop grant helper (runs as the interactive user: approval dialog, ACL changes, cleanup)
  forge-engine/    scheduler, task/agent execution, Claude Code runtime, projects, roles/workers,
                   worktrees, Prime/overseer chats, questions, events, triggers, pages,
                   knowledge base, backlogs, insights, persistence
  forge-server/    HTTP API + SSE, auth, MCP endpoints, pages, deploy support, serves the UI
  forge-app/       the `forge` binary (CLI)
ui/                React + Vite web UI (run observer, project chat, pages runtime)
extensions/vscode/ VS Code extension: ask Prime about code, the Prime side panel
docs/              design docs and API references; docs/images: README screenshots
deploy/            Windows service / IIS / self-deploy scripts
examples/          example pipelines and components
scripts/           maintenance scripts (screenshots.ps1)
```

More docs: [ARCHITECTURE.md](ARCHITECTURE.md) (how the pieces fit together),
[CONTRIBUTING.md](CONTRIBUTING.md) (how to contribute), [SECURITY.md](SECURITY.md)
(threat model, reporting a vulnerability) and the subsystem docs in [docs/](docs).
Coding agents (Claude Code, Codex, Cursor, Forge workers, ...) and humans working
on the repository follow [AGENTS.md](AGENTS.md): conventions, the definition of
done and how to regenerate the screenshots. Before publishing or deploying your
own copy, skim [docs/open-source-checklist.md](docs/open-source-checklist.md).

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
