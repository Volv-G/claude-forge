# Security policy

Claude Forge runs coding agents and shell commands on the machine it is installed
on. Please read the threat model below before you deploy it, and report
vulnerabilities privately as described at the end.

## Supported versions

Claude Forge has no releases yet. Security fixes go to the `main` branch only;
run a recent `main` build.

| version | supported |
|---|---|
| `main` | yes |
| anything older | no |

## Threat model

**Access to Forge is shell access to the host.** Treat it that way.

* **Agents and tasks run as the service account.** Pipeline `task` nodes run
  arbitrary commands. Agent nodes, Prime, workers and the overseer run Claude
  Code, which can read, edit and execute whatever the account running Forge can
  (editing sessions use `bypassPermissions` with a fixed tool list, because a
  headless session has nobody to answer permission prompts). A prompt injection
  in a repository, issue, web page or tool output that an agent reads can make
  it run commands with those permissions.
* **Whoever can talk to Prime or start runs effectively has that access.** Prime
  can write and run pipelines, and pasted (inline) YAML can run any command, so
  both default to the `admin` role (`--prime-role`, `--inline-role`). An
  `operator` can start library pipelines and message running agents; a
  pipeline in the library therefore defines what operators can make the host do.
  Grant `admin` and `operator` only to people you would give a shell.
* **The overseer** watches and steers every project, so access to it spans all
  projects.
* **Pages and share links are public to whoever has the link.** An interactive
  page's URL (`/p/<project>/<page>/<secret>`) opens without a Forge account. Pages
  run in a sandboxed iframe with an opaque origin and no Forge session, and are
  rate-limited, but anything an agent puts into a page (and its state) is
  readable by everyone who has, or is forwarded, the link. Regenerate the secret
  to revoke a link.
* **Webhook triggers** (`POST /hooks/<project>/<trigger>`) are reachable without
  a login and protected only by a per-trigger secret (optionally a GitHub HMAC
  signature). Anyone with the secret can start the trigger's run or message its
  agent with a payload they control; treat webhook payloads as untrusted input
  to the agent. Regenerate the secret if it leaks.
* **MCP endpoints** (`/mcp/<project>`, `/mcp/overseer`, `/mcp-human`) accept
  loopback connections only and need per-project or per-execution bearer
  tokens, which Forge writes into each agent's own MCP configuration. Any process
  running as the service account can read those files.
* **Personal API tokens** (`Authorization: Bearer forge_pat_...`) act as their
  user with that user's current role, for as long as they are valid (30, 90 or
  365 days, or without expiry). Anyone who gets a token has that access: keep
  tokens out of files and repositories (the VS Code extension keeps its token in
  VS Code's secret storage), prefer expiring tokens, and revoke a leaked token in
  the user menu. A token can't create new tokens; removing or disabling the user
  stops all of their tokens.
* **Data at rest.** The data directory holds users (PBKDF2-SHA256 password
  hashes), sessions, API token hashes, chats and transcripts, share-link and webhook secrets and
  MCP tokens, all as plain files readable by the service account.
* **Session import.** Giving the service read access to your own Claude Code
  transcripts (`--sessions-dir`, `deploy/grant-sessions.ps1`) lets every agent
  it runs read them. Prefer a temporary access grant (see Access grants).
* **Access grants** (Windows, docs/design/access-grants.md). Agents can ask for temporary access to a folder or file; only the
  desktop grant helper (running as you) approves, in its own dialog, and Forge never adds access itself. While a grant is
  active it is available to *everything* that runs as the service account, not only the requester (T20). Data an agent
  copied during a grant stays readable afterwards, and files it changed stay changed (T21). A write grant lets the account
  create objects whose owner keeps control; the helper takes ownership and cleans up afterwards, and a folder that locks
  you out is contained by a rename but needs an administrator to remove (T14). Recommendation (R0): build and run what you
  use from a clone the forge account cannot write; the helper installer insists on this for itself
  ([docs/access-grants.md](docs/access-grants.md)). The helper can also be installed from a GitHub release (built by the
  repository's release workflow, with SHA256SUMS and a build provenance attestation: verify with
  `gh attestation verify forge-grant-helper.exe -R <owner>/<repo>`). The trust root of that download is GitHub CI and
  the repository's maintainers, not the forge account; Forge itself serves no binary. Verify the hash or attestation
  before running it; the clone install remains the way to trust only your own review and toolchain.

Out of scope: anything that requires an already authorised `admin` (they can run
arbitrary commands by design), and the behaviour of Claude Code itself (report
that to Anthropic).

## Deploying safely

* **Bind to localhost** (the default, `--host 127.0.0.1`). Without any users the
  server answers only local requests and refuses anything that came through a
  reverse proxy.
* **Anything reachable from another machine needs the built-in auth and TLS.**
  Create users (`forge user add`), start with `--require-auth`, and put Forge
  behind a reverse proxy that terminates TLS (session cookies are then marked
  `Secure`; use `--secure-cookies` to force it). **Never expose Forge to the
  internet without authentication.** Prefer a VPN or an allow-list over a public
  listener.
* **Run it under a dedicated, low-privilege account**: not an administrator, not
  LocalSystem/root, not your own account. Give it write access only to its data
  directory and the workspaces it works in, and no credentials it does not need
  (cloud keys, SSH keys, tokens with wide scopes). Whatever that account can
  reach, the agents can reach.
* **Use the least role that works**: `viewer` for people who only watch, a
  read-only Prime for projects that need less trust, `--workspace-root` to limit
  where operators may run.
* **Keep secrets out of `worker_context`, role instructions, pipelines and
  pages.** They end up in prompts, transcripts and (for pages) in front of anyone
  with the link. Give agents credentials through the service account's own
  environment or credential store, scoped as narrowly as possible.
* **Rotate** share-link and webhook secrets when they may have leaked, and remove
  users who no longer need access (that ends their sessions).
* Review the scripts in `deploy/` before running them and adapt their defaults
  (account name, folders) to your machine.

More detail: the [Security section of the README](README.md#security),
[docs/pages.md](docs/pages.md), [docs/triggers.md](docs/triggers.md) and
[docs/self-deploy.md](docs/self-deploy.md).

## Reporting a vulnerability

Please **do not open a public issue** for security problems.

Report them privately through GitHub: open the repository's **Security** tab and
choose **Report a vulnerability**
(<https://github.com/Volv-G/claude-forge/security/advisories/new>). This creates
a private security advisory that only the maintainers can see.

Include what you found, how to reproduce it (version or commit, platform,
configuration), and what an attacker could do with it. We aim to acknowledge reports
within a week. We will work on a fix with you, credit you in the advisory unless
you prefer otherwise, and publish the advisory once a fix is on `main`.
