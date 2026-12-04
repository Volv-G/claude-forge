# Triggers

A trigger starts something when something happens: a **schedule** ticks, a
**webhook** is called, a Forge **event** matches (see [events.md](events.md)),
or you fire it **manually**. It starts a **run** of a project pipeline, or
delivers a message to **Prime** or a **worker**. Code:
`crates/forge-engine/src/triggers.rs` (model, scheduler, event watcher, firing,
webhook logic), `crates/forge-server/src/triggers_api.rs` (REST, `/hooks`, MCP
tools), `ui/src/components/Triggers*.tsx`.

Triggers belong to a project. Storage: `data/projects/<id>/triggers.json`;
history in `data/projects/<id>/triggers/<trigger-id>.jsonl` (the newest ~1000
entries are kept).

## Model

```json
{
  "id": "nightly-tests",            // slug of the name (or given), unique per project
  "name": "Nightly tests",
  "enabled": true,
  "source": { "kind": "schedule", "cron": "0 3 * * *", "timezone": "Europe/Berlin" },
  "target": { "kind": "run", "pipeline": "run-tests", "arguments": {}, "worktree": null, "label": null },
  "overlap": "skip",                // skip (default) | queue | parallel
  "caps": {},                       // optional: max_firings_per_day, max_cost_usd_per_day
  "created_by": "ann", "created_at": "…",
  "last_fired_at": "…", "last_result": { "status": "started", "run_id": "…" }
}
```

### Sources

| kind | fields |
|---|---|
| `schedule` | `cron` (standard 5 fields: minute hour day-of-month month day-of-week; names like `mon-fri` work) **or** `every` (`30s` minimum, `15m`, `2h`, `1d`); `timezone` (IANA name, default the server's local zone). Cron times follow the zone's DST (a time inside a skipped hour runs at the next valid time). |
| `webhook` | the secret is **generated** (32 random bytes, hex), shown in full once on create / regenerate, masked (`…a1b2`) everywhere else. `github_secret` (optional): verify GitHub's `X-Hub-Signature-256` (HMAC-SHA256 over the raw body). |
| `event` | `type`: an exact name (`run.failed`) or a prefix ending with `.` (`page.`); `source_kind`, `source_id` (optional); `where: [{path, equals}]` — each path (`a.b`, `items[0].name`) into the event's `data` must equal the value (`"3"` also matches the number 3). |
| `manual` | only fired explicitly (UI "Fire now", `POST …/fire`, MCP `fire_trigger`). |

### Targets

| kind | fields |
|---|---|
| `run` | `pipeline` (a pipeline of the project or the library), `arguments` (values may be templates), `worktree` (a worktree id; the run works there), `label` (template). |
| `prime` | `message` (template). Delivered like any event (`ChatManager::deliver`): starts a Prime turn, steers into the running one, or queues. |
| `worker` | `name` (an existing role), `worktree`, `message` (template). Runs the role's worker in that place as a **run of an embedded one-node pipeline** (see below). |

### Templates

`{{ path }}` in `arguments` values (any depth), `message` and `label`:

* `{{ event.type }}`, `{{ event.data.<path> }}`, `{{ event.actor.name }}`, `{{ event.source.id }}`, … — the
  event that fired it. Schedules and manual firings get a synthetic event
  (`schedule.tick` with `data.scheduled_for`; `trigger.manual` with the test payload as `data`).
* Webhooks also: `{{ body.<path> }}` (parsed JSON, or the raw text as a string), `{{ headers.<name> }}`
  (case-insensitive, e.g. `{{ headers.x-github-event }}`), `{{ query.<name> }}`.
* Paths use `.name` and `[index]`. A template that is exactly one `{{ x }}` keeps the value's JSON type
  (a number stays a number); otherwise values are inserted as text (objects as compact JSON). Missing
  values are empty. `{{{{` writes a literal `{{`.
* Validated when the trigger is saved: unclosed `{{`, empty `{{ }}`, unknown roots, `body`/`headers`/`query`
  outside webhook triggers.

Credentials (`X-Forge-Secret`, `Authorization`, `X-Hub-Signature-256`, `?secret=`) are removed before the
request reaches templates, events or history.

## Firing

Every firing — schedule tick, webhook call, matching event, manual — goes through one path and:

1. is skipped when the trigger is **disabled** (manual firings ignore this), or when a **cap** is reached
   (the trigger is **paused** and a warning notice is posted to the project chat; **manual firings bypass caps**). Caps count the UTC day:
   firings that started/delivered, and the cost of the runs they started. There are **no caps by default**.
2. applies **overlap** (run and worker targets): `skip` (default) drops the firing while a run it started is
   still running; `queue` holds one pending firing (starts when the run ends; further ones are skipped);
   `parallel` always starts. Prime targets are never held back.
3. executes the target. The run starts with `created_by: trigger:<id>`, `origin: trigger`.
4. appends a history entry `{ at, source, outcome }` and publishes **`trigger.fired`**
   (source `system/<trigger id>`, data `{trigger, name, source, outcome, run_id, reason}`).

`source` details: `{kind: "schedule", scheduled_for}`, `{kind: "event", event_type, event_id}`,
`{kind: "manual", by}`, `{kind: "webhook", method, content_type, body_size, verified, via: "secret"|"github"}`.
`outcome.status`: `started` (+`run_id`), `delivered`, `queued`, `skipped` (+`reason`: disabled, overlap, cap,
loop guard, missed schedule times), `failed` (+`reason`).

### Loop guard

Runs a trigger starts (and, for 15 minutes, the Prime turn it started) carry the trigger id and chain depth.
Events they produce (`run.finished`/`run.failed`/`run.cancelled`, `trigger.fired`, Prime's `emit_event`)
carry it as `cause: {trigger, depth}`. An event trigger **never fires on events caused by itself**, and a
chain of trigger-caused events **stops at depth 5** (a `skipped: loop guard` history entry, a log line).

### Scheduler

One Tokio task computes the next fire time of every enabled schedule, sleeps until the earliest (and wakes
on create/update/delete — no restart needed), then fires. Times **missed while the server was down are
skipped, not replayed**; one `skipped` history entry says how many. If the server falls behind, a trigger
fires once, not once per missed interval. `every` counts from the last tick (restart restarts the phase).

## Worker turns outside runs

`ChatManager::deliver(.., Target::Worker, ..)` (the event extension point, used by page events too) and
worker triggers start a **run** of the pipeline

```yaml
name: worker-turn
inputs: [{ name: message, type: string }]
nodes:
  turn: { agent: { role: <name>, prompt: "{{ inputs.message }}" }, inputs: { message: pipeline.message } }
```

in the given worktree (or the project workspace). So it shows in the runs list with logs and cost, resumes
the worker's memory for that place, and waits for the worker's lock when it is busy (`Queued`). The prompt
is the event header + message + the event data (`event.agent_text`). Requires an existing role/worktree.

## Webhooks

`POST /hooks/{project}/{trigger}` at the app root (so `/forge/hooks/…` behind IIS; the proxy rewrite already
forwards it). It is **outside the session auth**: the secret is the credential.

* Secret: header `X-Forge-Secret: <secret>`, `Authorization: Bearer <secret>` or `?secret=<secret>`
  (constant-time comparison), **or** a valid `X-Hub-Signature-256` when `github_secret` is set.
* Body up to **1 MB** (413 beyond). Content type `json` → parsed (400 if invalid); anything else → the raw
  text as the `body` string.
* Per-trigger rate limit: 60 authenticated calls/min (429 beyond); 30 failed authentications/min (429).
* Responses: `202 {outcome, run_id?, reason?}`, `400`, `401` (bad or missing credential), `404` (unknown project
  or trigger, or not a webhook), `409` (trigger paused), `413`, `429`. Secrets are never echoed and only
  metadata is logged.

```
curl -X POST https://host/forge/hooks/myproj/push -H "X-Forge-Secret: $SECRET" -H "Content-Type: application/json" -d '{"ref":"refs/heads/main"}'
```

GitHub: set the payload URL to the hook, content type `application/json`, and the same string as the
trigger's `github_secret`.

## API, MCP, UI

REST: [projects-api.md](projects-api.md#triggers). MCP tools for Prime: `list_triggers` (with `next_fire`,
`last_result`), `create_trigger`, `update_trigger`, `delete_trigger`, `fire_trigger`, `trigger_history`.
Reading needs the viewer role; changing and firing needs `--prime-role`. UI: the **Triggers** section of the
project panel (list, enable toggle, ⋯ menu: fire now, pause/resume, edit, history, copy webhook URL,
regenerate secret, delete; editor with forms per source and target and a JSON arguments editor).

## Examples

```jsonc
// nightly test run
{"name": "Nightly tests", "source": {"kind": "schedule", "cron": "0 3 * * *", "timezone": "UTC"},
 "target": {"kind": "run", "pipeline": "run-tests"}}
// react to failed runs by telling Prime
{"name": "Look into failures", "source": {"kind": "event", "type": "run.failed"},
 "target": {"kind": "prime", "message": "Run {{ event.data.run_id }} failed: {{ event.data.error }}"}}
// GitHub push starts the dev loop in a worktree
{"name": "Build on push", "source": {"kind": "webhook", "github_secret": "…"},
 "target": {"kind": "run", "pipeline": "dev-loop", "worktree": "coder/ci", "arguments": {"task": "Review {{ body.ref }}"}}}
```
