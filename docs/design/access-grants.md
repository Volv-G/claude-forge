# Access grants: temporary permission requests

Status: **approved** (round 3). Section 13 records the user's decision on each open choice; section 17 says which
implementation steps are built. Section 18 maps every point of the round-1 and round-2 reviews to the place where it
is addressed. Section 19 ("As built") records what the helper's implementation settled: the outcome of each spike
(section 14) and the places where the build is more precise than the design text.

Scope:

- a new pure crate `forge-grants` (request types, path policy, risk levels, limits, digest, channel MAC) shared by Forge
  and the helper;
- `forge-engine`: the grants store and lifecycle (requests, expiry, run-scoped revocation, restart reconcile, rate limits);
- `forge-server`: MCP tools on the Prime, overseer and agent/worker surfaces (only once a helper is paired), REST
  routes, the helper's endpoints;
- a new binary `forge-grant-helper` (its own crate) that runs **as the interactive user**, shows the approval dialog,
  applies/removes the ACL entries and cleans up what Forge created;
- `ui/`: the request card, the Active grants list, the audit view, a header indicator, pairing;
- `deploy/`: installing the helper from a clean clone, cleaning up the old permanent grants;
- docs: this file, `SECURITY.md`, `README.md`, `docs/projects-api.md`, `docs/events.md`, `ARCHITECTURE.md`, `AGENTS.md`.

---

## 1. Problem

Forge runs as a dedicated unprivileged Windows account (`forge`, see `deploy/install-service.ps1` and SECURITY.md,
"Run it under a dedicated, low-privilege account"). Agents, Prime, the overseer and task nodes all run as that account
and can only reach what it can reach. That is the right default, but it means every time an agent needs to read a
folder of the user's (a session folder, a document, a download, a OneDrive folder) or write a result there, the user
has to open an elevated PowerShell and run `icacls` by hand or one of the deploy scripts. Those grants are **permanent**
until someone remembers to remove them, they cover whole folders, nobody keeps a record, and the commands are often
pasted from an agent's suggestion.

We want agents to be able to **ask** for a specific, temporary permission, the human to **decide** with one click on
a dialog that says exactly what will happen, the permission to be **applied** with the least privilege possible, and
to **disappear** by itself, leaving nothing behind. File and folder access (read, write) come first; the request model
must leave room for other kinds later (network host, executable, secret).

## 2. How it works today

- **Account.** The service is installed by `deploy/install-service.ps1` under the local user `FORGE_SERVICE_ACCOUNT`
  (default `forge`), not an administrator. It has Modify on its data directory and on the workspaces it works in; the
  workspaces are often inside the user's own profile (a repo under `C:\Users\<user>\...`), so **the forge account can
  create files, folders and junctions inside parts of the user's profile already**, and those are repositories the
  user also opens in VS Code and builds (section 3, R0).
- **Session folders.** `deploy/grant-sessions.ps1` (elevated) grants `forge` `(OI)(CI)RX` on one
  `<profile>\.claude\projects\<folder>` (or, with `-AllProjects`, the whole `projects` root), adds `--sessions-dir` to
  the service arguments through NSSM and **restarts the service**. `-Remove` reverses it. The grant has no expiry.
- **Other folders.** Users run ad-hoc `icacls` loops for Documents/Downloads/OneDrive, and copy tools such as `yt-dlp`
  into a folder `forge` can read. None of this is recorded anywhere in Forge.
- **Self-deploy** (`docs/self-deploy.md`, `deploy/install-self-deploy.ps1`) is the one existing privileged path: a
  SYSTEM scheduled task that `forge` may *run* but not edit, whose script (`deploy/self-deploy/apply-staged.ps1`) only
  copies hash-verified `forge.exe` and `ui\` files and never executes anything from the forge-writable staging folder.
- **Human questions** (`crates/forge-engine/src/questions.rs`, `run_questions.rs`, MCP `ask_human` in
  `crates/forge-server/src/mcp/questions.rs`): questions can be triaged by the overseer (`Triage::Overseer`,
  `answer_question` in `crates/forge-server/src/overseer_api.rs`) unless `direct` is set. With `wait` (default for
  pipeline agents) the tool call blocks until the answer (`Pending::wait`); Prime gets a `[human answer to Q<n>]`
  message instead. A waiting execution shows "waiting for you" (`awaiting_human`, `WaitKind::Human` in
  `crates/forge-engine/src/model.rs`).
- **Auth** (`crates/forge-server/src/auth.rs`, guard in `crates/forge-server/src/lib.rs`): browser sessions are
  HttpOnly, `SameSite=Strict` cookies stored hashed in `<data>/sessions.json`; state changes with a session cookie
  need the `X-Forge-Request` header (CSRF). Basic auth and personal API tokens also authenticate. **With no users
  configured, every local request is `admin`** (`AuthMethod::Open`).
- **MCP surfaces**: Prime `POST /mcp/{project}` (project token), overseer `/mcp/overseer`, pipeline agent nodes and
  worker turns `POST /mcp-human` (per-execution token; the tool list is built per execution by `human_surface` in
  `crates/forge-server/src/mcp/human.rs`). Tokens are in files the forge account can read.
- **Execution logs**: every agent execution's log is a list of `LogEntry`s with `LogBody::ToolUse { name, input }` and
  `LogBody::ToolResult` entries (`crates/forge-engine/src/model.rs`), read through `RunRegistry::read_log(run_id,
  exec_id)` (`crates/forge-engine/src/run_registry.rs`). This is the source for the optional context flags (6.5).

## 3. Where the trust has to live

Two facts about today's Forge decide the architecture:

1. **A compromised agent is, in practice, a compromised forge account.** Editing agents run with
   `bypassPermissions` and a shell; task nodes run arbitrary commands. Anything that runs a command as `forge` can read
   and write `<data>` (`sessions.json`, `users.json`, every store and MCP token), can talk to Forge's loopback port,
   and, if Forge runs without users, *is* the admin.
2. **Therefore nothing that Forge records or renders can prove a human decision.** If the privileged part applies
   whatever Forge's store says is "approved", the forge account writes "approved" into that store. If the click
   happens in the Forge web UI, a compromised `forge.exe` serves that UI's JavaScript: it can show path X and submit
   path Y, or skip the click. Cryptography in the browser does not help, because the attacker serves the page that
   would sign (and a WebAuthn authenticator does not display what it signs).

So the decisive approval is **rendered and accepted by a process the forge account cannot control**, running as the
human, on a surface the forge account cannot drive, and that process re-derives what it approves from the raw request
instead of trusting Forge's description. Everything Forge does (MCP tool, store, web dialog, audit in `<data>`) is
convenience and visibility, not security.

**What this design achieves, and what it doesn't.** Through *this feature*, neither a compromised agent nor a
compromised forge account can add access beyond what the user approved in the helper's dialog, extend a TTL, approve
or forge an approval, or keep access after revocation (except the cases listed in 11 as residual risks). It does
**not** make the forge account harmless to the user, because of a risk that exists before this feature:

> **R0 (pre-existing).** `forge` can write the repositories it works in, and many of them live in the user's profile
> and are also opened and built by the user (`.git/hooks`, `.vscode/tasks.json`, `build.rs`, npm scripts, PowerShell
> scripts). A compromised forge account can therefore already get code run *as the user* the next time the user opens
> or builds such a checkout, and that code can change any ACL the user can, without any grant. This design does not
> make R0 worse (it adds no new way for `forge` to plant code the user runs: section 6.2 forbids write grants on the
> places the user's programs execute from), but it cannot remove it.
>
> **Recommendation:** don't build, run or open with full trust (VS Code "Restricted Mode" is fine) any checkout the
> forge account can write; keep Forge's workspaces outside your profile where possible; and never build the grant
> helper from such a checkout (section 12).

This is also why the design departs from requirement (2) ("approval in the Forge UI"): with the decisive click on a
**desktop dialog of the grant helper**, the Forge UI shows the same request, can deny and revoke, and points to the
desktop dialog. Section 13, choice 1, offers the alternative (Forge UI decisive) and names the invariants it gives up.

## 4. The privileged part: options

All options need some code with rights the forge account lacks (WRITE_DAC on the user's folders). The user owns their
profile folders, so changing their ACLs does **not** need administrator rights: the user's own account is enough.
That makes option (e) small.

| | (a) privileged broker service | (b) per-grant UAC action | (c) scheduled task applies pending grants | (d) user-level read/write proxy | **(e) user-session helper that applies ACLs (chosen)** |
|---|---|---|---|---|---|
| runs as | SYSTEM or an admin account, always on | admin, per grant | SYSTEM/admin (or the user with a stored password) | interactive user | interactive user, not elevated |
| who proves the human decided | nobody, unless the broker gets its own UI; "re-reads the approved grant from a store forge can't write" only moves the question to *who writes that store* | the UAC consent on the secure desktop | nobody: the task reads what forge wrote | the proxy would need its own UI | its own native dialog in the user's desktop session |
| forge's input | grant id over a named pipe | none directly (someone in the user session must launch it) | files in a folder forge writes | every file operation | pending requests it *pulls* over loopback HTTP, MAC-checked, treated as untrusted text |
| listening endpoint reachable by forge | yes (pipe, always on, as SYSTEM) | no | the task trigger | yes (proxy API) | **none**: the helper is a client only |
| privilege of the code that parses paths | SYSTEM | admin | SYSTEM | the user, on every operation | the user, once per grant |
| TOCTOU blast radius (junction swap during apply) | any file on the machine | any file on the machine | any file on the machine | any file of the user, per operation | files the user owns anyway, and only after the user clicked |
| works with agents' normal tools (Read, Bash, rg, python, yt-dlp) | yes | yes | yes | **no**: tools use the filesystem, not a proxy | yes |
| needs admin rights | install + always | every grant (user must be an admin) | install | no | no (optional admin step: 7.6) |
| remote browser can approve | only if the broker trusts Forge (then forgeable) | no | only if it trusts Forge (forgeable) | — | no (see choice 1) |

Why (e):

- **Smallest privilege:** never more than the user's own rights, which is exactly the right needed. (a), (b) and (c) run
  as SYSTEM/admin, so a path-handling bug (junctions, 8.3 names, `\\?\` prefixes) becomes "change the ACL of any file on
  the machine", a classic local privilege escalation target. In (e) the worst case is a grant on another file the user
  owns, and only after the user approved a dialog that shows the resolved path.
- **No inbound attack surface:** nothing listens. The helper polls Forge; Forge cannot call it.
- **An unforgeable approval is built in:** the dialog lives in the user's interactive session. Processes of the forge
  account run in session 0 (service) and cannot send input to, read or close windows of another session.
- **No proxy semantics:** (d) would reimplement read/list/stat/write/rename/delete with per-call checks, and still not
  help a `cargo build` or `yt-dlp` that touches the folder directly.
- (b) is the runner-up for "unforgeable approval", but UAC shows only the binary's name, needs an admin user, runs
  elevated for a job that needs no elevation, and trains the user to click Yes on UAC.

Costs of (e): the user must be logged on (console or RDP) to approve; grants can only be applied where the user may
change the ACL; expiry depends on the helper running (7.4 covers crashes, logoff, Forge outages and power loss); and
objects Forge created that lock the user out can need an admin to clean (7.5).

## 5. Overview

```
agent ──request_access──▶ forge.exe (as forge)                       forge-grant-helper.exe (as the user)
 (MCP; tool only exists      • validate (lexical), classify risk         • polls GET /api/grant-helper/pending
  once a helper is paired;   • rate limits, dedupe, flood auto-deny        (both directions HMAC'd with the
  requester from the token)  • store + audit (<data>/grants/)              pairing key, size-capped)
                             • UI card / Active grants / audit           • re-validates and CANONICALISES the path
                             • blocks / notifies the agent               • its own dialog: path, mode, duration,
                             • says what must be revoked (run ended,       requester, reason, risk; re-auth for
                               restart, Revoke button)                     Dangerous
                                                                         • applies / removes ACEs (desired state),
                             ◀── POST /api/grant-helper/report ──────      resets ownership of what forge created
                                                                         • own audit, store, timers (forge has no
                                                                           access to any of it)
```

- The **grantee SID** (the forge account), the **blocked folders** (Forge data and app folders, the policy lists) and
  the **limits** are fixed in the helper's own configuration, written by the user at install. Nothing Forge sends can
  change who gets access or widen the policy.
- Forge can make a request **appear**, and can ask the helper to **remove** access. It can never make access
  **appear**: only the helper's dialog does that.

## 6. Requests

### 6.1 The request object

`forge-grants` (new pure crate `crates/forge-grants`; depends on `serde`, `chrono`, `sha2`, `hmac`, `subtle`, all
already in the workspace; the Windows path resolution sits behind a trait so the policy is testable everywhere):

```rust
pub struct GrantRequest {
    pub id: String,                   // "G17", per Forge instance
    pub created_at: DateTime<Utc>,
    pub requester: Requester,         // filled by the server from the caller's token, never from tool arguments
    pub access: Access,               // what is asked for (the requested path, as given)
    pub reason: String,               // ≤ 200 chars, one line, sanitised (6.5)
    pub ttl_s: u32,                   // requested duration, clamped to the policy maximum
    pub scope: GrantScope,            // Timed | Run (Run only for RequesterKind::Exec, 6.3)
    pub risk: Risk,                   // Forge's lexical estimate; the helper's classification is authoritative
    pub pending_until: DateTime<Utc>, // unanswered requests expire (default 30 min)
    pub resolved_path: Option<String>,// canonical path as reported by the helper (display + audit only)
}

pub struct Requester {
    pub kind: RequesterKind,          // Prime | Overseer | Exec (pipeline agent node / worker turn) | User (REST/UI)
    pub project: Option<String>,
    pub run_id: Option<String>,
    pub exec_id: Option<String>,
    pub node: Option<String>,
    pub role: Option<String>,
    pub worker: Option<String>,
    pub user: Option<String>,         // RequesterKind::User: the authenticated username
}

#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Access {
    FsRead { path: String },          // RX on the target (folder: inherited to the subtree)
    FsWrite { path: String },         // Modify on the target (choice 5); implies read
    // later, each with its own enforcer and design: NetHost { host, port }, Exec { path, sha256 }, Secret { name }
}

pub enum Risk { Normal, Elevated, Dangerous, Forbidden }
pub enum GrantScope { Timed, Run }
```

**Digest.** `digest = sha256(canonical JSON of {id, access (kind + requested path), ttl_s, scope, requester})`. Both
sides can compute it from the stored request. The helper puts the digest of the request it displayed into its report,
with the **canonical path as a separate field** (`resolved_path`) and the chosen duration; Forge refuses a report
whose digest does not match the stored request and records `resolved_path` for display and audit. This catches a
mismatch between helper and Forge; it is not a security boundary (the helper is).

Extensibility: new kinds add an `Access` variant, a policy function and an enforcer. Non-filesystem kinds (network,
secrets) can't be enforced with an ACL for the forge account and need their own design. Unknown kinds are refused by
both sides (`#[serde(other)]` is deliberately not used).

### 6.2 Path policy and canonicalisation

Two stages, because the forge account **cannot open** the paths it asks for (that is the point of asking).

**Stage 1 – lexical, on both sides** (`forge_grants::policy::lexical`), for early refusal and the risk estimate in the
Forge UI. The input must be an absolute drive path (`X:\...`; `/` is turned into `\`). Refused:

- UNC (`\\server\share`), device and verbatim paths (`\\.\`, `\\?\`, `\??\`), `GLOBALROOT`;
- `.` or `..` components (refused, not resolved), empty components, trailing dots or spaces in a component (Win32
  strips them, so the shown and the real name would differ);
- a `:` after the drive letter (alternate data streams), wildcards `* ? " < > |`, control characters, and bidi/invisible
  format characters (U+200B–U+200F, U+202A–U+202E, U+2066–U+2069, U+FEFF);
- longer than 1024 characters.

**Stage 2 – canonical, in the helper only** (authoritative):

1. Open the target with `CreateFileW(READ_CONTROL | WRITE_DAC, share all, OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS)`.
   This follows junctions, symlinks, 8.3 names, `subst` drives and mount points. The target must exist (open
   question Q3).
2. `GetFinalPathNameByHandleW(FILE_NAME_NORMALIZED | VOLUME_NAME_DOS)` on that handle gives the real long path. A
   result on `\\?\UNC\` (mapped network drive) is refused. `GetVolumeInformationByHandleW`: local, fixed, persistent ACLs
   (NTFS/ReFS); FAT/exFAT and network are refused.
3. Stage 1 again on the canonical path, then classification (below). The dialog shows the **canonical** path; if it
   differs from the requested one (case aside), the dialog says so in red and the risk is at least Elevated.
4. The ACL of the target is set **through the same handle** (`SetSecurityInfo`), so the object checked is the object
   changed, even if a parent component is swapped for a junction after the check.
5. Propagation to existing children **never crosses a reparse point or mount point** (spike S1 decides whether the
   system propagation guarantees that; otherwise the helper walks the tree itself, opening each child relative to its
   parent with `FILE_FLAG_OPEN_REPARSE_POINT` and skipping reparse points). The same walker is used for the cleanup of
   7.5 and the scans of 6.4.

**Classification.** On canonical paths, case-insensitive, component-wise. Reference folders are computed by the helper
at start (and re-read hourly): known folders through `SHGetKnownFolderPath` (this follows Documents/Desktop/Pictures
redirected into OneDrive), OneDrive roots from `HKCU\Software\Microsoft\OneDrive\Accounts\*\UserFolder`, the Forge
data and app folders from the helper config. Two rules apply to every list entry: the entry itself and everything in
it, and **every folder above it** (a target that contains a forbidden path is forbidden in the same way).

**Forbidden for read and write** (no dialog; auto-denied and audited):

- any drive root; `C:\Users` and every profile root, including the user's own; any other user's profile;
  the forge account's own profile (it has access already);
- `%WINDIR%`, `Program Files`, `Program Files (x86)`, `ProgramData` (covers `ClaudeForge\app`, `staging`, `data` in the
  default layout), the Forge data and app folders wherever they are, `$Recycle.Bin`, `System Volume Information`;
- the user's `AppData` by default (browser profiles and cookies, including Forge's own session cookie; credential stores; the
  Startup folder; the helper's store and install folder). Only a folder below an area (`AppDataocal<x>`) can be an
  exception, never a secret one: [appdata-exceptions.md](appdata-exceptions.md). a file target with several hard links is
  refused for every grant;
- `.ssh`, `.gnupg`, `.aws`, `.azure`, `.kube`, `.docker`, `.config\gh`, `.git-credentials`, `.claude.json` (Claude Code's MCP servers, their environment and
  tokens);
- **`.claude`**, except that `.claude\projects\<folder>\...` may be **read** (and `.claude\projects` itself, read,
  is Dangerous). `.claude` holds `.credentials.json`, settings and hooks.

**Forbidden for write** (read may be allowed by the table below), because the user's own programs execute or load
code from there:

- the PowerShell profile folders: `<Documents>\WindowsPowerShell`, `<Documents>\PowerShell` (known-folder resolved, so a
  Documents folder in OneDrive is covered), which makes write on all of Documents and on a OneDrive root that contains
  it Forbidden;
- **every file directly in the profile root** (`.gitconfig`, `.bashrc`, `.bash_profile`, `.profile`, `.npmrc`,
  `.wslconfig`, …);
- `.cargo` (config and `bin`), `.rustup`, `.config\git`, `.vscode` and `.vscode-*` folders in the profile (extensions,
  settings), `.local\bin`;
- the whole **Desktop** (shortcuts and scripts there are one double-click from running); sub-folders of the Desktop
  are allowed but Elevated with the script warning;
- the helper's own source/build folders (they are under `AppData` already, see 12).

**Risk levels** for everything that is not forbidden:

| Risk | Read | Write |
|---|---|---|
| **Dangerous** (re-authentication, max 1 h) | a whole known folder (Documents, Desktop, Downloads, Pictures, Videos, Music) or a OneDrive root; `.claude\projects`; any target with more than 50 000 entries | a whole Downloads, Pictures, Videos or Music folder; any target with more than 50 000 entries |
| **Elevated** | a path that resolved elsewhere; anything under a OneDrive root; a `.claude\projects\<folder>` (transcripts) | every other write |
| **Normal** | one folder or file inside the user's folders that is none of the above | — (write is never Normal) |

**Write warnings.** For write targets the helper's count walk also looks for code the user may run later and adds a
warning line to the dialog: "contains a git repository" (`.git` anywhere in the target: hooks, build scripts), "contains
scripts or programs" (`*.ps1 *.psm1 *.bat *.cmd *.vbs *.js *.exe *.dll *.lnk *.msi`, `package.json`, `build.rs`,
`Makefile`, `*.csproj`, `.vscode\tasks.json`). The warnings raise the risk to at least Elevated; they do not refuse.

Examples: read `C:\Users\<user>\Documents\taxes\2025` → Normal; write there → Elevated; read
`C:\Users\<user>\Documents` → Dangerous; write `C:\Users\<user>\Documents` → Forbidden (contains the PowerShell
profile folder); `C:\Users\<user>` → Forbidden; `C:\Users\<user>\.claude\projects\C--work-demo` read → Elevated, write →
Forbidden; `C:\Users\<user>\GitHub\repo\link` where `link` is a junction to `C:\Windows` resolves to `C:\Windows` →
Forbidden.

### 6.3 Limits and scopes (defaults; choice 2)

- Default duration 1 h; choices 15 min, 1 h, 4 h, 24 h; **hard maximum 24 h** (helper config; the user can lower it).
  Dangerous: maximum 1 h. A TTL can never be extended: a longer need is a new request and a new click.
- **Scope Run ("this run only")** exists only for `RequesterKind::Exec` (a pipeline agent node or a worker turn, which is
  a one-node run, `worker_runs.rs`). It means **until the requesting execution ends** (the `exec_id` that asked
  finishes, fails or is cancelled), and at most 2 h. An ACL cannot count uses, so "once" is enforced as "this
  execution only", and the 2 h cap holds if Forge never reports the end.
- **Prime and the overseer** only get Timed grants: their tool has no `scope` parameter, and the helper's dialog does
  not offer "this run only" for them (the result arrives in a later turn, so "this turn" would have ended already).
- At most 20 active grants at a time (helper config).

### 6.4 While a write grant is active

- The helper adds an inheritable **`OWNER RIGHTS` (S-1-3-4)** ACE with Modify and **without** `WRITE_DAC` /
  `WRITE_OWNER` to the target. Objects that inherit it no longer give their owner the implicit `READ_CONTROL |
  WRITE_DAC`, so the files `forge` creates the normal way can't have their DACL changed by `forge`. This is a
  backstop only: a creator can give an object its own protected DACL at creation time (no `WRITE_DAC` needed), which
  never inherits the `OWNER RIGHTS` ACE. The real fix is the cleanup in 7.5.
- **Lockout watch.** Every 60 s (for targets up to 50 000 entries; larger ones only at revoke) the helper scans the
  target for objects owned by the forge SID whose DACL is protected or does not grant the user access. If it finds
  one, it shows a notification ("Forge created a folder you can't open: …") with **Revoke now** and records it in the
  audit, so a lockout is noticed while the grant is still running, not after.

### 6.5 Rate limits, floods and recognisability

Forge side:

- the same requester asking for the same access while a request is pending gets the pending id back (dedupe);
- per execution / Prime / overseer: at most 3 pending; per project: 10 requests per hour; Forge-wide: 20 pending.
  Above that: auto-denied with reason "rate limit", audited, one notice in the project chat;
- after the user denies the same path for the same project twice in 24 h, further requests for it are auto-denied for
  24 h (the user can clear that on the Active grants page);
- lexically Forbidden paths are auto-denied immediately with the reason, so a well-meaning agent can ask for a
  narrower folder.

Helper side (a compromised Forge ignores the limits above and could spam the desktop to habituate the user):

- one dialog at a time; at most 6 dialogs per hour; more requests only show as a count in the tray ("4 more requests
  waiting") and are opened by the user from there;
- the Approve buttons are disabled for 1.5 s after the dialog appears and after any focus change; the default button
  is **"Later"** (Enter/Esc closes the dialog without deciding), so a keystroke meant for another window decides
  nothing;
- a "Pause requests" tray switch: while on, every new request is reported as denied ("requests paused by the user");
- all text from Forge is plain text: the TaskDialog is created **without `TDF_ENABLE_HYPERLINKS`**, strings are
  length-capped (path 1024, reason 200, labels 100 characters) and stripped of control and bidi characters.

The dialog makes suspicious requests recognisable:

- **requester** in words: "Prime of project *demo-app*", "role *coder* (worker *coder-2*) in run 20261207-1015-ab12,
  node *implement*", "the overseer", "user *alice* (from the Forge UI)", labelled "as reported by Forge";
- **reason** in a quoted box labelled "the agent's own words, not checked";
- **risk badge** with the rule that triggered it ("whole Documents folder", "write access", "path resolves elsewhere",
  "contains a git repository");
- the path with its last component emphasised and non-ASCII characters highlighted.

**Context flags (optional, later step 7).** Forge can add unverified hints from the requesting execution's log
(`RunRegistry::read_log`, `LogBody::ToolUse` entries of the current turn): "used WebFetch/WebSearch this turn", "read
files outside its workspace this turn"; plus "first request of this project for this path" and "requests of this
project in the last hour" from the grants store. They are shown labelled as hints and never change the risk. Not
part of the first version.

## 7. Approval, application, revocation

### 7.1 Lifecycle

```
            ┌──▶ auto_denied (forbidden / rate limit / paused)
requested ──┼──▶ withdrawn (agent release_access; requesting execution ended while pending)
            ├──▶ unanswered (pending_until passed)
            ├──▶ denied (helper dialog, or Deny in the Forge UI)
            └──▶ approved ──▶ applied ──▶ revoked {expired | run_ended | forge_restart | forge_unreachable | user |
                     │                             released | helper_exit | logoff | reconcile | lockout}
                     └──▶ failed (could not apply: access denied, protected DACL, path vanished…)
            revoked ──▶ cleaned | cleanup_incomplete (write grants, 7.5)
```

Forge's store keeps the state Forge knows; the helper's store keeps what was actually applied. When they disagree the
helper wins for "is there an ACE", and Forge only displays.

### 7.2 The helper dialog (the decisive click)

A Win32 TaskDialog (`TaskDialogIndirect`, comctl32 v6, `windows-sys` `Win32_UI_Controls`, no hyperlinks), topmost, in
the user's session:

```
 Claude Forge wants READ access                                              [Normal]

 Folder   C:\Users\<user>\Documents\taxes\2025          (and everything in it)
 Access   Read and run files. No changes.
 For      1 hour (until 16:40)     ▾ 15 min · 1 hour · 4 hours · 24 hours
 Who      role "coder" (worker coder-2), project demo-app, run 20261207-1015-ab12   (as reported by Forge)
 Reason   "Read the 2025 invoices to fill in the expense report"   (the agent's words, not checked)

 Everything running as the Forge account (all projects and agents) can use this while it lasts.

     [ Approve for 1 hour ]   [ Approve for this run only ]   [ Deny ]   [ Later ]
```

- Write requests say "Read, create, change and delete files. Files Forge creates will be handed over to you when the
  access ends." and show the write warnings.
- "Approve for this run only" appears only for execution requesters (6.3).
- **Dangerous** requests state what is in scope ("your whole Downloads folder, 12 431 files") and require
  **re-authentication** before Approve takes effect: Windows Hello or the user's Windows password (spike S5 picks the
  API; choice 4). This is what stops someone else at an unlocked desktop. "Type the folder name" remains only as a
  fallback if neither works, and is marked as a departure from the brief.
- The approval is bound to the user's interactive Windows session (the only place the dialog exists), to the exact
  request through the digest (6.1), and for Dangerous to a fresh re-authentication; the helper writes the decision
  into its own audit before applying.

### 7.3 Applying: desired state

The helper keeps the set of active grants in its own store (`%LOCALAPPDATA%\ClaudeForge\GrantHelper\grants.json`,
protected by the self-check in 7.6). For each target path, the **desired** explicit ACEs for the forge SID are the union
of the modes of the active grants on exactly that path (plus the `OWNER RIGHTS` ACE while a write grant is among them),
or nothing. `reconcile()` makes the explicit ACEs on each path equal the desired ones and re-propagates; it is
idempotent and runs after every decision, revocation, expiry tick and at start. Two grants on one path (read 4 h,
write 1 h) end correctly: after an hour the ACE drops back to read and the cleanup of 7.5 runs for the write part.

Before a path is first granted, the helper records whether the forge SID already had an explicit ACE there (from the old
scripts). It refuses to manage such a path ("Forge already has permanent access here: remove that first, see 12")
instead of guessing what to restore.

ACE details: `fs_read` = `FILE_GENERIC_READ | FILE_GENERIC_EXECUTE` (`RX`); `fs_write` = Modify (`M`, no `WRITE_DAC`, no
`WRITE_OWNER`); on a folder with `OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE`. No other ACE is touched; the owner and
inheritance flags of the target are unchanged. Children with protected DACLs keep their ACL; the helper counts them
("3 sub-folders don't inherit permissions and stay closed"). Reaching a nested folder needs traverse rights on its
parents, which "Bypass traverse checking" gives everyone (as `grant-sessions.ps1` already relies on), so nothing above
the target changes.

The "already accessible" probe: before creating a request, Forge tries to open the path as the forge account in the
requested mode; if that works (e.g. `Authenticated Users` has Modify on a non-system drive), `request_access` answers
"already accessible" and creates nothing.

### 7.4 Revocation

| Trigger | Who notices | What happens |
|---|---|---|
| TTL expiry | helper timer (wall clock, every 30 s and on resume from sleep) | ACE removed; reported `expired`. Independent of Forge. |
| requesting execution ended (scope Run) | Forge (run registry) | `revoke_requested`; removed at the helper's next poll (≤ 5 s). Hard cap 2 h regardless. |
| project paused, archived or removed | Forge | all its grants `revoke_requested`. |
| Revoke button (Forge UI), agent `release_access` | Forge | `revoke_requested`. Always safe to honour: removing access cannot escalate. |
| Revoke in the helper tray, lockout notification | helper | removed immediately; reported. |
| Forge restart | Forge at startup marks every approved or applied **run-scoped** grant `revoke_requested` (`forge_restart`); the helper also sees the **boot id** change in the pending response and drops run-scoped grants | run-scoped grants removed; Timed grants keep their TTL (choice 3). |
| **Forge unreachable** (no MAC-verified poll for 5 min) | helper | **run-scoped** grants removed (`forge_unreachable`); Timed grants keep only their TTL. |
| helper exits (Quit, logoff `WM_ENDSESSION`, shutdown) | helper | removes every ACE it manages before exiting (S4 checks the logoff time budget); grants never outlive the user's desktop session. |
| helper start | helper | `reconcile()` from its own store: expired or orphaned ACEs removed, unfinished cleanups resumed. |
| helper crashed / power loss | — | ACEs stay until the helper starts at the next logon; the Forge service starts at boot, before the logon. Optional admin step (7.6): an at-startup SYSTEM task that removes every ACE listed in the helper's store. |

Every revocation of a write grant is followed by the cleanup of 7.5.

Forge **verifies** a revocation from its side: after a `revoked` report it tries to open the path as the forge account;
if it still can (through other ACEs such as `Users` or `Authenticated Users`), the audit records "still accessible
through other permissions" and the UI shows it.

### 7.5 Cleanup after a write grant: what Forge created

An owner always keeps `READ_CONTROL | WRITE_DAC` (unless an `OWNER RIGHTS` ACE applies), and `CREATOR OWNER` ACEs,
common on non-system drives, give the creator Full Control. Without cleanup, everything `forge` created during a write
grant would stay a foothold it can reopen after revocation. So after removing the ACE, the helper walks the target
(never crossing reparse points, 6.2 step 5) and for each object **owned by the forge SID**:

1. **Reparse points** (junctions, symlinks) `forge` created: opened with `FILE_FLAG_OPEN_REPARSE_POINT | DELETE` and
   deleted. That removes the link, not its target.
2. **Ordinary objects the user can take over** (the normal case: they inherited the user's Full Control, which includes
   `WRITE_OWNER`): owner set to the user, explicit ACEs removed, DACL set back to inherited only
   (`SetSecurityInfo` with `UNPROTECTED_DACL_SECURITY_INFORMATION` and an empty explicit list). Files with more than one
   hard link are reported and not changed (the object is shared with another name).
3. **Objects that lock the user out** (created with their own protected DACL): files are deleted through the parent's
   `FILE_DELETE_CHILD` right after the user confirms in a cleanup dialog ("Forge created 2 files you can't open:
   delete them?"); empty folders likewise. **Non-empty folders the user can't open** can't be enumerated or deleted
   without admin rights: the helper lists them with the elevated commands to run
   (`takeown /f "<path>" /r /d y` then `icacls "<path>" /reset /t /c`), keeps them in its store as
   `cleanup_incomplete`, shows them in the tray until they are gone, and re-checks at every start.
   **Quarantine without admin:** the helper offers to rename such a folder to
   `<name>.forge-quarantine-<grant id>` in the same parent (renaming needs `DELETE` on the folder, which the parent's
   `FILE_DELETE_CHILD` grants the user, and add-subdirectory on the parent, which the user has). This **contains** the
   folder but does **not** cut off Forge's access: the folder's own DACL still admits `forge`, so it can reach the folder
   again if it kept a handle open during the grant or recorded the folder's file ID (`OpenFileById` checks only the
   object's own ACL). Once the grant is revoked it can't list the parent, so it can't find the new name by searching
   (unless other permissions let it list the parent; the "already accessible" probe of 7.3 shows that case). What the
   rename does achieve: the folder's contents are no longer mistaken for, or picked up as, the user's normal files (a
   script or build that takes whatever is in that folder), and the folder is easy to recognise for the admin cleanup.
   Removal still needs the admin commands.

The grant ends as `cleaned` or `cleanup_incomplete` (both reported to Forge and audited). The lockout watch (6.4) makes
case 3 visible while the grant is running.

### 7.6 Helper integrity and the optional admin step

**Self-check** at start and hourly; the helper refuses to run (and says why) unless, for its binary, its config, its
store, its audit file and **every parent folder up to the profile root**:

- the owner is the user, SYSTEM or Administrators;
- no SID other than the user, SYSTEM and Administrators has any of: write data / append, `DELETE`, `FILE_DELETE_CHILD`,
  `WRITE_DAC`, `WRITE_OWNER`, write attributes/EA. That includes the forge SID, `Everyone`, `Users`, `Authenticated
  Users` (write or delete on a parent would let `forge` rename the folder and put its own in place);
- the forge SID has no read access to the config, store or audit (they hold the pairing key and the grant list);
- the `HKCU\…\Run` entry points at its own binary path.

The pairing key in the config is additionally encrypted with DPAPI (user scope, `CryptProtectData`).

**Optional admin step** (`forge-grant-helper admin-setup`, elevated, choice 8): registers the at-startup SYSTEM cleanup
task (trigger: boot only; action: remove every ACE listed in the helper's store; forge cannot run or edit it; its only
input is the user-only store) and registers the event-log source "ClaudeForge Grant Helper" so the audit can be
mirrored to the Application log. Without this step there is no boot cleanup and no event-log mirror.

### 7.7 Deny and the Forge UI

With choice 1 = A, the Forge UI never approves. It shows the request card with the same fields, a **Deny** button and
"Approve on the desktop of <host> (Forge grant helper)". A forged deny is a denial of service, not an escalation, so
Deny is accepted from any authenticated admin. If the helper has not polled for 30 s, the card says so and the request
can only be denied or left to expire.

Requests are **not questions**: they live in their own store, never go through `QuestionStore`, and have no MCP tool
that decides them, so they can never reach the overseer's triage (`answer_question`) or any agent.

## 8. Audit

- **Authoritative**: `%LOCALAPPDATA%\ClaudeForge\GrantHelper\audit.jsonl` (append-only; the forge account can neither
  read nor write it). One record per request seen, decision (digest, resolved path, chosen duration, re-authentication
  done), application (ACEs, children updated/skipped), cleanup (objects taken over, deleted, left for admin),
  revocation (trigger), reconcile action, policy refusal, self-check failure, helper start/stop. Opened from the tray.
  Mirrored to the Application event log only when the optional admin step registered the source (7.6).
- **Forge's**: `<data>/grants/grants.jsonl`, event-sourced (one line per state change; current state = fold of the log,
  so the store is the audit). It feeds the UI and the events `grant.requested`, `grant.decided`, `grant.applied`,
  `grant.revoked`, `grant.cleaned`, `grant.failed` (`docs/events.md`). It is writable by the forge account, so it is a
  convenience view.

## 9. Agent, REST and helper API

### 9.1 MCP tools

```
request_access(path, mode = "read" | "write", reason, minutes?, scope = "timed" | "run", wait?)   // agents, workers
request_access(path, mode = "read" | "write", reason, minutes?, wait?)                           // Prime, overseer
access_status(grant_id)
release_access(grant_id)
```

- **Only listed once a helper is paired** (a pairing key exists): `human_surface` and the Prime/overseer tool sets get a
  `grants` flag. If a helper is paired but has not completed a verified poll in the last 30 s, `request_access` returns
  at once: "No grant helper is connected; access requests can't be approved right now." Nothing is stored and no
  backlog builds up.
- The requester comes from the endpoint's token (`resolve_exec_token` → run/exec/node/worker/role/project; project
  token → Prime; overseer token → overseer). Arguments cannot name a requester.
- **Waiting, like `ask_human`:** `wait` defaults to `true` for agents and workers and `false` for Prime and the
  overseer. With `wait=true` the call blocks until the request is decided or expires (`pending_until`, 30 min by
  default), exactly like `ask_human`'s `Pending::wait`; the execution shows "waiting for you" through `awaiting_human`
  and `WaitKind::Human`. The node keeps its `exec_id`, so a scope-Run grant belongs to that execution. With
  `wait=false` the result arrives as a `[forge] access G17 …` message through the same delivery as non-blocking question
  answers (`run_questions.rs`). There is no resume path and **no change to `end_turn` or `turn.rs`**.
- Cancelling or ending the requesting execution withdraws its pending requests.
- Results in plain words, e.g. `Access granted: read on C:\Users\<user>\Documents\taxes\2025 until 16:40 (G17). It ends
  with this run.` / `Denied by the user (G17).` / `Not answered in time (G17).` / `Refused: C:\Users\<user> is a profile
  root; ask for one folder inside it.` / `Already accessible: no request needed.`
- Tool descriptions tell the agent: ask for the narrowest folder, read unless it must write, give a reason the user can
  check, never ask the user to run commands to change permissions.

### 9.2 REST

| Route | Who | Purpose |
|---|---|---|
| `GET /api/grants?status=&project=` | operator (choice 6) | pending, active and recent grants |
| `GET /api/grants/audit?project=&since=` | operator (choice 6) | Forge's audit records |
| `POST /api/projects/{id}/grants` | admin | a user-originated request (requester = the user; e.g. the session-import button). Still decided on the desktop. |
| `POST /api/grants/{id}/deny` | admin | deny a pending request |
| `POST /api/grants/{id}/revoke` | operator | ask for removal |
| `POST /api/grants/denylist/clear` | admin | clear auto-deny entries |
| `POST /api/grant-helper/pairing` | with users: admin with a browser session + `X-Forge-Request`; without users (`AuthMethod::Open`): the open-mode admin + `X-Forge-Request` (the route requires the header in open mode too, unlike the general guard); Basic and API tokens refused | create (or replace) the pairing key; shown once |
| `DELETE /api/grant-helper/pairing` | admin | unpair (tools disappear; active grants are reported to the helper as `revoke_requested` first) |
| `GET /api/grant-helper/pending` | helper (MAC) | pending requests, `revoke_requested` ids, boot id, server time |
| `POST /api/grant-helper/report` | helper (MAC) | `{id, digest, resolved_path, outcome, duration_s, detail}` |

There is deliberately **no approve route**.

### 9.3 The helper↔Forge channel

Goal: other local users must not be able to impersonate Forge to the helper (fake requests as social engineering) or
the helper to Forge (fake reports). A compromised forge account is *not* in scope here: it holds the key anyway, and
the helper never trusts Forge for adding access.

- **Pairing key** `K`: 32 random bytes, created by `POST /api/grant-helper/pairing` and shown once in the UI, pasted
  into the helper's setup. Forge keeps it in `<data>/grants/helper.key` (Forge warns at start if any SID other than the
  forge account, SYSTEM and Administrators can read it); the helper keeps it DPAPI-encrypted in its config.
- **Replacing the key is only a denial of service.** In open mode any local process (including `forge`) can call the
  pairing route; with users, a compromised `forge` can overwrite `helper.key` directly. The helper keeps its old key,
  so Forge's responses stop passing its MAC check: the helper shows "can't verify Forge (pairing changed?)", treats
  Forge as unreachable (7.4) and no requests reach the user until the user pairs again from the helper's tray. It never
  results in a grant.
- **Every request** from the helper carries `X-Grant-Nonce` (16 random bytes), `X-Grant-Time` and
  `X-Grant-Mac = HMAC-SHA256(K, "helper" ‖ method ‖ path ‖ nonce ‖ time ‖ sha256(body))`. Forge accepts ±60 s and
  remembers nonces for 2 min (no replay).
- **Every response** carries `X-Grant-Mac = HMAC-SHA256(K, "forge" ‖ request nonce ‖ status ‖ sha256(body))`. The helper
  discards any response without a valid MAC, so a process that binds the port while Forge is down can't serve requests,
  and since `K` never crosses the connection, it learns nothing it can reuse.
- **Limits** on the helper side: response ≤ 256 KiB, ≤ 50 pending items, JSON nesting ≤ 8, string caps as in 6.5,
  connect/read timeouts 5 s; anything out of bounds counts as "no response".
- Extra check (spike S6): whether a non-admin helper can confirm that the port's owning process (`GetExtendedTcpTable` →
  PID → process token) runs as the forge SID. Added if it works; not relied on.

## 10. UI

- **Request card.** Pending requests appear in the existing "waiting for you" area as their own card type (shield icon,
  orange border for Elevated, red for Dangerous), with the fields of 7.2, the risk reason and warnings, the helper's
  connection state, **Deny**, and "Approve on the desktop of <host>". Never inside the overseer's view.
- **Active grants** page (Settings → Access grants; also a section on each project's page): path (requested and
  resolved), mode, risk, scope, requester, approved at, expires in (live countdown), cleanup state, **Revoke**; "Revoke
  all"; pending requests; the auto-deny list with Clear; pairing ("Connect the grant helper", "Unpair").
- **Audit** tab: Forge's records, filterable by project, path and outcome, with a note that the authoritative log is on
  the desktop helper.
- **Header indicator**: "🛡 2 grants active" (or "1 cleanup incomplete") whenever applicable, linking to the page.
- **Agent side**: a waiting node shows "waiting for access approval (G17)"; Prime's chat shows the `[forge] access …`
  message.
- **Helper tray**: active grants with countdown and Revoke, pending count, Pause requests, incomplete cleanups with
  their admin commands, open audit, Quit (revokes everything).

## 11. Threat model

**Assets**: the user's files (confidentiality, integrity), the user's account (code the user runs), Forge's data, the
integrity of the approval decision, the audit trail.

**Actors**: (1) malicious content (web page, repository file, issue, tool output) read by an agent; (2) a compromised
agent (= a compromised forge account in practice, section 3); (3) the compromised forge account / `forge.exe`;
(4) other local non-admin users (reach loopback ports, can't read the user's or forge's private files); (5) a share-link
viewer of an interactive page; (6) a remote operator/viewer of the Forge UI; (7) someone at the user's unlocked desktop.

Out of scope: malware already running as the user or as an administrator, physical access to a logged-off machine, a
malicious Windows.

| # | Attack | Mitigation | Residual |
|---|---|---|---|
| R0 | **Pre-existing:** forge plants code in checkouts the user opens/builds and so runs code as the user, who can change ACLs | Not introduced by this design; recommendation in section 3; the helper is never built from such a checkout (12) | Remains as long as the user builds Forge-writable checkouts |
| T1 | Injected content makes an agent request access to secrets | Requests only appear; decisive click on the desktop; Forbidden lists; risk badges; reason labelled unchecked; rate limits | A user approving a plausible request for a sensitive but un-listed folder |
| T2 | Forge writes "approved" into its store, a session into `sessions.json`, or calls a decide route in open mode | No approve route; the helper never trusts Forge's state for adding access | — |
| T3 | Compromised Forge UI shows path X while the click approves Y | The decisive click is not in the Forge UI; the helper renders from its own canonicalisation | — (main residual with choice 1 = B) |
| T4 | Forge asks for a grant to another SID (`Everyone`) or a wider mode | Grantee SID, modes and ACE masks fixed in the helper; a request carries only kind + path | — |
| T5 | Junction/symlink/8.3/`subst`/UNC tricks | Canonicalisation through the opened handle; classification of the final path; "resolves elsewhere" warning; ACL set via that handle | — |
| T6 | Component swapped for a junction between check and apply | ACL applied to the checked handle; propagation never crosses reparse points (S1, test) | Hard links the user created inside a granted folder share one ACL |
| T7 | Junction placed inside a granted folder | Inheritance applies to objects, not names; propagation skips reparse points; junctions forge created are deleted at cleanup | — |
| T8 | Extend a TTL / keep a run grant | No extend; the helper's own timers and caps (24 h, 1 h Dangerous, 2 h Run); run grants dropped after 5 min without Forge | A compromised Forge keeps a Run grant up to its 2 h cap by not reporting the end |
| T9 | Dialog flood or a dialog timed to catch a keystroke | Helper caps, one dialog at a time, delayed Approve, Enter/Esc = Later, Pause, Forge auto-deny | A patient attacker making one plausible request per hour |
| T10 | Spoofed text (bidi overrides, homoglyphs, a reason that impersonates Forge, hyperlinks) | Bidi/format characters refused in paths and stripped from text; plain-text dialog without hyperlinks; labelled reason; caps; non-ASCII highlighted | Homoglyph-looking but valid folder names |
| T11 | Replace the helper binary/config/store, or a parent folder, so the user runs attacker code | Installed under the user's `AppData` (Forbidden for grants), never part of self-deploy (`apply-staged.ps1` keeps copying only `forge.exe` and `ui\`), started from `HKCU\…\Run`, self-check of owner and ACLs up to the profile root (7.6) | — |
| T12 | **Supply chain of the helper build**: forge edits the checkout or the install script, poisons the shared sccache/target folder, plants `.cargo\config` in a parent or in the clone, adds a `rust-toolchain*` file, redirects a dependency with `[patch]`/`[replace]` or a path/git dependency, changes workspace dependencies, features or profiles in the root `Cargo.toml`, or puts a fake `cargo`/`git` on `PATH` | Clean clone of a chosen commit in a user-only folder, script run from that clone; diff since the last install over the root `Cargo.toml`, `Cargo.lock`, `.cargo/`, `rust-toolchain*`, both crates and the script; **refusal** if the clone contains any `.cargo/config*` or `rust-toolchain*`; explicit `+stable` toolchain from the user's rustup; **`cargo metadata --locked` check**: every package in the helper's dependency graph is one of the two crates or comes from crates.io, and the root `Cargo.toml` has no `[patch` or `[replace` section; build environment scrubbed; fresh user-only target; toolchain location checked (12) | Commits on the remote that agents influenced: the shown diff must be reviewed; malicious code published on crates.io in a locked dependency (the normal Rust supply-chain risk) |
| T13 | Write grant used to plant code the user runs (PowerShell profiles, `.claude` hooks, dotfiles, `.cargo\bin`, `.vscode`, Desktop shortcuts) | Write-Forbidden list (6.2) including "every folder above"; git/script warnings; write is never Normal | Code in a non-listed folder the user later runs (e.g. a script folder); warned when detected |
| T14 | **Ownership foothold**: objects forge created during a write grant (owner keeps `WRITE_DAC`; `CREATOR OWNER` gives Full Control) | `OWNER RIGHTS` ACE while active; cleanup takes ownership, resets DACLs, deletes forge's reparse points (7.5); lockout watch (6.4); **quarantine rename without admin** for folders that lock the user out | **Non-empty folders created with a DACL that locks the user out**: the rename contains them (not found by searching, not mistaken for the user's files) but `forge` keeps access through a kept handle or the file ID; removal needs an admin to run the listed commands; the helper shows them until then |
| T15 | Other local user binds the port while Forge is down and serves fake requests / harvests the helper's credential | Responses MAC'd with the pairing key; key never sent; size caps (9.3) | — |
| T16 | Other local user posts fake reports to Forge, or replaces the pairing key (open mode: any local process can call the pairing route; with users: a compromised `forge` can overwrite `helper.key`) | Requests MAC'd, nonce + time against replay; the helper keeps its old key, so a replaced key only makes Forge unverifiable (9.3) | Denial of service: no requests reach the user until re-pairing; never a grant |
| T17 | Share-link viewer / page content tricks the user | Pages sandboxed with no Forge session; approval not in the browser; the request card never rendered in pages | A page that *tells* the user to approve something |
| T18 | Remote operator/viewer approves or reads paths | No approve route; listing admin-only; revoke for operators is harmless | — |
| T19 | Someone at the user's unlocked desktop approves a Dangerous request | Re-authentication for Dangerous (7.2) | Normal/Elevated requests approved by whoever sits at an unlocked desktop |
| T20 | While a grant is active, *other* projects, agents and task nodes use it | — (ACLs grant to the account, not to a process or run) | **Main residual.** The dialog says it. Per-run accounts or AppContainer tokens would fix it and are out of scope. |
| T21 | Data copied during a grant stays readable after revocation; files changed stay changed | — | Revocation can't un-read or undo edits |
| T22 | ACE left behind after a crash or power loss | Revoke on helper exit/logoff; reconcile at start; optional boot task | Window between boot and logon without the boot task |
| T23 | Forge's audit rewritten to hide a grant | Authoritative audit in the helper's store (+ event log with the admin step) | — |
| T24 | Old permanent ACEs make temporary grants meaningless | Helper refuses to manage such paths; migration cleans them up (12) | ACEs on folders nobody scans |

## 12. Migration and installation

- **Installing the helper** (no admin rights):
  1. The user clones the repository themselves, at a commit they choose, into a folder only they can access and whose
     parents hold no `.cargo` config writable by others: `git clone --no-checkout <remote>
     %LOCALAPPDATA%\ClaudeForgeGrantHelper\src\<commit>`, then `git checkout <commit>`. Never the normal checkout
     (the forge account can write it, R0) and never a script from it.
  2. From **that clone**, the user runs `deploy\install-grant-helper.ps1`. It first shows the diff of **every build
     input** since the last install:
     `git diff <last-installed>..<commit> -- Cargo.toml Cargo.lock .cargo rust-toolchain rust-toolchain.toml crates/forge-grants crates/forge-grant-helper deploy/install-grant-helper.ps1`
     (the last installed commit is in the helper config; on the first install it shows the full files) and asks to
     continue.
  3. **Build-input checks**, before anything from the clone is compiled or run; any failure stops the install with the
     reason:
     - the clone contains no `.cargo/config` or `.cargo/config.toml` **anywhere** (not only at the root), and no
       `rust-toolchain` or `rust-toolchain.toml`. A refusal, not a `--config` override: an override only replaces the keys
       it names, while other keys of a repo config (`[source]` replacement, a `[target.*]` linker, `rustc-wrapper`) would
       still apply;
     - no folder above the clone contains `.cargo\config*`;
     - the root `Cargo.toml` contains no `[patch` or `[replace` section;
     - `cargo +stable metadata --locked --format-version 1` (run with the scrubbed environment below; it resolves but
       compiles nothing): walking the resolve graph from `forge-grant-helper`, every package is either one of the two
       workspace crates `crates/forge-grants` and `crates/forge-grant-helper` (path packages, `source: null`, manifest
       path inside those folders) or has the source `registry+https://github.com/rust-lang/crates.io-index`. Any other
       path package, a git source or another registry is refused. This catches what `[patch]`/`[replace]` would do even
       if written in a way the text check misses;
     - `git`, `cargo`, `rustup` and `rustc` (`rustup +stable which rustc`) resolve to folders no SID other than the user,
       SYSTEM and Administrators can write.
  4. It builds with a scrubbed environment: `RUSTC_WRAPPER`, `RUSTC_WORKSPACE_WRAPPER`, `RUSTC`, `RUSTFLAGS`,
     `RUSTDOCFLAGS`, `RUSTUP_TOOLCHAIN`, every `CARGO_*` (including `CARGO_TARGET_DIR`, `CARGO_HOME`, `CARGO_BUILD_*`) and
     every `SCCACHE_*` cleared; `CARGO_HOME` set to the user's own `%USERPROFILE%\.cargo`; `CARGO_TARGET_DIR` set to a fresh
     `%LOCALAPPDATA%\ClaudeForgeGrantHelper\build\<commit>`; an explicit toolchain from the user's own rustup, which takes
     precedence over any toolchain file: `cargo +stable build --release --locked -p forge-grant-helper`.
  The script has a `-CheckOnly -Clone <folder> -MetadataFile <file>` mode that runs only the checks of step 3 against a
  folder and a saved `cargo metadata` output (no git, no network, no build), used by the tests (15).
  5. It installs the binary to `%LOCALAPPDATA%\Programs\ClaudeForgeGrantHelper\`, writes the config (the service
     account's SID resolved from `FORGE_SERVICE_ACCOUNT`, the Forge URL, the Forge data and app folders, limits, the
     installed commit), asks for the pairing key, registers the `HKCU\…\Run` entry, runs the self-check and starts the
     helper. `deploy/uninstall.ps1` and `forge-grant-helper uninstall` reverse it (revoking everything first).
  The helper crate depends only on `forge-grants`, `windows-sys`, `ureq`, `serde`, `serde_json`, `chrono`, `sha2`,
  `hmac`, `rand`, and, since helper 0.1.1 and for Windows Hello only (`UserConsentVerifier`, `cfg(windows)`, minimal features), `windows` and `windows-future`; `cargo build -p forge-grant-helper` does not build or run anything from `forge-engine`, `forge-server`
  or `forge-app` (no other `build.rs`).
- **`deploy/grant-sessions.ps1`** stays for a *permanent* read-only session folder (an admin decision) but the README
  recommends the temporary path: the session import in the UI, when the folder is not readable, offers "Request read
  access for 1 hour" (`POST /api/projects/{id}/grants`, requester = the user, decided on the desktop). `sessions.rs`
  then treats an active fs_read grant on a `.claude\projects\<folder>` as an extra session directory, so no
  `--sessions-dir` change and **no service restart**. The script's header points to this design.
- **The `icacls` loops for Documents/Downloads/OneDrive** are replaced by requests. `forge-grant-helper legacy-scan
  [paths…]` (default: the known folders, the OneDrive roots, `.claude`) lists explicit ACEs of the forge SID and removes
  them after confirmation where the user may; others are listed with the `icacls /remove:g` line for an elevated
  shell. Required before the helper manages those folders (T24).
- **Copying tools such as `yt-dlp`**: the forge account can install the tool into its own profile (no grant needed), or
  an fs_read grant (RX) on the tool's folder lets agents run it in place. An `exec` kind is a later extension.
- **SECURITY.md** gets an "Access grants" bullet (what a grant exposes: T20, T21, T14) and the R0 recommendation; the
  session-import bullet points to it.

## 13. Decided choices

The user decided every open choice. These decisions are binding, and the rest of this document follows them.

1. **Where the decisive approval happens. Decided: A**, the desktop dialog of the helper. The Forge UI only denies,
   revokes and shows. Rejected: B, a decisive click in the Forge UI (it gives up T2/T3), and C, standing rules in
   the helper.
2. **Durations. Decided:** default 1 h; choices 15 min / 1 h / 4 h / 24 h; max 24 h; Dangerous max 1 h; Run max 2 h.
3. **Forge restart. Decided: keep Timed grants, revoke only run-scoped ones.** At startup Forge marks every approved
   or applied grant of scope Run `revoke_requested` (`forge_restart`). Timed grants keep running until their TTL
   runs out, the user revokes them or one of the helper's own triggers fires (7.4).
4. **Re-authentication for Dangerous requests. Decided:** Windows Hello / Windows password; spike S5 picks the API.
   "Type the folder name" is used only if S5 finds neither workable.
5. **Rights of `fs_write`. Decided:** Modify, including delete.
6. **Who sees requests and grants in the Forge UI. Decided: operators too.** Operators can open the listing and the
   audit. Deny stays admin-only, and Revoke is open to operators (9.2).
7. **Targets outside the profile. Decided: allowed** where the user can change the target's ACL. The dialog says
   when the user lacks that right.
8. **Optional admin step. Decided: offer it** (the boot cleanup task and the event-log source).
9. **Kinds in the first version. Decided:** `fs_read` and `fs_write` only.
10. **Write grants in the first version. Decided: yes**, with 6.2–7.5, including the ownership cleanup.

## 14. Open questions and spikes

The outcome of each (as built, step 4) is in section 19.

- **S1** Does `TreeSetNamedSecurityInfoW`/`SetNamedSecurityInfoW` propagation follow junctions, symlinks or mount points
  inside the tree? Decides between system propagation and our own walker.
- **S2** OneDrive Files On-Demand: can the forge account hydrate a placeholder the user's sync client owns? If not, the
  dialog warns "N files are online-only".
- **S3** Propagation time on large trees and its effect on OneDrive (does an ACL change trigger re-sync?).
- **S4** Can a non-elevated process reliably remove its ACEs (and run cleanup) during `WM_ENDSESSION` before logoff
  completes, or must logoff cleanup move to the next logon / the boot task?
- **S5** Re-authentication: `UserConsentVerifier` (Windows Hello, WinRT, `windows` crate) vs
  `CredUIPromptForWindowsCredentialsW` plus verification (`LogonUserW` works for passwords; PIN and Hello users need
  another path).
- **S6** Can a non-admin process read the owner of a service process found through `GetExtendedTcpTable`?
- **S7** Behaviour of `OWNER RIGHTS` with OneDrive and with tools that copy ACLs (robocopy `/COPYALL`, git): does it
  survive, and does it disturb the user's own access?
- **Q3** Grants for a folder that does not exist yet: require the user to create it (current design) or let the helper
  create it after approval?
- **Q4** One helper per machine (one interactive user) is assumed; other users' profiles are Forbidden.

## 15. Testing

- **`forge-grants` unit tests** (table-driven, platform-independent, fake resolver): drive roots; every profile root;
  `C:\Users\<other>\x`; `..`, `.`, trailing dot/space; ADS; `\\?\C:\x`, `\\.\C:`, UNC, `GLOBALROOT`; bidi and zero-width
  characters; wildcards; case variants; forward slashes; long paths; each known folder (read: Dangerous); a folder inside
  one (Normal); write (never Normal); paths above the Forge data dir (Forbidden). **One row each for the write rules:**
  `<Documents>\WindowsPowerShell` and `<Documents>\PowerShell` (also with Documents redirected into OneDrive), write on
  Documents and on the OneDrive root (Forbidden), each file directly in the profile root (`.gitconfig`, `.bashrc`,
  `.bash_profile`, `.profile`, `.npmrc`), `.cargo`, `.cargo\config.toml`, `.cargo\bin`, `.rustup`, `.config\git`,
  `.vscode`, `.local\bin`, Desktop (write Forbidden, read Dangerous), a Desktop sub-folder (write Elevated); **`.claude`**:
  read and write Forbidden, `.claude\.credentials.json` Forbidden, `.claude\projects` read Dangerous / write Forbidden,
  `.claude\projects\x` read Elevated / write Forbidden; git/script warning detection on a fake tree; TTL clamping; Run
  scope refused for Prime/overseer; digest stability; channel MAC (good, wrong key, replayed nonce, stale time, tampered
  body/status).
- **Engine** (`crates/forge-engine/tests/it/grants.rs`): store folds back to the same state after reopen; lifecycle
  transitions and invalid ones; dedupe; limits; auto-deny after two denials; pending expiry; execution end → withdraw
  pending / `revoke_requested` for Run grants; project archive; startup reconcile; requester taken from the execution.
  Layering: `grants` is a store (imports only `types`, `util`) with a row in `tests/it/layering.rs`.
- **Server**: `route_policy.rs` rows for every new route (roles, anonymous; helper MAC accepted only on
  `/api/grant-helper/pending|report`; PATs and Basic refused there); pairing in **both modes**: with users only an admin
  browser session with `X-Forge-Request` (Basic, PAT, missing header refused), without users the open-mode admin with
  `X-Forge-Request` (missing header refused);
  `mcp_surfaces.rs` rows: the three tools absent without pairing and present with it on all three surfaces, `scope`
  absent for Prime/overseer, **no** decide tool anywhere; "no grant helper connected" when paired but stale; blocking
  wait returns on report and on expiry; non-blocking Prime gets the `[forge] access` message; report with a wrong
  digest refused; `resolved_path` recorded; open mode (no users) still offers no way to approve.
- **Helper, default suite** (no admin, each test in its own temp folder; grantee = a well-known SID such as `S-1-5-20`,
  so no account is created; ACEs checked with `GetSecurityInfo`): apply/revoke read and write; `OWNER RIGHTS` ACE present
  only while a write grant is; union of two grants and downgrade; reconcile idempotent and repairs missing/extra ACEs;
  **a junction inside the granted folder pointing to a sentinel folder leaves the sentinel's ACL byte-for-byte
  unchanged**; a requested path through a junction is classified by its target; refusal when the grantee already has an
  explicit ACE; protected children counted; expiry with an injected clock; crash between "decided" and "applied"
  recovered at start; run grants dropped after 5 min without a verified poll (injected clock, fake server); self-check
  failures (a parent folder with `Users: Modify`, a config readable by the grantee, a wrong Run entry); responses
  without a valid MAC or over the size caps ignored; dialog text contains no hyperlink markup. The dialog and
  re-authentication are behind a trait; tests drive decisions through a fake.
- **Helper, ownership suite** (`#[ignore]`, run elevated with `FORGE_GRANT_ADMIN_TESTS=1`, because only an elevated
  process can create objects owned by another SID (`SeRestorePrivilege`) without a second account): (a) a file and a
  sub-folder owned by the grantee are created in the granted folder, the grant is revoked, and afterwards the owner is
  the user and neither the owner nor the DACL gives the grantee anything; (b) a grantee-owned file and an empty folder
  with a protected DACL that excludes the user are deleted after the (fake) confirmation; (c) a non-empty grantee-owned
  folder that excludes the user is reported as `cleanup_incomplete` with the admin commands, and nothing else changes;
  (d) a grantee-owned junction inside the folder is deleted and its target is untouched; (e) the folder of (c) is
  renamed into quarantine through the parent's `FILE_DELETE_CHILD` right, and nothing inside it changes. The cleanup logic itself
  runs in the default suite against a fake security backend that simulates owners and DACLs, so every branch is
  covered without elevation; the elevated suite proves the Win32 calls. This is the one exception to "no test needs
  administrator rights", and it is opt-in.
- **Install checks** (`crates/forge-grant-helper/tests/install_checks.rs`, Windows): runs
  `deploy/install-grant-helper.ps1 -CheckOnly` against fixture folders created in the test's own temp folder, each with a
  saved `cargo metadata` file; one clean case that passes, and one rejection each for: a `.cargo/config.toml` at the root,
  a `.cargo/config` in a sub-folder, a `rust-toolchain.toml`, a `[patch.crates-io]` section in `Cargo.toml`, a
  `[replace]` section, a path dependency outside the two crates in the metadata, and a git source in the metadata. No
  network, no build.
- **Helper, quarantine** (default suite against the fake security backend, and case (e) of the elevated suite): a
  locked-out non-empty folder is offered for quarantine, renamed to `<name>.forge-quarantine-<grant id>` in the same
  parent after confirmation, and stays `cleanup_incomplete` with the admin commands.
- **UI** (`ui/tests/`): request card per risk level, helper-disconnected state, Deny, Active grants countdown and Revoke,
  cleanup-incomplete indicator, pairing dialog.
- No test needs Claude Code, a login, the network or a second Windows account.

## 16. What this deliberately does not do

- No approval by the overseer, Prime or any agent; no approve MCP tool; no approve REST route (with choice 1 = A).
- No per-agent or per-run enforcement: a grant is for the forge account as a whole (T20).
- No fix for R0 (forge-writable checkouts the user builds); only a recommendation.
- No administrator component in the base design; no change to the self-deploy task or its script.
- No proxying of file operations; no copying of files on the agent's behalf.
- No network, executable or secret kinds yet; no standing rules unless choice 1 = C; no context flags in the first
  version.
- No automatic approval of anything in the base design.
- No change to the permanent `--sessions-dir` mechanism beyond reading active grants as extra session folders.

## 17. Implementation plan (after approval)

Each step is one commit with its tests and docs. Until step 5 is done no agent sees the tools (they appear only once a
helper is paired, and pairing needs the UI of step 5).

**Status:** steps 1–4 are built (`crates/forge-grants`, `crates/forge-engine/src/grants/` + `engine/grants.rs`,
`crates/forge-server/src/grants_api.rs`, `crates/forge-grant-helper`; REST and MCP in `docs/projects-api.md`, events in
`docs/events.md`; what step 4 settled is in section 19). Step 5 (the UI) is built (section 20). The installation and migration (step 6)
is built (section 21), apart from the two items listed there as not done. The helper endpoints, the report outcomes, the pairing route and the helper's CLI are in
place. Until a helper is paired, agents see no grant tools. With a key paired through the REST route but no helper
polling, `request_access` answers "No grant helper is connected" and stores nothing.

0. **Spikes S1–S7** on a scratch branch (not merged), written up here as "As built" notes; choices 4 and 7 are confirmed
   with their results.
1. **`crates/forge-grants`**: types, lexical policy, classification (read/write lists, "above" rule), limits, digest,
   channel MAC; unit tests.
2. **Engine store and lifecycle**: `crates/forge-engine/src/grants/` (store, limits, expiry tick, execution-end and
   project hooks, startup reconcile, events); integration tests; layering row.
3. **Server**: pairing key and the MAC'd helper endpoints, REST routes, the three MCP tools behind the `grants` flag
   with blocking/non-blocking delivery and "no grant helper connected"; `route_policy.rs` and `mcp_surfaces.rs` rows;
   `docs/projects-api.md`, `docs/events.md`.
4. **`crates/forge-grant-helper`**: config and self-check, DPAPI, MAC'd poll loop with caps, canonicalisation and
   walker, reconcile/apply/revoke, `OWNER RIGHTS` and lockout watch, cleanup (7.5), authoritative audit, TaskDialog and
   re-authentication (per S5), tray, exit/logoff handling, `legacy-scan`, `uninstall`; default and elevated test suites.
5. **UI**: request card, Active grants page and project section, audit tab, header indicator, pairing; UI tests.
6. **Install, migration and docs**: `deploy/install-grant-helper.ps1` (12) with its `-CheckOnly` mode and
   `tests/install_checks.rs`, uninstall, session-import button +
   `sessions.rs` reading active grants, `grant-sessions.ps1` header, README (feature, Concepts, screenshots of the card
   and the Active grants page), SECURITY.md (R0, T14, T20, T21), ARCHITECTURE.md, AGENTS.md (new crates, layering, the
   opt-in elevated suite).
7. **Optional, per the user's choices**: admin step (boot cleanup task, event-log source; choice 8), standing rules
   (choice 1 = C), context flags (6.5), the port-owner check (S6).

## 18. Reviews: where each point is addressed

### Round 2

| Point | Resolution | Sections |
|---|---|---|
| 1 install review misses build inputs (blocker) | Diff over root `Cargo.toml`, `Cargo.lock`, `.cargo/`, `rust-toolchain*`, both crates and the script; refusal of any `.cargo/config*` in the clone or `rust-toolchain*`; explicit `+stable`; `cargo metadata --locked` dependency-source check plus a `[patch`/`[replace` text check; `-CheckOnly` mode and `install_checks.rs` with one fixture per rejection | 12, 11 T12, 15, 17 |
| 2 pairing in open mode | Allowed for the open-mode admin with `X-Forge-Request`; Basic/PAT refused; `route_policy.rs` rows for both modes; replacing the key is a denial of service only | 9.2, 9.3, 11 T16, 15 |
| 3 locked-out non-empty folders | Quarantine rename without admin, with the caveat that it contains but doesn't cut off access (kept handle, file ID); T14 worded accordingly; test cases | 7.5, 11 T14, 15 |

### Round 1

| Point | Resolution | Sections |
|---|---|---|
| 1 ownership after write grants | `OWNER RIGHTS` ACE as a backstop; revoke-time cleanup takes ownership, resets DACLs, deletes forge's reparse points; lockout watch; admin commands for folders that lock the user out (residual T14); default + elevated tests | 6.4, 7.5, 11 T14, 15 |
| 2 write grants running code as the user | `.claude` Forbidden for read and write (only `.claude\projects\…` readable); write-Forbidden list incl. PowerShell profile folders, profile-root files, `.cargo`, `.config\git`, `.vscode`, Desktop, and every folder above them; git/script warnings; test rows | 6.2, 11 T13, 15 |
| 3 overstated invariant, install supply chain | R0 stated as pre-existing with a recommendation; §3 claim narrowed; install from a user-made clean clone, script run from it, scrubbed build env, fresh target, toolchain check, diff before build | 3, 11 R0/T12, 12 |
| 4 "this run only" | Run = until the requesting execution ends, executions only; Prime/overseer Timed only; blocking like `ask_human` until decision or expiry; no `end_turn`/`turn.rs` change | 6.3, 9.1 |
| 5 digest | Digest over the requested path; `resolved_path` reported separately | 6.1 |
| 6 self-check | Binary, config, store, audit and every parent up to the profile root; broad groups; owner check; Run entry check; DPAPI for the key | 7.6 |
| 7 channel | HMAC on requests and responses with the pairing key (never sent), nonce/time, size and string caps, no hyperlinks; port-owner check as spike S6 | 9.3, 6.5, 14 |
| 8 re-auth | Re-authentication recommended for Dangerous (S5 picks the API); typing the name only as a marked fallback | 7.2, 13 choice 4, 14 S5 |
| 9 rollout, context flags | Tools listed only after pairing; "no grant helper connected" when stale; context flags moved to step 7, source named (`RunRegistry::read_log`, `LogBody::ToolUse`) | 9.1, 6.5, 17 |
| 10 small gaps | Run grants revoked after 5 min without Forge; event-log source only with the admin step; choice 7 notes on `Authenticated Users` and `CREATOR OWNER` | 7.4, 7.6, 8, 13 choice 7 |

## 19. As built: the helper (step 4)

`crates/forge-grant-helper` follows sections 5–9 and the choices of section 13. This section records the outcome of each
spike the helper depends on and the places where the build is more precise than the text above. **How the spikes were
run:** the build pipeline runs no interactive desktop session and no ignored test, so none of the spikes below was *measured*
on a real machine in this round. For each, the helper uses the documented fallback (or the conservative reading), and
ships the probe that produces the real observation (`FORGE_GRANT_WIN_TESTS=1 cargo test -p forge-grant-helper --test it
win_acl -- --ignored --nocapture`, section 15). A measured outcome that contradicts a note here replaces it.

### Spikes

- **S1 (propagation across junctions): own walker.** The helper never relies on system propagation to apply or remove
  access. `tree::apply` sets the explicit ACE object by object (folders with `OBJECT_INHERIT | CONTAINER_INHERIT`, files
  without), listing each folder after checking, on the handle opened with `FILE_FLAG_OPEN_REPARSE_POINT`, that it is
  not a reparse point; a reparse point is counted and skipped; children with a protected DACL (and everything below
  them) are skipped and counted ("N folders don't inherit permissions and stay closed"). `tree::remove` removes the
  grantee's allow ACEs, explicit or inherited, from every object it can reach (also under folders that became protected
  after the grant). The probe `spike_s1_does_system_propagation_cross_a_junction` prints whether `icacls /grant … /t`
  crosses a junction on the machine. The one place that still uses system propagation is the cleanup's reset of a
  forge-owned folder to "inherited only" (`SetNamedSecurityInfoW`, 7.5 step 2); the walker deletes forge-created reparse
  points first, so a forge-owned folder has none left when that call runs.
- **S2 (OneDrive Files On-Demand): not measured; generic warning only.** The dialog marks everything under a OneDrive
  root Elevated ("inside OneDrive") and a whole OneDrive folder Dangerous; it does not count online-only files ("N files
  are online-only") yet. To do when S2 is measured.
- **S3 (propagation time, OneDrive re-sync): not measured.** The walker's cost is one handle open, one DACL read and
  one DACL write per object; the lockout watch (6.4) and the 50 000-entry rule bound the large cases as designed.
- **S4 (logoff budget): best effort, repaired at the next start.** The tray window handles `WM_QUERYENDSESSION`
  (starts removing every ACE at once, with `ShutdownBlockReasonCreate` asking Windows to wait) and `WM_ENDSESSION`.
  Whatever Windows doesn't let finish is repaired by `Helper::start` at the next logon (`reconcile` removes expired and
  orphaned ACEs) and by the optional boot task (7.6). Cleanups that need a confirmation are never run at exit: they stay
  pending (`cleanup_deferred` in the audit) and resume with a dialog at the next start.
- **S5 (re-authentication), revised in helper 0.1.1: Windows Hello / PIN first.** The first release (0.1.0) used only the
  credential prompt plus `LogonUserW`, which cannot verify a PIN or a Microsoft-account logon; on a normal Windows 11
  machine the user fell through to "type the folder name" and ended with a silent `reauth_failed`. The order is now:
  (1) `UserConsentVerifier` through `IUserConsentVerifierInterop::RequestVerificationForWindowAsync` (owner window = the
  foreground window, else the tray window; accepts PIN, fingerprint, face; needs the `windows` and `windows-future`
  crates, added for this one use), skipped when `CheckAvailabilityAsync` says it is not usable; (2)
  `CredUIPromptForWindowsCredentialsW` + `LogonUserW` (password accounts); (3) **type the folder name** (leaf name or full
  path, case-insensitive, trimmed, quotes and a trailing separator ignored), marked as a departure from the brief. A
  method that cannot work on this machine ("unsupported") falls through; a method that ran and said no (wrong password,
  retries exhausted) or a cancel stops the chain. A failure is never silent: the dialog says what failed and offers
  Retry / Cancel, the audit records `decision: reauth_failed` with `method`, `code` and `reason` (a cancel is
  `reauth_cancelled`), the tray shows a notice, and the helper reports `reauth_failed` to Forge, which stores it as the
  request's note (`detail`) and shows "approval failed on the desktop: <reason>; try again" on the card; the request stays
  pending until it expires or is decided. `reauth = "type_name"` in the config forces the last method. The exact failing
  step of the 0.1.0 report cannot be reconstructed from its audit (it recorded no method or code); 0.1.1 records both.
- **S6 (port owner check): not built.** It stays an optional step-7 item; nothing relies on it.
- **S7 (`OWNER RIGHTS` with tools that copy ACLs): not measured; the design never depends on it.** The ACE is a backstop
  (6.4) and the helper removes only the `OWNER RIGHTS` ACEs it added (allow, exactly the Modify mask). The probe
  `spike_s7_owner_rights_with_robocopy_and_the_users_own_access` prints whether the user keeps access to their own files
  while it is in place and whether `robocopy /COPYALL` carries it over.
- **Q3 (a folder that does not exist yet): the current design stays.** The target must exist; the agent is told to ask the
  user to create it.

### Where the build is more precise than the text

- **One ACL change per object, on a verified object.** The target is opened once for canonicalisation
  (`READ_CONTROL | WRITE_DAC`, following links). Applying reopens the canonical path and compares the file identity
  (volume serial and file index, recorded when the target was checked) before `SetSecurityInfo`; a different object is
  refused. This replaces "through the same handle" with "through a handle to the same object", which survives the
  separate reconcile calls of 7.3. Children are found by listing and opened without following; the reparse attribute is
  read from the handle.
- **The DACL is rebuilt, not edited.** Every other ACE is kept in order; the new explicit ACEs go right before the first
  inherited one; protected stays protected. The grantee's *deny* ACEs are never touched.
- **Desired state per path.** The union of the active grants on exactly that path (write wins over read, plus the
  `OWNER RIGHTS` ACE while a write grant is in it) is applied tree-wide by one idempotent call; every decision,
  revocation, expiry and start uses it. The "permanent ACE" refusal applies only to a path no grant of the helper
  manages, so the helper's own ACEs are not mistaken for an old script's.
- **Report order.** `approved` first; only after Forge accepted it the ACEs are applied, then `applied`. A decision Forge
  could not hear is kept as `decided` and sent again at every poll; a crash after Forge accepted it is finished at the
  next start. Reports that fail for a transient reason wait in the store's outbox, oldest first; a refusal from Forge
  drops the report. A revocation never waits for Forge.
- **Threads.** The poller (every 5 s), the timer (every 30 s and on resume from sleep; hourly self-check and incomplete-cleanup
  re-check) and the dialog worker (the only caller that waits for the user) are separate, so an open dialog never
  delays an expiry or makes Forge look unreachable. A failing hourly self-check removes everything and exits.
- **Dialog.** Durations are radio buttons (a TaskDialog has no drop-down); the buttons are Approve, "Approve for this run
  only" (execution requesters that asked for it), Deny and Later (the default). Approve is disabled for 1.5 s after the
  dialog appears and after every focus change, and the dialog is topmost. Opening a request from the tray ("Review N
  waiting requests") is not limited by the six-an-hour cap, never by the one-dialog rule. The comctl32 v6 manifest is
  embedded by the crate's `build.rs` into the binary only; `TaskDialogIndirect` is looked up at run time so binaries
  without the manifest (the test binaries) still load.
- **A request that is refused before the dialog is reported `denied` with the reason** (bad path, missing target, wrong
  volume, Forbidden, the user lacks the right to change the ACL, too many active grants, helper paused) and audited;
  `failed` is for "Forge already has permanent access here" and for errors while applying.
- **Channel bounds.** More than 50 pending items, a string over its cap, nesting over 8 or a body over 256 KiB makes the
  *whole* response "no response" (as 9.3 says); an item of an unknown kind is dropped and audited, never shown. The
  helper accepts only a loopback `http://` Forge URL.
- **Objects the user can't read.** `inspect` can't read the owner of an object whose DACL excludes the user (it needs
  `READ_CONTROL`). Inside a folder the user granted, such an object is taken to be the grantee's (nobody else locks the
  user out there); the cleanup still asks before deleting anything and shows the paths. The elevated suite proves the
  calls; this assumption is the one to revisit if it ever deletes something that was not Forge's.
- **Unconfirmed cleanups at exit stay pending** (see S4); a finished cleanup is `cleaned`, one with folders left is
  `cleanup_incomplete` and is re-checked hourly and at start (a folder that is gone completes the grant).
- **The helper's command line.** `run` (default), `init` (writes the config), `pair` (stores the key with DPAPI), `selfcheck`,
  `legacy-scan` (T24), `uninstall`; `--dir` overrides the helper's folder. The tray can pair again and swap the key without a
  restart. `admin-setup` (the boot task and the event-log source) is step 7.
- **For step 6 (install).** The repository has `.cargo/config.toml` (the `rust-lld` linker setting). Section 12 refuses any
  `.cargo/config*` in the clone, so the install script must either run on a clone where that file is removed after the
  diff is shown, or the repository must move that setting out of `.cargo/`; this has to be settled there. The build
  also needs the helper's `build.rs` (it only writes the manifest and emits two link arguments) to be listed in what the
  install diff shows.

## 20. As built: the UI (step 5)

The UI follows section 10 and choice 1 of section 13: it shows requests and grants, denies and revokes, and has **no
approve control anywhere**. Code: `ui/src/components/grants/`, `ui/src/pages/GrantsPage.tsx`, `ui/src/state/grants.ts` (a 10 s
poll of `GET /api/grants`), the pure helpers in `ui/src/util/grants.ts` (tests: `ui/tests/grants.test.ts`).

- **Request card** (`GrantRequestCard`): the fields of the helper's dialog (id, requested and resolved path, access with "includes
  delete" for writes, requester, requested duration and scope, reason, Forge's risk reasons), orange border for Elevated, red for
  Dangerous (the helper's risk once it reported one), a live "expires in", and **Deny** (admins). The line under it says "Approve on
  the desktop of this computer (Forge grant helper)" while the helper polls; when it has been silent for 30 s the card says so and the
  request can only be denied or left to expire. The cards appear at the top of the project panel and of the overseer's panel, outside
  every chat and question list.
- **Active grants page** (`#/grants`, "Access grants" in the account menu, operators and admins): the helper's state with
  **Connect the grant helper / Pair again / Unpair** (admins), waiting requests, active grants (requested and resolved path, mode,
  risk, scope, requester, approved, live countdown, **Revoke**; **Revoke all**), incomplete cleanups, the auto-deny list with
  **Clear** (admins), recent grants, and the **Audit** tab (Forge's records filtered by project, path and outcome; it states that the
  authoritative log is the helper's). The project page has a section with the project's active grants and its audit.
- **Pairing**: the key is shown once in a dialog, in groups of eight, with Copy; the page never shows it again. Pairing calls go
  through the same client as every request (which sends `X-Forge-Request`); the server decides who may pair.
- **Header indicator**: "🛡 2 grants active" (plus "· 1 cleanup incomplete", orange) for operators, linking to the page.
- Not in this step: the agent-side texts ("waiting for access approval (G17)" in a waiting node, Prime's `[forge] access …` message)
  and screenshots for the README (step 6).

## 21. As built: install, migration and the optional steps (step 6 and 7)

Code and scripts: `deploy/install-grant-helper.ps1`, `crates/forge-grant-helper/src/app.rs` (`admin-setup`, `boot-cleanup`),
`deploy/grant-sessions.ps1` and `deploy/uninstall.ps1` (headers and cleanup), tests in
`crates/forge-server/tests/it/install_checks.rs`; the operator's page is `docs/access-grants.md`. Nothing here was run
against a real machine: the installer, `admin-setup` and `boot-cleanup` are for the user to run, and the tests exercise
only `-CheckOnly` on fixture folders and saved `cargo metadata` output (no git, no network, no build).

- **The installer follows section 12.** It refuses to run elevated, as the service account, or from a folder that is not
  `%LOCALAPPDATA%\ClaudeForgeGrantHelper\src\<commit>`; requires a clean clone; shows the build-input diff (or the files in full
  on the first install); runs the checks before building; builds with the scrubbed environment into
  `ClaudeForgeGrantHelper\build\<commit>`; refuses to replace a running helper (it asks the user to quit it from the tray; nothing is
  killed by name); writes the config through `forge-grant-helper init`, pairs through `pair` (the key is read as a secure string and
  piped, never on a command line), registers the Run entry, runs the self-check and starts the helper.
- **The `.cargo` question of section 19 is settled by deletion, not by moving the file.** The repository keeps
  `.cargo/config.toml` (the `rust-lld` linker, a test environment variable) for everyone's builds. The installer deletes exactly
  that file from the user's own clone after the diff was shown and confirmed, then runs the checks, which refuse every other
  cargo config. Deleting can't add a key, so it cannot reintroduce what the refusal is for. `-CheckOnly` never deletes: a clone
  with the file fails there. The helper's `build.rs` is covered because the whole `crates/forge-grant-helper` folder is a build input.
- **Check details beyond the text.** The `[patch]`/`[replace]` check also matches dotted keys (`patch.crates-io.x = ...`) and spaced
  or quoted headers; the resolve walk starts at the path package `forge-grant-helper`, follows `deps` of every kind and accepts a path
  package only when its name is one of the two helper crates and its manifest is the one inside the clone's `crates/` folder, and a
  registry package only from `registry+https://github.com/rust-lang/crates.io-index`. The ancestor walk covers every folder up to
  the drive root, which includes the user's own `%USERPROFILE%\.cargo\config.toml`: that file also stops the install (cargo would
  read it as `CARGO_HOME` config); the user moves it away for the install. The tool-folder check (`git`, `cargo`, `rustup`, `rustc`)
  needs the real machine and is not part of `-CheckOnly`; it refuses an owner other than the user, SYSTEM, Administrators or
  TrustedInstaller and any allow ACE with a write, delete, ACL or owner right for another SID.
- **Optional admin step (choice 8, offered).** `forge-grant-helper admin-setup [--remove]` (elevated; the installer offers it at
  the end with a UAC prompt) registers the scheduled task "ClaudeForge Grant Helper Boot Cleanup" (trigger: at startup, account
  SYSTEM, highest run level, action `"<exe>" boot-cleanup --dir "<helper folder>"`) and the event-log source "ClaudeForge Grant
  Helper" (message file `EventCreate.exe`). `boot-cleanup` loads the user's config and store, removes the grantee's ACEs from every
  grant that still holds access (`tree::remove`) and records `boot_cleanup` in the audit; it changes nothing in the store (the helper
  reconciles at the next logon). **Not done:** the helper does not write its audit to the event log yet; the source only exists so a
  mirror can be added without another admin step.
- **Legacy ACEs (T24).** No script in the repository carries `icacls` loops for Documents, Downloads or OneDrive (those were typed by
  hand); `forge-grant-helper legacy-scan` (step 4) replaces them and the installer offers to run it. The `icacls` calls of
  `install-service.ps1` and `install-self-deploy.ps1` are the service's own folders and stay.
- **Docs.** README (a feature section and the Security bullets), SECURITY.md (T14, T20, T21, R0), ARCHITECTURE.md, AGENTS.md,
  `docs/overseer.md`, and the headers of `grant-sessions.ps1` point to the temporary path. README screenshots of the request card and
  the Active grants page are **not** added: they need a regenerated demo instance with a paired helper (`scripts/screenshots.ps1`
  has no helper), which was out of reach for this round.
- **Not done in step 6:** the session-import button ("Request read access for 1 hour") and `sessions.rs` reading an active `fs_read`
  grant on a `.claude\projects\<folder>` as an extra session folder (section 12, third bullet). Still described as the design; the
  grants API they use exists.
- **Not done in step 7 (not chosen):** standing rules, context flags and the port-owner check (S6).
