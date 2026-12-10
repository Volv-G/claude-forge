# Turn status and keep-going enforcement

Every agent turn ends in a recorded **turn status**, so the UI (and the overseer)
can tell "done" from "stopped in the middle" without reading the transcript.

## The `end_turn` tool

`end_turn(status, summary, question_id?, run_ids?, reason?)` exists on Prime's MCP
(`/mcp/<project>`), the overseer's MCP (`/mcp/overseer`) and the per-execution
endpoint (`/mcp-human`) of pipeline agents and workers. The agent calls it as the
last thing in a turn and then ends the turn normally.

| status | meaning | extra fields |
|---|---|---|
| `done` | finished what was asked | |
| `waiting_for_run` | started runs and waits for their result | `run_ids` (required) |
| `waiting_for_human` | asked the user and waits for the answer | `question_id` (an **open** question of the caller; if omitted and the caller has exactly one open question it is linked) |
| `blocked` | cannot continue | `reason` (required) |

Forge derives three more, agents can never set them: `unfinished` (the turn ended
without `end_turn` even after the retries), `interrupted` (the turn was in progress
when the server stopped or crashed) and `running`. The enum is serde `snake_case`
and extensible; the UI shows unknown values as plain text.

## Stored shape

```json
{ "status": "waiting_for_run", "summary": "...", "question_id": "Q3", "run_ids": ["r1"],
  "reason": "...", "started_at": "...", "ended_at": "...", "retries": 0,
  "implicit": false, "recovery": false }
```

* Prime / overseer turns: on the turn's `agent_result` entry of the chat transcript
  (`turn`), and as `last_turn` on the project's `prime` info (overseer: its
  `state.json`). A turn in progress is stored as `running` at its start.
* Worker executions: `agent.last_turn` of the execution, and `last_turn` of the
  worker (`workers[].instances[id].last_turn` in `project.json`).
* Exposed by: project detail (`prime.last_turn`), overseer project list/cards
  (`last_turn`), agent activity, MCP `list_projects` / `project_status`, and the chat
  stream (`agent_result.turn`, status `last_turn`).

## Enforcement

When a turn ends **without** `end_turn` (Prime/overseer chat turns and worker
executions; plain pipeline agents are not enforced):

1. No tool call in the turn and the final text does not announce a pending action
   (`announces_pending_action`: ends with `:`, or its tail contains forward-looking
   phrases such as "now I'll", "next I'll", "let me", "starting", "committing",
   "deploying", "running") -> implicit `done` (`implicit: true`), no reprompt.
2. Otherwise the same session is continued with a `[forge]` message: "Your turn
   ended without end_turn. If you are done, call end_turn(status="done",
   summary=...). If you announced a step, do it now. If you are waiting, call
   end_turn with waiting_for_run / waiting_for_human / blocked." (Prime/overseer:
   another turn of the chat; workers: the worker's session is resumed in the same
   node.)
3. At most 2 retries per turn. Then the status is `unfinished`, a notice is posted
   in the project chat and the overseer is told.

## Denied tool calls (workers)

A worker turn whose tool calls the permissions refused must not end as `succeeded` after a polite answer.
`engine/agent.rs` tracks, per agent node, the tool results that say a call was denied (`is_error` with a
permission text such as "Claude requested permissions ... but you haven't granted it yet" or "Permission to use X
has been denied"; `runtime::is_permission_denial`) and the result event's `permission_denials`
(`runtime::DenialTracker`), plus the successful `Edit`/`MultiEdit`/`Write`/`NotebookEdit` calls. The guard applies to
workers of the `coder` type and custom workers (typed read-only roles and plain agent nodes are not guarded), and not
to a task whose prompt says it is read-only:

- Denials, no successful edit and an unchanged git state of the folder (HEAD, status and diff compared before and
  after the node): the execution **fails**, the error names the denied tools and their messages.
- Denials with a change: the execution succeeds with the warning "N tool call(s) were denied by permissions".
- A coder that changed nothing (no edit, git state unchanged) gets the warning `no files changed`; this alone does not
  fail the node.

The denied calls and the warning are on the execution (`agent.denied_tools`, `agent.denied_rules`, `agent.warnings`, shown as badges in
the execution view), in the node's `warnings` output and in a system log line. The project's Prime gets a notice and the
overseer a message once per execution. `end_turn` semantics are unchanged: the guard runs after the turn ended.

### Allowing what was denied

Every agent session Forge starts is allowed the tools of its own per-execution `forge-human` MCP server by default
(`mcp__forge-human__*`, added to `--allowedTools` in `engine/agent_mcp.rs`): the server scopes every call to the
execution's token (its run and project) and decides itself what a role may call (knowledge write tools for
investigators, improvement tools for optimizers, access grants while a helper is paired). Write, Edit, Bash and the
other tools stay per role (`allowed_tools` of the role or its type). Prime and the overseer allow their own servers
whole (`mcp__forge`, `mcp__overseer`).

For a denial that still happens, the execution carries a suggested allow rule per distinct denied tool
(`agent.denied_rules`, from `allow_rules::suggest_rule`): `Write`, `Edit`, the exact `mcp__...` name, and for Bash a
narrowed `Bash(<program>:*)` from the first word of the denied command (no rule when the command has no plain
program name). The system log line, the Prime notice and the overseer message name the rules. Operators and up get
the button **Allow `<rule>` for role `<role>`** (and **Allow and retry**) in the execution view, Prime the MCP tool
`allow_role_tool(name, rule, retry_run?)`; both call `POST /api/projects/{id}/roles/{name}/allow-tool`
(`docs/projects-api.md`). The rule is merged into the role's `allowed_tools` without duplicates (a role that inherits
its type's list gets a copy of it plus the rule). `allow_rules::check_rule` refuses broad rules: a bare `Bash`,
`Bash(*)` and other wildcard-only patterns, `bypassPermissions`. "Retry" restarts the run (cancelled when still
running) with the same pipeline, arguments and place.

## Background commands after the result

Claude Code stays alive while a background shell command it started (`run_in_background`) is still
running, so the process would not exit after the turn's final `result` event. The Claude Code runtime
(`runtime/claude_code.rs`, used by pipeline agent nodes, worker runs and Prime/overseer chats alike)
therefore gives the process a grace period after each `result` (10 s; `FORGE_RESULT_EXIT_GRACE_SECS`
overrides it). If it has not exited by then, the runtime logs a system line (naming the background
commands the stream reported), kills the process tree through `process.rs` and finishes the turn with
its result. The built-in type texts and the Prime and overseer prompts tell agents not to leave
background commands running at the end of a turn.

## Restart recovery

On startup every Prime/overseer whose `last_turn` is still `running` is marked
`interrupted` and re-prompted **once**: "[forge] Your previous turn was
interrupted at <time> by a server restart or crash and did not finish. Its last
messages were: ... Check the state (git, runs, deploys) and continue where you left
off, then call end_turn." That turn is stored with `recovery: true`; if it is
interrupted again, it is only marked `interrupted` and flagged in the chat (no
loop). Worker executions that were running get `interrupted` on their worker's
`last_turn` (their run is already marked failed).

## Usage limits

A session that ends at a Claude usage limit (docs/design/usage-limits.md) is no turn end: no verdict, no reminder.
The turn waits for the Forge-wide usage hold and then resumes the same session with a `[forge]` prompt
(`turn::usage_resume_prompt`):

* the attempt made a tool call or wrote text: "A Claude usage limit paused this session at <time>; it has reset.
  Continue the task where you left off (don't redo finished steps), then end your turn as usual. The task began
  with: <first 500 chars>";
* it didn't: "(Sent again: a Claude usage limit stopped the session before it could answer.)" and the original prompt;
* chats add the messages steered into the session that were not answered ("Messages that arrived while you were
  working, not answered yet: ...").

Worker executions do this inside their node (`WorkerTurn::attempt`, `Step::Restart`): no reminder, no node attempt.
Chats do it inside the attempt (`run_attempt`) and store the paused turn as `held_turn`; on startup a `running` turn
with a `held_turn` is not treated as a crash: it is queued again with the resume prompt (notice "Restart during a
usage-limit pause") instead of the generic recovery prompt.

## Prompts

Prime, the overseer and the default worker guidance say: always finish a turn with
`end_turn`; never end after announcing a step without doing it (do it, or end_turn
blocked/waiting with why); keep heavy operations sequential (never deploy in
parallel with builds/tests).

## Compacting a chat's context

`POST /api/projects/{id}/chat/compact` (prime role; overseer: `/api/overseer/chat/compact`, admin) with an optional
one-line `{instructions}` compacts the agent's Claude Code session so a long-running Prime can shed context without
losing the conversation. It is UI/REST only: Prime has no MCP tool for compacting itself.

- Claude Code handles the `/compact [instructions]` slash command in headless stream-json mode (it emits a
  `compact_boundary` system event, logged as "context compacted"). Forge runs it as its own turn: the prompt is
  `/compact <instructions>` on the resumed session. Claude Code is not available in every test environment, so this
  relies on documented Claude Code behaviour; if a Claude Code version rejects it, the chat shows "Compaction failed"
  with the error and nothing changes.
- Offered only when idle: refused (409) while a turn runs or messages are queued, or when there is no conversation yet.
  Messages sent during the compaction queue and start the next turn afterwards.
- It has no `end_turn` and does not change `last_turn`. The transcript keeps everything; notices say it started and
  "Context compacted ... Result: ...".
- `ChatStatus.context_tokens` is the input (incl. cache) of the last model call of the latest turn, an approximation of the
  context size (unknown after a restart, a reset or a compaction); `compacting` is true while the compact turn runs.

## The project state badge

The badge next to a project (overseer card, project list, project chat header) shows what the whole project is doing, not
only Prime's last `end_turn`. `ui/src/util/projectState.ts` (`projectState()`) maps it, first match wins:

1. **waiting for you**: an open question for the user, or Prime ended `waiting_for_human`.
2. **paused**: the project is paused, or its turn waits for a usage hold (`held_until`, project chat header).
3. **working** / **running N**: a run, a busy worker or a Prime turn is active (also when Prime ended `waiting_for_run`).
4. **blocked**: Prime ended `blocked`.
5. **failed**: the newest run failed (or was denied) and no Prime turn ended after it was created.
6. otherwise Prime's own last turn (`done`, `waiting for run`, ...).

The inputs come from `GET /api/projects` and the overseer cards (`/api/overseer`): `open_questions`, `active_runs`,
`busy_workers` (busy worker instances), `last_run_status` and `last_run_at` (the newest run), `paused`/`paused_at`, and
`last_turn` (the project list; the cards have it under `prime`). The project chat header derives them from its own stream.
