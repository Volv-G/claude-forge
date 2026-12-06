# Usage limits: detect them, hold agent work, resume at the reset

Status: built (steps 1-9 of section 12 on `coder/usage-limit`). The design below is as reviewed in round 2; where the
code differs, the "As built" list says how.

**As built:**

- **Backoff setting (5.3).** `forge serve --usage-limit-backoff <minutes>` (`FORGE_USAGE_LIMIT_BACKOFF`, 1-1440,
  default 30) calls `UsageHold::set_backoff` on the engine's hold instead of adding a field to `EngineConfig` (every
  `EngineConfig` literal in the tests would have needed it).
- **Log order (4.4).** The runtime logs the `usage limit reached (…)` system line *before* the `AgentResult` entry, so
  `ChatSink` knows the result answers nothing and records no verdict (`LIMIT_LOG_PREFIX`). Text of synthetic assistant
  messages (`model: "<synthetic>"`) is logged as a system line, not as the agent's text, so it neither counts as
  "progressed" nor becomes Prime's reply.
- **CLI fixtures (open question 1).** No limited session could be observed while building this; the fixture table uses
  the sample text of the request and the formats of 2.1 (result text, synthetic message, `rate_limit_event`, unix
  seconds on stderr).
- **Worker session at the limit (6.1).** The interrupted session and its running total are kept in the attempts'
  result (`limited_session`) and stored on the worker when the node ends, on every way out (the lease writes on
  drop), so a node cancelled during its wait still leaves the worker able to resume it.
- **`RunSummary.usage_held` (6.3)** is computed from the executions alone: some live node shows a `usage_wait` whose
  `until` is still ahead (or a sub-run is held). A node that waits while a probe is out shows as not held.
- **Chats (7.2).** A turn that starts while a hold is already in force posts one notice ("Agent sessions are paused for
  the Claude usage limit; this turn starts when it resets …"). After a restart, a held turn is re-queued with its
  resume prompt as the turn's prompt; if it hits the limit again, that prompt is what the next resume repeats.
- **Backlog test (10).** "Lapse with no waiters" uses task pipelines: a lapsed hold no longer blocks new work, so the
  driver starts the item at `until` without a probe; the probe itself is covered by the agent-node tests.
- **Server.** `usage_hold::CancellationToken` is re-exported for callers outside the engine. The overseer's
  end-of-hold message starts an overseer turn (it is a `[forge]` message), which the server test records through a
  fake runtime.
- **UI (9).** The backlog page also shows a note ("no items start until the hold ends") while a hold is in force.

Scope:

- `forge-engine`: limit detection in the Claude Code runtime, a Forge-wide usage hold, waiting and resuming in agent nodes,
  Prime/overseer chats and backlogs, surviving restarts;
- `forge-server`: REST routes, MCP tools, overseer notification wiring;
- `forge-app`: one CLI option;
- `ui/`: the banner and its controls, wait chips;
- the docs.

The backlog title also names a "shared pipeline library", "per-project build/test settings" and "human review in VS Code".
Those are already done (`#lib`, `#human-review`) and are not part of this design.

**Round 2 changes** (review of round 1, points 1-10):

| point | where |
|---|---|
| 1. The probe could deadlock on a lease or slot | 5.2 (`wait_not_held` versus `wait_clear`), 6.1, 10 |
| 2. Nodes waiting before the lease couldn't park | 6.1, 6.4 |
| 3. An expired hold with nobody waiting was never cleared | 5.2 (`blocks_new_work`), 6.3, 6.6, 6.7, 9, 10 |
| 4. Gate on the runtime key, not `name()` | 6.1, 7.2 |
| 5. Advisor layering | 5.4, 6.7 |
| 6. Chat "progressed" and steered messages | 7.1, 7.2, 7.3, 10 |
| 7. Every probe outcome | 5.2, 10 |
| 8. Chats wait before setup | 7.2 |
| 9. Session of a cancelled held node | 6.1 |
| 10. The `PUT` row | 8.1 |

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
| There are three `runtime.run` call sites. | `engine/agent.rs` `WorkerTurn::attempt`; `chat/manager.rs` `run_attempt`; `advisor/claude.rs` | Two of them wait for the hold. The advisor never waits (6.7). |
| A worker attempt that returns `Step::Restart` runs again without counting a reminder (today: a missing stored session). | `turn/driver.rs` `Step::Restart`; `engine/agent.rs` `WorkerTurn::attempt` | An agent node can wait and re-run inside one execution. The pipeline never sees a failure, so node `attempt`, node `retries` and dev-loop rounds stay as they are. |
| `run_agent` acquires, in order: the worker lease (lock + busy flag), the advisor's model choice, an agent slot (`ctx.slots.agent`), knowledge recall, then the attempts. It holds the lease and the slot for its whole session. Waits are recorded per execution (`add_wait(WaitKind, since)`). | `engine/agent.rs` `run_agent`, `WorkerLease::acquire`; `engine/drive.rs` `acquire`; `model.rs` `WaitKind` | A node that hit the limit keeps its lease and slot while it waits. **The probe may only be claimed after a node holds everything it needs** (5.2, 6.1), or it can block on a lease or slot that a held node owns. |
| The runtime is looked up by key: `ctx.runtimes[runtime_name]` in `run_agent`, `engine.agent_runtime(DEFAULT_RUNTIME)` in chats. Test fakes register under `"claude-code"`, but their `name()` returns something else (`"fake-agents"`). | `engine/agent.rs` `run_agent`; `chat/manager.rs` `run_attempt`; `tests/feature_pipeline.rs`, `tests/dev_loop_toolchain.rs` | The gate checks the key, not `name()`. |
| `timeout_secs` races the whole `run_impl` future against one `sleep`. | `engine/drive.rs` `exec_node` (l.417) | A hold of several hours would time the node out. The timeout must leave out time spent waiting for the hold. |
| **Parked runs** survive restarts. A run is parked when every running node is a `human_review` step in its wait, or a sub-pipeline whose child is parked. A checkpoint is written, `load_existing_runs` keeps the run, and `resume_parked_runs` re-spawns the waiting nodes with `ExecOpts.resume`. The deploy guard doesn't count parked runs. | `engine/drive.rs` `only_human_waits`, `resume_run`; `engine/mod.rs` `load_existing_runs`, `resume_parked_runs`; `forge-server/src/deploy.rs` (l.168, `parked_note`); `docs/design/human-review.md` §6 | An agent node that waits for the hold has no live process. It is exactly as parkable as a review step. |
| A chat turn runs `run_attempt`. It builds the system prompt (project state, pins, backlog lines), runs auto-recall and writes the MCP config, then loops over `runtime.run` (twice at most, for a missing session). | `chat/manager.rs` `run_attempt`, `system_prompt`, `write_mcp_config` | After a wait of hours, that setup is stale. The chat waits first and builds the prompt afterwards (7.2). |
| Messages that arrive during a chat turn are steered into the live session. `SteerTrack` follows them: `sent` → `written` (reached stdin). On a `result`, `on_result` treats `written` as answered and clears it. When the session ends, `finish_session` re-queues whatever is still in `sent`/`written`. The runtime also writes late input after the `result` before stdin closes. | `chat/steer.rs` `SteerTrack`, `finish_session`; `runtime/claude_code.rs` (drain after `result`) | A limit result marks the messages steered before it as answered, but nobody answered them. The chat has to keep them for the resume (7.2). |
| `ChatSink` logs the session into the transcript. It counts no tool calls. | `chat/sink.rs` | It needs a per-attempt "progressed" flag (7.1). |
| After a restart, `recover_interrupted` re-prompts a turn that was `Running` once, with a generic "you were interrupted" prompt. | `chat/recovery.rs` | The held turn is stored so that a restart re-delivers the same messages instead (7.3). |
| `ChatManager::notify_overseer` delivers a `[forge]` message to the overseer, starting a turn if it is idle. | `chat/manager.rs` | During a hold, an overseer turn would only wait. The overseer is told when the hold is lifted (7.4). |
| Backlogs plan with a pure `sched::plan(&Backlog, &Env)`. The driver wakes up on commands, `GlobalEvent`s and a 60 s tick. | `backlog/sched.rs` `Env`, `plan`; `backlog/driver.rs` `run`, `settle` | One `Env` flag stops new items. The driver also wakes up on hold changes and at `until` (6.6). |
| `ForgeEvent`s need a project (`Events::publish` checks it). | `events.rs`; `docs/events.md` | A Forge-wide hold is not a project event. It gets its own channel (6.5). |
| `chrono-tz`, `iana-time-zone` and `regex` are dependencies already. `triggers/schedule.rs` has `local_tz()`. | `crates/forge-engine/Cargo.toml`; `triggers/schedule.rs` | Reset times with IANA zones need no new dependency. The runtime may not import `triggers`, so `local_tz` moves to `util/time.rs`, and `triggers` re-uses it. |
| The model advisor runs the runtime itself (blocking) to choose a model for `auto`. `tests/layering.rs` lets `advisor` import only `types`, `util`, `runtime`, `projects` and `model`. | `advisor/claude.rs`; `tests/layering.rs` | The advisor never waits. It reads the hold and records limits, so `usage_hold` joins its allowed list (5.4). |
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
  `UsageHold` right before starting a session, and report each result to it. **Chosen.** The unit never fails, so
  nothing above it counts anything, and each loop has the context to resume its own session.

**How to resume a session.** Claude Code writes the user message to the session before calling the API, so the interrupted
session can be resumed. The resume prompt depends on whether the attempt got anywhere (7.1). If the session is missing,
the original prompt starts a fresh one (the existing `MissingSession` path).

**Global versus per scope.** One hold for the whole Forge, whatever the scope (5-hour, weekly, Opus). A per-model hold
(keep Sonnet nodes running during an Opus limit) is possible later. It needs the model of each session before it starts,
and model switching rules, so it is left out (section 11).

**Probe.** When the hold ends, exactly one session runs first. When it succeeds, everyone goes. When it hits the limit
again, the hold is renewed. No polling: the hold is re-evaluated only at `until`, on a manual change, and when a session
reports a result. Only a session that is about to start, holding everything it needs, can claim the probe. Waiters
further back only wait for the hold to lapse. Section 5.2 has the two calls.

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

enum HoldState { Clear, Held(Hold), Probing(Hold /* until has passed */, u64 /* probe id */) }
```

The state is persisted to `<data>/usage-hold.json` (written atomically with `util::fsx`, deleted on `Clear`) and loaded
in `Engine::new`. A hold loaded after `until` is lapsed: the next session to start probes (5.2).

**Lapsed.** A `Held` hold whose `until` has passed is *lapsed*. Nothing has to run at `until` for that: lapsed is
computed from the clock on every read, so a hold with nobody waiting doesn't stay in force. The first session that
reaches `wait_clear` turns it into `Probing`.

### 5.2 Operations

**Two waits.** A node acquires its lease and slot between the two:

| call | used | effect |
|---|---|---|
| `wait_not_held(cancel) -> Result<(), Cancelled>` | where a unit waits **before** acquiring anything that a held unit may own: `run_agent` before the lease (6.1) | Returns at once if the hold is `Clear`, lapsed or `Probing`. Otherwise it sleeps until `until` or a state change (watch). **Never claims the probe.** `cancel` ends the wait. |
| `wait_clear(cancel) -> Result<Gate, Cancelled>` | right before `runtime.run`, when the caller holds everything the session needs: the top of `WorkerTurn::attempt` (6.1) and of the session loop in `run_attempt` (7.2) | `Clear` → `Gate::Open` at once (fast path, no await). `Held` and not lapsed → sleeps until `until` or a state change. Lapsed with no probe out → state `Probing`, returns `Gate::Probe(ProbeGuard)`. `Probing` → waits for the probe's verdict, then re-evaluates. `cancel` ends the wait. |

A probe holder therefore never waits for a lease or slot: it has them already. A unit in `wait_not_held` holds nothing,
so it can't block a probe either. While a probe is out, `wait_not_held` returns: such a node may take its lease and slot
and then waits in `wait_clear` for the verdict.

**Other operations:**

| call | effect |
|---|---|
| `record_limit(limit, hit_by)` | `until = max(resets_at + 60 s, now + floor)`; `resets_at = None` → `now + backoff`. **Floor**: 1 min normally; after a failed probe `5 min × 2^(failed_probes-1)`, capped at `backoff`. If a hold exists, the later `until` wins (a weekly limit during a 5-hour hold extends it), and scope and message follow the later one. Persists and broadcasts. |
| `report(gate, &Result<AgentResult, AgentError>) -> Gate?` | The result of the session started with `gate`. See the probe outcomes below. For `Gate::Open`, only `UsageLimit` matters (`record_limit`). |
| `ProbeGuard` drop without `report` (the node failed before `runtime.run`, panicked, was cancelled) | Releases the probe: `Probing` → `Held` and lapsed, so the next session to reach `wait_clear` probes. |
| `resume_now(by)` | `until = now`: the hold lapses, and the next session to start probes. With no live waiter and no work starting, it stays lapsed (shown as "will resume with the next agent session"). |
| `hold_until(until, note, by)` | Manual hold (`reason: Manual`). Refused if `until` is in the past or more than 14 days ahead. A later limit extends it; `resume_now` ends it. |
| `view() -> HoldView`, `subscribe() -> watch::Receiver<HoldView>` | `HoldView { hold: Option<Hold>, probing: bool, waiting: WaitCounts { agent_nodes, chats } }` for REST, MCP and the UI. |

**Probe outcomes** (`report` with a `Gate::Probe`):

| the probe's session returns | effect |
|---|---|
| `Ok`, including `Ok` with `is_error` (the API answered) | Clears the hold (`Clear`), broadcast. |
| `UsageLimit` | `record_limit` with `failed_probes + 1`: re-held with the new `until`. |
| `Failed` | Releases the probe without clearing the hold (lapsed again); the next session to reach `wait_clear` probes. |
| `Cancelled` | Same as `Failed`. |
| `MissingSession` | `report` hands the gate back: the same unit keeps the probe for its restart with a fresh session (`Step::Restart` in 6.1, the second attempt in 7.2). It doesn't call `wait_clear` again. |

**For consumers that don't start a session** (the backlog planner, `RunSummary.usage_held`, the advisor, the banner),
one helper defines "held":

```rust
impl HoldView {
    /// New agent work should not start: a hold is in force (not lapsed) or a probe is out.
    pub fn blocks_new_work(&self, now: DateTime<Utc>) -> bool;
}
```

It is false once the hold has lapsed, so a backlog's next item (or any new session) becomes the probe.

The waiting counts are kept by both waits (a counter per kind, decremented on drop) so the banner can say what is held.

**No busy loop:**

- a waiter sleeps on `until` and the watch channel only;
- only one probe runs at a time;
- a failed probe renews the hold with a growing floor;
- a time read from the message that is already past can't cause a quick loop, because of the floor;
- a probe that fails for another reason is a real session failure, which the unit handles as today (a node fails, a chat
  turn ends), so it can't repeat quickly either.

### 5.3 Configuration

`EngineConfig.usage_limit_backoff: Duration`, default 30 min. It comes from the `forge serve` option
`--usage-limit-backoff <minutes>` (env `FORGE_USAGE_LIMIT_BACKOFF`). The 60 s margin and the floors are constants.

### 5.4 Layering

- `usage_hold` imports only `types`, `util` and `runtime` (for `AgentResult`/`AgentError`).
- It joins the store group in `tests/layering.rs`: no `engine`, `chat`, `overseer` or `triggers`.
- `advisor`'s allowed list gains `usage_hold`, with the comment "reads the hold and records limits; never waits".
  This adds no cycle, because `usage_hold` imports none of the modules that import the advisor. A callback passed in by
  the engine would add wiring for two calls.
- `runtime/usage_limit.rs` imports `types` and `util`.
- `Engine::usage_hold() -> Arc<UsageHold>`; `ChatManager` and the advisor reach it through the engine.

## 6. Agent nodes, runs, backlogs

### 6.1 Agent nodes (`engine/agent.rs`)

**Which sessions are gated.** The gate applies when the node's runtime was resolved under the key `DEFAULT_RUNTIME`
(`runtime_name` in `run_agent`), not by the runtime's `name()`. The test fakes are registered under that key, so the
tests go through the gate. Sessions of other runtimes share no Claude account and are not gated.

**Before the lease: `wait_not_held`.**

- `run_agent` calls `wait_not_held(cancel)` before `WorkerLease::acquire`. A new node holds no worker lock and no slot
  while it waits.
- The wait is visible and parkable, like the later one: `Execution.usage_wait = Some(UsageWait { since, until,
  session_id: None, cumulative_cost_usd: 0.0 })` on entering, a system log line, `ctx.park_check.notify_one()` on
  entering and leaving, and `sink.add_wait(WaitKind::UsageLimit, since)` at the end.
- It claims no probe. When it returns, the node goes on as today (lease, advisor, slot, recall).

**Before every attempt: `wait_clear`.**

- At the top of `WorkerTurn::attempt`, unless it still holds a gate from a `MissingSession` restart, the node calls
  `wait_clear(cancel)`. By then it holds its lease and slot, and the advisor and recall are done.
- The wait is visible in the same way: `usage_wait` with the session to resume (`session_id` and `cumulative_cost_usd` of
  the interrupted attempt, or `None` before the first one), the log line `waiting for the Claude usage limit to reset
  (until 21:01 UTC)`, park check, `add_wait(WaitKind::UsageLimit)`.
- `usage_wait` is cleared when the session starts.

**After every attempt: `report`.** On `Err(UsageLimit { partial, .. })`:

- The partial cost is added to `self.cost` and recorded (`a.cost_usd`, as for `Ok`).
- The worker's session is recorded on the lease **now**: `session.record_result(partial.session_id,
  partial.cumulative_cost_usd)`. A node cancelled while it waits still leaves the worker able to resume that session.
- `req.resume = partial.session_id` (else unchanged), `req.prior_cost_usd = partial.cumulative_cost_usd`,
  `req.fork = false`.
- `req.prompt = usage_resume_prompt(...)`: the text of 7.1, with "progressed" meaning `turn_sink.calls > 0` or
  non-empty `turn_sink.text` in this attempt. Images stay only when it didn't progress.
- `resumed_worker_session = true`, so a missing session falls back to a fresh one through the existing path. That
  `Step::Restart` keeps the gate `report` handed back (5.2), so a probe isn't given up.
- The attempt returns `Step::Restart`. No reminder is counted, `turn_ctx.retries` is unchanged, and `decide()` is not
  called.

**Cancel during either wait** (run cancel, node cancel, timeout) ends the node as today: `Outcome::cancelled()`. The
hold is untouched, apart from a held probe guard being dropped (5.2).

Node `attempt` and `retries`, dev-loop's `round` and the `any` budgets never see the limit, because the execution
doesn't end.

**Why this can't deadlock** (review point 1). Two examples:

- Node A holds worker W and an agent slot, and waits in `wait_clear`. Node B for W arrives during the hold and waits in
  `wait_not_held`. At `until`, B's `wait_not_held` returns and B blocks on W's lock without any probe. A's `wait_clear`
  claims the probe.
- All slots are taken by held nodes. New nodes pass `wait_not_held` at `until` and queue for a slot, holding nothing. A
  held node claims the probe.

Only units that hold everything can claim the probe, so the probe never waits on anything a held unit owns.

### 6.2 Timeouts (`engine/drive.rs` `exec_node`)

The `timeout_secs` branch becomes a loop. The deadline is `started + secs + held`, where `held` is the execution's
finished `UsageLimit` waits plus the current one (`usage_wait.since` to now). When the sleep ends, the deadline is
recomputed; while `usage_wait` is set, the loop sleeps until the wait ends (watching the execution through a small
`Notify` on `RunCtx`, the same one that pokes `park_check`). Both waits of 6.1 count. Tested with a 1 s timeout, a 2 s
hold, and a session that finishes after the hold.

### 6.3 Model additions (`model.rs`)

- `WaitKind::UsageLimit`.
- `Execution.usage_wait: Option<UsageWait>` (serde default, skipped when `None`), set by both waits of 6.1.
- `RunSummary.usage_held: bool`: some execution of the run (or of a child run) has `usage_wait` set **and**
  `blocks_new_work(now)` holds. The flag is recomputed when either changes. A lapsed hold whose nodes are about to start
  doesn't show as held. The runs list and backlog view show a "usage limit" chip.

### 6.4 Parked across restarts (`engine/drive.rs`, `engine/mod.rs`)

- `only_human_waits` becomes `only_parkable_waits`. An `ExecKind::Agent` execution with `usage_wait.is_some()` counts
  as waiting, next to the review step and parked sub-pipelines. That covers both waits of 6.1. A run whose agent nodes
  all wait for the hold, before or after their lease, gets its checkpoint, survives a restart, and doesn't block
  deploys.
- On `resume_parked_runs`, the agent node is re-spawned with `ExecOpts.resume = true`. `run_impl` passes `opts.resume`
  to `run_agent`, which reads the execution's `usage_wait`:
  - **With a `session_id`** (the node waited after an interrupted attempt), `req.resume` is that session, with its
    `prior_cost_usd` and the resume prompt ("progressed" is true: the session exists). The lease doesn't overwrite
    `req.resume`, because it only fills it when it is `None`.
  - **Without one** (the node waited before its lease, or before its first attempt), the node is a plain re-run from its
    persisted inputs: the same request it would have built, starting a new session or the worker's stored one, as on
    any first start.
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

A run summary change (`usage_held`) is sent as `GlobalEvent::Run`, like any summary change. Because `usage_held` depends
on the clock, the engine runs one task per hold: at `until` it re-emits the summaries of runs with waiting executions.

### 6.6 Backlogs (`backlog/sched.rs`, `backlog/driver.rs`)

- `Env.usage_held = hold.view().blocks_new_work(now)`. `plan` emits no `Start` while it is set. Running items keep their
  runs, which wait in place, so nothing fails, nothing is skipped, and no failure policy runs.
- The driver's `select!` gets two branches:
  - the hold's watch receiver: `settle()` on every change (a cleared hold starts items right away);
  - `sleep_until(hold.until)`, re-armed on every hold change, and pending while there is no hold in force: at `until`
    it calls `settle()`. The hold has lapsed, so `plan` may start the next item, whose agent node becomes the probe.
    Without this, a lapsed hold with no other waiter would wait for the 60 s tick at best.
- `BacklogState` is not changed. `Paused` stays a user decision. The backlog view shows "waiting for the Claude usage
  limit (until …)" from the hold view while `blocks_new_work` holds.
- Merge-conflict resolution runs are runs too, and wait in the same way.

### 6.7 Other callers

- **Worker runs outside pipelines, triggers and knowledge pipelines** are runs of agent nodes and are covered by 6.1.
  Triggers keep firing. Their `overlap` setting already keeps a trigger from piling up runs.
- **The model advisor** (`advisor/claude.rs`) never waits:
  - if `blocks_new_work(now)` holds, it skips the advice and falls back to its rules;
  - if the hold has lapsed, it skips too, so the probe is left to a real session;
  - if its own call hits the limit, it calls `record_limit` and falls back.

## 7. Prime and overseer chats (`forge-engine/src/chat/`)

### 7.1 The resume prompt and "progressed" (`turn.rs`, `chat/sink.rs`)

```rust
pub fn usage_resume_prompt(original: &str, steered: &[String], progressed: bool, paused_at: DateTime<Utc>) -> String
```

- **progressed**: `[forge] A Claude usage limit paused this session at <time UTC>; it has reset. Continue the task where
  you left off (don't redo finished steps), then end your turn as usual. The task began with: <first 500 chars of the
  original>`.
- **not progressed**: `[forge] (Sent again: a Claude usage limit stopped the session before it could answer.)` followed by
  a blank line and the original prompt.
- **steered** (chats only; empty for agent nodes): in both cases, followed by `Messages that arrived while you were
  working, not answered yet:` and each message as a `steer_line`.

The same function serves agent nodes (6.1) and chats.

**Progressed** means the attempt produced any `ToolUse` or non-empty `AgentText`:

- for agent nodes: `TurnSink.calls > 0` or non-empty `TurnSink.text`;
- for chats: `ChatSink` gets `progressed: AtomicBool`, set when it logs a `ToolUse` or `AgentText`. A new `ChatSink` is
  made per attempt, so the flag is per attempt.

### 7.2 Waiting in `run_attempt`

The gate applies to the chat's runtime key, `DEFAULT_RUNTIME` (6.1). `run_attempt` becomes:

1. **Wait first.** `wait_clear(cancel)`, using the turn's `cancel`, so the chat's Stop ends the wait. This happens before
   the setup, so nothing in the prompt is stale after a wait of hours.
   - While waiting, `ChatStatus.held_until = Some(until)` is emitted.
   - The status line shows "paused for the usage limit until …".
   - Messages sent meanwhile queue as for a busy chat. `st.steer` is `None` while no session is live.
2. **Setup, after the wait.** Build the system prompt, run auto-recall, write the MCP config. Steps 1-2 run again for
   every resume after a wait.
3. Run the session.
4. `report(gate, &result)`.
5. **On `Err(UsageLimit { partial, .. })`:**
   - The chat records the session and cost from `partial`, as for `Ok`.
   - **Steered messages are kept.** `SteerTrack` keeps what `on_result` treated as answered in
     `last_answered: Vec<SteerMsg>`, instead of dropping it, until the next session starts. On a limit, `run_attempt`
     takes `last_answered` plus `take_unanswered()` (the messages written after the result, or never written). It
     passes them to the resume prompt as `steered` instead of letting `finish_session` re-queue them. Their images
     (`ChatImage` files) are loaded again for the resume. Without a limit, `finish_session` behaves as today.
   - It posts a notice (level `warning`): `Claude usage limit reached (5-hour limit). This turn is paused until
     1:01 PM America/Los_Angeles (21:01 UTC) and resumes then; your message is kept.`
   - It stores the held turn (7.3).
   - It sets `prompt = usage_resume_prompt(original, steered, progressed, paused_at)` and `resume = partial.session_id`.
   - It loops to step 1. This doesn't count as one of the two `MissingSession` attempts, and is not a reminder.
6. **On `MissingSession`** in the second loop iteration of today's code: the gate `report` handed back is kept for that
   retry (5.2), without waiting again.
7. **On success**, it clears the held turn and posts the notice `Resumed after the usage limit.`

### 7.3 Surviving a restart (`chat/prime_store.rs`, `chat/recovery.rs`)

`PrimeState.held_turn: Option<HeldTurn { prompt: String, steered: Vec<String>, session_id: Option<String>,
progressed: bool, paused_at }>` is written when the turn starts waiting and cleared when it resumes or is stopped.
`prompt` is the turn's merged text (the user's messages included); `steered` holds the texts of the steered messages
of 7.2 step 5 (as `steer_line`s).

In `recover_interrupted`, a `Running` turn with `held_turn` is not treated as a crash:

- the generic recovery prompt and its "only once" rule are not used;
- the chat queues `Pending::Forge { text: usage_resume_prompt(held.prompt, held.steered, held.progressed,
  held.paused_at) }`, with the stored session to resume;
- the notice says `Restart during a usage-limit pause: this turn resumes when the limit resets.`;
- `kick` starts the turn loop, which waits at the gate in 7.2.

Images of a held turn are not re-attached after a restart. The text still names them (`[image-1]`). Without a restart,
they stay in memory and are re-sent when the attempt didn't progress.

### 7.4 Telling the overseer (`forge-server/src/state.rs` wiring)

The server subscribes to the hold in `start_background`:

- **The hold starts** (Clear → Held). A notice in the overseer chat (`chat.notice(OVERSEER_ID, …)`, no turn):
  `Claude usage limit reached (5-hour) by <who>; agent sessions are paused until <time>.` A turn now would only wait.
- **The hold is cleared** (a probe succeeded). One `notify_overseer` message:
  `[forge] The Claude usage limit hold from <since> to <now> has ended (<scope>, <reason/by>). <n> agent node(s) and <m>
  chat turn(s) resumed.` The overseer can now check on the projects.
- A manual hold gets the same two messages, with `by`. "Resume now" itself sends nothing: the message follows when the
  probe succeeds.

Prime chats of projects that had no turn running get nothing. The banner covers them.

## 8. Server (`forge-server`)

### 8.1 REST (`crates/forge-server/src/usage_api.rs`)

| route | role | body / answer |
|---|---|---|
| `GET /api/usage-hold` | viewer | `HoldView`: `{hold: Hold \| null, probing, lapsed, waiting: {agent_nodes, chats}}` |
| `POST /api/usage-hold/resume` | prime role | `{}` → `HoldView`; no hold: 200, unchanged |
| `PUT /api/usage-hold` | prime role | `{until: RFC 3339, note?: string}` → `HoldView`; 400 for a past `until` or more than 14 days ahead |

Prime role, like `POST /projects/{id}/pause`: a Forge-wide pause is at least as strong as pausing one project. The routes
are added to the `lib.rs` route header comment.

`route_policy.rs` rows (anonymous, viewer, operator, admin; default prime role admin):

```rust
("GET", "/usage-hold", [401, 200, 200, 200]),
("POST", "/usage-hold/resume", [401, 403, 403, 200]),
("PUT", "/usage-hold", [401, 403, 403, 422]),
```

The policy test sends `{}` as every body. Extractor order matters here:

- The existing `PUT /projects/{id}/pipelines/{name}` row (`[401, 403, 403, 422]`) gets its 403 from the router's
  path-level guard. Its handler (`library_api::save_project_pipeline`) has no role check, and its `Json<SaveBody>`
  extractor produces the 422.
- The new routes check the role in the handler with `require(&s, &p, Need::Prime, …)`, as `overseer_api.rs` does. An
  extractor of a typed body would run before that check and answer 422 to viewers and operators too.
- So `PUT /usage-hold` extracts `Json<Value>`, calls `require` first, and only then deserializes `HoldBody { until,
  note }`. A missing or malformed `until` gives 422 (same status as the `Json` extractor). A past or too-distant
  `until` gives 400.
- With that order, the rows above hold. Step 7 confirms them by running the policy test, not by assumption.

### 8.2 MCP

`get_usage_hold` (no arguments) on the Prime endpoint (`/mcp/{project}`) and the overseer endpoint (`/mcp/overseer`).
It returns the `HoldView` JSON plus a `summary` line ("held until …", "lapsed: resumes with the next agent session",
"probing", "no hold"). It is read-only: changes stay with users (open question 3). The per-execution `/mcp-human`
endpoint doesn't get it.

The `prime_prompt.md` and `overseer_prompt.md` get one line each: "If agent work seems stalled, `get_usage_hold` tells
whether Forge is waiting for a Claude usage limit to reset." Both tool sets in `mcp_surfaces.rs` get the name.

## 9. UI (`ui/`)

- **`state/usageHold.ts`**: `useUsageHold()` polls `GET /api/usage-hold` every 10 s (like `useHealth`) and refreshes at
  once after an action and when `until` passes.
- **`components/UsageHoldBanner.tsx`**, rendered under the top bar in `App.tsx` for signed-in users while
  `hold != null`:
  - limit, in force: `Claude usage limit reached (5-hour); agents paused until 1:01 PM. 3 agent nodes and 1 chat
    waiting.` [Resume now];
  - manual, in force: `Agents paused by alice until 3:00 PM: <note>.` [Resume now];
  - probing: `Checking whether the usage limit has reset…`;
  - lapsed (`until` passed, no probe): `The usage limit should have reset; agents resume with the next agent session.`
    No past time is shown;
  - times in the browser's zone, with the CLI's zone and message in the tooltip;
  - [Resume now] only for users with the prime role (the check the overseer nav uses), and only while in force.
- **"Pause agents until…"** in the user menu for prime-role users: a small dialog with quick choices (1 h, 5 h, tomorrow
  9:00) and a `datetime-local` input, then `PUT /api/usage-hold`.
- **Chips**:
  - the execution panel shows `waiting for usage limit · until …` when `usage_wait` is set (`waiting for usage limit`
    once lapsed);
  - the runs list and backlog items show `usage limit` when `RunSummary.usage_held`;
  - the chat status line shows `paused for usage limit until …` when `held_until` is set.
- **Types**: `UsageHold`, `HoldView` in `api/types/`; `usage_wait` and `usage_held` on the run types.
- **Tests** (`ui/tests/`):
  - the banner text for limit, manual, probing and lapsed;
  - the button hidden without the role;
  - the chip rendering.

No README screenshot changes: the demo instance has no hold.

## 10. Tests

All tests use fake runtimes. None needs the CLI, a login or the network. Fakes are registered under the key
`"claude-code"`, which is what the gate checks (6.1).

- **Detection** (`runtime/usage_limit/tests.rs`, `runtime/claude_code.rs` tests):
  - the table of section 4.3;
  - `LimitWatch` with recorded stream-json lines: `rate_limit_event` rejected + result text; result text only; synthetic
    assistant message; `allowed_warning` only (no limit); ordinary result that mentions limits (no limit);
  - `classify_failure` with limit stderr.
- **Hold** (`usage_hold/tests.rs`, real time with holds 200-500 ms ahead, `resume_now` to lapse holds deterministically):
  - record → `wait_clear` waiters block → lapse → exactly one `Gate::Probe`, others still wait → `report(Ok)` → all
    open;
  - `wait_not_held` returns at lapse and while probing, and never claims the probe;
  - **probe outcomes**: `UsageLimit` → re-held, `failed_probes = 1`, floor applied (a past `resets_at` gives
    `until ≥ now + 5 min`); `Failed` → lapsed again, the next `wait_clear` probes; `Cancelled` and a dropped guard →
    same; `MissingSession` → the gate is handed back and the same caller can start without waiting;
  - `blocks_new_work`: true while in force and while probing, false once lapsed and after clear;
  - a later limit extends, an earlier one doesn't;
  - manual hold validation;
  - persistence: a new `UsageHold` on the same dir sees the hold; loading a lapsed one lets the next session probe;
  - cancel ends both waits.
- **Agent nodes** (`crates/forge-engine/tests/usage_limits.rs`). The fake runtime returns
  `UsageLimit { partial: session "s1", cost 0.4 }` on the first call and `Ok` on the second; the test asserts:
  - the node succeeds with `attempt == 1`;
  - the second request has `resume == "s1"`, `prior_cost_usd` set, and the resume prompt;
  - the execution's cost includes the 0.4;
  - a `UsageLimit` wait is recorded;
  - a worker node gets no reminder;
  - **worker session recorded at the limit**: a worker node hits the limit and is cancelled during the wait; the worker's
    stored session is `s1` with its cost;
  - **dev-loop**: the reviewer hits the limit in round 1, and the run still has its full round budget (same assertions as
    `pipelines.rs` uses for `round`);
  - **timeout**: `timeout_secs: 1`, hold 2 s → no timeout;
  - **cancel** during the wait → node cancelled, hold untouched;
  - **parallel**: two nodes, one probe;
  - **no deadlock on a worker** (point 1): node A for worker W hits the limit and waits, holding W. Node B for W starts
    during the hold and shows `usage_wait` (before the lease). At `resume_now`, A probes and succeeds, then B runs. The
    test fails on a timeout if either blocks;
  - **no deadlock on slots**: `max_parallel_agents = 2`, two held nodes hold both slots, a third node starts. At
    `resume_now` one held node probes, both held nodes finish, then the third runs;
  - **MissingSession during the probe**: the probe's resume returns `MissingSession`; the node restarts fresh while
    still holding the probe (no second probe is handed out meanwhile), and its success clears the hold.
- **Restart** (`tests/parked_runs.rs`, two new cases):
  - a node waiting **after** an interrupted attempt: run parked → new engine on the same data dir →
    `resume_parked_runs` → `resume_now` → the node resumes session `s1` and the run succeeds;
  - a node waiting **before its lease** (`usage_wait.session_id == None`): the run is parked too, and after the restart
    the node re-runs from its inputs with the original prompt;
  - in both, the deploy guard doesn't count the run.
- **Chats** (`chat/tests.rs`):
  - the turn hits the limit → notice → `held_turn` stored → hold released → same turn resumes session with the resume
    prompt → one turn status `done`;
  - **the setup runs after the wait**: a pin added during the hold appears in the system prompt of the resumed attempt;
  - **a steered message is kept**: a message steered into the session before its limit result appears in the resume
    prompt and is answered after the resume; it is not re-queued as a separate turn;
  - "progressed": an attempt with a `ToolUse` gets the "continue" prompt, one without gets the original;
  - a message sent during the wait queues for the next turn;
  - Stop during the wait → turn `unfinished` ("stopped"), `held_turn` cleared;
  - `recover_interrupted` with `held_turn` → queued resume prompt with the steered texts, not the generic recovery prompt.
- **Backlog** (`backlog/tests.rs`):
  - `plan` with `usage_held` starts nothing; a running item whose run waits stays `Running`;
  - after a clear, the next item starts without waiting for the tick;
  - **lapse with no waiters** (point 3): a hold (from a chat turn, then stopped) lapses while the backlog has only queued
    items. At `until` the driver wakes, starts one item, its node probes and succeeds, the hold clears, and the next
    items start.
- **Server**:
  - `tests/usage_hold.rs`: GET/PUT/resume shapes and validation, `lapsed` in the view;
  - the overseer gets one notice at the start and one message at the end;
  - `route_policy.rs` rows; `mcp_surfaces.rs` tool names for Prime and overseer.

## 11. Not in this design

- **Per-model holds** (keep Sonnet running during an Opus limit, or switching models automatically).
- **Several Claude accounts**, or a hold per account: Forge runs one account. Sessions of runtimes registered under other
  keys share no account with it, so they are not gated (6.1).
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
   - `usage_hold.rs`: state machine with lapse, `wait_not_held`, `wait_clear`, `report` with every probe outcome,
     `blocks_new_work`, persistence, floors, watch; + tests;
   - `EngineConfig.usage_limit_backoff`, `Engine::usage_hold()`, the `--usage-limit-backoff` option in `forge-app`;
   - `tests/layering.rs`: the store-group rule for `usage_hold`, and `usage_hold` in the advisor's allowed list with its
     comment.
3. **`engine: agent nodes wait for the hold and resume their session`**
   - 6.1 (both waits, gate by runtime key, lease records the session at the limit), 6.2, 6.3, the clock-driven summary
     re-emit of 6.5;
   - `turn::usage_resume_prompt`;
   - `tests/usage_limits.rs` (node, worker session, dev-loop, timeout, cancel, parallel, both deadlock cases,
     MissingSession during the probe).
4. **`engine: runs waiting for the usage limit survive restarts`**
   - 6.4 (`only_parkable_waits`, agent resume from `usage_wait` with and without a session, deploy note);
   - the two `parked_runs.rs` cases.
5. **`engine: Prime and overseer turns pause and resume at the usage limit`**
   - 7.1-7.3: `ChatSink.progressed`, `SteerTrack.last_answered`, wait-then-setup in `run_attempt`, `held_turn`,
     recovery;
   - the advisor (6.7);
   - chat tests.
6. **`engine: backlogs start no items during a usage hold`**
   - 6.6 (`Env.usage_held` from `blocks_new_work`, the watch and `sleep_until` branches);
   - backlog tests, including lapse with no waiters.
7. **`server: usage hold routes, MCP tool and overseer notices`**
   - 8.1 (after checking the `PUT` row against the handler), 8.2, 7.4;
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
   - `AGENTS.md` ("where things live": `usage_hold.rs`, `runtime/usage_limit.rs`, `util/time.rs`; the layering lines
     for `usage_hold` and the advisor);
   - this design's status, with "as built" notes.

## 13. Open questions

1. **The CLI's exact output.** The design accepts every signal in 2.1. Step 1 records what the installed CLI really emits,
   if a limited session can be observed, or takes the sample text from the request. If a format differs, only the
   fixture table and the lead-in list change.
2. **Role for the controls.** The request says "operator/prime role". The design uses the prime role (default admin) for
   "Resume now" and "Pause until", matching project pause; the review accepted it. Operators would be a one-line change
   in `usage_api.rs` and three rows.
3. **Should Prime or the overseer be able to set or clear holds** (an MCP `pause_agents_until`)? Not in this design: read
   only, as asked.
