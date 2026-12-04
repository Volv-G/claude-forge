# Knowledge base

Agents keep what they find instead of re-investigating it. Notes are small
Markdown **files**, searched by hybrid full-text + vector search, recalled
automatically into prompts and on demand, rated by the agents that use them,
and tidied up by a scheduled consolidation.

Decisions: the embedding model is **local** (offline, free, nothing leaves the
machine); the **Markdown files are the source of truth** (the SQLite database
is only an index); agents get **auto-recall** into their prompts and an
on-demand `recall` tool; **only the `investigator` role writes** (`remember`);
notes in the **global** KB need the user's approval, project notes don't.

## Files are the source of truth

| scope | notes | index |
|---|---|---|
| project | `<data>/projects/<id>/knowledge/notes/<note id>.md` | `<data>/projects/<id>/knowledge/index.db` |
| global | `<data>/knowledge/notes/<note id>.md` | `<data>/knowledge/index.db` |

One file per note: a YAML front matter and the Markdown body.

```markdown
---
id: 0a1b2c3d-1111-2222-3333-444455556666
title: How does merge_worktree work?
tags:
- git
- worktrees
author:
  kind: agent
  name: investigator
  worker: investigator   # the role that wrote it
source:
  run_id: r1
  project: forge
refs:
  files:
  - crates/forge-engine/src/worktrees.rs
  commit: abcdef1234
status: active          # active | pending_approval | rejected | archived | superseded
supersedes: <older note id>        # optional
superseded_by: <newer note id>     # optional
created_at: 2026-12-02T10:00:00Z
updated_at: 2026-12-02T10:00:00Z
---

It rebases the branch onto the base and fast-forwards it. ...
```

Optional extra keys: `merged_from` (ids of further notes a merge replaced),
`approval` (the question that approves a pending global note), `reject_reason`,
`promoted_from`, `archive_reason`. Counters (recalls, feedback) are **not** in
the file: they belong to the index.

The file name is the id (`[A-Za-z0-9_-]`, anything else is ignored). Files are
written **atomically** (temp file in the same directory, `fsync`, rename), always
**before** the index is updated. A plain `.md` file without front matter that
somebody drops into `notes/` is a note too (id = file name, title = its first
`# heading`, status active); a file whose front matter does not parse is skipped
with a warning and keeps its old index entry.

Agents and users may edit these files with normal tools (a text editor, `git`,
an agent with file access). Edit the text freely; keep `id` as it is (the file
name wins) and set `updated_at` if you care about ordering.

### The index can be deleted and rebuilt

`index.db` (SQLite through `rusqlite`, bundled, FTS5, WAL) holds an index row per
note (a copy of the file's fields), the FTS5 table (`porter unicode61`), the
embeddings (`f32` little-endian BLOBs of 384 dims), the feedback counters and
ratings, and for every row the mtime and size of its file. It is derived from the
files:

* `Knowledge::reindex(scope, project)` re-reads **every** file, rebuilds the
  full-text index and embeds what lacks a vector.
* **At startup and every minute** (and, at most every 2 seconds, whenever a
  scope is read) Forge compares the mtime/size of the files with the index
  (a directory listing, no file is read unless it changed): new and changed
  files are indexed (and re-embedded when the text changed), index entries of
  deleted files are dropped.
* Deleting `index.db` is safe: the next access recreates it from the files
  (only the usage counters and rating comments are lost). An index of another
  layout (`PRAGMA user_version`) is dropped and rebuilt the same way. An old
  `knowledge.db` from the first (SQLite-as-store) version is not read and not
  touched; no notes were ever written to it in production.

Persistence is behind the `NoteStore` trait (`get`, `put`, `list`, `history`,
`delete`); `FileStore` is the implementation. The `ScopeStore` pairs it with the
index (`ScopeDb`): `put` = file first, then index.

Vector search is a brute-force dot product over the scope's unit vectors (fine
up to ~100k notes), kept in memory, loaded lazily and updated on every write.
All file, database and embedding work runs in `spawn_blocking`.

### Revisions, not overwrites

Nothing is overwritten when a note is corrected (a dedupe hit, `update_id`,
`update_note`, a merge, or a user's edit of the text): a **new note file** is
written with `supersedes: <old id>`; the old file is kept, with
`status: superseded` and `superseded_by: <new id>`. The recall count and the
feedback counters carry over. Recall and auto-recall only see `active` notes.
The revision chain (oldest first) is `Knowledge::history(note_id)`, shown in the
note detail of the UI (`history` in the REST detail) and as `revisions` in
`get_note`. Status-only changes (archive, approve, reject) happen in place. Only
an explicit user **delete** removes a file (the old revisions stay).

## Embeddings

`fastembed` (ONNX runtime) with `all-MiniLM-L6-v2` (384 dims, ~90 MB), stored
under `<data>/models/` (override with `FORGE_KNOWLEDGE_MODEL_DIR`), downloaded
once on first use by the Forge service account. `Knowledge::start_model()`
(called by `forge serve`) loads it on a background thread and starts the index
sync thread; embedding runs in `spawn_blocking`.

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
`created_at/updated_at`, `age_days`, `recall_count`, the feedback counters
`used / irrelevant / wrong` and **freshness**: with `refs.files` and
`refs.commit` set and a git workspace, `stale: true` when any referenced file
changed between the commit and `HEAD`
(`git diff --name-only <commit>..HEAD -- <files>`, cached per
`(commit, HEAD, files)`). Global notes are not checked.

## Writing (investigator only)

`remember(scope, title, body, tags?, refs?: {files, commit?}, update_id?)`

* Only on the per-execution MCP endpoint of agent nodes whose role has
  `kind: investigator`. Prime and every other agent get: "only the investigator
  records knowledge; ask it via the `investigate` pipeline".
* Limits: title 200 chars, body 20 KB, 20 tags (tags: 40 chars, lowercase).
* Secrets are refused: `sk-ant-…`, other `sk-…` keys, `ghp_…`/`github_pat_…`,
  AWS keys, Slack tokens, JWTs, `Bearer …`, `password=`/`secret=`/`api_key=`…
  with a value, private key blocks.
* Near-duplicates (same normalised title, or cosine > 0.9) in the same scope are
  replaced by a new revision (above); the result says which (`updated: true`,
  `id`, `supersedes`). `update_id` updates a given note. Global notes are not
  updated by agents: a duplicate of an active global note is reported
  (`duplicate_of`) and nothing is written.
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
scope, `STALE` / `topic page` marker, id), capped at 1500 characters.
It stays conservative:

* ranking multiplies the fused score by the **usefulness factor**
  `max(0.2, (used + 1) / (used + irrelevant + 2))` (below);
* notes with `irrelevant >= 5` and `used == 0` are **excluded from auto-recall**
  (`recall` still finds them);
* **wiki pages** (tag `wiki`, below) that match are preferred: they come first,
  because they summarise the topic.

The block ends by asking the agent to rate notes it relied on or that were
irrelevant/wrong with `rate_note` (one short line). `recall_count` is
incremented, and one line (`recalled N knowledge note(s): ids`) goes into the
execution log / chat transcript. Per project: `knowledge.auto_recall` (default
true) and `knowledge.k` (default 3, max 10) through `PATCH /api/projects/{id}`
or `update_project`.

## Usefulness feedback and decay

`rate_note(id, verdict: used | irrelevant | wrong, comment?)` is available to
**every** agent and to Prime (it is feedback, not writing knowledge). The index
keeps per note `used`, `irrelevant`, `wrong`, `last_used_at` (and the rating
comments); they are shown in the Knowledge UI (note cards and detail, filter
**rarely useful** = `irrelevant >= 2` and more often irrelevant than used) and
in `recall`/`get_note` results.

* `wrong` also posts a chat notice ("<who> reported the knowledge note … as
  wrong: <comment>. Ask the investigator to re-verify it"), and the note becomes
  a candidate of the next consolidation (below).
* Ranking and exclusion from auto-recall: see above.
* The counters live in the index only; a new revision (merge, correction) takes
  over `used`/`irrelevant`/recalls, but not `wrong`.

## Consolidation ("dreaming")

The embedded pipeline **`consolidate`** (inputs `scope: project | global`
(default project), `worker`: the investigator role, default `investigator`) has one agent node run by
the investigator role over **one scope**. It is meant to run on a schedule.
Tools (investigator only; the deterministic part is code, the judgement is the
agent's):

* `consolidation_candidates(scope)`: **duplicate clusters** (same normalised
  title, or vector cosine > 0.85; wiki pages excluded; at most 20 clusters of 6
  notes), **notes to re-verify** (stale references, or rated `wrong`, with the
  comments), the existing wiki pages and the main topics (tags).
* `merge_notes(scope, ids, title, body, tags?, refs?)`: merges 2–10 active notes
  into **one new note** (a new revision superseding all of them: the first
  is `supersedes`, the others `merged_from`; the old files are kept).
* **Re-verification**: the agent reads each flagged note, checks it against the
  referenced files and commits (`git diff <commit>..HEAD`), and then
  `confirm_note(id, commit?)` (clears the `wrong` reports; with the commit it is
  no longer stale), corrects it with `remember(update_id)` (new revision), or
  `archive_note(id, reason)` (status `archived` with `archive_reason`; kept,
  never recalled).
* **Topic wiki pages**: `write_wiki_page(scope, topic, body, tags?, refs?)`
  creates or revises the note `Wiki: <topic>` with tag `wiki`: a short summary
  of the topic's notes with links to them by id (`[title](note:<id>)`). At most
  **10** pages per scope. They are ordinary notes (searchable, versioned) that
  auto-recall prefers.
* The agent returns a short report `{merged, reverified, archived, wiki_pages}`
  and a summary.

**Global scope**: the global KB is changed by the user, so in `scope: global`
`merge_notes`, `archive_note` and `write_wiki_page` only **propose**: nothing is
written. The run then calls `submit_global_changes` once, which asks the user
**one question** ("Apply N proposed change(s) to the global knowledge base?",
the list of changes in the context; `Approve` / `Reject`). `Approve` applies all
of them, `Reject` or a dismissal none (the proposals are kept in
`<data>/knowledge/proposals/` until answered).

Running it:

* **Now**: Prime's `consolidate_now(scope?, role?)` starts the pipeline run
  (like `start_run` with pipeline `consolidate`). It needs a role of kind
  `investigator`.
* **On a schedule**: create a trigger whose source is a *schedule* (for example
  nightly) and whose run target is the pipeline `consolidate` with inputs
  `{scope: "project"}` (add another trigger with `{scope: "global"}` if the global
  KB should be tidied too). Prime does this with its trigger tools after a deploy.

## Investigator role and the `investigate` pipeline

A role with `kind: investigator` (`define_role(kind: "investigator")`,
`PATCH /api/projects/{id}/roles/{name}` with `kind`) gets `remember`,
`promote`, `update_note` and the consolidation tools besides the tools everyone
has.

The embedded library pipeline `investigate` (inputs `question`, `context?`) has
one agent node using role `investigator`; it fails with a clear message
(suggesting `define_role`) when the project has none. The agent checks
`recall` first; fresh relevant notes answer the question (it cites note ids and
does not re-investigate); otherwise it investigates (code, git log, logs, web),
answers, and records each non-obvious reusable finding with `remember` (small,
focused, with the files and the current commit). Output:
`{ answer, notes_used: [], notes_written: [] }`.

## Tools for everyone

Prime's MCP endpoint and every agent node's endpoint: `recall`, `get_note(id)`,
`list_notes(scope, tags?, limit)`, `rate_note`. Prime does not get `remember`;
it runs `investigate` / `consolidate` (`consolidate_now`) and the Prime prompt
has a *Knowledge* section.

## REST

Reading needs a signed-in user; changing needs the `prime_role`.

* `GET /api/knowledge/status`
* `GET /api/projects/{id}/knowledge?q=&tags=&status=&scope=&stale=&rare=&limit=`
  (scope `project` (default), `global` or `both`; without `q` newest first;
  `rare=true`: only rarely useful notes)
* `GET /api/knowledge/global?q=&tags=&status=&limit=`
* `GET|PATCH|DELETE /api/projects/{id}/knowledge/notes/{nid}`,
  `GET|PATCH|DELETE /api/knowledge/global/notes/{nid}` (PATCH: `title, body, tags,
  refs, status` — `archived`, `active`, `rejected`; edits write a new revision
  and re-embed; the GET detail has the revision `history`)
* `POST /api/projects/{id}/knowledge/notes/{nid}/promote` (a user's promotion
  is the approval: the global note is active at once)

UI: **Knowledge** page per project (`#/projects/<id>/knowledge`, linked from the
project panel) and a global one (`#/knowledge`, user menu): live search,
filters (tags, scope, stale only, rarely useful, pending approval), note cards
with the usefulness counters, a detail view with Markdown, the revision history
and edit/archive/delete/promote. Works on phones.
