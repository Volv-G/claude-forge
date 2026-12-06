# Claude Forge for VS Code

Ask your [Claude Forge](https://github.com/Volv-G/claude-forge) project's **Prime** about code without
leaving the editor: select some lines, press `Ctrl+Alt+Q` (`Cmd+Alt+Q` on macOS), type the question. Prime
gets the file's path and lines, the selected code, your branch, commit and whether you have local changes,
and reads the file in its own workspace or worktree. The answer streams into the **Prime** panel, where code
references such as `src/retry.rs:12-20` open the file at those lines.

It also brings Forge's **human reviews** into the editor: when a pipeline step asks you to review a change
or a design document, you get a notification, open the diff, comment on lines and approve or request
changes without leaving VS Code (see [Reviews](#reviews)).

## Install

The extension is not on the Marketplace. Get the `.vsix`:

- **from your Forge** (first choice): user menu (top right) → **VS Code extension** → **Download**
  (`forge-vscode-<version>.vsix`, the version of that Forge; `GET /api/vscode/forge-vscode.vsix` for any
  signed-in user). The dialog also lists the setup steps below, with your Forge's URL to copy. A Forge
  built without the extension says so there;
- from CI: the `forge-vscode-vsix` artifact of a run of the repository's CI workflow, or
- build it: `cd extensions/vscode && npm ci && npm run build` → `dist/forge-vscode.vsix`.

Then in VS Code: **Extensions** view → `…` menu → **Install from VSIX…** (or
`code --install-extension forge-vscode-<version>.vsix`).

The extension's version is Forge's version (`version` in `package.json` equals the workspace version in
`Cargo.toml`; a test checks it), so bump both together.

## Set up

1. In Forge, open the user menu (top right) → **API tokens** (or the **API tokens…** button of the
   **VS Code extension** dialog) → create a token (name it after the machine; it is shown once). The
   token acts as you, with your role; revoke it in the same dialog.
2. In VS Code run **Forge: Sign in (API token)**: enter the Forge URL (as you open it in the browser,
   e.g. `http://127.0.0.1:<port>` or `https://forge.example.com/forge`) and paste the token. The URL goes
   into the `forge.url` setting; the token goes into VS Code's secret storage, never into settings files.
3. Open a folder that is a Forge project's workspace or one of its worktrees (or a clone of the same
   repository). The status bar shows the project the folder maps to.

A local Forge without users (authentication off) needs no token: set `forge.auth` to `none`.

Asking Prime needs the role Forge requires for the Prime chat (`--prime-role`, admin by default); reading
the panel works for every role.

## Commands

| Command | Where |
|---|---|
| **Forge: Ask Prime about this** | editor context menu, command palette, `Ctrl+Alt+Q` / `Cmd+Alt+Q`: the selection (several selections or cursors: each one), or the cursor line |
| **Forge: Ask Prime about this file** | explorer context menu, editor tab context menu, command palette |
| **Forge: Sign in (API token)** / **Forge: Sign out** | command palette, the panel |
| **Forge: Choose project/worktree for this folder** | command palette, status bar, the panel |
| **Forge: Open in Forge** | command palette, the panel (also per message: `↗`) |
| **Forge: Show the Prime panel** | command palette |
| **Forge: Show open reviews** | command palette, the **N reviews** status bar item |
| **Forge: Open review** | command palette, the review's quick pick, `vscode://` links in Forge questions |
| **Forge: Approve** / **Approve (merges)** / **Approve going forward** / **Request changes** / **Give up** | the editor title of a review's documents, the comment thread title, the review's quick pick, command palette (only the ones the review offers) |

The keybinding can be changed in **Keyboard Shortcuts** (`forge.askPrime`).

## The Prime panel

The **Claude Forge** activity-bar view shows the project's Prime chat (the same thread as in Forge) as it
grows: your questions with the quoted code, Prime's answers (one message at a time, like the Forge UI),
Forge's notices in one line each, and "Prime is working…" during a turn. Code references in answers
(`path:12`, `path:12-20`, `path#L12-L20`, and absolute paths inside the project) open the file at those
lines. **VS Code questions only** hides everything but questions from the editor and their answers. The
text box at the bottom sends a plain follow-up. **Open in Forge** (`↗` on each message) opens the message in
Forge (`#/projects/<id>?msg=<seq>`).

Above lines you asked about, a CodeLens shows **Forge: N questions** (click: the latest in the panel). It
marks the line numbers of the question, so after edits it may point a little off.

## Reviews

A `human_review` step of a Forge pipeline opens a **review** (`R3`) of a change (a worktree's diff against
its base commit) or of a design document, and waits for a person's decision.

**How they arrive.** Reviews of the project a folder maps to arrive at once over the project's chat stream;
those of every other project come from a poll of `GET /api/reviews?status=open` (every
`forge.reviews.poll` seconds, while signed in). Each new open review shows one notification, "Forge: review
R3 requested — <title>", with **Open review** and **Later**. The status bar shows an eye icon with **2 reviews**
while reviews wait; click it for a quick pick of them and their actions (open, decide, open in Forge). The
review question in Forge also carries a `vscode://claude-forge.forge-vscode/review?project=<id>&review=R3`
link that opens the review here. Reviewing needs the role Forge requires for the Prime chat; without it the
extension stays quiet.

**A change.** **Open review** opens all changed files in VS Code's multi-file diff editor ("Review R3:
<title>"; on a VS Code without it, a quick pick of the files opens one diff each). The base side is a
read-only document served by Forge (`forge-review:`). The head side is the real file when the checkout is
on this machine (*local*, below), else read-only from Forge too (*remote*). Added files have an empty base,
deleted files an empty head; symlinks show their link text; binary files are listed but not opened.

**A design document.** Round 1 opens the document (the snapshot Forge took, read-only; the real file when
local). Later rounds open a diff of the previous round's snapshot against this one, so you see what changed
after your feedback.

**Comments.** Hover a line of a review's head side (or of the design document) and click `+` to comment;
comments are stored in Forge only and go to the agent with a request for changes. Your own comments can be
edited and deleted while the review is open. Comments of earlier rounds show as collapsed threads labelled
"R3 round 1".

**Deciding.** The editor title of a review's documents, the comment threads' title and the review's quick
pick offer what the review allows: **Approve** (**Approve (merges)** when approving lets a backlog item
merge), **Approve going forward** (no more reviews at that level, under the `until_waived` policy),
**Request changes** (with an optional message; the line comments go with it) while the loop can take more
feedback, otherwise **Give up**. If the files changed during the review (for example your own edits in a
local checkout), Forge turns an approval into a request for changes: "Your edits were sent back for review,
build and tests". When no further round is possible, Forge refuses and says to revert the edits or give up.

### Local or remote

The extension takes the review's checkout as *local* only when it is the very checkout Forge reviews: the
path exists on this machine, its git directory holds the marker file `forge-instance` with the id of the
Forge that opened the review, it is on the review's branch, and its merge-base with HEAD is the review's
base commit. A remote Forge with the same folder layout, or another clone at the same path, is therefore
never taken for it. Otherwise the review is *remote*: everything is read through Forge, read-only. When the
check fails for a reason other than "not this checkout" (permissions, git's ownership check, git missing),
the **Claude Forge** output channel gets one line, e.g. "review R3 shown read-only: cannot read the
checkout as this user (git: dubious ownership)". A design document is local only when its workspace carries
the marker (Forge writes it when it reviews a change there).

**The worktree is never added to your workspace on its own.** For a local review the notification and the
quick pick offer **Add worktree to workspace** and **Open in new window**. Adding a first extra folder turns
the window into a multi-root workspace, and VS Code restarts every extension for that, this one included, in
the middle of the review. Once added, the git view shows the same changes natively.

**Forge running as another account.** Forge often runs as a service account while you run VS Code as
yourself, so the checkout belongs to another user:

- reviews work in **remote** mode without any setup: diffs, comments and decisions all go through Forge;
- **local** mode needs read access to the checkout (the extension runs `git -c safe.directory=<path>` for
  that one directory, so git's ownership check doesn't stop it);
- **editing** the head side needs write access too; without it VS Code shows the files but can't save them;
- edits made during a review change the files under review, so an approval then becomes a request for
  changes and goes back through review, build and tests.

## How a folder is mapped to a project

On start, when folders or the branch change, the extension asks Forge (`GET /api/workspaces/resolve`)
with the folder's path, its git remote (`origin`) and branch:

1. **Same machine**: the folder is a project's workspace or worktree, or a subfolder of one. A worktree
   wins over the workspace that contains it. Paths are sent relative to that root (a subfolder is
   prefixed), so Prime finds the file.
2. **Forge elsewhere** (Remote-SSH, Tunnels, a clone on your laptop): no path matches, so projects whose
   workspace has the same repository are offered; a worktree or workspace on your branch is preferred.
   Paths are sent relative to the repository root; Prime reads its own copy, and the quoted code shows what
   you see (Prime is told when your commit differs or you have local changes).
3. Several candidates: the status bar says **Forge: choose project**; **Forge: Choose project/worktree**
   offers them (and **All projects…** to pick any project by hand). The choice is remembered per folder.

## Settings

| Setting | Default | |
|---|---|---|
| `forge.url` | empty | Base URL of your Forge. |
| `forge.auth` | `token` | `token` (personal API token) or `none` (a local Forge without users). |
| `forge.maxCodeBytes` | `16384` | At most this much selected code is sent per question (max 61440); ranges are filled in order, the rest is marked truncated. |
| `forge.codeLens` | `true` | The "Forge: N questions" lenses. |
| `forge.reviews.poll` | `60` | Seconds between polls for open reviews of all projects; `0` turns the poll off (the mapped project's reviews still arrive over its stream). |
| `forge.reviews.notify` | `all` | Notifications for new reviews: `all`, `mapped` (only projects your folders map to) or `off`. |

## Remote development

The extension runs where the workspace is (`extensionKind: workspace`): with Remote-SSH or Tunnels it runs
on the remote machine, so Forge must be reachable from there. When Forge runs on that same remote machine,
use its local URL (`http://127.0.0.1:<port>`); **Open in Forge** forwards it to your browser. Running
Forge on your local machine while the workspace is remote is not supported.

## Privacy

Questions send the selected code (up to `forge.maxCodeBytes`), the file path, language, branch, commit and
dirty state to your Forge, and nothing anywhere else. Review comments and decisions go to your Forge only. The extension has no telemetry.

## Development

`npm ci`, then `npm test` (unit tests of the modules that need no VS Code, with Node's test runner),
`npm run typecheck`, `npm run build` (type check, bundle with esbuild, package with vsce). Press `F5` in
this folder with a launch configuration of type `extensionHost` to try it in a development host.

## License

MIT OR Apache-2.0, like Claude Forge.
