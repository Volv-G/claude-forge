# Details with a choice in `ask_human`

Status: implemented. Related: [ask-human.md](../ask-human.md), [file-attachments.md](file-attachments.md).

## Problem

A question with options takes a choice, or `Other…` free text that *replaces* the choice. The user often wants
both: "yes, but only for the Windows build" (a choice plus context, a screenshot, a file). Typing it in `Other…`
loses the choice.

## Protocol

* `ask_human` gets `allow_details` (boolean, default `true`) on every surface (Prime MCP, `forge-human` for pipeline
  agents and workers, the overseer, run questions; they share one tool definition). It only matters for questions
  with `options`: a question without options has no details box (its answer is the free text).
* `Question.allow_details` stores it (absent in older stored questions = `true`).
* `Answer.details` (optional text) is stored with the answer, next to `choices`, `text` (`Other…`), `images` and
  `files`. The REST body `POST …/questions/{qid}/answer` takes `details`. The overseer's `answer_question` takes it too.
* Validation (400): details need a question with options and `allow_details`, a choice or `Other…` text to go with
  (details alone are no answer), and at most 20 000 characters. Images and files may be attached when the question takes
  free text *or* details; the details (or the text) refer to them as `[image-1]` / `[file-1]`.

## UI

Under the options a single **Details (optional)** box applies to the chosen option(s), for single and multi select.
It is the answer box of today (paste, drop, paperclip; thumbnails, chips; the same upload endpoints) and shares one
set of attachments with the `Other…` text, so labels never clash. `allow_details: false` hides it. The chat history
renders choice and details separately, the details as Markdown like every answer.

## Delivery

Without details nothing changes (`[human answer to Q3] a; b`, `other: …`). With details the answer text has two
labelled lines, for every asker (Prime's `[human answer to Qn] …`, a blocking tool result `The user answered Qn: …`,
a worker's queued message, the overseer):

```
choice: a; c
details: <text>
```

(`choice:` carries `other: …` when `Other…` was used too.) Attachment lines follow as today: images as image blocks or
paths, files as the `<attached-files>` block with its untrusted-data framing.

## Compatibility

Older questions and answers load unchanged. Agents that don't know the flag get details by default; their
prompts are updated to say the answer may have these lines. Questions whose answer Forge parses itself (review,
knowledge approvals, improvements, backlog decisions) set `allow_details: false`.
