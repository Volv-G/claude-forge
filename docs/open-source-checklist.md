# Open-source hygiene checklist

Status of the pre-publication cleanup of the **current tree** (code, docs, scripts,
tests, `deploy/`, `ui/`). Machine- and person-specific details were removed; git
history is rewritten separately. Re-run the scan before publishing:

```sh
git grep -n -i -E 'dynamic-dns|alice|volv|ForgeCache|ForgeWorktrees|ExampleApp|Kitchen|satis' -- . ':!ui/package-lock.json' ':!Cargo.lock'
git grep -n -E '[A-Za-z0-9._-]+@[A-Za-z0-9-]+\.[a-z]{2,}'   # e-mail addresses
git log --format='%an <%ae>' | sort -u                       # commit authors
```

The only expected hits are the copyright holder name in `LICENSE-*`, `NOTICE` and
the README (kept on purpose), fake e-mail addresses in tests (`@example.com`,
`@x.io`) and the built-in fallback git identity `Claude Forge <forge@localhost>`
(a placeholder, not a real address). `sk-ant-…` / `ghp_…` strings in
`knowledge/guard.rs` and its tests are secret-detection patterns and fake samples.
`forge.env` (deployment settings) is git-ignored.

## Done

- [x] Personal paths and names in tests (`sessions.rs`, `sessions/discovery.rs`,
  `overseer_tests.rs`) replaced with `C:\Users\alice\work\demo-app` / `Demo App`.
- [x] `deploy/setup-iis.ps1`: no private-project references and no hostname of the
  author; the public host comes from `-PublicHost`, `FORGE_PUBLIC_HOST` in
  `forge.env` or a prompt (example `forge.example.com`).
- [x] `deploy/_common.ps1`: nssm is taken from `-NssmPath` (`install-service.ps1`),
  `PATH`, `tools\nssm.exe` or downloaded; default workspace is
  `%USERPROFILE%\forge-workspace`.
- [x] `auth.rs`: neutral wording; test renamed `password_roundtrip_and_hash_format`.
- [x] `docs/design/builtin-workers.md`: the internal migration runbook (service
  account, production port, test ports, cache paths) removed; other design docs
  checked, nothing similar.
- [x] Machine paths and defaults: `ui/scripts/make-icons.ps1` takes a required
  `-Source`; `D:\Forge*` examples replaced by `D:\forge-cache` / `D:\forge-worktrees`;
  `apply-staged.ps1` requires `-Port` and `install-self-deploy.ps1` passes it from
  `forge.env`; the mangled paths in `docs/self-deploy.md` fixed.
- [x] `ui/tsconfig.tsbuildinfo` untracked and `*.tsbuildinfo` ignored.
- [x] No real tokens, keys or credentials found; IPs in tests are loopback or
  documentation ranges.
- [x] Git history rewritten (author identities, co-author trailers, old file
  versions with the removed details).
- [x] `SECURITY.md`: threat model, safe deployment, supported versions (`main`)
  and private reporting through GitHub Security Advisories.
- [x] `CONTRIBUTING.md`: prerequisites, build and test commands, layout and
  conventions, commit/PR guidelines, the dual-licence note. Both are linked from
  the README.
- [x] CI: `.github/workflows/ci.yml` (push and pull request): Rust build and
  `cargo test --workspace` on windows-latest, UI `npm ci`, `npm test`,
  `npm run build` on windows-latest and ubuntu-latest, cargo and npm caches. On
  ubuntu-latest the Rust workspace is only built (non-blocking): several tests
  start `powershell` task nodes. No test needs the Claude Code CLI or network.
- [x] Repository metadata: `authors`, `repository`, `homepage` (and `license`)
  in `[workspace.package]`, inherited by every crate; `author`, `homepage`,
  `repository` and `license` in `ui/package.json`.
- [x] Dependency licence review: no GPL/AGPL dependencies. Rust crates
  (`cargo metadata`) are permissive (MIT, Apache-2.0, BSD, ISC, Zlib, Unicode-3.0,
  CDLA-Permissive-2.0 for the bundled web PKI roots), plus `option-ext` under
  MPL-2.0 (file-level copyleft, used unmodified) and `r-efi`, which offers
  LGPL-2.1 only as one alternative to MIT/Apache-2.0. `ui/package-lock.json`:
  MIT, Apache-2.0, ISC, BSD-3-Clause and MPL-2.0 (build tooling, unmodified).
  Re-check with `cargo deny check licenses` when dependencies change.
- [x] `deploy/grant-sessions.ps1` defaults the service account to `forge`: a
  generic placeholder (the documented default, overridable with `-ServiceAccount` or `FORGE_SERVICE_ACCOUNT` in `forge.env`), not a
  real account name. Nothing to change.
- [x] README screenshots (`docs/images/overview.png`, `run-graph.png`,
  `backlog-graph.png`), taken from a throwaway instance seeded with a demo project
  (`demo-app`, workspace shown as `C:/work/demo-app`, user `local`, task-only
  pipelines, no agent calls); checked: no private project names, paths, hostnames
  or user names.

Kept on purpose: port `7300`, the service name `ClaudeForge`, the URL prefix `/forge`
and `%ProgramData%\ClaudeForge` are the documented defaults (configurable);
the service account default `forge` is likewise a documented, configurable default.

## Open

- [ ] GitHub repository settings: description, topics, private vulnerability
  reporting enabled (Settings > Code security), issue templates (optional).

## Runtime data to keep out of the repository

Forge writes user data only under the data dir (`~/.claude-forge` or
`%ProgramData%\ClaudeForge\data`): `users.json`, `sessions.json`, project chats,
share-link secrets, webhook secrets and MCP tokens. None of it is in the repo, but
anyone publishing a fork should confirm that no data dir, `forge.env`, `.forge/` or
exported run logs were committed (`.gitignore` already covers `forge.env` and
`.forge/`).
