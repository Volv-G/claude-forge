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
```

`npm run dev` in `ui/` starts the Vite dev server (proxies `/api` to a running
`forge serve`). See the [README](README.md) for running Forge itself; use your
own `--data-dir` and a free `--port` for experiments so you don't touch a Forge
you rely on.

CI ([.github/workflows/ci.yml](.github/workflows/ci.yml)) runs the same commands
on every push and pull request.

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
