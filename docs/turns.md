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

## Restart recovery

On startup every Prime/overseer whose `last_turn` is still `running` is marked
`interrupted` and re-prompted **once**: "[forge] Your previous turn was
interrupted at <time> by a server restart or crash and did not finish. Its last
messages were: ... Check the state (git, runs, deploys) and continue where you left
off, then call end_turn." That turn is stored with `recovery: true`; if it is
interrupted again, it is only marked `interrupted` and flagged in the chat (no
loop). Worker executions that were running get `interrupted` on their worker's
`last_turn` (their run is already marked failed).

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
