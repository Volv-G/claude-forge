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

Kept on purpose: port `7300`, the service name `ClaudeForge`, the URL prefix `/forge`
and `%ProgramData%\ClaudeForge` are the documented defaults (configurable);
the service account default `forge` is likewise a documented, configurable default.

## Open

- [ ] Rewrite git history (author identities such as `forge@localhost` / local
  names, `noreply@anthropic.com` co-author trailers, old file versions with the
  removed details).
- [ ] README screenshot (`docs/images/overview.png`); check it shows no private
  project names, hostnames or user names.
- [ ] `CONTRIBUTING.md`, `SECURITY.md` (Forge executes agents with host
  permissions, so a reporting channel matters) and issue templates.
- [ ] CI workflow in `.github/` (`cargo test --workspace`, `npm test`,
  `npm run build`).
- [ ] Repository metadata: `repository`, `homepage`, `authors` in the workspace
  `Cargo.toml`; GitHub description and topics.
- [ ] Dependency licence review (`cargo deny check licenses`, `ui/package-lock.json`).
- [ ] `deploy/grant-sessions.ps1` still defaults the service account to `forge`
  instead of reading `forge.env` (optional).

## Runtime data to keep out of the repository

Forge writes user data only under the data dir (`~/.claude-forge` or
`%ProgramData%\ClaudeForge\data`): `users.json`, `sessions.json`, project chats,
share-link secrets, webhook secrets and MCP tokens. None of it is in the repo, but
anyone publishing a fork should confirm that no data dir, `forge.env`, `.forge/` or
exported run logs were committed (`.gitignore` already covers `forge.env` and
`.forge/`).
