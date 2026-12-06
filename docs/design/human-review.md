# Human review: a review step in pipelines, policies, and reviewing in VS Code

Status: implemented (steps 1-9 of section 11). Based on `main` at c5f587a.

**As built**, where it differs from the text below:

- **feature → dev-loop policy.** `feature` doesn't wire `human_review` into `dev` (8.3): older project copies of dev-loop don't declare that input, and wiring it would make the built-in `feature` invalid in those projects. Instead, a review step with no policy input of its own inherits the nearest ancestor run's `human_review` argument (source `input`). `design` is still wired, through `design_policy`.
- **Policy sources.** `PolicySource` has an `input` kind next to `run`, `backlog`, `project` and `default`; a waiver from `input` sets the run family, like `run`.
- **`ReviewPolicyHooks`** has a third method, `merges(project, backlog_item)`, for the "Approve (merges)" label.
- **Question link.** The run page link in the review question is the UI's hash route `#/runs/<run>?review=R3` (5.2 shows `<ui>/projects/<p>/runs/<run>`).
- **Dismissed questions** add a comment without a path (a comment on the review as a whole).
- **Output values** are plain wires (`human_review: human.decision`); a skipped value reads as `null`, so no `{from, required}` form is needed.
- **UI.** The backlog view has no per-item "no human review step" warning (it would need a run fetch per item); the run view shows it. **VS Code.** "Approve (merges)" is a separate command (menu titles are static); a design review is local only when its checkout already carries the marker (only change reviews write it), otherwise it opens the read-only snapshot.

Scope:

- `forge-pipeline`: a new node kind, and an `any` option;
- `forge-engine`: a reviews store, the review step, parked runs, policies, the built-in pipelines and the backlog;
- `forge-server`: REST, SSE and MCP;
- `ui/`;
- `extensions/vscode/`;
- the docs.

This item's backlog title also names a "shared pipeline library" and "per-project build/test settings". This request doesn't ask for them, and they are not designed here (section 12).

## 1. Problem

Today a dev-loop run is done once the reviewer agent approves and build and tests are green. A backlog item then merges. No human looks at the change unless they go looking for it.

We want an optional **human review** step after the automatic gates:

- the change waits for a person;
- the person reviews it where they read code, which is VS Code;
- they can comment on lines, request changes (the comments go back to the coder), approve, or approve and stop asking;
- without VS Code, the same request is an ordinary Forge question;
- policies on three levels (run, backlog, project) decide when a review is required.

The feature pipeline's design approval is broken, and it should use the same mechanism. Its `approve` agent node (haiku) makes a blocking `ask_human` call, which fails in two ways:

- **Timeout.** The MCP tool timeout is 24 h (`docs/ask-human.md`). When the call is cut off, the agent returns `approved: false`, and the feature run ends as "not approved".
- **Requests that the agent can't carry out.** If the human answers "change X first", the small agent can't change anything. It also returns `approved: false`, so the human's request ends the run as rejected.

## 2. What exists and constrains the design

| fact | where | consequence |
|---|---|---|
| Node kinds are `task`, `agent`, `if`, `any` and `pipeline`. Only an agent that calls `ask_human` can wait for a person. | `forge-pipeline/src/spec.rs` `NodeKind`, `NodeImplRef`; `graph.rs` `NodeImpl` | A native node kind takes the agent out of the gate, and with it both feature bugs. |
| **Runs don't survive a restart.** `load_existing_runs` marks every `Running` run as failed ("interrupted"). | `engine/mod.rs` `load_existing_runs`; `docs/design/backlog.md` §2 | A review can wait for days, and self-deploys restart Forge several times a day. A run that waits for a review must survive a restart. |
| `deploy_forge` refuses while any run is `Running`. | `forge-server/src/deploy.rs` (the `active` filter, l.167) | A run that waits for a person must not block deploys. |
| The scheduler state is plain data: per node `activations`, `firings`, `consumed`, `consumed_stamp`, `last_skip`, `out_skipped`, and the values with `stamp`/`seq`. `Sched::build` recomputes the structure (`upstream`, `ancestors`, `order`) from the persisted `Run.spec`. Only `run_cancel` (a token) and `rn` (rebuilt) are not data. | `engine/sched.rs` `Sched`, `NodeRt`, `Val` | A narrow "parked run" checkpoint is feasible. It is written only while nothing but human waits is live, so no agent session or process has to be resumed. |
| Sub-pipeline nodes follow their child run through the registry and `GlobalEvent`s, with a 30 s reconciliation. The child is recorded in `Execution.subrun`. | `engine/subpipeline.rs` `ChildRuns`, `RECONCILE_EVERY`; `model.rs` `Execution.subrun` | A resumed parent can re-attach to a resumed child by run id. |
| Worker sessions are kept in the project per (worker, worktree), so after a restart the coder resumes with its context. | `projects.rs` (`interrupt_worker_turn`) | A request for changes after a restart reaches a coder that remembers the task. |
| Questions are durable (`questions.jsonl`) and have pre-hooks and observers. `RunQuestions` sets an execution's `awaiting_human` from the number of open *blocking* questions. This happens in the pre-hook and again in `on_question_changed`, for every non-Prime question that carries `run_id`/`exec_id`. Knowledge approvals already link a question to their own record and apply the answer in an observer. Answering needs `Need::Prime` (default role admin). | `questions.rs`; `run_questions.rs` `install`, `on_question_changed`, `set_awaiting`; `engine/approval.rs`; `forge-server/src/questions_api.rs` | The review step's question must be kept out of that flag logic (section 5.2). Otherwise answering, dismissing or asking it resets the step's `awaiting_human`. |
| `if` skips its declared outputs when its primary is falsy. Any other missing output becomes `null`, not skipped. | `engine/sched.rs` `complete`, `is_negative` | The review step needs the same branch skipping for its `approved`/`feedback`/`given_up` outputs. |
| An `any` node counts every firing toward `max_activations`. When an arrival can't fire, `exhausted` is emitted if it is wired. | `engine/sched.rs` (`firings`, `exhausted_wired`) | Human feedback rounds would use up the agent budget. They get their own budget (section 4.2). |
| The backlog's `plan` is pure. It counts every item whose status `occupies_checkout()` (`Running`, `Merging`) toward `max_concurrency` and its lane. Items start as ordinary runs with `origin: backlog` and `label: <backlog>/<item>`. A merge follows a successful run (`merge: ask/on_success/never`). On restart, in-flight items are re-read from the registry. | `backlog/sched.rs` `plan` (l.110-170); `backlog/model.rs` `occupies_checkout`; `backlog/driver.rs` `start_work` (l.479), `success_when` (l.614) | The planner needs an item field to see that a run waits for review (section 8.4). `merge: ask` must not ask a second time. |
| The VS Code extension has a REST client and an SSE client with reconnect, on `/api/projects/{id}/chat/events`; it ignores `question` events. It keeps the token in SecretStorage, maps workspace folders to projects and uses the git extension API. It shows no diffs and doesn't use the comments API. Its engine is `^1.90`, and `vscode.changes` exists since 1.86. Pure modules must not import `vscode`. | `extensions/vscode/src/{api,sse,mapping,git,extension}.ts`, `package.json` | Reviews come through the stream it already follows, plus a poll for other projects. The new logic lives in a pure module that `node:test` can cover. |
| No route returns a worktree's diff or a file at its base. `WorktreeInfo.base` is a branch name. | `projects_api.rs` l.898-900; `worktrees/mod.rs` | New read routes, scoped to a review rather than a general worktree diff API. |
| Projects may keep their own copies of built-in pipelines, which override the built-ins. | `library.rs` | A project's own `dev-loop` copy has no review step until its owner adds one. The UI says so (section 8.3). |

## 3. Options and decision

**Where the wait happens.** Two options:

- **(A)** A `human_review` node runs inside the pipeline. A run that is only waiting for it is **parked** and survives restarts.
- **(B)** The run ends. A durable review object outside the run gates it, and "request changes" starts a follow-up run.

| | (A) node in the pipeline, parked runs | (B) review outside the run, follow-up runs |
|---|---|---|
| Semantics | Ordinary dataflow. "Request changes" loops into the same `work` node as reviewer and test feedback. Design approval sits inside design-loop and loops to the designer. | Every pipeline must be written for re-entry ("start from the review's feedback", "skip the design, it was approved"). Feature → dev-loop nesting needs inputs threaded through both levels. |
| "Run counts as done" | Yes: the run runs until the human decides. `outputs.done`, backlog `success_when`, merge and Prime's `[forge]` report work unchanged. | A succeeded run that is not done. The backlog, reports and UI all need a second "really done" state. |
| Restart / deploy | Needs a scheduler checkpoint while parked (section 6), and a deploy guard that ignores parked runs. | Free: nothing is running. |
| Run family | One run (plus its sub-runs). | A chain of runs linked by `continues`, which the backlog has to follow. |
| Cost | A new node kind (small) and a checkpoint (≈300 lines plus tests). | A continuation mechanism, re-entry inputs in three pipelines, and backlog chain-following. |

**Chosen: (A).**

- The pipeline stays the single description of the flow.
- Nothing downstream (backlog, reports, merge) needs a new notion of "done".
- The restart problem is solved narrowly. A run is checkpointed only while **every live execution is a human wait**: a review step, or a sub-pipeline node whose child is parked. So no agent session, process or task output ever has to be resumed. Resuming those is what made general resumable runs "a large change of its own" in `docs/design/backlog.md`.

**How the gate is built.** Rejected: keep an agent and fix its prompt and timeout. Both bugs come from an LLM sitting between the human and the outcome. A native node maps the human's choice to outputs with no interpretation and no timeout.

## 4. Pipeline language

### 4.1 The `human_review` node kind

```yaml
human:
  display_name: "human review"
  human_review:
    subject: change                 # change (the run's workspace/worktree vs its base) | document
    title: "{{ inputs.task }}"      # template; first line shown in notifications (≤ 200 chars)
    summary: "{{ inputs.summary }}" # template; Markdown shown with the request (≤ 20 000 chars)
    document: ""                    # subject: document: path of the doc in the workspace (template)
    content: ""                     # subject: document without a file: the text under review (template)
  inputs:
    enabled: checks_ok.primary
    policy: { from: pipeline.human_review, required: false, default: "" }
    task: pipeline.task
    summary: code.result
```

- **Kind.**
  - The new kind is `NodeKind::HumanReview` (`human_review` in YAML and in views), with `NodeImpl::HumanReview(HumanReviewImpl)` and `NodeImplRef`/`ImplRef::HumanReview`.
  - `COMPONENT_KEYS` gains `human_review`, so a single-node component can be one.
- **Reserved input.** `policy` is a string; `""` means inherit. All other inputs feed only the templates.
- **Built-in outputs:**

| output | type | present when |
|---|---|---|
| `approved` | boolean `true` | approved, approved going forward, or skipped by policy; **skipped** otherwise |
| `feedback` | string | changes were requested; **skipped** otherwise. Formatted for an agent (5.5). |
| `given_up` | boolean `true` | the human chose "give up" (only offered when the feedback budget is used up, 5.3); **skipped** otherwise |
| `decision` | string | always: `approved` \| `approved_forward` \| `changes_requested` \| `given_up` \| `skipped` |
| `comments` | string | always: the reviewer's message plus the line comments (may be empty) |
| `review_id` | string | always: `R<n>`, or empty when skipped |
| `enabled` | boolean | as for every kind |

- **Branch skipping.** `sched.complete` treats an absent `approved`/`feedback`/`given_up` like the declared outputs of a negative `if`: skipped, not `null`. So `feedback` can be wired straight into an `any` loop, and `approved` can gate what follows.
- **Validation** (`validate.rs`):
  - `retries` and `timeout_secs` are rejected on this kind. A review never times out, which fixes the timeout bug by construction.
  - `subject: document` needs `document` or `content`.
  - The node can't declare `outputs` (only the built-ins).
- **View** (`view.rs`, `ui/src/graph/layout.ts`): an own node shape with a "person" glyph, so the graph shows where a human gate is.

### 4.2 `any`: rounds that don't use the agent budget

```yaml
work:
  any: { max_activations: 8, exempt: [human], max_exempt: 20 }
```

- **`exempt`:** input names of the `any` node (here: the human's feedback). An exempt firing **starts a fresh agent budget**:
  - `max_activations` caps the non-exempt firings *since the last exempt firing* (or since the start).
  - `max_exempt` (default 20 when `exempt` is set) caps the exempt firings over the whole run, so a human loop can't go on forever.
  - `count` still goes up on every firing, so prompts show the true round number.
- **Why reset, not just skip counting:** the rounds after a human request for changes come from reviewer, build and test feedback, which are not exempt. If they kept counting against a budget the agents had already spent, a request for changes made late could exhaust the loop one reviewer round later. The run would fail, although `feedback_open` had told the human the loop could take it. With the reset, every human round comes with a full agent budget.
- **Bound:** a loop fires at most about (`max_exempt` + 1) × `max_activations` times, and every human round in it needs a person to act.
- **`NodeRt`** gets two counters, both part of the checkpoint (section 6):
  - `rounds_since_exempt: u32`: up on a non-exempt firing, back to 0 on an exempt one;
  - `exempt_firings: u32`.

  Without `exempt`, `rounds_since_exempt` equals `firings`, so the behaviour is unchanged.
- **When an arrival can't fire:** `exhausted` fires if the arrival is on a non-exempt input and `rounds_since_exempt ≥ max_activations`, or on an exempt input and `exempt_firings ≥ max_exempt`.
- **Validation:** every name in `exempt` must be an input of the node, and `max_exempt ≥ 1`.
- **Feedback budget:** the review step learns whether an exempt firing is still possible when it opens (5.3), so a human can't send feedback into a loop that can't take it.

## 5. Engine

### 5.1 Reviews store (`crates/forge-engine/src/reviews/`)

The reviews store is a store at the same level as `questions`. For layering it imports only `types`, `util`, `git`, `projects` and `questions`, never `engine`, `chat` or `backlog`. It gets a row in `tests/layering.rs`.

```rust
// reviews/model.rs
pub struct Review {
    pub id: String,                 // "R<n>" per scope (like questions)
    pub project: Option<String>,
    pub run_id: String,             // the run whose node asks
    pub exec_id: String,            // e.g. "human#2"
    pub root_run: String,           // top-most ancestor (the "run family")
    pub backlog_item: Option<String>, // "<backlog>/<item>" when the family came from a backlog
    pub round: u32,                 // 1 + earlier reviews of the same (root_run, run_id, node)
    pub title: String,
    pub summary: String,
    pub subject: Subject,
    pub policy: ResolvedPolicy,     // what required it (section 7), shown to the reviewer
    pub feedback_open: bool,        // the loop can take another round of feedback (5.3)
    pub merges: bool,               // approving lets a backlog item merge (8.4): label "Approve (merges)"
    pub status: ReviewStatus,       // Open | Approved | ApprovedForward | ChangesRequested | GivenUp | Cancelled
    pub comments: Vec<ReviewComment>,
    pub message: Option<String>,    // the reviewer's overall message with the decision
    pub converted: Option<String>,  // "tree_changed" when an approval became a request for changes
    pub question: Option<String>,   // the linked Forge question id
    pub decided_by: Option<String>, pub decided_via: Option<String>, // "vscode" | "web" | "question"
    pub created_at: DateTime<Utc>, pub decided_at: Option<DateTime<Utc>>,
}
pub enum Subject {
    Change { workspace: String, worktree: Option<String>, branch: Option<String>,
             base_commit: String, tree: String },
    Document { workspace: String, path: Option<String>, snapshot: String }, // snapshot file, see below
}
pub struct ReviewComment {
    pub id: String, pub path: String, pub line: u32,        // 1-based line
    pub side: Side,                                          // Head (default) | Base
    pub body: String, pub author: String, pub created_at: DateTime<Utc>,
    pub round: u32,                                          // earlier rounds are shown as outdated
}
```

- **Storage.**
  - `<project>/reviews.jsonl` holds a project's reviews. It is append-only, the last line per id wins, and it uses the same scheme and locking as `questions.rs`.
  - Runs without a project use `runs/<run>/reviews.jsonl`.
  - Document snapshots go to `<project>/reviews/R<n>.md` (≤ 1 MB). A diff between rounds stays possible even after the file changes.
- **Lookup by step.** `find_for_exec(scope, run_id, exec_id) -> Option<Review>` returns the latest review of a step in any status (5.3).
- **Observers.** As for questions (`add_observer`). The engine (the review step) and the chat stream (SSE) subscribe.
- **Instance id.** `<data>/instance_id` is a random id written on first start. `Engine::instance_id()` returns it. It is used by the local-checkout check (9.5).
- **Change subject**, captured when the review opens (`reviews/git.rs`, all through `git.rs`):
  - **`base_commit`.** For a worktree run it is `git merge-base HEAD <worktree base branch>`. For a run in the main workspace it is `Run.base_commit`: the `HEAD` recorded when the run started (5.4). A coder commit therefore never empties the diff.
  - **`branch`** is the checkout's branch, if it has one.
  - **`tree`** is a fingerprint of the working tree. The step copies the checkout's real index (`git rev-parse --git-path index`) to a temporary file in the run folder. It sets `GIT_INDEX_FILE` to that copy and runs `git add -A`, which re-hashes only the files that changed, then `git write-tree`. The real index is never touched, and the copy is deleted afterwards.
  - **Marking the checkout.** The step writes the instance id into the plain file `forge-instance` in the checkout's own git directory, found with `git rev-parse --git-dir`. For a linked worktree that is `.git/worktrees/<name>/`; for the main workspace it is `.git/`.
    - The file is never committed and never part of any git config. The config of the main checkout is shared with all its worktrees and is usually the user's own repo.
    - **For main-workspace runs, Forge writes this one file into the user's `.git` directory.** The README and `docs/worktrees.md` say so.
    - The extension reads the file directly, without git (9.5).
- **Read helpers** (used by REST):
  - **`files(review)`.** It runs `git diff --name-status -M <base_commit>` and adds untracked files (`ls-files --others --exclude-standard`). Each entry has `path`, `old_path?`, `status A|M|D|R`, `binary`, `additions`, `deletions` and `symlink`.
  - **`content(review, path, side)`.** The path must be in `files()`.
    - Base side: `git show <base_commit>:<path>`. A symlink there is a blob holding its link text, so it is returned as is.
    - Head side: `symlink_metadata` first. A symlink (or Windows reparse point) returns its **link text**, never the file it points to.
    - Any other file has its path canonicalized and must stay under the canonical workspace or worktree root, otherwise 403.
    - Limit: 2 MB. Binary files are refused (415).
  - **`patch(review)`.** `git diff <base_commit>`, plus untracked files as additions (symlinks as link text), capped at 5 MB.

### 5.2 The review step's question

When the review needs a question (5.3), the step asks one through `RunQuestions`.

- **Asker.** The question uses a new asker kind, `AskerKind::Review`, carrying `run_id`/`exec_id`. Its label is `review R3 (run …)`.
- **Kept out of `RunQuestions`' flag and answer logic.** In `run_questions.rs`, questions from a review step return early, the same way Prime's do:
  - in the `install` pre-hook (no `set_awaiting`);
  - in `on_question_changed` (no `set_awaiting`, no answer delivery). The `emit_question` event still fires.
  - `asker_live` treats a review question as live while its review is `Open`. So after a restart, before the run resumes, it isn't flagged `asker_gone`.

  **The review step alone owns its execution's `awaiting_human` and its `WaitKind::Human` time.**
- **Fields:**
  - `direct: true`: never triaged by the overseer, because a human gate is for a human.
  - `wait: false`.
  - `question`: `Human review R3: <title>`.
  - `context`: the summary; the files list (≤ 50 lines); the policy source; and the links `<ui>/projects/<p>/runs/<run>?review=R3` and `vscode://…` (9.6).
  - `options`:
    - `Approve`, or `Approve (merges)` when `merges`;
    - `Approve — no more reviews for <scope label>`, only when the policy is `until_waived` (section 7);
    - `Request changes`, only when `feedback_open`;
    - `Give up`, only when `!feedback_open`.
  - `allow_free_text: true`. The free text is the message, or the requested changes.

### 5.3 The review step (`engine/review.rs`)

`run_impl` gets `NodeImpl::HumanReview(r) => run_human_review(&ctx, &exec_id, &rn, r, scope, cancel)`. The step does this:

1. **Existing review.** The step looks up `find_for_exec(run_id, exec_id)`, in any status:
   - `Approved`, `ApprovedForward`, `ChangesRequested` or `GivenUp`: the decision was made while the run had no driver (before it resumed, or between parking and resume). The step **finishes with that decision** at once: go to step 7.
   - `Open`: reuse it (resume case). Go to step 5.
   - `Cancelled`, or none: continue.
2. **Policy.** Resolve the policy (section 7). If it is `never`, succeed at once with `{approved: true, decision: "skipped", comments: "", review_id: ""}` and log "human review skipped: <source>".
3. **Feedback budget.** `drive_run` passes the step a `FeedbackRoom`, computed by the scheduler when the step begins. It looks at the `any` nodes that consume this step's `feedback` and checks whether each of them can still fire from that input: `exempt_firings < max_exempt` when the input is exempt, and `rounds_since_exempt < max_activations` when it isn't. `feedback_open` is true if all of them can, or if `feedback` isn't wired at all. When `!feedback_open`, the review tells the human: "the change-request budget of this loop (N rounds) is used up: approve as is, or give up".
4. **Create.** The step renders the templates, captures the subject, sets `merges` (8.4), appends the review, and asks the question (5.2).
5. **Wait.** If the question is missing (crash between the two writes), it is asked now. The step sets `awaiting_human = true` with `human_since`. It pokes the run's park check (section 6). Then it waits until the review leaves `Open` (an observer feeds a `watch` channel), or until `cancel`.
6. **Cancel.** If the node or the run is cancelled, the review becomes `Cancelled` and the question is cancelled.
7. **Finish.**
   - The decision is mapped to the outputs of 4.1.
   - The step clears `awaiting_human` and adds the `Human` wait time.
   - It cancels the linked question if that is still open, with the note "decided in VS Code / on the run page".

**Deciding a review.** `Engine::decide_review(scope, id, Decision, actor, via)` is the single entry point. REST, the question observer and the extension all end up here. The **store is the source of truth**, so a decision is accepted whether or not the run's driver is running: before resume, or while parked. The step picks it up in step 1 or step 5.

- **Status.** Only `Open` reviews can be decided; otherwise 409.
- **Allowed decisions.** `RequestChanges` only when `feedback_open`, `GiveUp` only when `!feedback_open` (otherwise 409). `ApproveForward` only when the policy is `until_waived`.
- **Tree check.** `Approve`/`ApproveForward` on a change subject first re-fingerprints the tree. If the fingerprint differs from `tree` (the human edited the checkout during the review), the decision becomes `ChangesRequested`:
  - `converted = "tree_changed"`;
  - the message is "Files changed during the review (edited by <actor>); re-run the review, build and tests".
  - The response says so. Nothing untested is ever approved.
  - Exception: when `!feedback_open`, the approval is refused with 409 `tree_changed_no_budget` and the hint "revert your edits or give up".
- **Waiver.** `ApproveForward` applies the waiver (section 7) before the step is released, so the next step of the same family already resolves to `never`.
- **Question observer** (a `reviews` observer on the question store, not `RunQuestions`):
  - The answer maps `Approve`/`Approve (merges)` → approve, `Approve — no more…` → approve forward, and `Give up` → give up.
  - `Request changes`, or an answer with only free text, → request changes, with the text as the message.
  - **Dismissing the question doesn't decide the review.** The dismissal hides the question; the review stays open in VS Code and on the run page, and the explanation is added as a comment. Neither "I'll look later" nor "the agent can't do it" ever becomes a rejection.

### 5.4 Run model additions (`model.rs`)

- `Execution.review: Option<String>`: the review id, for the run view.
- `Run.parked: Option<Checkpoint>` (section 6). `RunSummary.parked: bool` is derived from it.
- `Run.review_policy: Option<ReviewPolicy>`: the family override (section 7). It only means something on a root run.
- `Run.backlog_item: Option<String>`. The backlog driver sets it in `start_work`, instead of anyone parsing the label, and child runs inherit it. `StartRunRequest` gains the same field. It is engine-internal: REST never accepts it.
- `Run.base_commit: Option<String>`: `HEAD` of the run's checkout at start (`start_run`, when the workspace is a git repository). Child runs inherit the parent's.

### 5.5 What the coder gets

`feedback` is formatted for an agent:

```
Human review R3 (round 2) requested changes. Address every point; reply to each in your summary.
Message: <the reviewer's message>
Line comments:
- crates/x/src/a.rs:42: <comment>
  > <the line at that position, from the head side>
- docs/y.md:7: <comment>
```

## 6. Parked runs: surviving restarts

**Definition.** A run is *parked* when all of these hold:

- the joinset is not empty;
- every running node is either a `human_review` execution in its wait (step 5), an agent node waiting for the Claude usage hold (`usage_wait`, docs/design/usage-limits.md section 6.4), or a `pipeline` node whose child run is parked;
- no step is ready.

`RunCtx` gets a `park_check: Notify`. The review step pokes it when it starts waiting, and the sub-pipeline mirror pokes it when its child's `parked` changes. `drive_run`'s `select!` also waits on it, then re-evaluates the condition.

**Checkpoint.** On entering the parked state, `Run.parked = Some(Checkpoint)` is written through the normal persister, and a `GlobalEvent::Run` (with `summary.parked = true`) is emitted:

```rust
pub struct Checkpoint {
    pub at: DateTime<Utc>,
    pub seq: u64,
    pub vals: Vec<(String, String, Option<Value>, Stamp, u64)>,  // (node, output, value, stamp, seq)
    pub nodes: IndexMap<String, NodeCheckpoint>,               // per node: activations, firings, exempt_firings, rounds_since_exempt,
                                                               // consumed, consumed_stamp, last_skip, out_skipped,
                                                               // running, run_stamp, run_exec
}
```

- **Where.** `Sched::checkpoint()` and `Sched::restore(build, cp)` live in `engine/sched.rs`.
- **Leaving the state.** Before anything starts, `parked` is cleared (written as `None`) and the run event is emitted again.
- **Other runs.** A run that is not parked behaves exactly as today.

**Restart** (`load_existing_runs`):

- **Parked runs.** A `Running` run with `parked: Some(_)` is **not** failed. Its waiting executions stay `Running`/`awaiting_human`.
- **Resume.** `resume_parked_runs()` is called once from `forge-app` startup, after the backlog managers are loaded. For each parked run it calls `Sched::build(spec, arguments)` and then `restore(cp)`. Every node marked `running` is re-spawned with its persisted id and inputs, through a `resume_exec` variant of `exec_node` that keeps `started_at` and the attempt:
  - a `human_review` step runs 5.3 from step 1, so a decision made before the resume is picked up and never re-opened;
  - a `pipeline` node re-attaches to the child run id in its `Execution.subrun` instead of starting a new child.
- **Other runs.** Every other `Running` run is failed as today.
- **Cleanup of open reviews.** After all runs are loaded, an `Open` review is set to `Cancelled` ("run interrupted") only if its run is missing from the registry, or is not `Running` (it was failed or finished). Reviews of parked runs that are loaded but not yet resumed are never touched. Their questions stay open.

**Deploy guard.** `deploy.rs` counts only runs that are `Running && !parked` as active. The refusal text and Prime's notice list the parked runs separately: "N runs wait for a human review or the usage limit; they survive the restart".

**Pause and cancel.** Pausing a parked run changes nothing. Cancelling it cancels the review (5.3 step 6).

## 7. Policies

```rust
pub enum ReviewPolicy { Always, UntilWaived, Never }   // wire: "always" | "until_waived" | "never"
pub struct ResolvedPolicy { pub policy: ReviewPolicy, pub source: PolicySource }
pub enum PolicySource { Run, Backlog(String), Project, Default }
```

**The three values:**

- **`always`:** every review step asks. There is no "going forward" option, for teams that need sign-off on everything.
- **`until_waived`:** asks, and offers "Approve — no more reviews for <scope>". Choosing it sets the source scope to `never`.
- **`never`:** the step is skipped.

**Where it is set.** The most specific level that is set wins:

1. **Run family:** `Run.review_policy` of the root run. It is set by "approve going forward" when the source was the run, by the user in the run view, or by Prime (`set_review_policy`).
2. **Run input:** the step's `policy` input, wired to the pipeline input `human_review` (`""` means inherit). Parents pass theirs to their children (feature → design-loop and dev-loop).
3. **Backlog:** `BacklogSettings.human_review: Option<ReviewPolicy>`, when the family has a `backlog_item`. A backlog item can override it for itself through its pipeline arguments (level 2).
4. **Project:** `Project.human_review: Option<ReviewPolicy>`, set through `ProjectPatch`.
5. **Default:** `never`. The step is optional: nothing changes for anyone who doesn't opt in.

**When it is resolved.** When the step activates, not when the run starts. A waiver given on backlog item 1 therefore also covers item 2, which is already running with an inherited policy.

**Engine layering.** The engine must not import `backlog`, so it gets the backlog's setting through a hook. The backlog manager implements the hook and installs it at wiring time (`Engine::set_review_policy_hooks`, like the question triage gate):

```rust
pub trait ReviewPolicyHooks: Send + Sync {
    fn backlog_policy(&self, project: &str, backlog: &str) -> Option<ReviewPolicy>;
    fn waive_backlog(&self, project: &str, backlog: &str, actor: &str) -> Result<(), String>;
}
```

**Waiver scope.** "Approve — no more reviews for …" waives the level the `until_waived` policy came from:

| source of `until_waived` | label | effect |
|---|---|---|
| run / run family | "this run" | root `Run.review_policy = never`. Approving a feature's design going forward also skips its code review. |
| backlog | "backlog `<id>`" | `BacklogSettings.human_review = never` (a backlog settings change, with event and `rev`) |
| project | "project `<name>`" | `Project.human_review = never` |

The waiver is logged on the run and emitted as the event `review.waived` (`scope, id, by`).

## 8. Built-in pipelines and the backlog

### 8.1 dev-loop

New input: `human_review` (string, default `""`; the description lists the values). The nodes that change:

```yaml
  work:
    any: { max_activations: 8, exempt: [human], max_exempt: 20 }
    inputs:
      start: pipeline.task
      review: needs_fix.comments
      build: build_red.report
      tests: tests_red.report
      human: human.feedback
  checks_ok:                         # was `done`
    display_name: "approved + green?"
    if: { shell: bash, script: echo true > "$FORGE_OUTPUT_PRIMARY" }
    inputs: { approved: needs_fix.negative, green: tests_red.negative }
    outputs: [{ name: primary, type: boolean }]
  human:
    display_name: "human review"
    human_review:
      subject: change
      title: "{{ inputs.task }}"
      summary: |
        Coder: {{ inputs.coder }}

        Reviewer agent: {{ inputs.reviewer }}
    inputs:
      enabled: checks_ok.primary
      policy: { from: pipeline.human_review, required: false, default: "" }
      task: pipeline.task
      coder: code.result
      reviewer: review.comments
  done:
    display_name: "done?"
    if: { shell: bash, script: echo true > "$FORGE_OUTPUT_PRIMARY" }
    inputs: { ok: human.approved }
    outputs: [{ name: primary, type: boolean }]
output_values:
  done: done.primary
  human_review: human.decision
  # rounds, review, build, tests unchanged
```

- **Coder prompt.** It learns the `human` source: "feedback from a person who reviewed the change: address every point".
- **After a request for changes**, the reviewer agent, build and tests run again before the next human round. The person never sees an unverified change.
- **When the human gives up** (only offered when the budget is used up), `done` is not reached and `outputs.done` is `null`, as for an exhausted loop today. This is an explicit human choice; the backlog's failure policy applies.

### 8.2 design-loop

New input: `human_review` (`""`). New outputs: `human_review` and `human_comments`. `approved` gets an explicit wiring.

```yaml
  round:
    any: { max_activations: 6, exempt: [human], max_exempt: 20 }   # was 4
    inputs:
      start: pipeline.request
      feedback: revise.result
      human: human.feedback
  draft:     # prompt: `human` source = "the human reviewer asked for changes: revise the design to address them"
    inputs: { round: round.count, source: round.source, request: pipeline.request, feedback: round.value, doc_path: pipeline.doc_path }
  human:
    display_name: "human review"
    human_review:
      subject: document
      document: "{{ inputs.doc_path }}"
      content: "{{ inputs.design }}"         # used when doc_path is empty
      title: "Design: {{ inputs.request }}"
      summary: "Design reviewer: {{ inputs.comments }}"
    inputs:
      enabled: ok.primary
      policy: { from: pipeline.human_review, required: false, default: "" }
      doc_path: pipeline.doc_path
      design: draft.result
      request: pipeline.request
      comments: review.comments
  verdict:                                   # how the loop ended, exactly once
    any: { max_activations: 1 }
    inputs: { yes: human.approved, gave_up: human.given_up, exhausted: round.exhausted }
  final:                                     # always writes a boolean
    display_name: "design approved?"
    task:
      shell: bash
      env: { SRC: "{{ inputs.source }}" }
      script: 'if [ "$SRC" = "yes" ]; then echo true; else echo false; fi > "$FORGE_OUTPUT_APPROVED"'
    inputs: { source: verdict.source }
    outputs: [{ name: approved, type: boolean }]
  page_gate:
    inputs: { make: pipeline.make_page, after: human.approved }   # was ok.primary
output_values:
  design: draft.result
  approved: final.approved
  human_review: { from: human.decision, required: false }
  human_comments: { from: human.comments, required: false }
  review: review.comments
  rounds: round.count
  page: page.result
```

**How the loop ends, and what `approved` is:**

| how the loop ends | `verdict.source` | `approved` |
|---|---|---|
| reviewer approves, policy `never` (step skipped) | `yes` | `true` |
| reviewer approves, human approves (or approves forward) | `yes` | `true` |
| reviewer approves, human requests changes | — (loops: `round` fires via `human`, exempt, with a fresh agent budget of 6) | — |
| reviewer approves, budget used up, human gives up | `gave_up` | `false` |
| reviewer never approves within 6 agent rounds | `exhausted` | `false` |

**`revise` runs in the last round too.** `round.exhausted` fires only when an arrival can't fire, that is, when `revise.result` reaches `round` after the limit. So in the last allowed round the reviewer rejects, `revise` still runs (one agent call whose acknowledgement is otherwise unused), and its result produces `exhausted`. Gating `revise` on the remaining budget would remove that arrival. `exhausted` would then never fire, `verdict` would wait until the run ends, and `approved` would be empty, which is exactly the gap this wiring closes. So it is kept on purpose.

`approved` is always a boolean once the loop has ended, so feature's `design_ok` gets `false` exactly where it does today. `round.exhausted` is wired, so exhaustion is reported rather than silent.

The design reviewer agent reviews every revision again before the human sees it.

### 8.3 feature

**Removed:** `approve`, `human_ok`, `need_human` and `go`. The fixes come by construction:

- an unanswered review keeps waiting and survives restarts;
- a request for changes goes back to the designer, never to a rejection;
- no agent sits in the gate.

```yaml
inputs:
  # request, doc_path, test_command unchanged
  - { name: human_review, type: string, default: "", description: "always | until_waived | never; empty = inherit (backlog, project)" }
  - { name: approve_design, type: boolean, default: false, description: "Kept for compatibility: true = until_waived for the design review when human_review is empty" }
nodes:
  design_policy:
    display_name: "design review policy"
    task:
      shell: bash
      env: { P: "{{ inputs.p }}", A: "{{ inputs.a }}" }
      script: 'if [ -n "$P" ]; then printf %s "$P"; elif [ "$A" = "true" ]; then printf until_waived; fi > "$FORGE_OUTPUT_POLICY"'
    inputs: { p: pipeline.human_review, a: pipeline.approve_design }
    outputs: [{ name: policy, type: string, optional: true }]
  design:
    pipeline: design-loop
    inputs: { request: pipeline.request, doc_path: pipeline.doc_path, human_review: { from: design_policy.policy, required: false, default: "" } }
  design_ok:                  # unchanged: primary = design.approved (always a boolean now)
  compose:
    inputs:
      doc_path: pipeline.doc_path
      request: pipeline.request
      comments: { from: design.human_comments, required: false, default: "" }   # "approve, but note X"
      start: design_ok.primary
  dev:
    pipeline: dev-loop
    inputs:
      task: compose.task
      test_command: { from: pipeline.test_command, required: false }
      human_review: { from: pipeline.human_review, required: false, default: "" }
output_values:
  done: dev.done
  doc_path: pipeline.doc_path
  design_approved: design.approved
  human_approved: { from: design.human_review, required: false }   # was a boolean; now the decision text
  design_rounds: design.rounds
  dev_rounds: dev.rounds
  review: dev.review
```

- **`human_approved`.** In `outputs:` it becomes `type: string, optional: true`. Its description is "the human decision on the design (approved, approved_forward, skipped, …)". `prime_prompt.md` and the `subpipelines.md` example follow.
- **Approve going forward at the design review**, when the source is the run (an explicit `human_review` or `approve_design`), sets the family override. The code review of the same feature run is then skipped.
- **Projects' own copies** of `dev-loop` or `feature` don't get the step. Two places say so:
  - the run view's policy chip shows "no human review step in this pipeline" when the policy isn't `never` and the spec has no `human_review` node;
  - the backlog view shows the same warning per item.

### 8.4 Backlog

- **Run link.** `start_work` sets `backlog_item`.
- **The planner sees runs waiting for review.**
  - New field `Item.awaiting_review: Option<String>` (the review id), persisted with the backlog.
  - The driver sets it from `GlobalEvent::Run` (`summary.parked`, and the parked run's open review) and from the `review.requested`/`review.decided` events. It clears it when the run leaves the parked state, and re-plans on every change. After a restart it is recomputed from the registry.
  - `plan` (`backlog/sched.rs`) still puts these items in `occupied` (their checkout stays busy) and they still count toward `max_worktrees`. They **don't** count toward `running` (`max_concurrency`) or their lane. Two reviews waiting over a weekend don't stall the rest.
  - **Accepted consequence:** when a "request changes" resumes such an item, the backlog can briefly run more than `max_concurrency` items. The planner only holds back new starts until the count is back under the limit.
  - Status: the item stays `running`. The UI and the ledger show "waiting for review R3".
- **Merging after an approved review.**
  - `merges = true` when the family has a `backlog_item` and the item's merge policy is `ask` or `on_success`. The approve option then reads **"Approve (merges)"**.
  - With `merge: ask`, an item whose run (or sub-run) output `human_review` is `approved`/`approved_forward` merges **without the merge question**, so there is no "keep" or "abandon" choice. The human has approved this exact tree, and the fingerprint check guarantees it didn't change.
  - A merge conflict still follows the existing path (`auto_resolve_conflicts`, then a question).
  - With `merge: never`, the label is plain "Approve".
- **Restart.** Recovery (§5.3 of the backlog design) reads the inner run from the registry. A resumed parked run is `Running`, so the item is followed, not retried. Tested in section 10.

## 9. Server, UI, VS Code

### 9.1 REST (`crates/forge-server/src/reviews_api.rs`)

The review routes need `Need::Prime` on the project, as answering questions does. Every route gets a row in `tests/route_policy.rs`.

| route | purpose |
|---|---|
| `GET /api/reviews?status=open` | open reviews of every project the caller can review (the extension's poll) |
| `GET /api/projects/{id}/reviews?status=&run=` | list |
| `GET /api/projects/{id}/reviews/{rid}` | detail: subject (with `branch`, `base_commit`), files, comments, policy, `feedback_open`, `merges`, `local_path`, `forge_instance` |
| `GET /api/projects/{id}/reviews/{rid}/file?path=&side=base\|head` | content of one changed file (text ≤ 2 MB; symlinks as link text; 403 outside the root; 415 for binary) |
| `GET /api/projects/{id}/reviews/{rid}/diff` | unified patch (text) |
| `GET /api/projects/{id}/reviews/{rid}/document?round=` | the design-doc snapshot of a round |
| `POST /api/projects/{id}/reviews/{rid}/comments` | `{path, line, side?, body}` → comment (open reviews only) |
| `PATCH`/`DELETE /api/projects/{id}/reviews/{rid}/comments/{cid}` | edit or delete one's own comment (open reviews only) |
| `POST /api/projects/{id}/reviews/{rid}/decision` | `{decision: approve\|approve_forward\|request_changes\|give_up, message?}` → the review (with `converted?`) |
| `PUT /api/runs/{id}/review-policy` | `{policy: always\|until_waived\|never\|null}` on the root run (`Need::Operator`) |
| `GET /api/runs/{id}` | gains `review_policy: ResolvedPolicy` (computed) and `has_review_step` |

Project and backlog settings use their existing PATCH routes with the new `human_review` field. `docs/projects-api.md` documents all of this.

### 9.2 Events and SSE

- **Event bus** (`docs/events.md`):
  - `review.requested` and `review.decided` (`review, project, run, decision, by, via`);
  - `review.waived` (`scope, id, by`).
- **Chat stream** (`/api/projects/{id}/chat/events`):
  - a new `ChatEvent::Review { review }` on every change;
  - the `snapshot` gains `reviews` (the open ones);
  - both are subject to the same role check as `questions` (`projects_api.rs` l.770-784).

### 9.3 MCP (Prime)

- **New tool:** `set_review_policy { scope: run|backlog|project, id?, policy: always|until_waived|never|inherit }`. It covers "Prime can set it on request" and gets a row in `PRIME_TOOLS` in `tests/mcp_surfaces.rs`.
- **Existing tools.** `start_run`, `backlog_create`/`backlog_control` and `update_project` accept the field through their existing argument and settings objects. `prime_prompt.md` gets a short, project-agnostic paragraph.
- **No deciding.** Prime gets no tool to decide reviews: approving is a human act.
- **Other endpoints.** No change to the `/mcp-human` or overseer tool sets. The overseer never sees review questions (`direct`).

### 9.4 Web UI

- **Questions.** The review question shows in `QuestionDialog` like any other, with the run link in its context. The run view (`RunView.tsx`) understands `?review=R3`: it selects the node and opens its panel.
- **Run view header** (`SurfaceHeader` in `RunView.tsx`):
  - a chip reads "Human review: until waived · backlog main" (`review_policy`), or "no human review step in this pipeline";
  - while parked it adds "waiting for review R3";
  - a menu changes the run's policy (`PUT …/review-policy`).
- **Node panel.** A `human_review` execution shows the review: status, files list (from `/reviews/{rid}`), comments, and the decision buttons the review allows (Approve / Approve (merges), Approve going forward, Request changes, or Give up). This is the minimal form of the "later review view"; it has no inline diff.
- **Backlog view.**
  - The header chip shows the effective backlog policy.
  - Items waiting for review show "waiting for review R3".
  - `BacklogSettingsModal.tsx` gets a `human review` select (inherit from project / always / until waived / never).
- **Project settings.** A `human review` select.
- **New run.** `human_review` is an ordinary string input of the built-ins, rendered by `InputsForm`; its description lists the values. No enum widget (section 12).

### 9.5 VS Code extension

**New modules.**

- `src/review.ts` (pure, no `vscode`; tested with `node:test`):
  - the types and `reviewKey`;
  - `diffOpen(prev, next)`: which reviews are new in a poll result;
  - `placement(review, probe)`: local or remote (below);
  - the `vscode.changes` resource triples;
  - comment formatting, and mapping threads to `{path, line}`.
- `src/reviews.ts` (VS Code layer): `ReviewManager`.
- `api.ts` gains the review calls; `types.ts` gains `Review`.

**Learning about reviews.**

- For the mapped project: a `review` event, or the `reviews` field of the snapshot, on the chat stream the extension already follows. This is instant.
- For other projects: a poll of `GET /api/reviews?status=open` every 60 s while signed in. The setting `forge.reviews.poll` sets the interval in seconds; `0` turns it off.
- **Notification.** Each new open review shows one notification, "Forge: review R3 requested — <title>", with **Open review** and **Later**.
- **Status bar.** An item `$(eye) 2 reviews` opens a quick pick of the open reviews.
- **Setting.** `forge.reviews.notify` is `all`, `mapped` or `off`.

**Local or remote: the same checkout, not just the same path.**

Forge often runs as a service account (for example `forge`), and the human runs VS Code as their own account. The checkout then belongs to another user. Plain `git` refuses to work in it ("dubious ownership", `safe.directory`), and the human may not be allowed to write its files. The probe is built for that.

- **Gathering the probe** (in `git.ts`; the results go into the pure `placement`):
  - **Path:** does `local_path` exist?
  - **Marker:** the content of `<git dir>/forge-instance`, **read from the file system without git**. The git dir is `local_path/.git` when that is a directory. When it is a file (linked worktree), the git dir is its `gitdir:` line.
  - **Branch:** `git -c safe.directory=<local_path> -C <local_path> rev-parse --abbrev-ref HEAD`. Git honours `safe.directory` given on the command line, so a checkout owned by another account is readable.
  - **Merge-base:** `git -c safe.directory=<local_path> -C <local_path> merge-base HEAD <base_commit>`.
- **Local** only if all of these hold:
  - the path exists;
  - the marker equals the review's `forge_instance`;
  - the branch equals the review's `branch` (or HEAD is detached when the review has none);
  - the merge-base equals `base_commit`.
- **Remote otherwise.** That covers a missing or unreadable marker, a permission error, and any git error, including dubious ownership.
  - A remote Forge with the same folder layout, or a different clone in the same place, is never taken for the reviewed checkout. Only the Forge that captured the review wrote that marker.
  - When the probe failed for a reason other than "not this checkout" (permission, ownership, git missing), the output channel gets one line, e.g. "review R3 shown read-only: cannot read the checkout as this user (git: dubious ownership)".
- **Head side in local mode:** the real `file:` URI, as below. If the human's account can't write the file, VS Code opens it read-only in effect, and nothing else changes.
- **README.** The extension README describes the two-account setup:
  - reviews work in remote mode, without extra setup;
  - local mode needs read access to the checkout;
  - editing needs write access.

**Opening a change review.**

1. **The two sides.**
   - Base side: a read-only virtual document `forge-review:/<project>/<rid>/base/<path>`, served by a `TextDocumentContentProvider` from `/file?side=base`.
   - Head side, local: the real `file:` URI in the checkout. Edits are possible; the tree check in 5.3 turns an approval after edits into "request changes".
   - Head side, remote: `forge-review:/…/head/<path>`, read-only.
   - Added files have an empty base, deleted files an empty head. Symlinks show their link text.
2. **The diff.** `vscode.commands.executeCommand('vscode.changes', 'Review R3: <title>', triples)` opens the multi-file diff editor. If the command isn't there (checked with `getCommands`), a quick pick of the changed files opens `vscode.diff(base, head, 'path (R3)')`. Binary files are listed but not opened.
3. **The folder (local only).** The notification and the review's quick pick offer **Add worktree to workspace** (`updateWorkspaceFolders`) and **Open in new window** (`vscode.openFolder` with `forceNewWindow`).
   - This is offered, never done silently, and so differs from the brief's "opened or added automatically". Adding a first extra folder turns the window into a multi-root workspace and restarts every extension, the Forge extension included, in the middle of the review.
   - The extension README says this.
   - Once the folder is added, the git extension's SCM view shows the same changes natively.

**Opening a design review.**

- Round 1 opens the document snapshot (`/document?round=1`) read-only. A local checkout opens the real file instead.
- Round 2 and later open `vscode.diff(snapshot of round n-1, snapshot of round n)`, so the reviewer sees what changed after their feedback.

**Comments.**

- A `CommentController('forge-review', 'Forge review')`, with a `commentingRangeProvider` for every head-side document (and design snapshot) of an open review.
- A new thread POSTs a comment. Editing and deleting one's own comment use PATCH and DELETE.
- Existing comments load as threads. Those of earlier rounds are labelled "R3 round 1" and collapsed.
- Comments are stored only in Forge.

**Deciding.**

- **Commands:**
  - `forge.review.approve`, labelled "Approve (merges)" when `merges`;
  - `forge.review.approveForward`, only when offered;
  - `forge.review.requestChanges`, when `feedback_open`;
  - `forge.review.giveUp`, when `!feedback_open`;
  - `forge.review.open`.
- They are reachable from the editor title bar of the review's documents, the status-bar quick pick, and the comment thread's title.
- **Request changes** asks for an optional message (`showInputBox`); the line comments go with it.
- **Replies.**
  - `converted: tree_changed` shows "Your edits were sent back for review, build and tests".
  - A 409 `tree_changed_no_budget` shows the hint.
  - A 403 shows the API's message.

### 9.6 From a question to VS Code

- The question context carries `vscode://<publisher>.forge-vscode/review?project=<id>&review=R3`.
- The extension registers a `UriHandler` that opens the review. It works when the extension is installed and signed in to the same Forge; otherwise the link does nothing harmful.
- `<publisher>` comes from the extension's `package.json` at build time (a constant in `forge-server`), so prompt texts stay project-agnostic.

## 10. Tests

**forge-pipeline:**

- `human_review` parse and validate: rejects retries, timeouts and declared outputs; requires `document` or `content`.
- Its built-in outputs and view kind; a single-node component.
- `any` with `exempt`:
  - an exempt firing resets the non-exempt budget, and `count` still increases;
  - without `exempt` the behaviour is unchanged;
  - `max_exempt` stops the loop and fires `exhausted`;
  - unknown exempt names are rejected.

**Reviews store** (`reviews/tests.rs`):

- jsonl round-trip and last-wins; ids per scope; observers; `find_for_exec` in every status.
- `files`, `content` and `patch` on a local git repo with modified, added, deleted, renamed, untracked and binary files.
- The `content` allow-list.
- **Symlinks:** an untracked symlink pointing outside the worktree returns its link text, never the target's bytes; a path that resolves outside the root gets 403.
- The tree fingerprint changes on an edit, is stable otherwise, starts from a copy of the real index, and leaves the real index untouched.
- `base_commit` for a main-workspace run whose coder committed: the diff is still the change.

**Engine** (fake runtime, `crates/forge-engine/tests/human_review.rs`):

- Policy `never` skips the step.
- Approve releases `approved`; `feedback` and `given_up` are skipped.
- Request changes loops into `work` with the formatted feedback and opens round 2.
- **The flag stays right.** Asking, answering or dismissing the linked question leaves `awaiting_human = true` until the review is decided.
- Answering the question decides the review; deciding by REST cancels the question.
- Dismissing the question doesn't decide the review.
- Cancelling the run cancels the review.
- Approving after an edit of the tree converts the decision to changes.
- Resolution order: run family > input > backlog hook > project > default. Resolution happens when the step activates. Waivers per source.
- **Budget, dev-loop:**
  1. Use up the agent budget: 8 rounds, the reviewer approves in the last one, and the human review opens.
  2. The human requests changes, and `work` fires (exempt).
  3. The reviewer asks for one fix: `work` fires again because the budget was reset, and does **not** exhaust.
  4. The reviewer then approves, build and tests are green, and a **second human review** opens (round 2).
  5. At `max_exempt`, the review opens with `feedback_open = false` and offers approve or give up. Give up ends with `done` null.
- **Budget, design-loop:**
  1. The reviewer approves only in round 6.
  2. The human requests changes, and the designer gets round 7 (exempt).
  3. The reviewer rejects once more, and the designer gets round 8, inside the fresh budget.
  4. The reviewer approves, and a second human review opens.

  `approved` is `false` for "never approved" and for "gave up", never `null`. In a last-round rejection, `revise` runs and `exhausted` fires.

**Parked runs** (`crates/forge-engine/tests/parked_runs.rs`):

- A run reaches the review step, parks, and the checkpoint is written.
- Drop the engine and build a new one on the same data dir: the run is still `Running`, and approving finishes it with the right outputs.
- **Decision before resume:** decide the review after the new engine has loaded but before `resume_parked_runs`. The resumed step finishes with that decision, opens no new round, and `load_existing_runs` didn't cancel the review.
- feature → design-loop child: the parent re-attaches.
- A run with an agent still running doesn't park, and fails on restart as before.
- Scheduler round-trip: `checkpoint` → `restore` → `checkpoint` gives the same result, including `exempt_firings` and `rounds_since_exempt`.

**Pipelines:**

- `feature_pipeline.rs` updated: no `ask_human` agent.
- `approve_design: true` → a design review.
- Request changes reaches the designer; approve reaches dev-loop, with the human's message in `compose`.
- Approve forward skips the code review.
- dev-loop tests for the `human` source.

**Backlog:**

- **Planner unit tests** (`backlog/sched.rs`): an `awaiting_review` item doesn't count toward `max_concurrency` or its lane, and still occupies its checkout and a worktree. A resumed item may exceed the limit, and nothing new starts until the count is back under it.
- **Driver:**
  - `awaiting_review` follows park, unpark and decision events;
  - `merge: ask` merges without a question after an approved review;
  - the label is "Approve (merges)";
  - waiving through the hook bumps `rev`;
  - restart with a parked item: the item is followed, not retried.
- **feature → dev-loop child parked** (backlog integration test):
  - the item runs `feature`; its `dev` node is parked through the dev-loop child that waits on its code review;
  - the item gets `awaiting_review` from the child's review, and stops counting toward `max_concurrency` and its lane;
  - after a restart, the parent re-attaches to the child, and the item is followed, not retried;
  - approving merges it.

**Server:**

- Every new route in `route_policy.rs`; `set_review_policy` in `mcp_surfaces.rs`.
- REST integration: comment, decision (including `give_up` and the 409s), file content, 415 for binary, symlink link text.
- The deploy guard ignores parked runs.

**UI** (`ui/tests`): the policy chip, the backlog settings select, "waiting for review", and the node panel's decision buttons for each `feedback_open`/`merges` state.

**Extension** (`test/review.test.ts`):

- `diffOpen`;
- `placement`: local only when marker, branch and merge-base all match. Remote for:
  - a same-path checkout of another Forge;
  - a different branch;
  - a missing marker;
  - an unreadable marker (permission error);
  - a git error (dubious ownership).

  Each failure case also checks the hint text.
- marker lookup: `.git` as a directory and as a `gitdir:` file;
- change triples (added, deleted, renamed, symlink);
- comment formatting and mapping.

`npm run typecheck` covers the VS Code layer.

## 11. Incremental plan (one commit per step, each green on its own)

Each step runs its targeted tests: `cargo test -p forge-pipeline`, `cargo test -p forge-engine --test human_review`, and so on, plus `npm test` in `ui/` and `extensions/vscode/`.

1. **`pipeline: human_review node kind and exempt any inputs`.**
   - Spec, graph, validation, view and built-in outputs.
   - Branch skipping in `sched.complete`, and `exempt`/`max_exempt` in the scheduler.
   - The engine returns "not implemented yet" for the kind.
   - Docs: `docs/graph-model.md`.
2. **`engine: reviews store`.**
   - Model, jsonl store, git helpers (the safe content read, the fingerprint from the real index), instance id, observers.
   - Layering row and unit tests.
3. **`engine: human review step and policies`.**
   - `run_human_review`, `decide_review`, `FeedbackRoom`.
   - `AskerKind::Review` and its early returns in `RunQuestions`.
   - `Run.base_commit`/`backlog_item`/`review_policy`; `ReviewPolicy` on project and backlog; the hooks, waivers and events.
   - Integration tests. Docs: `docs/ask-human.md` (review questions), `docs/events.md`.
4. **`engine: park runs that only wait for a human`.**
   - Checkpoint and restore, `resume_parked_runs`, sub-pipeline re-attach, startup wiring in `forge-app`.
   - Load-time review cleanup and the deploy guard.
   - Tests. Docs: a "Restarts" note in `ARCHITECTURE.md`.
5. **`pipelines: human review in dev-loop, design-loop and feature`.**
   - The YAML of section 8, the coder and designer prompts.
   - The backlog's `awaiting_review`, the planner rule and the merge rule.
   - Updated `feature_pipeline.rs` and backlog tests. Docs: `docs/design/subpipelines.md` example, `prime_prompt.md`.
6. **`server: review routes, SSE and set_review_policy`.**
   - `reviews_api.rs`, the chat stream variant and snapshot field, the MCP tool.
   - Rows in `route_policy` and `mcp_surfaces`. Docs: `docs/projects-api.md`.
7. **`ui: review policy and decisions`.**
   - Run view chip and menu, node panel, backlog and project settings, "waiting for review", question links.
   - UI tests.
8. **`vscode: review requests in VS Code`.**
   - `review.ts` and `reviews.ts`, diff, comments, decisions, the URI handler, settings.
   - Tests, plus the extension README: why the worktree isn't added to the workspace automatically, and the two-account setup (remote fallback, read-only head side).
9. **`docs: human review`.**
   - README: the feature list and Concepts ("Human review"). Screenshots only if the run view header changed visibly, regenerated with `scripts/screenshots.ps1`.
   - `ARCHITECTURE.md`: the reviews store and parked runs.
   - `AGENTS.md`: `reviews/` in "Where things live" and in the layering list.
   - `docs/worktrees.md` and README: the `forge-instance` marker file that Forge writes into a checkout's git directory (including the user's `.git` for main-workspace runs).
   - This document's status set to implemented.

## 12. Not in this design

- **The other items in this backlog's title** (a shared pipeline library, per-project build/test settings) are separate items.
- **No assignment.** Reviews belong to a project, not a user. Anyone with the project's prime role can decide. There are no requested reviewers and no approval quorums.
- **No inline diff in the web UI.** The web shows files, comments and decisions; an inline diff is a later step built on `/diff`.
- **No incremental "since last round" diff for change reviews.** Round 2 shows the whole change against the base again, and earlier comments are marked outdated.
- **No resumable runs in general.** Only runs parked on human waits survive a restart.
- **No enum widget for pipeline inputs.** `human_review` is a described string; an `enum` input type is a separate language change.
- **No change to `ask_human` for agents.** Blocking agent questions still end at the 24 h MCP timeout, but the built-ins no longer use them as gates.
- **No GitHub or PR integration.** Pipelines other than the built-ins get a policy only where their authors wire a review step.
- **No automatic adding of the worktree to the VS Code workspace** (9.5, reason given).

## 13. Decisions

These were open questions in round 1. The review accepted them as proposed.

1. **Default policy.** `never`: a project, backlog or run opts in.
2. **Who may decide.** The prime role, as for answering questions.
3. **Backlog concurrency.** Items waiting for review free their concurrency and lane slot, but keep their checkout and worktree (8.4). A temporary overshoot after "request changes" is accepted.
4. **Editing the checkout during a review.** An approval after local edits becomes "request changes", so the edits go through review, build and tests. When the feedback budget is used up, such an approval is refused.
