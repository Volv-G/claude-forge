# Contributing to Claude Forge

Thanks for your interest! Bug reports, fixes, docs and features are welcome.
For security problems, please follow [SECURITY.md](SECURITY.md) instead of opening
a public issue.

## Prerequisites

* **Rust** stable (2021 edition), via [rustup](https://rustup.rs/).
* **Node.js** LTS (22.18 or newer; the UI tests run `.ts` files with Node's
  built-in type stripping) and npm.
* **git**, and a **bash** (Git Bash on Windows): many tests run `bash` task nodes
  and create temporary git repositories.
* **Claude Code CLI**, installed and logged in, to actually run agents. The test
  suite does not need it (it uses fake runtimes) and needs no network access.

Windows is the primary platform and the one the test suite runs on; several
tests start `powershell` task nodes. Linux and macOS should build, but are
not regularly tested; reports and fixes are welcome.

## Build and test

```sh
# backend
cargo build --workspace
cargo test --workspace

# UI
cd ui
npm ci
npm test
npm run build      # type-check + production build

# VS Code extension
cd ../extensions/vscode
npm ci
npm test           # unit tests of the modules that need no VS Code (node:test)
npm run build      # type-check + esbuild bundle + vsce package -> dist/forge-vscode.vsix
```

The extension's tests cover its pure modules (SSE parsing, building the question's
context, folder mapping, the thread, code references, Markdown); the thin layer
that talks to VS Code has no automated tests (they would download VS Code).
Try it by hand: install the `.vsix` (Extensions → … → Install from VSIX…) and
point it at a test Forge on its own port and data dir. A `forge serve` from the
checkout also offers the built `.vsix` in the UI (user menu → VS Code extension).
The extension's `version` must equal the workspace version in `Cargo.toml`
(`crates/forge-server/tests/vscode_download.rs` checks it).

`npm run dev` in `ui/` starts the Vite dev server (proxies `/api` to a running
`forge serve`). See the [README](README.md) for running Forge itself; use your
own `--data-dir` and a free `--port` for experiments so you don't touch a Forge
you rely on.

CI ([.github/workflows/ci.yml](.github/workflows/ci.yml)) runs the same commands
on every push and pull request.

## Screenshots

The README screenshots in `docs/images/` come from `scripts/screenshots.ps1`
(Windows PowerShell 5.1 or later, Microsoft Edge or Chrome, git and Git Bash).
Build first, then run it from the repository root:

```powershell
cargo build -p forge-app
cd ui; npm ci; npm run build; cd ..
powershell -ExecutionPolicy Bypass -File scripts\screenshots.ps1
```

It never touches a Forge you rely on. It starts its own instance from this
checkout's build on a free port (`-Port`, default 7391; Edge's DevTools port is
the next one) with a fresh data dir in a new folder under your home directory,
and creates a demo git workspace at `C:\work\demo-app` (`-WorkRoot` to change;
it must not exist yet, because Forge shows the workspace path). Agents are played
by `scripts/screenshots/fake-claude.ps1`, a stand-in for the Claude Code CLI that
answers with canned tool calls: no login, no API calls, no tokens. The script
seeds the project `demo-app` (runs of `ci`, `dev-loop` and `feature`, a backlog,
worktrees, pins, a page, triggers, knowledge notes, an improvement report),
captures every screen with headless Edge, stops exactly the processes it started
(by PID) and deletes only the folders it created.

* `-Only overview,roles` regenerates some images only; `-Keep` leaves the
  instance running (it prints how to stop it), and `-CaptureOnly` captures again
  from such a kept instance, which is handy while you adjust a crop.
* The knowledge page searches full-text only unless you pass
  `-KnowledgeModelDir` with a downloaded embedding model; the script never
  downloads one.
* A new featured screen: add its seeding to the script and a `Save-Shot` line
  in `Invoke-Capture` (an element crop by CSS selector keeps images small).
  For a run graph use `Save-GraphShot` with a few node ids: GitHub shows README
  images about 880 px wide, so a whole pipeline is unreadable; it renders the
  graph at zoom 1 and device scale 2 and crops to those nodes.
* Look at every image before you commit it: no private project names, absolute
  paths of your machine, hostnames, user or account names or secrets, and each
  PNG under 400 KB. Give each image alt text in the README.

## Project layout and conventions

* [ARCHITECTURE.md](ARCHITECTURE.md) is the full overview: crates, the engine,
  runs, chats, the server and the UI.
* [AGENTS.md](AGENTS.md) holds the working conventions (written for coding agents
  such as Claude Code, Codex, Cursor or Forge's own workers, and they apply to
  humans too): the crate dependency direction, where things live, the terminology
  (type / role / worker), how tests are organised, the definition of done (which
  docs and safety-net tests to update, how to regenerate the README screenshots),
  and rules such as "tests delete only directories they created" and "kill
  processes by PID, never by image name". [CLAUDE.md](CLAUDE.md) only points to it.
* Design docs per subsystem are in [docs/](docs).

In short:

* Keep changes focused and follow the existing style; `cargo fmt` for Rust.
* Add or update tests for behaviour you change: unit tests next to the module,
  integration tests in `crates/<crate>/tests/`, UI tests in `ui/tests/`. A new
  `/api` route or MCP tool needs a row in `forge-server/tests/route_policy.rs` or
  `tests/mcp_surfaces.rs`.
* Don't add dependencies lightly; prefer the standard library and what is
  already used.
* Update the docs (README, `docs/`, ARCHITECTURE.md, this file) in the same
  change when you change behaviour they describe; see "Definition of done" in
  [AGENTS.md](AGENTS.md).
* Never commit machine-specific details (absolute paths, hostnames, account
  names), secrets, a data directory or `forge.env`.

## Commits and pull requests

* Branch from `main`; one topic per pull request.
* Commit messages: a short summary line prefixed with the area, in the style of
  the history (`engine: …`, `server: …`, `ui: …`, `docs: …`), then a body that
  says what changed and why.
* Make sure `cargo test --workspace`, `npm test` and `npm run build` pass before
  you ask for review, and describe in the pull request how you tested.
* Contributions made with coding agents are welcome; you are responsible for
  reviewing what you submit.

## License

Claude Forge is dual-licensed under [MIT](LICENSE-MIT) or
[Apache-2.0](LICENSE-APACHE), at your option. Unless you explicitly state
otherwise, any contribution intentionally submitted for inclusion in the work by
you, as defined in the Apache-2.0 license, shall be dual licensed as above,
without any additional terms or conditions.
