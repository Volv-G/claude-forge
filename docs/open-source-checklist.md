# Open-source hygiene checklist

Result of a scan of the repository (code, docs, scripts, tests, `deploy/`, `ui/`)
for machine- or person-specific details before publishing. **Nothing listed here
was changed** (the task was docs and license only): each item has a suggested
fix. Line numbers are as of this commit; re-run the scan before publishing:

```sh
git grep -n -i -E 'dynamic-dns|alice|ForgeCache|ForgeWorktrees|ExampleApp|Kitchen|satis' -- . ':!ui/package-lock.json' ':!Cargo.lock'
git grep -n -E '[A-Za-z0-9._-]+@[A-Za-z0-9-]+\.[a-z]{2,}'   # e-mail addresses
git log --format='%an <%ae>' | sort -u                       # commit authors
```

Not findings (checked and fine): IPs in tests are loopback or documentation
ranges (`1.2.3.4`, `10.0.0.1`, `203.0.113.x`, `198.51.100.x`); e-mail addresses in
tests are `@example.com` / `@x.io`; `sk-ant-…` / `ghp_…` strings in
`knowledge/guard.rs` and its tests are secret-detection patterns and fake samples,
not real keys. No real tokens, keys or credentials were found. `forge.env`
(deployment settings) is git-ignored.

## 1. Personal paths and names

| where | what | suggested fix |
|---|---|---|
| `crates/forge-engine/src/sessions.rs:125` | test uses `C:\Users\alice\GitHub\claude-forge` and `C--Users-alice-GitHub-claude-forge` | use `C:\Users\alice\work\project` / `C--Users-alice-work-project` |
| `crates/forge-engine/src/sessions/discovery.rs:269` | test folder `C--Users-alice-GitHub-Demo-App` | `C--Users-alice-work-Demo-App` |
| `crates/forge-engine/src/sessions/discovery.rs:272` | test cwd `C:\\Users\\alice\\GitHub\\Demo App` | same generic path (keep the escaping) |
| `crates/forge-engine/src/sessions/discovery.rs:290` | assertion on `C:\Users\alice\GitHub\Demo App` | same |
| `crates/forge-engine/src/sessions/discovery.rs:298` | `c:/users/ALICE/github/demo app/` (case-insensitive match test) | `c:/users/ALICE/work/demo app/` |
| `crates/forge-server/src/overseer_tests.rs:239` | workspace folder named `Demo App` (a real project name) | `Demo App` (check other uses of the name in that test) |
| `deploy/_common.ps1:65` | default workspace `%USERPROFILE%\GitHub` (the author's folder layout) | default to `%USERPROFILE%\forge-workspace` or require `FORGE_WORKSPACE` |
| `deploy/grant-sessions.ps1:9`, `:31` | doc examples `C:\Users\you\…\C--Users-you-GitHub-repo`, `C:\Users\me\…` | already generic; no change needed (listed for completeness) |
| `docs/self-deploy.md:105` | example `D:\ForgeCache\target-deploy` | `D:\forge-cache\target-deploy` (or `<drive>:\…`) |
| `docs/worktrees.md:26`, `:28` | example `D:\ForgeWorktrees` | `D:\forge-worktrees` |
| `deploy/install-service.ps1:39` | comment example `D:\ForgeCache\target-deploy` | `D:\forge-cache\target-deploy` |

## 2. Another private project (ExampleApp) and the public hostname

| where | what | suggested fix |
|---|---|---|
| `deploy/setup-iis.ps1:59` | prompt example `forge.example.com` (the author's public dynamic-dns host) | `forge.example.com` |
| `deploy/setup-iis.ps1:8`, `:16`, `:22`, `:101`, `:145` | comments say the script "mirrors ExampleApp's setup (scripts/setup-iis.ps1 in the ExampleApp repo)", reuses ExampleApp's site, host and HTTPS binding | reword without the private project name (e.g. "an existing IIS site"); drop the ExampleApp wording |
| `deploy/setup-iis.ps1:53`-`:57` | reads the hostname from `%USERPROFILE%\GitHub\ExampleApp\secrets.env` (`ExampleApp_PUBLIC_HOST`) | remove this fallback; use `forge.env`, a `-PublicHost` parameter or the prompt |
| `deploy/_common.ps1:76`-`:80` | reuses an `nssm.exe` from `%USERPROFILE%\GitHub\ExampleApp\tools\nssm.exe` | remove; keep the download path (or `-NssmPath` parameter) |
| `crates/forge-server/src/auth.rs:4`, `:604` | comment and test name "same format ExampleApp uses" / `password_roundtrip_and_exampleapp_format` | say "PBKDF2-SHA256 `pbkdf2_sha256$iter$salt$hash`"; rename the test `…_and_hash_format` |
| `README.md` (old text) | "ExampleApp-compatible format", "Same layout as ExampleApp" | already removed by the README rewrite |

## 3. The `forge` service-account name and Windows-service assumptions

The scripts and docs assume a local Windows user called `forge`, a service called
`ClaudeForge`, `%ProgramData%\ClaudeForge`, port `7300` and URL prefix `/forge`.
These are configurable defaults, not secrets, but they are the author's setup.

| where | what | suggested fix |
|---|---|---|
| `deploy/_common.ps1:62`-`:66` | defaults `FORGE_PORT=7300`, `FORGE_URL_PREFIX=/forge`, data under `ProgramData\ClaudeForge`, `FORGE_SERVICE_ACCOUNT=forge` | keep as defaults but document them as examples in the script header and in `docs/self-deploy.md`; consider `forge-svc` to avoid clashing with an existing user called `forge` |
| `deploy/grant-sessions.ps1:11`, `:54` | default service account `'forge'` | read from `forge.env` like the other scripts instead of hard-coding |
| `deploy/install-service.ps1:10` | doc text "local standard user 'forge'" | "the service account (default `forge`, see `FORGE_SERVICE_ACCOUNT`)" |
| `deploy/self-deploy/apply-staged.ps1:30` | `-Port 7300` default for the health check | pass the port from `forge.env` (the installer already knows it) |
| `docs/self-deploy.md:15`, `:18`, `:21`, `:26`, `:40`, `:55`, `:75`, `:85`, `:87`, `:89`, `:92` | the account is written `` `forge` `` throughout, plus `C:\ProgramData\ClaudeForge` and `127.0.0.1:7300` | say "the service account (default name `forge`)" once and use that term; fine to keep paths as the documented defaults |
| `docs/self-deploy.md:92`-`:94` | contains mangled text (`` `datadeploy` ``, `appself-deployogs`: backslashes were eaten, they should read `data\deploy`, `app\self-deploy\logs`) | fix the escaping (pre-existing doc bug) |
| `crates/forge-server/src/deploy.rs:110` | hard-coded task name `ClaudeForge Deploy` | acceptable (Windows-only feature); optionally read from settings |
| `crates/forge-server/src/deploy.rs:71`, `:122`, `crates/forge-app/src/main.rs:60`, `crates/forge-server/src/lib.rs:75` | default deploy build cache `%USERPROFILE%\forge-target-deploy` (generic, but Windows-only) | fine; mention it is Windows-only in the help text |
| `crates/forge-server/src/projects_api.rs:102` | error message tells users to "grant read access … (the server runs as {user})" | fine (generic); no change |

## 4. E-mail addresses and git identities

| where | what | suggested fix |
|---|---|---|
| git history | commit authors `forge@localhost` (Claude Forge Coder) and `volv@localhost`, plus `noreply@anthropic.com` co-author trailers | no real e-mail addresses; decide whether to keep the history as is or squash/publish a fresh history. `@localhost` is harmless |
| tests (`crates/forge-engine/tests/worktree_identity.rs`, `…/tests/worktrees.rs:46`, `crates/forge-server/src/mcp.rs:1250`, `crates/forge-server/tests/worktrees.rs:43`, `:150`) | `alice@example.com`, `bob@example.com`, `t@example.com`, `bot@x.io` | fine (reserved/fake domains); optionally change `x.io` to `example.com` |

## 5. Tracked build artefacts and misc

| where | what | suggested fix |
|---|---|---|
| `ui/tsconfig.tsbuildinfo` | TypeScript incremental build cache is tracked; it embeds relative paths and changes on every build | `git rm --cached ui/tsconfig.tsbuildinfo` and add `*.tsbuildinfo` to `.gitignore` |
| `docs/events.md:16` | example project id `claude-forge` | fine (project name, not personal) |
| `crates/forge-app/src/main.rs:14`, `Cargo.toml` | no `repository`, `homepage` or `authors` metadata | add `repository = "https://github.com/Volv-G/claude-forge"` (workspace package) before publishing |
| `README.md` screenshot | placeholder for `docs/images/overview.png` | add a screenshot (check it shows no private project names, hostnames or user names) |
| `.github/` | no CI workflow, `CONTRIBUTING.md`, `SECURITY.md` or issue templates | add a CI workflow (`cargo test --workspace`, `npm test`, `npm run build`), and a `SECURITY.md` (Forge executes agents with host permissions, so a reporting channel matters) |
| repo-wide | a `cargo deny` / `cargo about` licence review of dependencies was **not** done | run `cargo deny check licenses` and review `ui/package-lock.json` before the first release |

## 6. Runtime data to keep out of the repository

Forge writes user data only under the data dir (`~/.claude-forge` or
`%ProgramData%\ClaudeForge\data`): `users.json`, `sessions.json`, project chats,
share-link secrets, webhook secrets and MCP tokens. None of it is in the repo, but
anyone publishing a fork should confirm that no data dir, `forge.env`, `.forge/` or
exported run logs were committed (`.gitignore` already covers `forge.env` and
`.forge/`).
