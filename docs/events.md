# Events

Forge events are the shared interface between **producers** (runs, the ask-human
store, schedules, webhooks, pages, agents) and **consumers** (triggers, pages,
UIs, Prime). Code: `crates/forge-engine/src/events.rs` (types + bus),
`crates/forge-engine/src/chat.rs` (`ChatManager::deliver`, auto-delivery).

Triggers (schedules, webhooks, event triggers) and agent-made pages build on
this contract; neither needs changes to the types below.

## `ForgeEvent`

```json
{
  "id": "6f1c…",                       // uuid; assigned by publish when empty
  "project": "claude-forge",           // project id
  "ts": "2026-12-02T10:00:00Z",        // RFC 3339 UTC
  "source": { "kind": "page", "id": "home" },   // id optional
  "type": "page.click",
  "data": { "element": "deploy" },     // any JSON (null if none)
  "actor": { "kind": "guest", "name": "gina" }, // optional
  "targets": ["prime", { "worker": "coder", "worktree": "coder/x" }]  // optional
}
```

* `source.kind`: `schedule | webhook | run | page | question | pin | backlog | improvement | review | manual | system`.
  `source.id` names the concrete source (run id, question id, page id, webhook
  id, schedule id, …).
* `actor.kind`: `user | guest | agent | system`. `actor.name` is the user name,
  guest label, agent name (`prime`, a worker) or `forge`.
* `targets`: direct recipients; empty/absent = the event only reaches bus
  subscribers (triggers, UIs). Omitted from JSON when empty.
* `cause` (optional `{"trigger": "<id>", "depth": n}`): set on events produced by runs/turns a trigger
  started (`run.*`, `trigger.fired`, Prime's `emit_event` during a trigger-started turn). The loop guard of the
  trigger system uses it, see [triggers.md](triggers.md#loop-guard).
* `files` (page events only; omitted when empty): the files the event refers to, as `ChatFile` snapshots
  `{label: "file-1", id, name, size, media_type}` of files uploaded through the page (docs/pages.md, "File and
  image uploads"). Agents get them as an `<attached-files>` block (local path, excerpt, untrusted-data framing)
  after the event text; a file deleted since renders as deleted. Events written before the field existed still load.
* Rust: `forge_engine::events::{ForgeEvent, EventSource, EventSourceKind, Actor,
  ActorKind, Target}`. `ForgeEvent::new(project, source, type, data)` assigns id
  and ts; `.with_actor(..)`, `.with_targets(..)`. When deserializing, `id` may be
  missing/empty and `ts` defaults to now; `publish` fills in the id.
* UI types: `ForgeEvent` in `ui/src/api/types.ts`.

### Event type names

`^[a-z][a-z0-9_]*(\.[a-z0-9_]+)+$`, at most 64 characters (`valid_event_type`).
Dotted, lowercase, at least two segments. The first segment is the namespace.
Names in use:

| type | emitted by | `data` |
|---|---|---|
| `run.finished` / `run.failed` / `run.cancelled` | engine, when a run **of a project** ends | `run_id, pipeline, label, status, outputs (≤2 KB, else clipped string), worktree, origin, error` — source `run/<run id>`, actor system |
| `question.answered` / `question.dismissed` | ask-human store, for questions of a project | `question_id, question, answer (or dismissal explanation), run_id, prime (bool), worker` — source `question/<Q id>`, actor the resolving user |
| `page.*` (`page.question` {id,text}, `page.error` {kind,message,version,stack}, anything the page `emit`s) | interactive pages, see [pages.md](pages.md) — source `page/<page id>`, actor guest `guest`, targets = the page's | event-defined |
| `pin.added` / `pin.removed` | the pins store, see [design/pins.md](design/pins.md), for pins of a project (not the overseer scope) | `pin_id, kind, title, href, labels, note (≤500 chars), target` / `pin_id, kind, title` - source `pin/<pin id>`, actor the user or agent that pinned, carries `cause` of a trigger-started turn. Edits and reorders emit nothing |
| `grant.requested` / `grant.decided` / `grant.applied` / `grant.revoked` / `grant.cleaned` / `grant.failed` | the grants store, see [design/access-grants.md](design/access-grants.md), for requests of a project (the overseer's have no project and emit nothing). `decided` covers auto-denied, withdrawn, unanswered, denied and approved | `grant_id, kind (fs_read \| fs_write), path, resolved_path, scope (timed \| run), risk, status, requester (in words), run_id, detail, expires_at, trigger` - source `grant/<G id>`, actor the user who denied in the Forge UI, else system |
| `backlog.item.started` / `.succeeded` / `.failed` / `.cancelled` / `.skipped` | the backlog driver, see [design/backlog.md](design/backlog.md) | `backlog, item, title, attempt, run_id, worktree, summary (≤1 KB), error, cost_usd` - source `backlog/<backlog id>`, actor system. `.succeeded` comes after the merge (or keep) for items with a worktree; `.failed` after the failure policy has run out; an item re-queued for a retry reports nothing |
| `backlog.item.waiting` | the backlog driver, when an item waits for the user | the above + `question_id, reason (failure \| merge)` |
| `backlog.paused` / `.resumed` / `.idle` / `.done` | the backlog driver | `backlog, reason, counts (items per status), cost_usd` - source `backlog/<backlog id>`, actor the user or agent that paused/resumed, else system. Edits emit nothing: the SSE stream and the audit log show them |
| `improvement.report` / `improvement.applied` / `improvement.reverted` | the self-improvement reports, see [design/self-improvement.md](design/self-improvement.md), for reports and proposals of a project (not the all-projects scope) | `report_id, findings, proposals, estimated_savings {usd_per_week, minutes_per_week}` / `report_id, proposal_id, change (role_extras, role_model, type_default, prime_model, worker_context, pipeline or setting), title` - source `improvement/<report id>`, actor `system` for a report and the user who decided for applied/reverted |
| `review.requested` / `review.decided` | the human review step, see [design/human-review.md](design/human-review.md), for reviews of a project | `review, project, run, title, round, policy` / `review, project, run, decision (approved \| approved_forward \| changes_requested \| given_up), by, via (vscode \| web \| question), converted` - source `review/<R id>`, actor system / the deciding user |
| `review.waived` | "approve going forward" on a review | `scope (run \| backlog \| project), id, by, review` - source `review/<R id>`, actor the deciding user |
| `trigger.fired` | the trigger system, on every firing | `trigger, name, source, outcome, run_id, reason` - source `system/<trigger id>`, carries `cause` |
| `webhook.received` | webhooks (reserved) | request summary |
| `schedule.tick` | schedules (reserved) | schedule-defined |
| anything valid | Prime via `emit_event` (source `manual`, actor agent `prime`) | free |

Runs without a project, and runs interrupted by a server restart, emit nothing.

### `Target`

JSON form: `"prime"` or `{"worker": "coder", "worktree": "coder/x"}` (`worktree`
optional). Parsing also accepts the strings `"prime"`, `"worker:coder"` and
`"worker:coder@coder/x"` (`Target::parse`); serialization always writes
`"prime"` / the object form. `Target::label()` gives the string form.
Worker names and worktree ids must be non-empty.

## The bus (`Events`)

Reached as `engine.events()` (an `Arc<Events>`), so every component with an
`Engine` can publish.

* `publish(ForgeEvent) -> Result<ForgeEvent>`: validates the type and that the
  project exists, assigns `id` when empty, refuses events over 256 KB,
  appends to `data/projects/<id>/events.jsonl`, then broadcasts. Returns the
  stored event. `emit(event)` is the fire-and-forget variant (logs failures).
* `subscribe() -> broadcast::Receiver<ForgeEvent>`: every published event of
  every project (capacity 1024; handle `Lagged`). Triggers subscribe here.
* `recent(project, limit, &EventFilter { type_prefix, source }) -> Vec<ForgeEvent>`:
  newest `limit` matches, oldest first, read back from disk.

Persistence: one JSON event per line. When `events.jsonl` reaches ~10 MB it is
renamed to `events.1.jsonl` (replacing the previous one) and a new file starts;
`recent` reads both. Older history is dropped.

## Delivery to agents

`ChatManager::deliver(project, &Target, AgentMessage, &ForgeEvent) -> Result<DeliveryOutcome>`
is the single place events reach agents. `AgentMessage { text, images }` is the
existing runtime type; `text` is extra text, to which the event is added:

```
[event <type> from <source kind>[/<source id>] [by <actor name> (<actor kind>)]] <text>
<compact JSON of data, clipped to ~4 KB>
```

When the event carries `files`, the same `<attached-files>` block as for chat attachments follows the text and data
(`Engine::event_text`, used for Prime, worker targets and triggers).

`DeliveryOutcome` (serialized `{"outcome": "started"|"steered"|"queued"|"unsupported", "reason"?}`):

* **Target::Prime** — the same path as the other `[forge]` messages: Prime idle
  → starts a turn (`Started`); busy with a live session → steered into the
  running turn (`Steered`); busy otherwise → queued for the next turn
  (`Queued`). Images ride along (if a steered message is lost when its turn
  ends, it is re-queued as text only). Archived projects are refused (`Err`).
* **Target::Worker** — a worker turn outside a pipeline, as a run of an embedded one-node pipeline (see [triggers.md](triggers.md#worker-turns-outside-runs)): `Started`, or `Queued` when the worker is busy; `Err` for an unknown worker/worktree.

**Automatic delivery**: `ChatManager` subscribes to the bus. For each event
with non-empty `targets` it calls `deliver` once per target (message text = the
string `data.text` if there is one, else empty) and logs one chat notice per
outcome (`Event page.click to prime: started a turn`, level `warning` if not
delivered). Events without targets are not delivered to anyone automatically.
Delivery is best effort and not retried.

### Worker extension point (for the trigger system)

`ChatManager::deliver` matches on `Target`; the worker arm calls
`ChatManager::deliver_to_worker(project, worker, worktree, message, &event)`
(`chat.rs`), currently returning `Unsupported`. The trigger system replaces that
body: start a worker turn (in `worktree`, or the main workspace) whose prompt is
`event.agent_text(&message.text)`, and return `Started`/`Queued`. Callers and
the auto-delivery task need no changes. A new kind of target = a new `Target`
variant plus a match arm in `deliver` (and the serde in `events.rs`).

## API, MCP, stream

* `GET /api/projects/{id}/events?limit=&type=&source=` (viewer) →
  `{"events": [ForgeEvent…]}` oldest first. `limit` default 50, max 500; `type`
  is a prefix (`run.`, `page.click`); `source` is a source kind (400 if unknown).
* MCP tools for Prime: `list_events(limit?, type_prefix?)` (default 20, max
  100) and `emit_event(type, data?, targets?)` — `targets` is an array of
  target strings or objects; actor is agent `prime`, source `manual`.
* Project chat SSE stream (`/api/projects/{id}/chat/events`): every published
  event of the project arrives as `{"type": "forge_event", "event": {…}}`
  (`ChatEvent::ForgeEvent`). It is not part of the initial snapshot; use the
  events API for history.
