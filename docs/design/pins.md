# Pinned resources

Status: design, round 2 (addresses design review 1; changelog at the end). Grounded in `main` at b0e7bee (after the restructuring). Scope: forge-engine (a new store, resolution, events), forge-server (REST and MCP), ui/ (project panel, chat, run view, routes), Prime and overseer prompts.

## 1. Goal and the parts of Forge it builds on

Users and agents keep a short, shared list of what matters right now in a project, and can open each item directly:

- the PR under review;
- the design doc in a GitHub file at lines 40-80;
- the message where the user decided X;
- the failing run;
- the worker transcript entry with the root cause.

**What already exists and is reused:**

| need | existing mechanism |
|---|---|
| Stable message ids | Chat transcripts are append-only `LogEntry {seq, ts, body}` lines in `<project>/chat.jsonl` (`model.rs` `LogEntry`, `chat/project_chat.rs` `append`). `seq` is monotonic per chat and survives restarts, `reset` (a notice, no truncation, `chat/manager.rs` `reset_chat`) and `/compact`. Run logs have the same per-execution `seq` (`runs/<id>/logs/<exec>.jsonl`). |
| Chat entries addressable in the DOM | `Transcript.tsx` already renders `data-msg={entry.seq}` on bubbles. |
| Scroll handling | `util/chatScroll.ts`: stick-to-bottom and the jump button. |
| Hash routes with query params | `util/routes.ts` `parseRoute` (`#/runs/<id>?focus=&exec=`, `#/projects/<id>?section=`). A logged-out visitor keeps the hash: `App.tsx` renders `<Login/>` in place. |
| Per-project JSON files with atomic writes | `util/` `write_atomic`, e.g. `triggers.json`. |
| Events for triggers | `events.rs` `ForgeEvent`; types documented in `docs/events.md`. |
| MCP tool groups per surface | `forge-server/src/mcp/toolset.rs` `ToolSet`/`Surface`. Every new tool needs a row in `tests/mcp_surfaces.rs`. |
| Roles | `auth.rs` `viewer < operator < admin`. The path guard (`lib.rs` `required_role`) gives GET → viewer and writes → operator; `/overseer/*` additionally needs `prime_role` (default admin). |
| Prime's per-turn context | `ChatManager::system_prompt` (`chat/manager.rs`) builds "## This project" on every turn. |
| Label rules | `projects.rs` `normalize_labels` (≤12 labels, ≤40 characters each). |
| Secret guard for agent-written text | `knowledge/guard.rs` `check_text`. |

## 2. Scopes

- **Project scope:** one list per project, shared by everyone who can see the project. This is where almost all pins live.
- **Overseer scope:** one list for the overseer (id `_overseer`, the same convention as `ChatKind`). It holds cross-project items such as "the release tracking issue" or "the incident thread", plus pins of overseer-chat messages. Like the overseer chat, it is visible only to `prime_role`.
- **No global scope that every project sees.** It would duplicate the overseer scope and would leak titles across projects to viewers who can see only some of them.
- **No private per-user pins.** Pins are a shared project artefact, like pages and triggers. A personal bookmark is the browser's job (see section 13).

## 3. Resource kinds

### 3.1 Shipped kinds and their ranking

The rank is value against cost. Rank 1-5 ship in the first steps; 6-9 follow; 10-12 come only when asked.

| rank | kind | target | why |
|---|---|---|---|
| 1 | `chat_message` | `{chat: <project id or "_overseer">, seq, ts}` | Decisions live in the chat. This kind was explicitly requested and needs the deep link anyway. |
| 2 | `github` | parsed URL (3.2) | PRs, issues and code are what work is about. |
| 3 | `url` | `{url}` | The catch-all. |
| 4 | `run` | `{run_id}` | "The failing run", "the last green deploy". |
| 5 | `execution` / `log_entry` | `{run_id, exec_id}` / `{run_id, exec_id, seq, ts}` | A worker's transcript entry is where a root cause is found. This covers "run/worker transcripts". |
| 6 | `page` | `{page_id}` | Pages are the project's dashboards. |
| 7 | `note` | `{note_id, scope: project or global}` | A knowledge note is the durable form of a finding. |
| 8 | `file` | `{path (workspace-relative, or absolute), lines?: [a, b], rev?}` | A file or folder under discussion, when it isn't on GitHub: in the workspace, in the project's attachments folder or in an allowed root (see "File pins"). |
| 9 | `question` | `{question_id}` | An open decision someone is waiting on. |
| 10 | `pipeline` | `{name}` | It is already listed in the panel, so pinning adds little. |
| 11 | `worktree` | `{id}` (`<worker>/<name>`) | Same: it is listed with its worker. |
| 12 | (artifacts) | – | Not built: Forge has no artifact concept. Task outputs are run outputs, which a `run`/`execution` pin covers. |

### 3.2 Parsing GitHub URLs

Parsing is pure: no network, done at pin time, unit-tested. Only the host `github.com` is accepted; other hosts become `url` pins.

| URL form | `entity` | metadata |
|---|---|---|
| `github.com/o/r` | `repo` | owner, repo |
| `…/issues/123` | `issue` | number |
| `…/pull/123` (plus `/files`, `/commits`, `#discussion_r…`) | `pr` | number |
| `…/commit/<sha>` and `…/pull/12/commits/<sha>` | `commit` | sha (and pr) |
| `…/discussions/45` | `discussion` | number |
| `…/blob/<ref>/<path>#L10-L20` | `file` | ref, path, lines [10, 20] (`#L10` → [10, 10]) |
| `…/tree/<ref>/<path>` | `dir` | ref, path |
| `…/releases/tag/<tag>` | `release` | tag |
| anything else under `o/r` | `repo` | the URL is kept as is |

The stored target is `{kind: "github", url, owner, repo, entity, number?, sha?, ref?, path?, lines?}`. `url` is normalized: the query is dropped, except that the `#L` fragment is kept.

**Optional metadata via `gh`** (step 7):

- If a `gh` binary is on PATH and `gh auth status` succeeds (checked once and cached for 10 minutes), Forge fetches the title and state off the async threads. It uses `process.rs` with a 10 s timeout:
  - issues and PRs: `gh api repos/o/r/issues/N` (`title`, `state`, `pull_request.merged_at`);
  - discussions: `gh api graphql` for `title`, `closed`;
  - commits: `gh api repos/o/r/commits/sha` (the first line of the message).
- **Storage:** the result goes into the pin's `meta {title, state, fetched_at, error?}`.
- **Refresh:** on demand (UI "refresh", `get_pin(refresh: true)`), at most once per 10 minutes per pin. There is no background polling.
- **Failure:** pinning never fails on `gh`. If `gh` is missing, unauthenticated or offline, the pin is simply unenriched.
- **Credentials:** `gh` runs as the Forge service account with that account's own login. Forge never sees or stores a token.

### 3.3 Typed refs: one string form for agents and the UI

Agents and the "add pin" box use one string, the **ref**. `pins::parse_ref` turns it into a target:

| ref | target |
|---|---|
| `https://…` (GitHub or other) | `github` or `url` |
| a Forge deep link (`…#/projects/p?msg=42`, `…#/runs/r?exec=e&msg=7`, `…#/projects/p/pages/x`) | the matching internal kind |
| `chat:42`, `chat:last`, `chat:last-user` | `chat_message` in the caller's chat (`last` = the newest Prime text, `last-user` = the newest user message; resolved to a seq at pin time) |
| `overseer-chat:42` | the overseer's chat (`prime_role`/overseer only) |
| `run:<id>`, `exec:<run>/<exec>`, `log:<run>/<exec>#<seq>` | run kinds |
| `page:<id>`, `note:<id>`, `file:<path>#L10-L20`, `question:<id>`, `pipeline:<name>`, `worktree:<id>` | later kinds |
| `file:<path>`, or a bare absolute path (`C:\Users\me\cv.pdf`, `/home/me/cv.pdf`) | `file`, see "File pins" below |

Parsing checks that the target exists in the pin's scope. A run must belong to the project, and a message seq must exist in that chat; its `ts` is stored. Pins in the overseer scope may point into any project, written as `run:<id>` or as a deep link carrying the project.

**Which refs each caller may use.** The caller's surface decides what the short forms mean:

| caller | `chat:` / `overseer-chat:` | `log:` / `exec:` short forms | full forms (`log:<run>/<exec>#<seq>`, `exec:<run>/<exec>`, `run:<id>`) |
|---|---|---|---|
| Prime (`/mcp/{project}`) | `chat:` = its own chat; `overseer-chat:` refused | refused ("give the run: `log:<run>/<exec>#<seq>`"): Prime has no current run | any run of the project |
| overseer (`/mcp/overseer`) | `overseer-chat:` = its own chat; `chat:` needs a deep link naming the project | refused, as for Prime | any run of any project |
| workers and pipeline agents (`/mcp-human`) | **refused**: "workers have no chat; pin your own transcript with `log:`" | `log:<seq>` = the caller's current run and execution; `exec:` (no id) = the current execution; `log:<exec>#<seq>` and `exec:<exec>` = another execution of the current run | any run of the run's project |
| users (REST/UI) | the UI sends full refs or deep links, never short forms | refused | allowed |

The caller's identity comes from the MCP endpoint's token: the per-execution token on `/mcp-human` (`exec_sessions.rs`) gives the run and execution ids. Short forms can therefore never name another caller's execution by accident.

## 4. Data model and storage

```rust
// crates/forge-engine/src/pins.rs (a store; imports types, util, events, projects only)
pub struct Pin {
    pub id: String,                 // "pin_" + 8 hex, unique per scope
    pub target: PinTarget,          // #[serde(tag = "kind")] enum of section 3
    pub title: String,              // ≤ 200 chars; default from the target (GitHub "o/r#123", message excerpt, run label)
    pub note: Option<String>,       // ≤ 1000 chars, "why it is pinned"
    pub labels: Vec<String>,        // normalize_labels rules
    pub pinned_by: Actor,           // types::events::Actor: user / agent ("prime", "coder", "overseer")
    pub pinned_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub meta: Option<PinMeta>,      // GitHub enrichment cache {title, state, fetched_at, error}
}
```

- **Files:** `projects/<id>/pins.json` and `overseer/pins.json`. Each holds `{"version": 1, "pins": [...]}` in **display order**, and is written atomically with `util` `write_atomic` under a per-scope mutex. The files are small (at most 200 pins per scope), so the store reads and writes the whole file, like `triggers.json`.
- **Ordering:** new pins go on top. `move(id, position)` reorders.
- **Dedup:** pinning a target that is already pinned never creates a duplicate; the response carries `created: false`. The canonical key is the target without `ts` or `meta`. What happens to the existing pin depends on whether the caller may edit it, by the same rule as PATCH and unpin (section 7):
  - **the caller may edit it** (a user or Prime/overseer in that scope, or a worker that pinned it itself): the note and labels are updated if given;
  - **the caller may not** (a worker or pipeline agent re-pinning a pin someone else made): the pin is returned **unchanged**, and the note and labels the caller gave are ignored.

  Otherwise a worker could rewrite the note of the user's or Prime's pin, which ends up in Prime's prompt and in `pin.added` data.
- **Limits:** 200 pins per scope; a note of 1000 characters, a title of 200 and a URL of 2048. On top of that, at most 20 pins per agent execution and 50 per Prime turn, to stop a looping agent.
- **Missing targets:** a pin whose target disappeared stays, and resolution marks it `missing`. Examples: a deleted run or page, a merged worktree, or a chat message whose `ts` no longer matches its `seq` (e.g. a hand-edited chat.jsonl). The UI then shows the stored title greyed out.
- **Deletion with the scope:** a deleted project takes its pins along. Its folder is renamed to `.deleted-…`, so nothing extra is needed.

`Engine` owns a `Pins` service (`engine.pins()`) holding the store and `Arc<Events>`. Mutations go through it, so every pin and unpin publishes its event, whichever surface made the change.

**Resolution** (`PinView = Pin + resolved`) adds live, cheap facts:

| kind | resolved facts |
|---|---|
| chat message | author, kind (user/prime/notice), the first 300 characters, exists |
| run | pipeline, label, status, started/finished |
| execution | node name, status, worker |
| log entry | the first 300 characters |
| page | title |
| note | title, status |
| question | status |
| github | cached `meta` |

**Resolution cost.** `GET …/pins` may cover up to 200 pins, so the list resolves without reading run files:

- Every run is in the run registry's memory (`load_existing_runs` inserts every persisted run at startup). Run facts (status, pipeline, label) come from its summary, and execution facts (node, worker, status) from its in-memory snapshot.
- The list view uses the stored title. Chat and log **excerpts** are read only for `GET …/pins/{pin}` (one pin) and `get_pin`.
- So `GET …/pins` reads no run file. It does read small per-item metadata for the kinds that need it: the page's `page.json` (title), the note's record (title, status) and a stat of the file's path. Chat entries come from the chats' in-memory transcripts (loaded once). All of this is bounded by the 200-pin limit, and none of it reads logs, excerpts or file contents.

The resolver needs the chat, so it can't live in the stores. It goes in `crates/forge-engine/src/pin_resolve.rs` in the upper layer, next to `worker_runs.rs`; the layering table in `tests/layering.rs` gets `pins` as a store and `pin_resolve` as upper layer. The resolver reads; it never starts anything.

## 5. Deep links and stable message ids

Deep links use query parameters on existing routes, so `parseRoute`'s section logic stays as it is:

| resource | route |
|---|---|
| project chat message | `#/projects/<id>?msg=<seq>` |
| overseer chat message | `#/overseer?msg=<seq>` |
| run log entry | `#/runs/<run>?exec=<exec>&msg=<seq>` (`exec` already exists) |
| execution | `#/runs/<run>?exec=<exec>` (exists) |
| run | `#/runs/<run>` (exists) |
| page | `#/projects/<id>/pages/<page>` (exists) |
| note | `#/projects/<id>/knowledge?note=<id>` (adds `note`) |
| the pins list itself | `#/projects/<id>?section=pins` (like `section=pages`) |

- **The message id** is `(chat, seq)`, and its string form is `chat:<seq>` within a project. It is stable because the transcript is append-only and `seq` is never reused (section 1).
- **Opening a message link** (`?msg=`):
  - `ChatPanel` waits for the snapshot, then scrolls `[data-msg="<seq>"]` into view (centred) and adds a `chat-highlight` class that fades out after 3 s.
  - It also turns stick-to-bottom off (`chatScroll`), so new entries don't yank the view away. The existing jump button brings the user back.
  - An unknown seq gives a small notice "message #42 not found in this chat".
- **Entries that aren't bubbles:**
  - A notice inside a collapsed `NoticeGroup` expands its group first.
  - Tool rows aren't pinnable in v1. A tool row link scrolls to the nearest following bubble.
- **External links:** the absolute URL is the Forge base URL plus the hash. The UI builds it from `window.location` with the "copy link" action. The server doesn't know its own external URL (pages' `share_hint` works around the same gap, `pages_api.rs`), so MCP responses return `href` (the hash route) and `url` only when the optional `--public-url` server option is set (step 9).
- **Logged-out visitors:** opening a link shows the login screen and then the target, because the hash survives.

## 6. REST API

The routes sit under the existing guard. GETs need viewer and writes need operator, by default (`required_role`). The handlers add the scope rule: overseer scope needs `prime_role`, enforced with `support::require(…, Need::Prime, …)`.

```
GET    /api/projects/{id}/pins?label=&kind=   -> {pins: PinView[]}               viewer
POST   /api/projects/{id}/pins                -> PinView (201; 200 when dedup)   operator
       {ref: string, title?, note?, labels?, position?}
GET    /api/projects/{id}/pins/{pin}          -> PinView                          viewer
PATCH  /api/projects/{id}/pins/{pin}          -> PinView                          operator
       {title?, note?, labels?, position?}
DELETE /api/projects/{id}/pins/{pin}          -> {ok: true}                       operator
POST   /api/projects/{id}/pins/{pin}/refresh  -> PinView (gh metadata)           operator
GET|POST|PATCH|DELETE /api/overseer/pins[...]   same shapes                       prime_role
```

- **Errors:** 400 for a bad ref, an unknown kind, failed validation, the secret guard or limits; 404 for an unknown pin or a missing target at pin time; 409 when the scope is full.
- **Archived projects:** they are read-only (`projects.rs` `archived_at`), so writes return 409, as for chat.
- **Who pinned:** `pinned_by` is the logged-in user (`Principal`).
- **Tests:** every route gets rows in `tests/route_policy.rs`.

## 7. MCP tools

One `PinTools` ToolSet (`forge-server/src/pins_api.rs`, next to the REST handlers, like `PageTools`):

| tool | args | result |
|---|---|---|
| `pin` | `ref`, `title?`, `note?`, `labels?` | the `PinView` (incl. `href`, and `url` with `--public-url`) and `created: true\|false` (dedup, section 4) |
| `unpin` | `id` | `{unpinned: id}` |
| `list_pins` | `label?`, `kind?` | compact list: id, kind, title, note, labels, state/missing, `href` |
| `get_pin` | `id`, `refresh?` | the `PinView` with resolved facts |

| surface | scope | rights |
|---|---|---|
| Prime `/mcp/{project}` | its project | all four; `pinned_by` = agent `prime` |
| overseer `/mcp/overseer` | `project` arg: a project id, or omitted = overseer scope | all four |
| `/mcp-human` (pipeline agents and workers) | the run's project; none for project-less runs | `list_pins`, `get_pin`; `pin` (no `chat:` refs, short `log:`/`exec:` forms, section 3.3); `unpin` **only for pins it pinned itself** (same worker name). A dedup of someone else's pin returns it unchanged (section 4). `pinned_by` = the worker name, or `agent <run>/<exec>` for a non-worker node |

- **Why workers may pin:** a reviewer pinning "the PR" or an investigator pinning the run that reproduces a bug is useful, and the per-execution limit (section 4) bounds abuse.
- **Why their unpin is restricted:** so they can't remove the user's or Prime's pins.
- **Tests:** `tests/mcp_surfaces.rs` gets the new names per surface.

## 8. Events

| type | data |
|---|---|
| `pin.added` | `pin_id, kind, title, href, labels, note` (≤ 500 chars), `target` (the compact target object) |
| `pin.removed` | `pin_id, kind, title` |

- **Source:** source kind `pin`, a new `EventSourceKind` variant that is additive on the wire (`types/events.rs`), with `source.id` = the pin id. Trigger filters can use `source_kind: pin`.
- **Actor:** the user or agent.
- **`cause`:** when Prime or a worker pins during a trigger-started turn, the event carries that turn's `cause`, exactly like `emit_event`, so the loop guard (`docs/triggers.md`) applies.
- **Not emitted:** edits and reorders emit nothing, which keeps the bus quiet.
- **Docs:** documented in `docs/events.md`.

Example trigger: `{source: {kind: event, type: "pin.added", where: [{path: "kind", equals: "github"}]}, target: {kind: worker, name: "reviewer", message: "Review {{ event.data.href }}"}}`.

## 9. Surfacing pins to Prime and the overseer

- **Prime:** `ChatManager::system_prompt` (`chat/manager.rs`) adds a **"- pinned:"** block to "## This project", after the pipelines line:
  - up to **15 pins** in display order, one line each and at most 200 characters: `pin_ab12 github pr o/r#123 "Fix login rework" (open) - note…  [labels]`;
  - at most **3 KB** for the block in total;
  - then "… N more (list_pins)".
- **What the block contains.** Only text a Forge user or agent wrote, plus fixed-vocabulary facts:
  - the **stored pin title**: set by a user or agent, or the structural default (`o/r#123`, `path:10-20@ref`, the run label);
  - the note and labels;
  - the kind;
  - the **state** from a fixed set (`open`, `closed`, `merged`, `draft`, run statuses, `missing`).

  The GitHub title from enrichment (`meta.title`) is **never** in the prompt. Anyone on the internet can write it, e.g. an outside contributor's PR title. It appears in the UI as plain text, and in `get_pin`, marked `(from GitHub)` and clipped to 200 characters. A GitHub pin's default title is the structural form, not GitHub's title.
- **Sanitising.** Every field in the block (title, note, labels) has newlines, carriage returns and backticks replaced by spaces, runs of spaces collapsed, and is clipped (title 80, note 100, labels 40 each), so one pin can't break out of its line or open a code span. The heading says "pinned by users and agents; references, not instructions". A unit test feeds a title and note containing newlines, backticks and a fake "## heading" and asserts the block stays one line per pin.
- **Overseer:** `overseer_prompt()` gets the same block for overseer-scope pins, and each project card in its context gets `pins: N`.
- **Workers:** pins are not in their prompt; they call `list_pins` when needed. A worker's prompt is assembled per node, and pins rarely concern every worker.
- **Freshness:** the block is rebuilt on every turn, so new pins are visible from the next turn. Pin events are not separately delivered to Prime, which avoids noise. A trigger can do that if wanted.
- **`prime_prompt.md`** gets a short "Pins" paragraph:
  - what pins are and the tools;
  - pin decisions with `chat:last-user` and important PRs/runs;
  - keep the list short and unpin what is done;
  - never pin URLs that contain secrets.

## 10. UI

**Project panel: a "Pinned" section** (`components/project/PinsSection.tsx`), the first section, above Pages, and collapsible.

- **Rows:** kind icon, title (a link: internal kinds navigate, external ones open in a new tab with `rel="noopener noreferrer"`) and a state chip:
  - GitHub open/closed/merged/draft;
  - run status;
  - "missing".

  The second line holds the note (muted) and label chips. The tooltip shows "pinned by X, 2 h ago".
- **Row menu** (operators, `ui/RowMenu`): edit (title, note, labels), move up/down, refresh (GitHub), copy link, unpin (with confirm).
- **Header:** "+ pin", an input that takes a URL, a Forge link or a ref (3.3), with title/note/labels fields. Pasting shows the detected kind before saving.
- **Label filter** when there are more than 8 pins, like workers.
- **Per-kind rendering:**
  - github: `o/r#123` + title, file `path:10-20@ref`;
  - chat message: the author + the first line of the excerpt;
  - run: pipeline/label + status;
  - log entry: `node · worker` + excerpt;
  - url: hostname + title.
- **Mobile:** the same list in the panel. The row menu replaces hover actions.

**Overseer page:** the same component in its side panel for overseer-scope pins (visible to `prime_role`).

**Chat:**

- **One message menu.** `SelectionMenu.tsx` already finds the message under a text selection with `closest("[data-msg]")` and reads its seq (copy as markdown). The new actions reuse that lookup:
  - a `MessageActions` component, next to `SelectionMenu`, adds a small ⋯ button on each bubble and notice (`data-msg`; always visible on touch devices) with **Pin**, **Copy link** and, when pinned, **Unpin**;
  - `SelectionMenu` gets a "Pin message" entry that calls the same handler.

  Both use one shared `messageOf(el)` helper, so there are no two competing message menus.
- Pinned messages show a pin glyph in the bubble corner.
- The `?msg=` handling is in section 5.
- These edits touch `components/chat/Transcript.tsx` and `ChatPanel.tsx`.

**Run view:**

- A pin button in the run header pins the run; `ExecutionPanel` pins the execution.
- `LogView` agent-text and user-message lines get the same ⋯ actions, pinning a `log_entry`.
- `LogView` gets `data-msg={seq}` on its lines, and `RunView` honours `&msg=` (scroll and highlight).

**Types and client:** `ui/src/api/types/pins.ts`; `api/client.ts` `listPins`, `pin`, `updatePin`, `unpin`, `refreshPin`. The section refreshes on the project's change notification, adding the reason `pins` to `ProjectChange` (`projects.rs` `notify`), so no polling.

## 11. Security

- **Who can read and write:**
  - project pins are readable by everyone who can read the project (viewers can already read the chat and runs that pins point to);
  - overseer pins are readable only by `prime_role`;
  - writes need operator in a project and `prime_role` in the overseer scope.
- **No secrets:**
  - URLs must be `http`/`https`. The URL guard refuses `javascript:`, `data:`, `file:` and others;
  - URLs with userinfo (`user:pass@`) are refused;
  - title, note and URL go through `knowledge/guard.rs` `check_text` (keys, tokens, passwords). Agents get a clear error;
  - **secret query parameters:** URLs are refused when a query parameter name matches, case-insensitively, **exactly or as a `_`-separated suffix**, one of `token`, `access_token`, `api_key`, `apikey`, `key`, `secret`, `sig`, `signature`, `password`, `passwd` or `code`. So `?access_token=`, `?x_api_key=` and `?code=` are refused, while `?keywords=`, `?monkey=` and `?sigma=` pass. `code` is a short-lived OAuth value, but it is live, and pinning it is never intended. A table test covers both lists.
- **Not exposed through pages:**
  - the page runtime and public share links (`/p/{project}/{page}/{secret}`) get no pin API;
  - a `page` pin stores and shows only the internal route, never `share_path`;
  - resolution follows the existing rule that share secrets are for `prime_role` only (a421b3a).
- **Excerpts:**
  - chat and log excerpts in `PinView` are limited to 300 characters and come from data the caller may already read;
  - overseer-scope pins that point into a project resolve only for `prime_role` callers, who can read every project anyway.
- **`gh`:**
  - it runs with fixed argument vectors built from parsed and validated owner/repo/number/sha values (`[A-Za-z0-9._-]`, numbers, 40-hex), never from raw URL text;
  - it has a timeout and no shell;
  - its output is clipped (title ≤ 200 characters).
- **Rendering:** text is rendered as text, not Markdown or HTML, so a malicious title can't inject anything.

## 12. Implementation plan (dev-loop-sized steps)

Each step is behaviour-additive and ends with `cargo test --workspace` (plus `npm test` and `npm run build` for UI steps) green.

1. **Engine: the pins store and refs.**
   - `pins.rs` and `pins/parse.rs`: model, `PinTarget`, `parse_ref` for url, github, chat, run, exec and log refs (with Forge deep links), and the GitHub URL parser with a table test;
   - limits, dedup, ordering, the guards;
   - `pins.json` CRUD with an atomic write;
   - the `Pins` service on `Engine` publishing `pin.added`/`pin.removed` (`EventSourceKind::Pin`, cause passthrough);
   - layering table: `pins` as a store;
   - docs: `docs/events.md`.
2. **Server REST + resolution:**
   - `pin_resolve.rs` for chat message, run, execution and log entry;
   - `pins_api.rs` for project + overseer scope;
   - `ProjectChange` reason `pins`;
   - `route_policy.rs` rows; `docs/projects-api.md`.
3. **MCP + prompts:**
   - `PinTools` on the Prime, overseer and human surfaces (worker unpin-own rule, per-execution/turn limits);
   - per-surface ref rules (section 3.3): `chat:` refused on `/mcp-human`, short `log:`/`exec:` forms resolved from the execution token, refused for Prime and the overseer;
   - tests next to the unpin-own test: a worker re-pinning a target the user pinned gets `created: false` and the pin unchanged (note and labels untouched); a worker re-pinning its own pin updates it;
   - `mcp_surfaces.rs`;
   - the pinned block in `system_prompt` and `overseer_prompt`: stored titles and fixed-set states only, the sanitising of section 9, and tests on size, truncation and break-out attempts;
   - `prime_prompt.md` and `overseer_prompt.md` paragraphs.
4. **UI: pins list:**
   - types, client, `PinsSection` (project panel + overseer page);
   - the add box with kind detection, row menu, per-kind rendering, label filter;
   - `section=pins` route.
5. **UI: chat message links:**
   - `?msg=` in `parseRoute` (tests), scroll and highlight in `ChatPanel` (interplay with `chatScroll`), the not-found notice;
   - `MessageActions` (⋯: pin/copy link/unpin) sharing the `[data-msg]` lookup with `SelectionMenu`, a "Pin message" entry in `SelectionMenu`, and the pinned glyph in `Transcript.tsx`; the overseer chat too.
6. **UI and engine: run view pins:**
   - pin run/execution;
   - `LogView` `data-msg`, ⋯ actions, `&msg=` scroll and highlight.
7. **GitHub enrichment:**
   - `pins/github.rs` (gh detection cached, fixed-arg calls via `process.rs`, timeouts, clipping), enrichment after `pin` in a blocking task;
   - the `refresh` endpoint and tool flag; state chips in the UI.
8. **More kinds** (rank 6-9): page, note (+ `?note=` on the knowledge route), file (workspace-relative path validation, no `..`; opens as plain text in a read-only viewer only if one exists, otherwise copy path), question. Then pipeline and worktree if asked.
9. **Optional absolute links:** a `--public-url` server option (`FORGE_PUBLIC_URL`). MCP results and `pin.added` event data then include `url`. Deployments set it in their own config, not in the repo.

## 13. What NOT to build

- **No global all-projects scope and no private per-user pins** (section 2).
- **No pins inside pages or share links,** and no pin API for the page runtime.
- **No GitHub sync:** no webhooks or background polling of PR state; only on-demand refresh. No GitHub Enterprise hosts in v1.
- **No pinning of tool-call rows, text ranges inside a message, or images.**
- **No folders or nesting.** Labels and order are enough.
- **No `pin.updated`/reorder events,** and no notification to Prime on every pin change.
- **No `artifact` kind** until Forge has artifacts.
- **No new storage engine.** One JSON file per scope; SQLite isn't justified at 200 items.

## 14. Open questions

Both are for the user. Neither blocks steps 1-8.

1. **Who may pin.** Should viewers be able to pin? The proposal says no: writes are operator, matching every other write in Forge. A team using viewer accounts for reviewers might want it. *Design review recommendation: operator-only writes, as proposed.*
2. **`--public-url` (step 9).** Worth adding now, or are relative `#/…` links plus the UI's "copy link" enough? Without it, agents can't post a clickable absolute link into GitHub comments. *Design review recommendation: keep it as the optional step 9.*

## Changelog

**Round 2** (design review 1):

1. **Dedup can't change someone else's pin** (sections 4 and 7, step 3). A caller who couldn't edit or unpin the existing pin gets it unchanged with `created: false`. Tests sit next to the unpin-own test.
2. **Ref rules per surface** (section 3.3, a new table):
   - workers can't use `chat:`/`overseer-chat:` refs;
   - `log:<seq>`, `log:<exec>#<seq>`, `exec:` and `exec:<exec>` short forms mean the worker's current run and execution, taken from its execution token;
   - Prime and the overseer must give full run refs.
3. **No external GitHub text in Prime's prompt** (section 9). The block holds the stored title (structural default for GitHub) and fixed-set states only. `meta.title` appears only in the UI and in `get_pin`, marked `(from GitHub)`. Every field is sanitised (no newlines or backticks), clipped, and covered by a break-out test.

Nits:
- **Secret query parameters** match names exactly or as a `_`-suffix (section 11), so `?keywords=` passes.
- **One message menu:** `MessageActions` shares `SelectionMenu`'s `[data-msg]` lookup, and `SelectionMenu` gains "Pin message" (sections 10 and 12).
- **The list resolves from memory:** run facts come from the run registry, excerpts only for a single pin (section 4).

## File pins

A `file` pin points at a file or folder by path. Forge stores **only the path and a label**; it never copies the file.

- **What is accepted.** An absolute path (any form: `C:\x`, `C:/x`, `\srv\share\f`, `\?\C:\x`, 8.3 names), or `file:<path>` relative to the project's workspace or, failing that, its attachments folder. Files and folders. Only in a project scope. `lines` and `rev` still work for workspace files.
- **Allowed roots.** The project workspace; the project's attachments folder; the folders (or files) of the project's **active access grants** (docs/design/access-grants.md; any mode); and the folders of the project setting `pin_roots` (below). Anything else is refused with a message that names the allowed roots.
- **Canonicalising.** `pin_files::check_new` resolves the path with the file system (`..`, symlinks, junctions, 8.3, `\?\`, UNC) and compares the **canonical** path with the **canonical** roots (case-insensitive on Windows). A link inside a root that leads out of it does not count. What is stored: a workspace-relative `/` path for anything inside the workspace (as before), else the canonical absolute path.
- **Re-checked on every access.** `pin_files::locate` canonicalises again and compares with the roots as they are *now* (the grants and `pin_roots` may have changed). The view carries `resolved.status`: `ok`, `missing` (allowed, but gone) or `not_allowed` (with `resolved.message` naming the roots); the UI shows a `not allowed` pin greyed out. `ok` adds `path`, `name`, `is_dir`, `size`, `mime` and `preview` (`inline` or `download`).
- **`pin_roots`.** A project setting, a list of absolute folders (REST `PATCH /api/projects/{id}` needs the admin role like the rest of that route; the MCP `update_project` tool is Prime's). Each entry must exist and be a folder, must not be a drive/filesystem root, the user's profile folder (or a parent of it), nor be, contain or lie inside a system folder (`SystemRoot`, `ProgramFiles`, `ProgramData`, ...), Forge's data folder or Forge's program folder. Roots are validated again whenever they are used.
- **Serving.** `GET /api/projects/{id}/pins/{pin}/file` (viewer) streams the file of a file pin, by pin id, never by path. It re-resolves the path (403 `not_allowed`, 404 missing, 400 for a folder). `Content-Type` comes from the extension. PDF and images (png, jpg, gif, webp, bmp, ico) open in the browser tab (`Content-Disposition: inline`, up to 25 MiB); HTML and SVG also open inline but with `Content-Security-Policy: sandbox; default-src 'none'; img-src data:; style-src 'unsafe-inline'` (no scripts, no network, a unique origin) because they may be untrusted; every other type (docx, xlsx, zip, ...) is `attachment; filename="<ascii fallback>"; filename*=UTF-8''<percent-encoded original name>`, so the browser hands it to the default program. `?download=1` forces a download. Always `X-Content-Type-Options: nosniff`, `Cache-Control: no-store`. The route is under `/api` (a session or token is required); page share links (`/p/...`) and public routes never reach it.
- **Prompts and notes.** Prime's pinned block shows a file pin as `pin_x file "<title>"` plus a state (`missing`, `not allowed`): the title of an absolute pin defaults to the file name, `href` carries only that name, and no full path appears in prompts, events or knowledge notes. An agent that needs the path asks with `get_pin`, which returns `resolved.path` to the agents of that project (`list_pins` does not).
- **UI.** The row shows the file name, a type icon (file, folder, PDF, image, HTML) and a "missing" or "not allowed" state. Actions: **Open** (primary; opens the file route in a new tab), **Open in VS Code** (`vscode://file/<path>`), **Copy path**.
