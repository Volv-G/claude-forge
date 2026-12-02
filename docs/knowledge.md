# Knowledge base

Agents keep what they find instead of re-investigating it. Notes are small
Markdown documents, searched by hybrid full-text + vector search, recalled
automatically into prompts and on demand.

Decisions: the embedding model is **local** (offline, free, nothing leaves the
machine); agents get **auto-recall** into their prompts and an on-demand
`recall` tool; **only the `investigator` role writes** (`remember`); notes in
the **global** KB need the user's approval, project notes don't.

## Scopes and storage

| scope | file |
|---|---|
| project | `<data>/projects/<id>/knowledge.db` |
| global | `<data>/knowledge/global.db` |

SQLite through `rusqlite` (bundled, FTS5), WAL mode, one connection per scope
behind a mutex; all database and embedding work runs in `spawn_blocking`.

* `notes`: `id` (uuid), `scope`, `title`, `body` (markdown), `tags` (json),
  `author` `{kind: agent|user, name, worker?, worktree?}`, `source`
  `{run_id?, exec_id?, project?}`, `refs` `{files: [path], commit?: sha}`,
  `status` (`active | pending_approval | rejected | archived | superseded`), `supersedes`, `superseded_by`, `created_at`,
  `updated_at`, `recall_count`, `last_recalled_at` (plus bookkeeping for the
  approval question of a pending global note).
* `notes_fts`: FTS5 over title, body, tags (`porter unicode61`).
* `embeddings`: `note_id`, `model`, `dim`, `vector` (f32 little-endian BLOB).

Vector search is a brute-force dot product over the scope's unit vectors (fine
up to ~100k notes). The vectors of a scope are kept in memory, loaded lazily
and updated on every write.

### Revisions, not overwrites

Nothing is overwritten when a note is updated (a dedupe hit, `update_id`,
`update_note`, or a user's edit of the text): a **new revision** row is written
(`supersedes` -> the old id), the old row becomes `superseded` with
`superseded_by` -> the new id, and the recall count carries over. Recall and
auto-recall only see current (`active`) notes; the history is available through
`get_note` (`revisions`) and the REST detail (`history`). Status-only changes
(archive, approve, reject) and tag-less edits of pending notes happen in place;
`DELETE` by a user removes a row for good.

### Store and index are separate

Persistence is behind the `NoteStore` trait (`get`, `put`, `list`, `history`,
`delete`); SQLite (`notes` table) is one backend. The search index (FTS5 and
vectors) is derived from the store and can be rebuilt from it:
`Knowledge::reindex(scope, project)` re-creates the full-text index and
re-embeds missing vectors. A different source of truth (for example Markdown
files) can be added as another `NoteStore` without touching search.
Consolidation ("dreaming") and usefulness feedback beyond `recall_count` are not
part of this version.

## Embeddings

`fastembed` (ONNX runtime) with `all-MiniLM-L6-v2` (384 dims, ~90 MB), stored
under `<data>/models/` (override with `FORGE_KNOWLEDGE_MODEL_DIR`), downloaded
once on first use by the Forge service account. `Knowledge::start_model()`
(called by `forge serve`) loads it on a background thread; embedding runs in
`spawn_blocking`.

If the model is unavailable (offline, download failed) everything still works
with full-text only; `GET /api/knowledge/status` says so (`model.state`:
`ready | downloading | unavailable | not_started`, the error, note counts per
scope and status, number of vectors). The load is retried every 10 minutes
while unavailable. Once the model is ready a background job embeds notes
without vectors, and re-embeds every note whose vector was made by another
model name.

## Search: `recall(query, scope = both, k = 5, tags?)`

Only `active` notes are searched.

1. FTS5 BM25 over the query's words (an identifier such as `merge_worktree` or
   `CARGO_TARGET_DIR` is split on punctuation and also searched as a phrase).
2. Vector cosine of the query embedding against the scope's vectors.
3. Reciprocal rank fusion (`1/(60+rank)`) of both rankings.
4. Typo tolerance: when full-text finds fewer than `k` notes, query terms
   missing from the index are expanded with close terms from the FTS5 vocabulary
   (edit distance 1, or 2 for long words; prefixes), then the search is
   repeated.

A hit has `id, scope, title, snippet` (FTS hits highlight matches with `⟦…⟧`),
`score` (0..1), `cosine?`, `bm25?`, `tags`, `author`, `source`, `refs`,
`created_at/updated_at`, `age_days`, `recall_count` and **freshness**: with
`refs.files` and `refs.commit` set and a git workspace, `stale: true` when any
referenced file changed between the commit and `HEAD`
(`git diff --name-only <commit>..HEAD -- <files>`, cached per
`(commit, HEAD, files)`). Global notes are not checked.

## Writing (investigator only)

`remember(scope, title, body, tags?, refs?: {files, commit?}, update_id?)`

* Only on the per-execution MCP endpoint of agent nodes whose worker has
  `kind: investigator`. Prime and every other agent get: "only the investigator
  records knowledge; ask it via the `investigate` pipeline".
* Limits: title 200 chars, body 20 KB, 20 tags (tags: 40 chars, lowercase).
* Secrets are refused: `sk-ant-…`, other `sk-…` keys, `ghp_…`/`github_pat_…`,
  AWS keys, Slack tokens, JWTs, `Bearer …`, `password=`/`secret=`/`api_key=`…
  with a value, private key blocks.
* Near-duplicates (same normalised title, or cosine > 0.9) in the same scope are
  replaced by a new revision (below); the result says which (`updated: true`, `id`, `supersedes`).
  `update_id` updates a given note. Global notes are not updated by agents: a
  duplicate of an active global note is reported (`duplicate_of`) and nothing
  is written.
* `scope: global` creates the note as `pending_approval` and asks the user via
  `ask_human` in the project chat: *Approve global note "<title>"?* (body in
  the context; options `Approve` / `Reject`). `Approve` -> active (free text
  with it replaces the body: an edited version); `Reject` -> rejected (free text
  is the reason); free text alone or a dismissal -> rejected. Rejected notes are
  kept for reference. The user can also approve or reject in the Knowledge page.
* `promote(note_id)`: copies a project note to global (pending approval, same
  flow). `update_note(id, …)`: partial update of a project note.

## Auto-recall

Before every agent node (text = the rendered prompt) and every Prime turn
(text = the batched messages) Forge recalls the top 3 notes (both scopes,
relevant ones only: cosine >= 0.38 or BM25 >= 4.0) and appends a compact
**Relevant knowledge** block to the system prompt (title, 1-3 line snippet,
scope, `STALE` marker, id), capped at 1500 characters. `recall_count` is
incremented, and one line (`recalled N knowledge note(s): ids`) goes into the
execution log / chat transcript. Per project: `knowledge.auto_recall` (default
true) and `knowledge.k` (default 3, max 10) through `PATCH /api/projects/{id}`
or `update_project`.

## Investigator role and the `investigate` pipeline

A worker with `kind: investigator` (`define_worker(kind: "investigator")`,
`PATCH /api/projects/{id}/workers/{name}` with `kind`) gets `remember`,
`promote`, `update_note` besides the tools everyone has.

The embedded library pipeline `investigate` (inputs `question`, `context?`) has
one agent node using worker `investigator`; it fails with a clear message
(suggesting `define_worker`) when the project has none. The agent checks
`recall` first; fresh relevant notes answer the question (it cites note ids and
does not re-investigate); otherwise it investigates (code, git log, logs, web),
answers, and records each non-obvious reusable finding with `remember` (small,
focused, with the files and the current commit). Output:
`{ answer, notes_used: [], notes_written: [] }`.

## Tools for everyone

Prime's MCP endpoint and every agent node's endpoint: `recall`, `get_note(id)`,
`list_notes(scope, tags?, limit)`. Prime does not get `remember`; it runs
`investigate` and the Prime prompt has a *Knowledge* section.

## REST

Reading needs a signed-in user; changing needs the `prime_role`.

* `GET /api/knowledge/status`
* `GET /api/projects/{id}/knowledge?q=&tags=&status=&scope=&stale=&limit=` (scope
  `project` (default), `global` or `both`; without `q` newest first)
* `GET /api/knowledge/global?q=&tags=&status=&limit=`
* `GET|PATCH|DELETE /api/projects/{id}/knowledge/notes/{nid}`,
  `GET|PATCH|DELETE /api/knowledge/global/notes/{nid}` (PATCH: `title, body, tags,
  refs, status` — `archived`, `active`, `rejected`; edits re-embed)
* `POST /api/projects/{id}/knowledge/notes/{nid}/promote` (a user's promotion
  is the approval: the global note is active at once)

UI: **Knowledge** page per project (`#/projects/<id>/knowledge`, linked from the
project panel) and a global one (`#/knowledge`, user menu): live search,
filters (tags, scope, stale only, pending approval), note cards, a detail view
with Markdown and edit/archive/delete/promote. Works on phones.
