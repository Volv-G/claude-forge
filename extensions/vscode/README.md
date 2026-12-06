# Claude Forge for VS Code

Ask your [Claude Forge](https://github.com/Volv-G/claude-forge) project's **Prime** about code without
leaving the editor: select some lines, press `Ctrl+Alt+Q` (`Cmd+Alt+Q` on macOS), type the question. Prime
gets the file's path and lines, the selected code, your branch, commit and whether you have local changes,
and reads the file in its own workspace or worktree. The answer streams into the **Prime** panel, where code
references such as `src/retry.rs:12-20` open the file at those lines.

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

## Remote development

The extension runs where the workspace is (`extensionKind: workspace`): with Remote-SSH or Tunnels it runs
on the remote machine, so Forge must be reachable from there. When Forge runs on that same remote machine,
use its local URL (`http://127.0.0.1:<port>`); **Open in Forge** forwards it to your browser. Running
Forge on your local machine while the workspace is remote is not supported.

## Privacy

Questions send the selected code (up to `forge.maxCodeBytes`), the file path, language, branch, commit and
dirty state to your Forge, and nothing anywhere else. The extension has no telemetry.

## Development

`npm ci`, then `npm test` (unit tests of the modules that need no VS Code, with Node's test runner),
`npm run typecheck`, `npm run build` (type check, bundle with esbuild, package with vsce). Press `F5` in
this folder with a launch configuration of type `extensionHost` to try it in a development host.

## License

MIT OR Apache-2.0, like Claude Forge.
