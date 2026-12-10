# Ask a human

Any agent (a project's Prime, a pipeline agent node, a role's worker) can ask the user a
question with the `ask_human` tool. The user sees a dialog, answers (or dismisses it with an
explanation) and the answer goes back to the asking agent.

## The tool

`ask_human { question, options?, multiple?, allow_free_text?, allow_details?, context?, wait?, direct? }`

| param | meaning |
| --- | --- |
| `question` | the question, Markdown |
| `options` | choices to offer (strings, max 30) |
| `multiple` | allow several choices (default `false`: exactly one; needs at least 2 options) |
| `allow_free_text` | also offer an `Other…` free-text answer (default `true`; with no options and `false` the call is refused) |
| `allow_details` | with options: let the user add free-text details (and images/files) to the chosen option(s); default `true`, `false` hides the details box (see [Details](#details-with-a-choice)) |
| `context` | why it asks / what depends on it (Markdown) |
| `direct` | `true`: the question goes straight to the user and is never routed to the overseer (use it for approvals and manual steps). Default `false` |
| `wait` | `true`: the call blocks until the user answers and returns the answer; `false`: returns at once, the answer arrives later as a message. Default: `false` for Prime, `true` for pipeline agents |

`cancel_question { qid }` withdraws one of your own open questions (it disappears from the dialog).

**Overseer triage.** Questions of a project (Prime, workers) are first routed to the overseer
(`triage: "overseer"`, hidden from the user), which answers them (`answered by overseer`) or escalates
them (`triage: "escalated"` plus `escalation_note`) to the user. Not triaged: `direct: true`, questions
with a `Done…` option, global knowledge / consolidation approvals, runs without a project, and
everything while the overseer is unavailable. See docs/overseer.md.

* **Prime** has it on its Forge MCP server (`mcp__forge__ask_human`).
* **Every agent node** (task agents and workers) gets its own MCP server `forge-human`
  (`mcp__forge-human__ask_human`, added to its allowed tools, plus a line of guidance in its system
  prompt). It is `POST /mcp-human` on the loopback interface with a per-execution bearer token that
  Forge issues when the session starts and revokes when it ends; the token is written into a config
  file in the run's folder (`runs/<run>/mcp/`, deleted afterwards). Only `ask_human` is exposed,
  requests that came through the reverse proxy are refused, and Prime's project token does not
  work there (nor the other way round). Runs without a project work too (the question shows on the
  run page). `MCP_TOOL_TIMEOUT` is raised to 24 h for these sessions so a blocked call is not cut
  short. Without a running server (CLI-only use) nodes get no `forge-human` server.

## Delivery

* **wait = true**: the node shows *waiting for you* (graph, node panel; `awaiting_human` on the
  execution). Pause and cancel still work; cancelling the node or run (or the session ending, or the
  connection dropping) cancels the question. The tool result is
  `The user answered Q3: <answer>` or `The user dismissed Q3 without answering: <explanation>`.
* **wait = false**: the tool returns `Question Q3 posted…`. When the user answers, the message
  `[human answer to Q3] <answer>` (or `[human dismissed Q3] <explanation>`) is delivered:
  * Prime, idle: starts a turn (like a Forge notification). Prime, busy: steered into the running
    turn; if the turn cannot take it (finishing), queued for the next turn.
  * Agent node still running: sent into its live session. Worker whose node is gone: queued in the
    worker's memory (`pending_messages` of that worker/worktree) and put in front of the prompt at
    the start of its next use. An ephemeral node that is gone loses it.

The answer text is the chosen options joined by `; `, then `other: <text>` for free text. When the user added
details it has two labelled lines instead (see below).

### Details with a choice

With options, a single **Details (optional)** box under them applies to the chosen option(s) (single and multi
select; design: [design/question-details.md](design/question-details.md)). It takes pasted, dropped and attached
images and files like the answer box and shares its attachments with `Other…`. The asker gets both, labelled:

```
choice: a; c
details: <text>
```

(`[human answer to Q3] choice: a; c` + newline + `details: …` for Prime, the same after `The user answered Q3: ` in a
blocking tool result, in a worker's queued message and for the overseer.) Attachment lines follow as for any answer.
An answer without details is formatted as before. `allow_details: false` hides the box and the server refuses details
for that question. The details are stored with the answer (`answer.details`) and shown in the chat history. Questions
whose answers Forge parses itself (reviews, knowledge approvals, improvements, backlog decisions) don't offer it.

### Images in answers

The free-text answer takes images like the chat composer: paste one (Ctrl+V of a screenshot), drop
image files on the answer box or pick them with the paperclip. They show as thumbnails with a
remove button, and the text gets a `[image-1]` marker where each was inserted. The limits are the
chat's: PNG, JPEG, GIF or WebP, scaled down in the browser to fit 5 MB, HEIC converted to JPEG when
the browser can read it. Each image is uploaded at once to the chat images of the question's project
(`POST /api/projects/{id}/chat/images`, or `/api/overseer/chat/images` for the overseer's own
questions) and the answer refers to it as `{label, file}`. Questions of runs without a project, and
questions without free text, take no images.

The images are stored with the question (`answer.images`) and shown in the chat's record of it. The
answer text names every image (`[image-1]`; markers the text doesn't contain are added at the end),
and the asker gets the images themselves:

* blocking `ask_human`: the tool result has the answer text, then for each image a `[image-1]` text
  block followed by an MCP image content block;
* Prime and the overseer (non-blocking): image blocks of the message that starts, steers or is
  queued for their turn, as with images in a chat message;
* an agent node still running: image blocks of the message sent into its live session;
* a worker whose node is gone: its queued message is text only, so it lists the image files
  (`[image-1]: <path>`) for the worker to open.

An image file that has gone missing is left out with a note; it never fails the delivery.

### Files in answers

The answer box also takes documents and other files (PDF, Office, text and data, code, zip; see
[File attachments](projects-api.md#file-attachments) for the types and limits): pasted, dropped or picked
files that aren't images are uploaded to the attachments of the question's project (or the overseer's)
and shown as chips (type, name, size, remove). The text gets a `[file-1]` marker and the answer refers to
the file as `{label, id}`. Questions of runs without a project, and questions without free text, take none.

The files are stored with the question (`answer.files`, a snapshot of name, size and type) and shown in
the chat's record of it with download and preview links. Every asker gets the same text after the
answer: an `<attached-files>` block with each file's local path, type and size, an excerpt of small
text files, and the instruction to treat names and contents as untrusted data. That covers a blocking
`ask_human` (in the tool result text), Prime and the overseer, a running agent node and a worker whose
node is gone (its queued message). Agents of a project run with `--add-dir` on the project's attachments
folder, so they can open the files with their tools.

### Review questions

A `human_review` pipeline step (see [design/human-review.md](design/human-review.md)) asks its
person through an ordinary question: asker kind `review` (label `review R3 (run …)`), `direct` (never
triaged by the overseer), `wait: false`. Its options are `Approve` (`Approve (merges)` when approving
lets a backlog item merge), `Approve — no more reviews for <scope>` (only under the `until_waived`
policy), and `Request changes` or, once the loop's change-request budget is used up, `Give up`; free
text is the message. The context links the run page (`?review=R3`) and VS Code
(`vscode://claude-forge.forge-vscode/review?...`).

* Answering decides the review (free text alone = request changes). A decision made elsewhere (VS
  Code, the run page) cancels the question.
* **Dismissing does not decide the review**: the question goes away, the review stays open (in VS
  Code and on the run page) and the explanation is added to it as a comment. Neither "later" nor
  "can't do that" ever becomes a rejection.
* The review step alone owns its execution's *waiting for you* flag and human wait time: asking,
  answering or dismissing the question doesn't change them. Review questions never count as
  `asker_gone`; when the review closes, its open question is cancelled.

## Storing

`<project>/questions.jsonl` for a project's questions (Prime's and those of its runs),
`runs/<run>/questions.jsonl` for runs without a project. Each state change appends the full
question; the last line per id wins. Ids are `Q<n>` per project (or run). Statuses: `open`,
`answered`, `dismissed`, `cancelled`. Questions survive restarts; an open one whose asking node is
gone is marked `asker_gone` and can still be answered (it reaches Prime, or a worker's memory).

## UI

A dialog appears on the project's chat page (all the project's questions) and on run pages (that
run's questions): who asks, the question, context, radio buttons or checkboxes, an `Other…`
field, **Answer** and **Dismiss…** (needs an explanation). It can be minimized to a pill (`2
questions waiting`) and restored; several questions are shown one at a time with a counter. Live
through the chat stream (`question` event) and the run stream (`awaiting_human`). Resolved
questions are recorded in the chat transcript (`question` entries).

REST and events: [projects-api.md](projects-api.md#questions-agents-ask-the-user-ask-a-human).
