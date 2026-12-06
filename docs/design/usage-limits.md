# Usage limits: detect them, hold agent work, resume at the reset

Status: design, round 1. Based on `coder/usage-limit` at 59cc061.

Scope:

- `forge-engine`: limit detection in the Claude Code runtime, a Forge-wide usage hold, waiting and resuming in agent nodes,
  Prime/overseer chats and backlogs, surviving restarts;
- `forge-server`: REST routes, MCP tools, overseer notification wiring;
- `forge-app`: one CLI option;
- `ui/`: the banner and its controls, wait chips;
- the docs.

The backlog title also names a "shared pipeline library", "per-project build/test settings" and "human review in VS Code".
Those are already done (`#lib`, `#human-review`) and are not part of this design.

## 1. Problem

A Claude subscription has usage limits: a 5-hour window, a weekly limit, and a weekly limit for a model (Opus, Sonnet).
When the account reaches one, the Claude Code CLI doesn't fail. It ends the session with an ordinary `result` event
whose text is a message such as:

```text
You've hit your 5-hour limit · resets 1pm (America/Los_Angeles)
```

Forge reads that as a successful, empty turn. Prime's chat shows `turn ended: success · 1 steps · $0`. What follows
depends on who ran the session, and none of it is useful:

- **Prime/overseer turns** end with a reply that is only the limit text. The user's message is answered by nobody. Turn
  enforcement may also remind the agent, which hits the limit again.
- **Agent nodes** "succeed" with no structured output, so they fail (`agent did not return the structured output`), or they
  succeed with garbage. A worker is reminded to call `end_turn` (up to the retry cap), then the node fails. Node
  `retries` start new attempts that fail at once.
- **dev-loop** counts the failed review or coding round toward its guard. A run can trip the guard in seconds.
- **Backlogs** apply their failure policy and start the next item, which fails too. A backlog can burn through its whole
  queue within minutes and end with every item failed.

The limit belongs to the Claude account. Forge runs every session under one account, so one limit stops all agent work
at once until the reset.

We want:

1. **Detection.** Recognise a limit result as a limit, with its reset time and scope.
2. **A Forge-wide hold.** Record it, show it, and start no new agent sessions until the reset.
3. **Resumption.** At the reset, carry on with what was interrupted, without counting failures.
4. **Controls.** "Resume now", "Pause until", read access for Prime and the overseer.
5. **No busy loop.** One probe at the reset time.

## 2. What exists and constrains the design

| fact | where | consequence |
|---|---|---|
| The runtime turns the `result` event into an `AgentResult` (`subtype`, `is_error`, `result` text, costs) and returns `Ok` for any result. Failures without a result go through `classify_failure`, which tells only `MissingSession` apart. | `runtime/claude_code.rs` `run`, `classify_failure` | Detection belongs here: one place sees the stream, the result and stderr. |
| `AgentError` has `Cancelled`, `Failed(String)` and `MissingSession(String)`. Its consumers match it exhaustively. | `runtime/mod.rs`; `engine/agent.rs` (`WorkerTurn::attempt`, `run_with_turn_enforcement`, `map_result`); `chat/manager.rs` `run_attempt` | A new variant makes the compiler list every consumer. |
| A worker attempt that returns `Step::Restart` runs again without counting a reminder (today: a missing stored session). | `turn/driver.rs` `Step::Restart`; `engine/agent.rs` `WorkerTurn::attempt` | An agent node can wait and re-run inside one execution. The pipeline never sees a failure, so node `attempt`, node `retries` and dev-loop rounds stay as they are. |
| An agent node holds the worker lease (lock + busy flag) and an agent slot (`ctx.slots.agent`) for its whole session. Waits are recorded per execution (`add_wait(WaitKind, since)`). | `engine/agent.rs` `run_agent`, `WorkerLease`; `engine/drive.rs` `acquire`; `model.rs` `WaitKind` | The waiting node keeps both, so it is first to run after the reset. A new `WaitKind::UsageLimit` makes the wait visible to insights. |
| `timeout_secs` races the whole `run_impl` future against one `sleep`. | `engine/drive.rs` `exec_node` (l.417) | A hold of several hours would time the node out. The timeout must leave out time spent waiting for the hold. |
| **Parked runs** survive restarts. A run is parked when every running node is a `human_review` step in its wait, or a sub-pipeline whose child is parked. A checkpoint is written, `load_existing_runs` keeps the run, and `resume_parked_runs` re-spawns the waiting nodes with `ExecOpts.resume`. The deploy guard doesn't count parked runs. | `engine/drive.rs` `only_human_waits`, `resume_run`; `engine/mod.rs` `load_existing_runs`, `resume_parked_runs`; `forge-server/src/deploy.rs` (l.168, `parked_note`); `docs/design/human-review.md` §6 | An agent node that waits for the hold has no live process. It is exactly as parkable as a review step. |
| A chat turn runs `run_attempt`, which loops over `runtime.run` (twice at most, for a missing session). Messages that arrive during a turn are steered into the live session or queued. After a restart, `recover_interrupted` re-prompts a turn that was `Running` once, with a generic "you were interrupted" prompt. | `chat/manager.rs` `run_attempt`, `turn_loop`, `kick`; `chat/recovery.rs` | The chat waits inside `run_attempt`. The held turn is stored so that a restart re-delivers the same messages instead of the generic recovery prompt. |
| `ChatManager::notify_overseer` delivers a `[forge]` message to the overseer, starting a turn if it is idle. | `chat/manager.rs` | During a hold, an overseer turn would only wait. The overseer is told when the hold is lifted (section 7.4). |
| Backlogs plan with a pure `sched::plan(&Backlog, &Env)`. The driver wakes up on commands, `GlobalEvent`s and a 60 s tick. | `backlog/sched.rs` `Env`, `plan`; `backlog/driver.rs` `run`, `settle` | One `Env` flag stops new items. The driver also wakes up on hold changes. |
| `ForgeEvent`s need a project (`Events::publish` checks it). | `events.rs`; `docs/events.md` | A Forge-wide hold is not a project event. It gets its own channel (section 6.5). |
| `chrono-tz`, `iana-time-zone` and `regex` are dependencies already. `triggers/schedule.rs` has `local_tz()`. | `crates/forge-engine/Cargo.toml`; `triggers/schedule.rs` | Reset times with IANA zones need no new dependency. The runtime may not import `triggers`, so `local_tz` moves to `util/time.rs`, and `triggers` re-uses it. |
| The model advisor runs the runtime itself (blocking) to choose a model for `auto`. | `advisor/claude.rs` | It must not wait for the hold. It skips during a hold and falls back to rules. |
| Pausing a project needs the prime role (`Need::Prime`, default admin). | `route_policy.rs` rows `/projects/{id}/pause`; `overseer_api.rs` | A Forge-wide pause is at least as strong: same role. |

### 2.1 What the CLI emits

The CLI's output is not a stable contract. Detection therefore uses several signals and treats each one as optional:

- **`result` text.** Seen in production. Examples: `You've hit your 5-hour limit · resets 1pm (America/Los_Angeles)`,
  weekly variants with a date, and the older `Claude AI usage limit reached|<unix seconds>`. `subtype` is `success`,
  so `is_error` can't be relied on.
- **`rate_limit_event`.** Recent CLI versions emit `{"type":"rate_limit_event","rate_limit_info":{"status":"allowed" |
  "allowed_warning" | "rejected","resetsAt":<unix seconds>,"rateLimitType":"five_hour" | "seven_day" |
  "seven_day_opus" | "seven_day_sonnet" | ...}}` in stream-json. When present, it is the best source: exact time, exact
  scope.
- **Synthetic assistant message.** The limit text also comes as an `assistant` event with `message.model ==
  "<synthetic>"` and/or a top-level `"error": "rate_limit"`.
- **stderr / exit without a result.** Older versions print the message and exit non-zero.

Step 1 includes recording real lines from the installed CLI as test fixtures (open question 1).

## 3. Options and decision

**Where to wait.**

- (a) **Fail the unit and retry it later at the pipeline level** (node `retries`, backlog `retry`). This counts attempts and
  dev-loop rounds, and loses the session context. Rejected: it is today's behaviour, with a delay added.
- (b) **A runtime decorator** that wraps every `AgentRuntime` and waits and re-runs inside `run`. The callers stay
  unchanged. Rejected for three reasons:
  - It can't make a waiting node parkable (that state lives on the execution).
  - It can't store a held chat turn for a restart.
  - The runtime closes the caller's input channel after a result, so steered messages during the re-run would be lost.
- (c) **The two session loops wait in place.** These are `WorkerTurn::attempt` (agent nodes, and through them worker
  runs, triggers, backlogs, knowledge pipelines) and `ChatManager::run_attempt` (Prime, overseer). Both ask one shared
  `UsageHold` before starting a session, and report each result to it. **Chosen.** The unit never fails, so nothing
  above it counts anything, and each loop has the context to resume its own session.

**How to resume a session.** Claude Code writes the user message to the session before calling the API, so the interrupted
session can be resumed. The resume prompt depends on whether the attempt got anywhere (section 7.1). If the session is
missing, the original prompt starts a fresh one (the existing `MissingSession` path).

**Global versus per scope.** One hold for the whole Forge, whatever the scope (5-hour, weekly, Opus). A per-model hold
(keep Sonnet nodes running during an Opus limit) is possible later. It needs the model of each session before it starts,
and model switching rules, so it is left out (section 11).

**Probe.** When the hold ends, exactly one waiting session runs first. When it succeeds, everyone goes. When it hits the
limit again, the hold is renewed. No polling: the hold is re-evaluated only at `until`, on a manual change, and when a
session reports a result.

## 4. Detection (`forge-engine`)

### 4.1 Types (`types/usage_limit.rs`, leaf)

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LimitScope { FiveHour, Weekly, WeeklyOpus, WeeklySonnet, Other }

/// A usage limit the runtime recognised.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsageLimit {
    pub scope: LimitScope,
    /// The reset as an absolute instant; `None` when it couldn't be read (the hold uses its backoff).
    pub resets_at: Option<DateTime<Utc>>,
    /// The IANA zone the CLI named (for display), if any.
    pub tz: Option<String>,
    /// The CLI's text, trimmed to 500 chars.
    pub message: String,
}
```

### 4.2 `AgentError::UsageLimit`

```rust
pub enum AgentError {
    Cancelled,
    Failed(String),
    MissingSession(String),
    /// The account hit a usage limit. `partial` is the result of the session as far as it got (session id,
    /// costs, turns) when there was a `result` event, so the caller can resume it and count its cost.
    UsageLimit { limit: UsageLimit, partial: Option<Box<AgentResult>> },
}
```

`limit.resets_at` and `limit.scope` are the `{ resets_at, scope }` the request asks for. `partial` is needed because a
limit can stop a session after an hour of work: its cost is real and its session is worth resuming.

### 4.3 Recognising the text (`runtime/usage_limit.rs`)

Two pure functions with a table of fixtures:

```rust
/// Is this text a usage-limit message? Returns the parsed limit.
pub fn parse_limit_text(text: &str, now: DateTime<Utc>, local: Tz) -> Option<UsageLimit>;
/// The reset clause ("1pm (America/Los_Angeles)", "Dec 9, 10am (Europe/Berlin)", "13:00") as an instant after `now`.
pub fn parse_reset(clause: &str, now: DateTime<Utc>, local: Tz) -> Option<(DateTime<Utc>, Option<String>)>;
```

**Recognition is anchored, so it gives no false positives on ordinary agent text** (an agent writing about this very feature).
A text counts only if all of these hold:

- it is at most 400 chars after trimming;
- it starts with one of the known lead-ins, case-insensitive, after optional `API Error:` or `Error:`:
  - `you've hit your` / `you have hit your` / `you've reached your` followed by `<scope words> limit`;
  - `<scope words> limit reached`;
  - `claude ai usage limit reached`, `claude usage limit reached`, `usage limit reached`.

Scope words: `5-hour`, `five-hour`, `session` → `FiveHour`; `weekly` → `Weekly`; `opus` or `opus weekly` → `WeeklyOpus`;
`sonnet` or `sonnet weekly` → `WeeklySonnet`; `usage` or none → `Other`.

**Reset clause.** Whatever follows `resets` / `reset at` / `will reset at` / `|`:

| form | example | rule |
|---|---|---|
| unix seconds after `\|` | `…reached\|1765054800` | seconds; a value > 10¹² is milliseconds |
| time with zone | `1pm (America/Los_Angeles)`, `1:30 pm (Europe/Berlin)`, `13:00 (UTC)` | today in that zone; if that is more than 5 min in the past, tomorrow |
| time without zone | `resets 1pm` | as above, in Forge's local zone (`util::time::local_tz`) |
| date and time | `Dec 9, 10am (Europe/Berlin)`, `Dec 9 at 10am`, `9 Dec 10:00` | that date in the current year; if it is in the past, next year |
| weekday and time | `Monday 9am (Europe/Berlin)` | the next such day (today if still ahead) |

Zones are parsed with `chrono_tz::Tz::from_str`. An unknown zone name means the clause doesn't parse. Local times that
fall in a DST gap move forward an hour; ambiguous ones take the earlier instant. **Sanity check:** a result more than
5 min in the past or more than 8 days ahead is dropped (`resets_at: None`), which makes the hold use its backoff.

The test table (`runtime/usage_limit/tests.rs`) lists every example above and the CLI samples from step 1. It also has
negatives: an agent saying "I've hit the 5-hour limit before, so…" mid-paragraph; a long text that contains the phrase;
`API Error: 429 rate_limit_error` (a transient per-minute rate limit the CLI retries itself, not an account limit); and
`Prompt is too long`. It checks DST edges in `America/Los_Angeles` and the year rollover (`Jan 2` parsed on Dec 30).

### 4.4 Using it in the runtime (`runtime/claude_code.rs`)

A small `LimitWatch` collects the signals while the stream is read. It is pure, so it is unit-tested with recorded lines:

```rust
#[derive(Default)]
struct LimitWatch { event: Option<UsageLimit>, synthetic: Option<String> }
impl LimitWatch {
    fn observe(&mut self, ev: &Value, now: DateTime<Utc>);          // rate_limit_event (status "rejected"), synthetic/error assistant text
    fn verdict(&self, result_text: Option<&str>, now: DateTime<Utc>) -> Option<UsageLimit>;
}
```

- **`rate_limit_event` with status `rejected`** gives the scope (`rateLimitType`) and `resetsAt`. `allowed_warning` only
  logs a system line ("approaching the 5-hour limit"). `allowed` is ignored.
- **An `assistant` event** whose `message.model` is `<synthetic>` or that has `error: "rate_limit"` is checked with
  `parse_limit_text`.
- **`verdict` at the `result` event.**
  - If the result text parses, or a synthetic limit message was seen, it is a limit.
  - The time comes from the `rate_limit_event` if there was one, else from the text.
  - A `rejected` event alone, without either text, also counts: the session ended right after the API refused it.
- **At the end of `run`.**
  - With a limit verdict, the runtime returns `Err(AgentError::UsageLimit { limit, partial: Some(result) })` instead of
    `Ok`. The cost fields are set as for `Ok`, with `cost_usd = costs.total`.
  - It also logs `LogBody::System { "usage limit reached (5-hour); resets 2026-12-06 21:00 UTC" }` after the
    `AgentResult` entry, which is still logged as today, so the transcript stays truthful.
- **`classify_failure`** (no result) also runs `parse_limit_text` on the stderr tail and returns
  `UsageLimit { partial: None }`.

All existing consumers get a match arm in this step. Until step 3, the arm treats the error as a failure with the message
`usage limit reached: <text>`. That alone makes today's silent "success" an honest failure.

## 5. The usage hold (`forge-engine/src/usage_hold.rs`)

### 5.1 State

```rust
pub struct UsageHold { path: PathBuf, backoff: Duration, state: Mutex<HoldState>, tx: watch::Sender<HoldView> }

#[derive(Clone, Serialize, Deserialize)]
pub struct Hold {
    pub since: DateTime<Utc>,
    /// When sessions may start again (one probe first).
    pub until: DateTime<Utc>,
    pub reason: HoldReason,            // Limit | Manual
    /// From the limit; None for manual holds or unparsed resets.
    pub resets_at: Option<DateTime<Utc>>,
    pub scope: Option<LimitScope>,
    pub tz: Option<String>,
    pub message: String,               // the CLI's text, or the manual note
    pub by: Option<String>,            // manual: the user
    pub hit_by: Option<HitBy>,         // limit: {project?, run_id?, exec_id?, chat?} that saw it first
    pub failed_probes: u32,
}

enum HoldState { Clear, Held(Hold), Probing(Hold /* expired */, u64 /* probe id */) }
```

The state is persisted to `<data>/usage-hold.json` (written atomically with `util::fsx`, deleted on `Clear`) and loaded
in `Engine::new`. A hold loaded after `until` is expired, and the first waiter probes.

### 5.2 Operations

| call | effect |
|---|---|
| `record_limit(limit, hit_by)` | `until = max(resets_at + 60 s, now + floor)`; `resets_at = None` → `now + backoff`. **Floor**: 1 min normally; after a failed probe `5 min × 2^(failed_probes-1)`, capped at `backoff`. If a hold exists, the later `until` wins (a weekly limit during a 5-hour hold extends it), and scope and message follow the later one. Persists and broadcasts. |
| `wait_clear(cancel) -> Result<Gate, Cancelled>` | `Clear` → `Gate::Open` at once (fast path, no await). `Held` → sleeps until `until` or a state change (watch), then: if no probe is out → state `Probing`, returns `Gate::Probe(ProbeGuard)`; else keeps waiting. `cancel` ends the wait. |
| `report(&gate, &Result<AgentResult, AgentError>)` | Probe + `Ok` (or any non-limit error that shows the API answered: `Ok` with `is_error`) → `Clear`, broadcast. Probe + `UsageLimit` → `record_limit` with `failed_probes + 1`. Non-probe + `UsageLimit` → `record_limit`. |
| `ProbeGuard` drop without `report` (cancelled, failed to spawn) | the probe slot is freed (`Probing` → `Held` with `until` already past), so the next waiter probes. |
| `resume_now(by)` | `until = now` → the next waiter probes at once; if nobody waits, `Clear`. |
| `hold_until(until, note, by)` | Manual hold (`reason: Manual`). Refused if `until` is in the past or more than 14 days ahead. A later limit extends it; `resume_now` ends it. |
| `view() -> HoldView`, `subscribe() -> watch::Receiver<HoldView>` | `HoldView { hold: Option<Hold>, probing: bool, waiting: WaitCounts { agent_nodes, chats } }` for REST, MCP and the UI. |

The waiting counts are kept by `wait_clear` (a counter per kind, decremented on drop) so the banner can say what is held.

**No busy loop:**

- a waiter sleeps on `until` and the watch channel only;
- only one probe runs at a time;
- a failed probe renews the hold with a growing floor;
- a time read from the message that is already past can't cause a quick loop, because of the floor.

### 5.3 Configuration

`EngineConfig.usage_limit_backoff: Duration`, default 30 min. It comes from the `forge serve` option
`--usage-limit-backoff <minutes>` (env `FORGE_USAGE_LIMIT_BACKOFF`). The 60 s margin and the floors are constants.

### 5.4 Layering

`usage_hold` imports only `types`, `util` and `runtime` (for `AgentResult`/`AgentError`). It is added to the store
group in `tests/layering.rs`: no `engine`, `chat`, `overseer` or `triggers`. `runtime/usage_limit.rs` imports `types`
and `util`. `Engine::usage_hold() -> Arc<UsageHold>`, and `ChatManager` reaches it through the engine.

## 6. Agent nodes, runs, backlogs

### 6.1 Agent nodes (`engine/agent.rs`)

The gate applies to sessions of the `claude-code` runtime (`runtime.name() == DEFAULT_RUNTIME`). Test fakes register
under that name, so the tests exercise it.

- **Before the lease.** `run_agent` calls `wait_clear` before `WorkerLease::acquire`. A new node waiting for the hold
  holds no worker lock and no slot. The gate it gets is kept for the first attempt.
- **Before every attempt.** At the top of `WorkerTurn::attempt`, if there's no gate yet, it calls `wait_clear`. The
  wait is visible:
  - `Execution.usage_wait = Some(UsageWait { since, until, session_id, cumulative_cost_usd })`, cleared when the
    session starts;
  - a system log line `waiting for the Claude usage limit to reset (until 21:01 UTC)`;
  - `sink.add_wait(WaitKind::UsageLimit, since)` at the end;
  - `ctx.park_check.notify_one()` on entering and leaving the wait.
- **After every attempt.** It calls `hold.report(gate, &result)`. On `Err(UsageLimit { partial, .. })`:
  - the partial cost is added to `self.cost` and recorded (`a.cost_usd`, as for `Ok`);
  - `req.resume = partial.session_id` (else unchanged), `req.prior_cost_usd = partial.cumulative_cost_usd`,
    `req.fork = false`;
  - `req.prompt = resume_prompt(...)`: the text of section 7.1, with "progressed" meaning `turn_sink.calls > 0` in this
    attempt. Images stay only when it didn't progress;
  - `resumed_worker_session = true`, so a missing session falls back to a fresh one through the existing path;
  - the attempt returns `Step::Restart`. No reminder is counted, `turn_ctx.retries` is unchanged, and `decide()` is not
    called.
- **Cancel during the wait** (run cancel, node cancel, timeout) ends the node as today: `Outcome::cancelled()`.

Node `attempt` and `retries`, dev-loop's `round` and the `any` budgets never see the limit, because the execution
doesn't end.

### 6.2 Timeouts (`engine/drive.rs` `exec_node`)

The `timeout_secs` branch becomes a loop. The deadline is `started + secs + held`, where `held` is the execution's
finished `UsageLimit` waits plus the current one (`usage_wait.since` to now). When the sleep ends, the deadline is
recomputed; while `usage_wait` is set, the loop sleeps until the wait ends (watching the execution through a small
`Notify` on `RunCtx`, the same one that pokes `park_check`). Tested with a 1 s timeout, a 2 s hold, and a session that
finishes after the hold.

### 6.3 Model additions (`model.rs`)

- `WaitKind::UsageLimit`.
- `Execution.usage_wait: Option<UsageWait>` (serde default, skipped when `None`).
- `RunSummary.usage_held: bool`: some execution of the run (or of a child run) waits for the hold. The runs list and
  backlog view show a "usage limit" chip.

### 6.4 Parked across restarts (`engine/drive.rs`, `engine/mod.rs`)

- `only_human_waits` becomes `only_parkable_waits`. An `ExecKind::Agent` execution with `usage_wait.is_some()` counts
  as waiting, next to the review step and parked sub-pipelines. A run whose agent nodes all wait for the hold (and with
  nothing else running) gets its checkpoint, survives a restart, and doesn't block deploys.
- On `resume_parked_runs`, the agent node is re-spawned with `ExecOpts.resume = true`. `run_impl` passes `opts.resume`
  to `run_agent`, which reads the execution's `usage_wait`:
  - with a `session_id`, `req.resume` is that session, with its `prior_cost_usd` and the resume prompt ("progressed" is
    true: the session exists);
  - without one, it is the original request, which the node re-renders from its persisted inputs as today.
  The lease then doesn't overwrite `req.resume`, because it only fills it when it is `None`.
- `load_existing_runs` keeps parked runs as today. Agent executions with `usage_wait` get `pid = None` and
  `accepts_input = false`.
- The root log line `resumed after a restart: …` says `waiting for the usage limit` for those nodes.
- `deploy.rs` `parked_note`: "N runs wait for a human review or the usage limit; they survive the restart".
- **Task nodes keep running during a hold.** A run with a running task node is not parked, so a restart fails it as
  today. That is no worse than today and is not handled here.

### 6.5 Change notifications

`UsageHold::subscribe()` is a `watch` channel, not a `ForgeEvent`: the hold has no project. These consume it:

- the backlog drivers (6.6);
- the server's overseer wiring (7.4);
- the REST view.

A run summary change (`usage_held`) is sent as `GlobalEvent::Run`, like any summary change.

### 6.6 Backlogs (`backlog/sched.rs`, `backlog/driver.rs`)

- `Env.usage_held: bool`. `plan` emits no `Start` while it is set. Running items keep their runs, which wait in place,
  so nothing fails, nothing is skipped, and no failure policy runs.
- The driver's `select!` gets a branch on the hold's watch receiver, which calls `settle()`, so items start right after
  a successful probe instead of on the next 60 s tick.
- `BacklogState` is not changed. `Paused` stays a user decision. The backlog view shows "waiting for the Claude usage
  limit (until …)" from the hold view.
- Merge-conflict resolution runs are runs too, and wait in the same way.

### 6.7 Other callers

- **Worker runs outside pipelines, triggers and knowledge pipelines** are runs of agent nodes and are covered by 6.1.
  Triggers keep firing. Their `overlap` setting already keeps a trigger from piling up runs.
- **The model advisor** (`advisor/claude.rs`) skips the advice while held (`hold.view().hold.is_some()`) and falls back
  to its rules. If its own call hits the limit, it calls `record_limit` and falls back too. It never waits.

## 7. Prime and overseer chats (`forge-engine/src/chat/`)

### 7.1 The resume prompt (`turn.rs`)

```rust
pub fn usage_resume_prompt(original: &str, progressed: bool, paused_at: DateTime<Utc>) -> String
```

- **progressed**: `[forge] A Claude usage limit paused this session at <time UTC>; it has reset. Continue the task where
  you left off (don't redo finished steps), then end your turn as usual. The task began with: <first 500 chars of the
  original>`.
- **not progressed**: `[forge] (Sent again: a Claude usage limit stopped the session before it could answer.)` followed by
  a blank line and the original prompt.

The same function serves agent nodes (6.1) and chats.

### 7.2 Waiting in `run_attempt`

The attempt loop in `run_attempt` becomes:

1. `wait_clear(cancel)`, using the turn's `cancel`, so the chat's Stop ends the wait.
   - While waiting, `ChatStatus.held_until = Some(until)` is emitted.
   - The status line shows "paused for the usage limit until …".
   - Messages sent meanwhile queue as for a busy chat. `st.steer` is `None` while no session is live.
2. Run the session.
3. `report`.
4. On `Err(UsageLimit { partial, .. })`:
   - The chat records the session and cost from `partial`, as for `Ok`.
   - It posts a notice (level `warning`): `Claude usage limit reached (5-hour limit). This turn is paused until
     1:01 PM America/Los_Angeles (21:01 UTC) and resumes then; your message is kept.`
   - It stores the held turn (7.3).
   - It sets `prompt = usage_resume_prompt(...)` and `resume = partial.session_id`.
   - It loops to step 1. This doesn't count as one of the two `MissingSession` attempts, and is not a reminder.
5. On success, it clears the held turn and posts the notice `Resumed after the usage limit.`

### 7.3 Surviving a restart (`chat/prime_store.rs`, `chat/recovery.rs`)

`PrimeState.held_turn: Option<HeldTurn { prompt: String, session_id: Option<String>, progressed: bool, paused_at }>` is
written when the turn starts waiting and cleared when it resumes or is stopped. `prompt` is the turn's merged text (the
user's messages included). In `recover_interrupted`, a `Running` turn with `held_turn` is not treated as a crash:

- the generic recovery prompt and its "only once" rule are not used;
- the chat queues `Pending::Forge { text: usage_resume_prompt(held.prompt, held.progressed, held.paused_at) }`, with the
  stored session to resume;
- the notice says `Restart during a usage-limit pause: this turn resumes when the limit resets.`;
- `kick` starts the turn loop, which waits at the gate in 7.2.

Images of a held turn are not re-attached after a restart. The text still names them (`[image-1]`). Without a restart,
they stay in memory and are re-sent when the attempt didn't progress.

### 7.4 Telling the overseer (`forge-server/src/state.rs` wiring)

The server subscribes to the hold in `start_background`:

- **The hold starts** (Clear → Held). A notice in the overseer chat (`chat.notice(OVERSEER_ID, …)`, no turn):
  `Claude usage limit reached (5-hour) by <who>; agent sessions are paused until <time>.` A turn now would only wait.
- **The hold is lifted** (a probe succeeded, or "Resume now" was followed by success). One `notify_overseer` message:
  `[forge] The Claude usage limit hold from <since> to <now> has ended (<scope>, <reason/by>). <n> agent node(s) and <m>
  chat turn(s) resumed.` The overseer can now check on the projects.
- A manual hold and "Resume now" get the same two messages, with `by`.

Prime chats of projects that had no turn running get nothing. The banner covers them.

## 8. Server (`forge-server`)

### 8.1 REST (`crates/forge-server/src/usage_api.rs`)

| route | role | body / answer |
|---|---|---|
| `GET /api/usage-hold` | viewer | `HoldView`: `{hold: Hold \| null, probing, waiting: {agent_nodes, chats}}` |
| `POST /api/usage-hold/resume` | prime role | `{}` → `HoldView`; no hold: 200, unchanged |
| `PUT /api/usage-hold` | prime role | `{until: RFC 3339, note?: string}` → `HoldView`; 400 for a past `until` or more than 14 days ahead |

Prime role, like `POST /projects/{id}/pause`: a Forge-wide pause is at least as strong as pausing one project (open
question 2). The routes are added to the `lib.rs` route header comment.

`route_policy.rs` rows (anonymous, viewer, operator, admin; default prime role admin):

```rust
("GET", "/usage-hold", [401, 200, 200, 200]),
("POST", "/usage-hold/resume", [401, 403, 403, 200]),
("PUT", "/usage-hold", [401, 403, 403, 422]),
```

### 8.2 MCP

`get_usage_hold` (no arguments) on the Prime endpoint (`/mcp/{project}`) and the overseer endpoint (`/mcp/overseer`).
It returns the `HoldView` JSON plus a `summary` line. It is read-only: changes stay with users (open question 3). The
per-execution `/mcp-human` endpoint doesn't get it. The `prime_prompt.md` and `overseer_prompt.md` get one line each:
"If agent work seems stalled, `get_usage_hold` tells whether Forge is waiting for a Claude usage limit to reset." Both
tool sets in `mcp_surfaces.rs` get the name.

## 9. UI (`ui/`)

- **`state/usageHold.ts`**: `useUsageHold()` polls `GET /api/usage-hold` every 10 s (like `useHealth`) and refreshes at
  once after an action and when `until` passes.
- **`components/UsageHoldBanner.tsx`**, rendered under the top bar in `App.tsx` for signed-in users while
  `hold != null`:
  - limit: `Claude usage limit reached (5-hour); agents paused until 1:01 PM. 3 agent nodes and 1 chat waiting.`
    [Resume now];
  - manual: `Agents paused by alice until 3:00 PM: <note>.` [Resume now];
  - probing: `Checking whether the usage limit has reset…`;
  - times in the browser's zone, with the CLI's zone and message in the tooltip;
  - [Resume now] only for users with the prime role (the check the overseer nav uses).
- **"Pause agents until…"** in the user menu for prime-role users: a small dialog with quick choices (1 h, 5 h, tomorrow
  9:00) and a `datetime-local` input, then `PUT /api/usage-hold`.
- **Chips**:
  - the execution panel shows `waiting for usage limit · until …` when `usage_wait` is set;
  - the runs list and backlog items show `usage limit` when `RunSummary.usage_held`;
  - the chat status line shows `paused for usage limit until …` when `held_until` is set.
- **Types**: `UsageHold`, `HoldView` in `api/types/`; `usage_wait` and `usage_held` on the run types.
- **Tests** (`ui/tests/`):
  - the banner text for limit, manual and probing;
  - the button hidden without the role;
  - the chip rendering.

No README screenshot changes: the demo instance has no hold.

## 10. Tests

All tests use fake runtimes. None needs the CLI, a login or the network.

- **Detection** (`runtime/usage_limit/tests.rs`, `runtime/claude_code.rs` tests):
  - the table of section 4.3;
  - `LimitWatch` with recorded stream-json lines: `rate_limit_event` rejected + result text; result text only; synthetic
    assistant message; `allowed_warning` only (no limit); ordinary result that mentions limits (no limit);
  - `classify_failure` with limit stderr.
- **Hold** (`usage_hold/tests.rs`, real time with holds 200-500 ms ahead, `resume_now` to trigger probes deterministically):
  - record → waiters block → expiry → exactly one `Gate::Probe`, others still wait → `report(Ok)` → all open;
  - a probe that hits the limit again → re-held, `failed_probes = 1`, floor applied (a past `resets_at` gives
    `until ≥ now + 5 min`);
  - a probe guard dropped → next waiter probes;
  - a later limit extends, an earlier one doesn't;
  - manual hold validation;
  - persistence: a new `UsageHold` on the same dir sees the hold; loading an expired one probes;
  - cancel ends `wait_clear`.
- **Agent nodes** (`crates/forge-engine/tests/usage_limits.rs`). The fake runtime returns
  `UsageLimit { partial: session "s1", cost 0.4 }` on the first call and `Ok` on the second; the test asserts:
  - the node succeeds with `attempt == 1`;
  - the second request has `resume == "s1"`, `prior_cost_usd` set, and the resume prompt;
  - the execution's cost includes the 0.4;
  - a `UsageLimit` wait is recorded;
  - a worker node gets no reminder;
  - **dev-loop**: the reviewer hits the limit in round 1, and the run still has its full round budget (same assertions as
    `pipelines.rs` uses for `round`);
  - **timeout**: `timeout_secs: 1`, hold 2 s → no timeout;
  - **cancel** during the wait → node cancelled, hold untouched;
  - **parallel**: two nodes, one probe.
- **Restart** (`tests/parked_runs.rs`, new case): the run waits for the hold → parked checkpoint written → new engine on
  the same data dir → `resume_parked_runs` → `resume_now` → the node resumes session `s1` and the run succeeds. The
  deploy guard doesn't count the run.
- **Chats** (`chat/tests.rs`):
  - the turn hits the limit → notice → `held_turn` stored → hold released → same turn resumes session with the resume
    prompt → one turn status `done`;
  - a message sent during the wait queues for the next turn;
  - Stop during the wait → turn `unfinished` ("stopped"), `held_turn` cleared;
  - `recover_interrupted` with `held_turn` → queued resume prompt, not the generic recovery prompt.
- **Backlog** (`backlog/tests.rs`): `plan` with `usage_held` starts nothing; a running item whose run waits stays
  `Running`; after the release, the next item starts without waiting for the tick.
- **Server**:
  - `tests/usage_hold.rs`: GET/PUT/resume shapes and validation;
  - the overseer gets one notice at the start and one message at the end;
  - `route_policy.rs` rows; `mcp_surfaces.rs` tool names for Prime and overseer.

## 11. Not in this design

- **Per-model holds** (keep Sonnet running during an Opus limit, or switching models automatically).
- **Several Claude accounts**, or a hold per account: Forge runs one account. Sessions of other runtimes (`AgentRuntime`
  impls other than `claude-code`) share no account with it, so they are not gated (6.1).
- **Killing live sessions** when a hold starts. They run until they hit the limit themselves, which is usually at their
  next API call.
- **Spending warnings** from `allowed_warning` beyond a log line (a "close to the limit" banner, slowing down).
- **A `ForgeEvent` per project** (`usage.held`). Triggers on it would start runs that can only wait.
- **Runs with running task nodes** across a restart (6.4).
- **Re-attaching chat images** after a restart (7.3).
- **The VS Code extension** shows nothing new. Its Prime answers carry the chat notices.

## 12. Incremental plan

Each step is one commit, green on its own (`cargo test -p forge-engine`/`-p forge-server` targeted, `npm test` for the UI
step), on `coder/usage-limit`.

1. **`engine: recognise Claude usage limits`**
   - `types/usage_limit.rs`, `runtime/usage_limit.rs` (+ tests), `util/time.rs` (`local_tz` moved from `triggers`);
   - `LimitWatch` and `AgentError::UsageLimit` in the runtime;
   - every consumer matches it as a failure with a clear message;
   - recorded CLI lines become fixtures (open question 1).
2. **`engine: Forge-wide usage hold`**
   - `usage_hold.rs` (state machine, persistence, gate, probe, floors, watch) + tests;
   - `EngineConfig.usage_limit_backoff`, `Engine::usage_hold()`, the `--usage-limit-backoff` option in `forge-app`;
   - the layering rule.
3. **`engine: agent nodes wait for the hold and resume their session`**
   - 6.1, 6.2, 6.3;
   - `turn::usage_resume_prompt`;
   - `tests/usage_limits.rs` (node, dev-loop, timeout, cancel, parallel).
4. **`engine: runs waiting for the usage limit survive restarts`**
   - 6.4 (`only_parkable_waits`, agent resume from `usage_wait`, deploy note);
   - the `parked_runs.rs` case.
5. **`engine: Prime and overseer turns pause and resume at the usage limit`**
   - 7.1-7.3, the advisor (6.7);
   - chat tests.
6. **`engine: backlogs start no items during a usage hold`**
   - 6.6;
   - backlog tests.
7. **`server: usage hold routes, MCP tool and overseer notices`**
   - 8.1, 8.2, 7.4;
   - prompt lines;
   - `route_policy.rs`, `mcp_surfaces.rs`, `tests/usage_hold.rs`.
8. **`ui: usage limit banner, pause and resume`**
   - section 9;
   - UI tests.
9. **`docs: usage limits`**
   - `README.md` (feature list, a short "Usage limits" section, the `--usage-limit-backoff` option);
   - `ARCHITECTURE.md` (the hold and the flow);
   - `docs/projects-api.md` (routes, MCP tool);
   - `docs/turns.md` (resume prompt, held turns in restart recovery);
   - `docs/overseer.md` (the two messages);
   - `docs/design/human-review.md` §6 (parked definition now includes usage waits);
   - `AGENTS.md` ("where things live": `usage_hold.rs`, `runtime/usage_limit.rs`, `util/time.rs`; the layering line);
   - this design's status, with "as built" notes.

## 13. Open questions

1. **The CLI's exact output.** The design accepts every signal in 2.1. Step 1 records what the installed CLI really emits,
   if a limited session can be observed, or takes the sample text from the request. If a format differs, only the
   fixture table and the lead-in list change.
2. **Role for the controls.** The request says "operator/prime role". I chose the prime role (default admin) for "Resume
   now" and "Pause until", matching project pause. Operators would be a one-line change in `usage_api.rs` and three rows.
3. **Should Prime or the overseer be able to set or clear holds** (an MCP `pause_agents_until`)? Not in this design: read
   only, as asked.
