# VS Code extension: ask Prime about code

Status: implemented (steps 1-8 below). Decisions on the open questions: keybinding `ctrl+alt+q` /
`cmd+alt+q`; no scripted screenshot of VS Code (and the Forge-side screenshots of the tokens dialog
and the quote card are not generated yet); default token expiry 90 days, "never" allowed; the CI job
runs on ubuntu only. Differences from the text below: a whole-file question sends one range over all
lines (with code up to the cap) rather than no ranges; Prime's text puts the `path:lines` line before
each fenced block instead of a comment inside it; the UI also accepts deep links whose `?msg=` arrived
percent-encoded (VS Code may encode URL fragments).

## Problem

A human reading code in VS Code wants to ask the project's Prime about it ("why does this loop retry twice?",
"is this safe to delete?") without copying the code into the Forge UI by hand, explaining which file and branch it
comes from, and then switching back to find the answer. The extension should:

- send a question about the current line, a selection (or several), or a whole file, with enough context (path,
  lines, code, branch/commit/dirty state, language) that Prime can open the same file in its workspace or worktree;
- show the conversation with Prime in a VS Code side panel as it streams, with code references that jump back to
  `file:line`, and a link to the message in Forge;
- work when Forge runs on the same machine (paths match) and when it runs elsewhere (match by repository and branch);
- authenticate as a Forge user, with a credential that is suitable for a long-lived non-browser client.

The backlog this belongs to ("Forge-native code review ... Open in VS Code") chose Forge-native review first and a VS
Code extension later, with the API kept usable for it. This run is that extension. The pieces added here (a structured
code reference on chat messages, workspace resolution, personal API tokens) are the same pieces review comments and
"questions from Forge shown in VS Code" need later; see [Later features](#later-features-the-api-is-shaped-for).

## How things work today

- **Auth** (`crates/forge-server/src/auth.rs`): users in `<data-dir>/users.json` (PBKDF2), roles
  `viewer < operator < admin`. Browsers use the `forge_session` cookie (7-day TTL, `SessionStore`, hashed at rest) and
  need `X-Forge-Request: 1` on state changes (CSRF). Scripts send HTTP Basic, verified by `Auth::basic` with a 5-minute
  cache. With no users, local requests run open as `local`/admin (`Identify::Ok` with `AuthMethod::Open`), proxied ones
  are refused. **There is no long-lived token for API clients**: Basic would make the extension store the user's
  password, and the session cookie expires after 7 days and needs a login form.
- **Guard** (`lib.rs`, `guard` + `required_role`): `/auth/me|login|logout` public, `/auth/password` any user, `/users*`
  admin, other GETs viewer, other methods operator. Handlers refine with `support::require(.., Need::Prime, ..)`
  (`ServerOptions::prime_role`, default admin).
- **Prime chat** (`projects_api.rs`): `GET /api/projects/{id}/chat` → `{seq, entries, status}`;
  `GET /api/projects/{id}/chat/events` is SSE: a `snapshot` event, then `ChatEvent`s (`entry`, `status`, `run`,
  `question`, ...; `chat/mod.rs`). `POST /api/projects/{id}/chat {text, images}` (prime role) calls
  `ChatManager::send_user(project, text, author, images)` (`chat/manager.rs`), which appends a
  `LogBody::UserMessage {text, author, images, steer}` (`model.rs`) and routes the text to Prime as `[author] text`
  (`manager.rs` batch prompt) or `[author] (sent while you were working) text` (`steer.rs::steer_line`). Prime's reply
  arrives as `agent_text` entries, one per assistant message (not token deltas), plus `tool_use`/`tool_result`/`notice`
  entries. `ProjectChat::append` returns the `LogEntry` with its `seq`, but the POST response does not expose it.
- **Deep links**: the UI uses hash routes; a chat message is `#/projects/<id>?msg=<seq>` (`ui/src/util/routes.ts`,
  `chatMsgHref`; also parsed by `insights/excerpt.rs`).
- **Projects and worktrees**: `GET /api/projects` lists `id, name, workspace, ...` (viewer);
  `GET /api/projects/{id}/worktrees` returns `WorktreeInfo {id, worker, name, branch, base, path, dirty, ...}`
  (`worktrees/mod.rs`). `git::current_branch(dir)` exists in `crates/forge-engine/src/git.rs`. Projects do not record
  their git remote.
- **UI account menu**: `ui/src/components/UserMenu.tsx` (change password); `api.changePassword` in `ui/src/api/client.ts`.
- **CI** (`.github/workflows/ci.yml`): `rust-windows`, `rust-ubuntu` (non-blocking), `ui` (windows + ubuntu).

## Options considered

### Auth for the extension

1. **HTTP Basic with the user's password in SecretStorage.** Works today, no server change. Rejected: stores the real
   password, a password change breaks the extension, no per-client revocation, every request on a cache miss costs a
   PBKDF2 run.
2. **Session cookie via a login form in VS Code.** Rejected: expires after 7 days; cookie auth carries CSRF rules
   meant for browsers.
3. **Personal API tokens** (chosen, as the brief allows when nothing suitable exists): random bearer tokens a user
   creates and revokes in the UI, stored hashed, acting as that user with the user's *current* role. Small (one store
   modelled on `SessionStore`, three routes, one guard branch) and useful for any script.
4. OAuth device flow. Rejected: far bigger than needed.

### How the code reference reaches Prime

1. **Extension formats a text message** and posts it through the existing `{text}` body. No server change, but the
   reference is lost as data: the UI can't render it as a quote, the extension can't find "my questions on this file"
   for CodeLens, review comments can't reuse it, and anyone with the prime role could forge the "from VS Code" marker.
2. **Structured `context` on the chat message** (chosen). `POST .../chat` accepts an optional `context` object; the
   engine stores it on the `UserMessage` entry and renders the Prime-facing text from it in one place. The question
   text stays what the user typed.

### Mapping a VS Code folder to a Forge project

1. **Client-side matching** over `GET /api/projects` + `GET .../worktrees` per project. Works for path matching but
   not for repo matching: projects don't expose their remote, and N+1 requests.
2. **One server endpoint `GET /api/workspaces/resolve`** (chosen): the client sends its folder path, git remote URL and
   branch; the server, which knows every workspace and worktree, returns ranked candidates. Reusable by any later
   client (a CLI, the review view's "Open in VS Code" in reverse).

### Panel technology

A **webview view** (chosen) in its own activity-bar container: needs rendering of Markdown, quotes and links that a
TreeView can't show. A chat participant (`vscode.chat`) was rejected: it ties the feature to Copilot Chat being
installed and its UI, and the thread is Prime's shared project chat, not a VS Code-owned conversation.

### Bundler and tests

**esbuild** (one dev dependency, fast, single-file bundle) over webpack/rollup. Unit tests with Node's built-in
`node:test` on the pure modules (compiled by the same esbuild call), no test framework dependency. No
`@vscode/test-electron` integration tests: they download VS Code (network), which CI rules and AGENTS.md avoid; the
VS Code-facing layer is kept thin instead.

## Design

### 1. Server: personal API tokens

**Store** — a `TokenStore` section in `auth.rs`, next to `UserStore` and `SessionStore` (the file stays one module;
turning it into a directory would move unrelated code).

```rust
pub struct ApiToken {          // <data-dir>/api_tokens.json, written with write_json_atomic
    pub id: String,            // short random id (12 url-safe chars), shown in the UI, used to revoke
    pub username: String,
    pub name: String,          // "VS Code on laptop", 1-64 chars
    pub hash: String,          // sha256_hex of the full token; the token itself is never stored
    pub prefix: String,        // first 12 chars of the token ("forge_pat_ab"), to recognise it in a list
    pub created_at: DateTime<Utc>,
    pub expires_at: Option<DateTime<Utc>>,
    pub last_used_at: Option<DateTime<Utc>>,
}
```

- Token format: `forge_pat_` + 32 random bytes base64url (`URL_SAFE_NO_PAD`, like session tokens). The prefix makes
  leaked tokens greppable by secret scanners.
- `TokenStore { create(username, name, expires_days) -> (ApiToken, String), list(username), revoke(username, id),
  revoke_user(username), lookup(token) -> Option<String /*username*/> }`. Lookup is a `HashMap<hash, ApiToken>` hit (the
  hash is of a 256-bit random value, so no timing concern), rejects expired tokens. `last_used_at` is updated in memory
  and persisted at most once per hour per token (so every request doesn't write a file).
- Limits: at most 20 tokens per user; `expires_days` ∈ {30, 90, 365} or none (default 90 in the UI).

**Identity** — `AuthMethod::Token`. In `Auth::identify`, after the cookie check: `Authorization: Bearer <t>` →
`tokens.lookup` → `principal_for(username, AuthMethod::Token)`. Since `principal_for` reads the user store, the token
gets the user's **current** role, and disabling the user disables their tokens immediately. A bearer value that isn't
a valid token is `Unauthenticated` (no fallback to Basic). The guard runs Bearer lookups inline (no PBKDF2, so no
`blocking`); today any `Authorization` header goes through `s.blocking`; restrict that to `Basic`. Token requests are
not cookie requests, so no CSRF header is required (same as Basic). In open mode (no users) Bearer headers are ignored
like everything else.

**Lifecycle** — `DELETE /api/users/{name}` also calls `tokens.revoke_user`. Password changes and role changes keep
tokens (role changes take effect live through `principal_for`); documented in README "Security".

**Routes** (in `users_api.rs`, next to `/auth/password`):

```
GET    /api/auth/tokens               -> { tokens: [{id, name, prefix, created_at, expires_at, last_used_at}] }   own tokens
POST   /api/auth/tokens {name, expires_days?} -> 201 { token: "<full token, shown once>", info: {...} }
DELETE /api/auth/tokens/{id}          -> { ok }   own token; 404 if not yours
```

- `required_role`: `p if p == "/auth/tokens" || p.starts_with("/auth/tokens/") => Some(Role::Viewer)` (otherwise POST
  and DELETE would need operator; every user may manage their own tokens).
- `POST` refuses `AuthMethod::Token` (403 "create tokens from the Forge UI"): a leaked token must not mint more tokens
  that survive its revocation. `AuthMethod::Open` is refused with 400 ("authentication is not enabled"), as `login` does.
- Admin views of other users' tokens are out of scope; removing or disabling the user is the admin's revoke.

**Tests** — unit tests in `auth.rs`'s test module: create/lookup/revoke, expiry, hash-only at rest (file contains no
token), disabled/removed user → `Unauthenticated`, role change visible, per-user limit. `route_policy.rs` rows for the
three routes (anonymous 401; GET 200 for all roles; POST 422 with the empty body; DELETE 404 for a placeholder id).
An integration test in `crates/forge-server/tests/` (`api_tokens.rs`): create via Basic → call `GET /api/projects` with
the bearer token → POST chat without `X-Forge-Request` → revoke → 401; a token can't create a token.

### 2. UI: API tokens dialog

`UserMenu.tsx` gets an "API tokens" item next to "Change password", opening `ApiTokensDialog.tsx`
(`ui/src/components/`): list (name, prefix…, created, expires, last used, Revoke), a create form (name, expiry select),
and after creation the full token once with a copy button and the note "it won't be shown again". Hidden when
`auth_enabled` is false. Client methods `listTokens/createToken/revokeToken` in `client.ts`, types in
`ui/src/api/types/` (auth domain file). Tests in `ui/tests/` for the dialog's states (list, created-once, revoke).

### 3. Engine + server: code context on chat messages

**Type** — new leaf module `crates/forge-engine/src/types/code_context.rs` (shared leaf types live in `types/`):

```rust
pub struct CodeContext {
    pub source: CodeSource,                 // `vscode` (enum, snake_case; more clients later)
    pub path: String,                       // workspace-relative, forward slashes, no `..`, not absolute
    #[serde(default)] pub ranges: Vec<CodeRange>,   // empty = whole file
    #[serde(default)] pub language: Option<String>, // VS Code languageId
    #[serde(default)] pub branch: Option<String>,
    #[serde(default)] pub commit: Option<String>,   // full or short sha
    #[serde(default)] pub dirty: bool,              // the file has uncommitted changes locally
    #[serde(default)] pub worktree: Option<String>, // Forge worktree id the client resolved to, if any
}
pub struct CodeRange {
    pub start_line: u32,                    // 1-based, inclusive
    pub end_line: u32,
    #[serde(default)] pub code: Option<String>, // the selected text (capped)
    #[serde(default)] pub truncated: bool,
}
```

`CodeContext::validate()` (unit-tested): path relative, normalised, ≤ 1024 chars; 0 < `start_line` ≤ `end_line`;
≤ 20 ranges; total `code` ≤ 64 KiB (the extension caps lower, see below); branch/commit/worktree ≤ 200 chars, no
control characters; language `[A-Za-z0-9_+.-]{1,64}`.

**Storage** — `LogBody::UserMessage` gains
`#[serde(default, skip_serializing_if = "Option::is_none")] context: Option<CodeContext>`. Old transcripts load
unchanged; entries without context serialise as before.

**Rendering for Prime** — `CodeContext::render_for_agent(&self, question: &str, place: Option<&PlaceInfo>) -> String`
in the same module, where `PlaceInfo { label, path, head }` is what the server resolved (main workspace or worktree
`coder/x`, its absolute path on the Forge machine, its HEAD). Output, after the existing `[author] ` prefix:

````text
(from VS Code) about `src/retry.rs:12-20` (rust), branch `feature/x` @ 1a2b3c4, uncommitted local changes; in worktree `coder/x` (D:/work/demo-app-wt/coder-x, HEAD 1a2b3c4)
Why does this retry twice?
```rust
// src/retry.rs:12-20
...the selected code...
```
````

Multiple ranges give one fenced block each; whole-file questions say `about the file `src/retry.rs``; a truncated
block ends with `… (truncated)`. When the client's commit differs from the place's HEAD, or `dirty` is set, the line
says so, so Prime treats the quoted code as what the user sees. Fences use a run of backticks longer than any inside
the code.

**Wiring** — new `ChatManager::send_user_with(project, SendUser { text, author, images, context, place })`;
`send_user` stays as a thin wrapper passing no context, so existing call sites don't change. It stores `text` (the question as typed) and `context` on the entry and routes the rendered text (so the
batch prompt and `steer_line` keep adding `[author]`). It returns `SentMessage { delivery, seq }`. The place is resolved
by the server (it knows worktrees) and passed in as `PlaceInfo`; the engine doesn't call git for this.

**Server** — `ChatBody` gains `context: Option<CodeContext>`. `post_chat`: validates (400 with the message), resolves
`context.worktree` against the project (unknown worktree → ignored with a `place` of the main workspace, not an error:
it may have been merged), reads that place's HEAD (`git rev-parse --short HEAD`, in `s.blocking`), and responds
`{ok, queued, steered, seq}`. `seq` is additive; the UI ignores it today.

**UI rendering** — `Transcript.tsx` renders a user message with `context` as the question plus a quote card per range
(path:lines header, code block, "from VS Code" badge, branch/commit). Types in `ui/src/api/types/` (chat). UI test for
the card. Without the UI change the transcript would show only the question.

**Prime prompt** — `prime_prompt.md`, a short subsection under "Asking the user" or a new "## Questions about code"
(project-agnostic, ~6 lines): messages marked `(from VS Code)` quote the user's code with path and lines relative to the
named workspace or worktree; read the file there before answering; if the user has uncommitted changes or another
commit, trust the quote; answer in chat as usual and cite code as `path:line` or `path:start-end` (relative), which the
user's editor turns into links; don't end the turn with a question the editor can't answer.

**Tests** — `types/code_context.rs` unit tests (validation, rendering of line/selection/multi/whole/truncated, fence
length, dirty/commit mismatch); `chat/tests.rs` (or the engine integration tests with the fake runtime): the stored
entry has `context` and the plain `text`, Prime's prompt has the rendered header, `seq` matches the entry; server
integration test: invalid context → 400, valid → entry with context in `GET .../chat`.

### 4. Server: workspace resolution

```
GET /api/workspaces/resolve?path=<abs folder>&remote=<url>&branch=<name>    (viewer)
 -> { matches: [ { project, project_name, worktree: null | {id, branch, path}, match: "path" | "repo_branch" | "repo",
                   root: "<abs path on the Forge machine>", subdir: "<relative subfolder or empty>" } ] }
```

Not under `/projects/...`, so it can't shadow a project id. Implemented in `projects_api.rs` (or a small
`workspaces_api.rs` if it grows past ~80 lines), the matching itself as a pure function in
`crates/forge-engine/src/worktrees/resolve.rs` (unit-tested without git):

1. **Path** (`path` given): normalise both sides (forward slashes, trailing slash trimmed, case-insensitive on Windows
   and for drive letters). A candidate matches when `path` equals or is inside its root. Roots: every project
   workspace and every worktree path of every non-archived project. The longest root wins (a worktree under a
   workspace beats the workspace); ties are all returned. `subdir` is the remainder, so the extension can prefix
   workspace-relative paths when the user opened a subfolder.
2. **Repo** (only if no path match and `remote` given): normalise remote URLs (`git@host:org/repo(.git)` and
   `https://user@host/org/repo(.git)` → `host/org/repo`, lowercase host, no credentials). Forge reads each project
   workspace's `remote.origin.url` (`git config --get`, cached per project for 60 s; projects are few). For projects
   with the same repo: a worktree whose `branch` equals `branch` → `repo_branch`; the main workspace whose current
   branch (`git::current_branch`) equals `branch` → `repo_branch`; otherwise the project itself with `repo`.

Viewers already see workspace paths in `GET /api/projects`, so returning `root` leaks nothing new. Route-policy row:
`GET /workspaces/resolve` → `[401, 200, 200, 200]`. Server test with two local git repositories (one with a worktree)
covering path, worktree-beats-workspace, subdir and repo+branch matches.

### 5. The extension (`extensions/vscode/`)

```
extensions/vscode/
  package.json          name forge-vscode, displayName "Claude Forge", publisher claude-forge, license "MIT OR Apache-2.0",
                        engines.vscode ^1.90.0, extensionKind ["workspace"], main dist/extension.js
  tsconfig.json  esbuild.mjs  .vscodeignore  .gitignore (dist/, *.vsix, node_modules/)
  README.md  LICENSE-MIT  LICENSE-APACHE (copies; vsce needs them in the package)
  media/ forge.svg  panel.css  panel.js (webview script, plain JS, no framework)
  src/
    extension.ts        activate(): register commands, the view provider, CodeLens provider, status bar item
    api.ts              ForgeClient: fetch + bearer, typed calls (me, resolve, chat get/post, tokens none), errors → messages
    sse.ts              tiny SSE parser over a fetch ReadableStream (event/data/id, reconnect with backoff)  [pure]
    context.ts          build CodeContext from selections/document; size caps; path normalisation      [pure]
    mapping.ts          choose among resolve candidates; per-folder memory in workspaceState            [pure core]
    git.ts              branch/commit/dirty/remote from the built-in vscode.git extension API (getAPI(1))
    thread.ts           chat entries → panel items (user msgs with context, Prime text, compact notices)  [pure]
    refs.ts             find `path:12`, `path:12-20`, `path#L12` refs in answer text; map Forge-absolute paths
                        under the matched root to workspace-relative                                    [pure]
    markdown.ts         minimal escaped Markdown → HTML (paragraphs, fences, inline code, bold/italic, links, lists) [pure]
    panel.ts            WebviewViewProvider: CSP with nonce, postMessage protocol, open-file / open-in-Forge handlers
    codelens.ts         "Forge: 2 questions" above ranges that have questions from this workspace
  test/  *.test.ts      node:test unit tests for the [pure] modules
```

**Dependencies** (all dev): `typescript`, `esbuild`, `@types/vscode`, `@types/node`, `@vscode/vsce`. Runtime: none
(Node's global `fetch` in VS Code's extension host).

**Scripts**: `npm run typecheck` (tsc --noEmit), `npm test` (esbuild bundles `test/*.test.ts` to `dist-test/`, then
`node --test dist-test`), `npm run build` = typecheck + bundle + `vsce package --no-dependencies -o dist/forge-vscode.vsix`.

**Commands and UI** (`package.json` contributes):

| Command | Where |
|---|---|
| `forge.askPrime` "Forge: Ask Prime about this" | command palette; `editor/context`; `explorer/context` (files only, `!explorerResourceIsFolder`); `editor/title/context` (tab); keybinding `ctrl+alt+q` / `cmd+alt+q` when `editorTextFocus` (rebindable) |
| `forge.signIn` "Forge: Sign in (API token)" | palette; panel button |
| `forge.signOut`, `forge.selectProject` "Forge: Choose project/worktree for this folder", `forge.openInForge`, `forge.showPanel` | palette / panel |

`forge.askPrime(uri?)`:

- From an editor without `uri` or with the active editor's uri: each non-empty selection is a range (multiple cursors
  → several ranges, merged when they overlap); no selection → the cursor line. From the explorer/tab (a `uri` that
  isn't the active editor), or when the user picks "whole file" → whole file.
- Rejects untitled files and files outside the workspace folders with a message.
- Input box (`showInputBox`, single line; longer follow-ups go through the panel's text box), prompt
  "Ask Prime about `src/retry.rs:12-20`"; Enter sends, Escape cancels.
- Code caps (setting `forge.maxCodeBytes`, default 16 KiB, max 60 KiB): ranges are filled in order until the budget is
  used; the rest are sent with lines but `code` truncated/omitted and `truncated: true`. Whole file: code included if
  it fits, otherwise the first lines that fit, marked truncated (Prime reads the file itself anyway).
- Path: `asRelativePath(uri, false)` with forward slashes, prefixed with the resolved `subdir` when the opened folder
  is a subfolder of the Forge root.
- Git (`git.ts`): repository for the file → `HEAD.name`, `HEAD.commit`, dirty = the file is in `workingTreeChanges` or
  `indexChanges`, remote = `origin` fetch URL. Missing git extension or not a repo → fields omitted.
- POST `/api/projects/{id}/chat {text, context}`; on success the panel opens and scrolls to the new `seq`.

**Panel** (webview view `forge.chat` in an activity-bar container "Claude Forge"):

- Header: project (and worktree) name, connection state, "Open in Forge", project picker.
- Thread: GET snapshot via the SSE stream `/api/projects/{id}/chat/events` (the existing `snapshot` + `entry` +
  `status` events). Shows `user_message` (author, question, quote cards from `context`), `agent_text` (Markdown),
  notices collapsed to one line, `tool_use` summarised as "Prime is working…" while `status.busy`. A filter toggle
  "VS Code questions only" shows only messages with `context.source == vscode` and the Prime text up to the next user
  message. The view keeps the last 300 entries.
- "Streaming" means entries appear as Prime produces them (one `agent_text` per assistant message), the same
  granularity as the Forge UI; there are no token deltas in the API.
- Each message has "Open in Forge" → `vscode.env.openExternal(asExternalUri(<forge.url>/#/projects/<id>?msg=<seq>))`
  (`asExternalUri` so a Forge on the remote host's loopback works through port forwarding).
- Code references in Prime's text (`refs.ts`) become links; clicking posts `{type: "open", path, start, end}` to the
  extension, which opens the file (relative to the workspace folder, after removing `subdir`) and reveals/selects the
  lines. Absolute Forge paths under the matched `root` are made relative first; anything else stays text.
- A text box at the bottom sends a plain follow-up (no context) to the same chat.
- Webview security: CSP `default-src 'none'; style-src ${cspSource}; script-src 'nonce-…'`, all Markdown HTML escaped,
  links only to `http(s)` (opened via the extension), no `enableCommandUris`.

**CodeLens** (setting `forge.codeLens`, default on): for the active document, messages in the loaded thread whose
`context.path` equals the document's relative path → one lens per distinct range start "Forge: N question(s)"; click
focuses the panel on the latest. Lenses go stale when the file changes; they are a hint, not anchored comments.

**Mapping** (`mapping.ts`):

1. On activation and when folders change: `GET /api/auth/me` (connection + role), then for each workspace folder
   `GET /api/workspaces/resolve?path=&remote=&branch=`.
2. One `path` match → use it. Several, or only `repo`/`repo_branch` matches → if exactly one `repo_branch`, use it;
   otherwise the status bar shows "Forge: choose project" and `forge.selectProject` offers a quick pick (project ·
   worktree · match kind). The choice is remembered per folder in `workspaceState` (keyed by folder URI) and re-checked
   against the next resolve result.
3. No match → status bar "Forge: no project", picker over `GET /api/projects` as a fallback (sends paths as
   workspace-relative, no worktree).
4. Branch changes (git API `onDidChange`) re-resolve.

**Settings** (`contributes.configuration`): `forge.url` (default empty, so the repo carries no deployment's port; the
sign-in command asks for it), `forge.auth` (`token` | `none`; `none` for a
local Forge without users), `forge.maxCodeBytes`, `forge.codeLens`. The token lives only in `context.secrets`
(SecretStorage) under `forge.token:<url>`; it never goes into settings. `forge.signIn` asks for the URL (if unset) and the
token (password input), checks it with `/api/auth/me`, and stores it. A 401 later prompts to sign in again.

**Errors** shown as notifications with the server's `error` text: 403 on POST chat ("asking Prime needs the
`<prime_role>` role", from `/auth/me` policy), archived/paused project (409), unreachable Forge.

### 6. CI, docs, screenshots

- `.github/workflows/ci.yml`: job `vscode-extension` (ubuntu-latest; working directory `extensions/vscode`):
  `npm ci`, `npm test`, `npm run build`, `actions/upload-artifact` of `dist/forge-vscode.vsix`. Commit
  `package-lock.json`.
- `README.md`: feature-tour section "VS Code extension" (what it does, a screenshot of the panel if feasible, see
  below), installation ("Extensions: Install from VSIX…" with the CI artifact or a local `npm run build`), setup (URL,
  token from the user menu), "Security" bullet for API tokens; Concepts unchanged.
- `extensions/vscode/README.md`: install, setup, commands, settings, how mapping works, remote scenarios.
- `docs/projects-api.md`: the token routes, `context`/`seq` on chat, `context` on `user_message` entries,
  `/workspaces/resolve`. `ARCHITECTURE.md`: `extensions/vscode` and the flow. `AGENTS.md`: `extensions/vscode` in the
  layout and its test commands under "Testing". `CONTRIBUTING.md`: building and testing the extension. `SECURITY.md`:
  API tokens.
- Screenshots: the API tokens dialog and a chat with a VS Code quote card can be captured by `scripts/screenshots.ps1`
  (seed a message with `context` through `POST .../chat`; the fake runtime answers). A screenshot of VS Code itself is
  not scripted (it would need a VS Code install in the script); the extension README uses text and the Forge-side
  image. See open question 2.

## Implementation steps (one commit each)

1. `server: personal API tokens` — `TokenStore`, Bearer identity, routes, user removal revokes, unit + integration
   tests, route_policy rows, projects-api.md / README Security / SECURITY.md.
2. `ui: API tokens dialog in the user menu` — dialog, client, types, tests.
3. `engine: code context on Prime chat messages` — `types/code_context.rs`, `UserMessage.context`, `send_user_with`,
   rendering, tests; server `ChatBody.context`, place/HEAD, `seq` in the response; prime_prompt.md; projects-api.md.
4. `server: resolve a folder to a project or worktree` — `worktrees/resolve.rs`, the route, tests, route_policy row, docs.
5. `ui: show code quotes from VS Code in the chat` — Transcript card, tests; screenshots.
6. `vscode: extension scaffold, pure modules and tests` — package, build, `sse/context/mapping/thread/refs/markdown`.
7. `vscode: commands, panel, mapping and CodeLens` — the VS Code layer, extension README.
8. `ci: build and test the VS Code extension` + README/ARCHITECTURE/AGENTS/CONTRIBUTING.

## Testing

- Rust: unit tests in `auth.rs`, `types/code_context.rs`, `worktrees/resolve.rs`; engine chat test with the fake
  runtime; server integration tests `api_tokens.rs` and resolve/chat-context tests; `route_policy.rs` rows for 4 new
  routes. No MCP tool changes, so `mcp_surfaces.rs` is unchanged.
- UI: `ui/tests` for the tokens dialog and the quote card; `npm test`, `npm run build`.
- Extension: `node:test` for SSE parsing (chunk boundaries, multi-line data, comments/heartbeats, reconnect),
  context building (single/multi/whole, overlap merge, caps, subdir prefix, Windows paths), mapping choice, thread
  building and the VS Code filter, refs (relative, absolute-under-root, `#L`, ranges, false positives like URLs and
  times `12:30`), Markdown escaping (no HTML injection). `npm run build` produces the `.vsix`.
- Manual check before review: install the `.vsix` in VS Code, point it at a test Forge on a port in 7390-7399 with its
  own data dir and a fake runtime, ask about a selection, see the quote in Forge and the reply in the panel.

## Not in scope

- Inline comment threads (VS Code Comments API), review comments, approve/merge from VS Code, questions from Forge
  shown in VS Code (the API pieces exist; the UI comes with the review backlog).
- Admin management of other users' tokens; token scopes narrower than the user's role.
- Token-level streaming of Prime's text; asking workers other than Prime; images from VS Code.
- Publishing to the Marketplace (`vsce publish`); the `.vsix` is built in CI and installed by hand.
- VS Code integration tests in a real editor (network download).
- Running the extension in the UI host for Remote-SSH with Forge on the *local* machine (`extensionKind` is
  `workspace`: Forge must be reachable from where the workspace lives); documented.

## Open questions

1. **Keybinding**: `ctrl+alt+q` / `cmd+alt+q` proposed; fine, or another chord?
2. **Screenshots**: is a Forge-side screenshot (tokens dialog + chat quote card) enough for the README, or should the
   script also capture VS Code (needs VS Code installed on the machine that runs `screenshots.ps1`)?
3. **Default token expiry** 90 days with "never" allowed; or forbid non-expiring tokens?
4. **CI OS**: the extension job on ubuntu only (pure TypeScript), or also windows-latest like the UI job?
