# The Overseer

A special chat with an agent, the **overseer**, that starts, monitors and controls
**projects** and their **Primes**. The user talks to the overseer most of the time;
it dispatches work to projects. Its page is the home page (`#/overseer`, also `#/`):
the overseer chat on the left, one card per project on the right. A project's own
chat stays at `#/projects/<id>`.

Decisions: the overseer is a NEW agent (not a fork of any Prime; every project keeps
its own Prime). Questions from projects go to the overseer FIRST; it answers what it
can and escalates the rest to the user.

## 1. The overseer agent

A Prime-like Claude Code session that belongs to no project. State lives in
`<data>/overseer/`: `state.json` (session id, model), `overseer.jsonl` (transcript),
`mcp.json`, `images/`, `attachments/` (files attached to its chat and answers), `questions.jsonl` (its own questions to the user). The working
directory is Forge's default workspace; tools are read-only (`Read`, `Glob`, `Grep`,
`WebSearch`, `WebFetch`, `TodoWrite`) plus its MCP server. Admin-only (same
`prime_role` check as projects; default admin).

It reuses `ChatManager` (turn loop, steering, queue, stop, reset, images, status): a
chat has a *kind*, project or overseer (the overseer is the chat with the reserved id
`_overseer`, so `overseer` cannot be a project id). Only the things that differ are
branched: where files live, the system prompt (`overseer_prompt.md`), the tool set, the
MCP config and where the session id is saved. Forge's own messages to the overseer
(events below) use the same delivery path as notices to Prime: steered into a running
turn, else queued, else they start a turn.

## 2. Overseer tools (`/mcp/overseer`)

Loopback + bearer token like Prime's endpoint, refused when the request came through
the reverse proxy.

- see: `list_projects`, `project_status(id)`
- dispatch: `send_to_project(id, message, images?)`: lands in the project's chat as a
  user message by author `overseer` (steered into a busy Prime)
- control: `stop_prime`, `reset_prime`, `set_prime(id, model?, effort?, can_edit?)`, `set_overseer_model(model?, effort?)`,
  `attach_session(id, session_id)`, `pause_project(id, cancel_runs?)`,
  `resume_project`, `cancel_run(project, run_id)`
- projects: `create_project`, `archive_project`, `unarchive_project`, `set_workspace(project, path)` (change the workspace folder: same checks as the REST route; refused with worktrees of the old workspace, active runs or a busy Prime; resets Prime and every worker session; never confirms sharing a folder)
- sessions: `list_sessions(query?, workspace?, limit?)` finds restorable Claude Code sessions (see below)
- knowledge: `recall` across all projects and global
- questions: `list_questions`, `answer_question`, `escalate_question`
- `ask_human`, `cancel_question` for its own questions to the user
- `get_usage_hold`: whether Forge waits for a Claude usage limit to reset (read-only)

A **paused** project refuses new Prime turns and new runs (messages queue, nothing is
cancelled unless `cancel_runs: true`) and is shown as paused everywhere.

## 3. Home page

Left: `ChatPanel` for the overseer chat. Right: project cards (name, status line, Prime
dot + model, active runs, open/escalated questions, last activity, spend as
information, paused/archived badges) with a ⋯ menu (open, pause/resume, stop Prime, new
conversation, model / can-edit, archive) and a "New project" button. The cards are the shared
`ProjectCardList` / `ProjectCard` (`ui/src/components/project/ProjectCards.tsx`), laid out in a
responsive grid; the Projects page shows its projects with the same component (`summaryToCard` in
`util/projectCard.ts` adapts a list entry, leaving out what the list does not know: spend, Prime
model and edit rights). Live through
`GET /api/overseer/events` (SSE: overseer chat events plus changed cards and
questions). On phones a Chat | Projects toggle; its Projects tab, like the top bar's
"Projects" entry (from `GET /api/activity`), shows how many projects are active right now
(Prime working or queued, a run running, a worker busy; paused, archived and idle projects
don't count), hidden at 0. The count is `countActiveProjects` in `ui/src/util/activity.ts`.

API: `GET /api/overseer` (snapshot), `POST /api/overseer/chat` (+ `/stop`, `/reset`,
`/images`, `GET /images/{file}`), `POST/GET /api/overseer/attachments`, `GET/DELETE /api/overseer/attachments/{att}`
(files attached to its chat and answers; the overseer reads them with `--add-dir` on that folder; forwarding them
to a project is not supported: describe what matters in the task), `GET /api/overseer/events`,
`POST /api/projects/{id}/pause|resume`, `POST /api/overseer/questions/{qid}/answer|dismiss`.

## 4. Project status line

Prime's tool `set_status(text)` (≤ 140 chars: what the project focuses on / waits
for) is stored as `status` in `project.json`; shown on the cards and in the project
panel. Prime updates it at the end of a turn when the focus changed.

## 5. Results flow back

The overseer receives compact events from all projects: run finished / failed /
cancelled, question opened / answered / escalated, project paused / resumed, and when a
Prime turn that handled an `overseer` message ends: `[project <id>] <first ~600 chars of
Prime's final reply>`. Bursts are coalesced per project (30 s window; urgent events,
i.e. a question awaiting triage, flush at once); progress notices are skipped; the
overseer's own actions don't echo back.

Claude usage limits (docs/design/usage-limits.md): when the Forge-wide hold starts, the overseer's chat gets a notice
("Claude usage limit reached (5-hour) by <who>; agent sessions are paused until <time>"), not a turn, since a turn
would only wait. When the hold ends (a probe succeeded), the overseer gets one message: "[forge] The Claude usage limit
hold from <since> to <now> has ended (<scope or who paused>). <n> agent node(s) and <m> chat turn(s) resumed." A
manual hold ("Pause agents until") gets the same two messages.

## 6. Question triage

`ask_human` from a project's Prime or workers creates the question as before, but
with `triage: "overseer"` it is not shown to the user; the overseer gets
`question.opened` with project, question, options and context. It answers with
`answer_question` (recorded in the project chat as answered by `overseer`, delivered
to the asker exactly like a user answer) or `escalate_question(note)` (`triage:
"escalated"` with the note; the user then sees the normal dialog tagged with the
project and the note). Falls back to the user when the overseer is unavailable (no
runtime / MCP base, last turn failed) and after 10 minutes without a decision.

Never triaged (go straight to the user): global knowledge approvals, consolidation
approvals, anything asked with `direct: true` (Prime's prompt: use it for approvals and
manual steps) or with a `Done…` option. `cancel_question(qid)` lets any agent withdraw
its own open question.

## 7. Finding sessions to restore

`list_sessions(query?, workspace?, limit = 20)` (also on Prime's MCP endpoint, and
`GET /api/sessions?q=&workspace=&limit=` for admins) scans the session stores the server
can read: the service account's `~/.claude/projects/*/*.jsonl` (`CLAUDE_CONFIG_DIR`
respected) and every `--sessions-dir` (a projects root with sub-folders, or one project
folder). Newest first, each hit has `session_id`, `folder`, `workspace` (the real `cwd`
from the transcript; decoded from the folder name, `workspace_exact: false`, when absent),
`title` (latest `ai-title`/`summary`), `first_user_message` (~200 chars, command/meta/tool
lines skipped), `last_modified`, `size_bytes`, `message_count` (user + assistant entries),
`store` (`account` or the sessions dir) and `path`.

`query` is a case-insensitive substring of workspace, title, first message or folder;
`workspace` is a case-insensitive path prefix (`/` and `\` equivalent, spaces fine).
Transcripts are streamed (messages are counted by substring, only the head and the title
lines are parsed) and results are cached by path, mtime and size. An empty result lists
the folders searched and says that sessions in other users' profiles only appear after
`deploy\grant-sessions.ps1 -Folder <folder>` (or `-AllProjects` for a user's whole
`.claude\projects`; WARNING: every agent running as the service account can then read ALL
transcripts there, sensitive content included).

To restore: pass the id to `create_project(name, workspace, resume_session)`, to
`attach_session(id, session_id)`, or pick it in the UI ("find session…" in the new-project
form, which also fills the workspace, and next to "attach session…" in a project). Prime
then continues a fork of it (`fork_from` / `resumed_from` are set).
