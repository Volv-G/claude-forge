# Access grants: temporary permission requests

Status: **design, round 1. Not approved.** This is a security-critical feature: nothing here gets built until the user
approves the design (section 13 lists the decisions the user has to make first).

Scope:

- a new pure crate `forge-grants` (request types, path policy, risk levels, TTL limits) shared by Forge and the helper;
- `forge-engine`: the grants store and lifecycle (requests, expiry, run-scoped revocation, restart reconcile, rate limits);
- `forge-server`: MCP tools on the Prime, overseer and agent/worker surfaces, REST routes, the helper's endpoints;
- a new binary `forge-grant-helper` (its own crate) that runs **as the interactive user**, shows the approval dialog
  and applies/removes the ACL entries;
- `ui/`: the request card, the Active grants list, the audit view, a header indicator;
- `deploy/`: installing the helper, cleaning up the old permanent grants;
- docs: this file, `SECURITY.md`, `README.md`, `docs/projects-api.md`, `docs/events.md`, `ARCHITECTURE.md`.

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
a dialog that says exactly what will happen, Forge to **apply** it with the least privilege possible, and the
permission to **disappear** by itself. File and folder access (read, write) come first; the request model must leave
room for other kinds later (network host, executable, secret).

## 2. How it works today

- **Account.** The service is installed by `deploy/install-service.ps1` under the local user `FORGE_SERVICE_ACCOUNT`
  (default `forge`), not an administrator. It has Modify on its data directory and on the workspaces it works in; the
  workspaces are often inside the user's own profile (a repo under `C:\Users\<user>\...`), so **the forge account can
  create files, folders and junctions inside parts of the user's profile already**. That matters for path checks
  (section 6.2).
- **Session folders.** `deploy/grant-sessions.ps1` (elevated) grants `forge` `(OI)(CI)RX` on one
  `<profile>\.claude\projects\<folder>` (or, with `-AllProjects`, the whole `projects` root), adds `--sessions-dir` to
  the service arguments through NSSM and **restarts the service**. `-Remove` reverses it. The grant has no expiry.
- **Other folders.** Users run ad-hoc `icacls` loops for Documents/Downloads/OneDrive, and copy tools such as `yt-dlp`
  into a folder `forge` can read. None of this is recorded anywhere in Forge.
- **Self-deploy** (`docs/self-deploy.md`, `deploy/install-self-deploy.ps1`) is the one existing privileged path: a
  SYSTEM scheduled task that `forge` may *run* but not edit, whose script only copies hash-verified files and never
  executes anything from the forge-writable staging folder. It is the model for "privileged part with a fixed, tiny
  input".
- **Human questions** (`crates/forge-engine/src/questions.rs`, `run_questions.rs`, MCP `ask_human` in
  `crates/forge-server/src/mcp/questions.rs`): questions can be triaged by the overseer (`Triage::Overseer`,
  `answer_question` in `crates/forge-server/src/overseer_api.rs`) unless `direct` is set. Answers go through
  `POST /api/.../questions/{qid}/answer`. Blocking (`wait`) for pipeline agents, a `[human answer to Q<n>]` message for
  Prime.
- **Auth** (`crates/forge-server/src/auth.rs`, guard in `crates/forge-server/src/lib.rs`): browser sessions are
  HttpOnly, `SameSite=Strict` cookies stored hashed in `<data>/sessions.json`; state changes with a session cookie
  need the `X-Forge-Request` header (CSRF). Basic auth and personal API tokens also authenticate. **With no users
  configured, every local request is `admin`** (`AuthMethod::Open`).
- **MCP surfaces**: Prime `POST /mcp/{project}` (project token), overseer `/mcp/overseer`, pipeline agent nodes and
  worker turns `POST /mcp-human` (per-execution token, `crates/forge-server/src/mcp/human.rs`). Tokens are in files the
  forge account can read (SECURITY.md, "MCP endpoints").

## 3. The central finding: where the trust has to live

The brief asks that "a compromised agent or the whole compromised forge service account must not be able to …
grant itself access, approve its own request, forge an approval, or extend a TTL". Two facts about today's Forge decide
the architecture:

1. **A compromised agent is, in practice, a compromised forge account.** Editing agents run with
   `bypassPermissions` and a shell (SECURITY.md, "Agents and tasks run as the service account"); task nodes run
   arbitrary commands. Anything that can run a command as `forge` can read and write `<data>` (including
   `sessions.json`, `users.json`, every store and every MCP token), can talk to Forge's loopback port, and, if Forge
   runs without users, *is* the admin. A prompt injection that gets one shell command executed is enough.
2. **Therefore nothing that Forge records or renders can be the proof of a human decision.** If the privileged part
   applies whatever Forge's store says is "approved", the forge account can write "approved" into that store. If the
   approval click happens in the Forge web UI, a compromised `forge.exe` serves the JavaScript of that UI: it can show
   path X and submit path Y, or skip the click entirely. Cryptography in the browser does not help, because the
   page that would sign is served by the attacker (and a WebAuthn authenticator does not display what it signs).

So the decisive approval must be **rendered and accepted by a process the forge account cannot control**, running as
the human, on a surface the forge account cannot drive, and that process must re-derive what it is approving from the
raw request instead of trusting Forge's description of it. Everything Forge does (MCP tool, store, web dialog, audit
in `<data>`) is then convenience and visibility, not security.

This is in tension with requirement (2) ("approval only by the human in the Forge UI with one click"). The design
below satisfies the invariants with the decisive click on a **desktop dialog of the grant helper**; the Forge UI shows
the same request, can deny and revoke, and points to the desktop dialog. Section 13, choice 1, offers the alternative
(Forge UI decisive) and spells out exactly which invariants it gives up.

## 4. The privileged part: options

All options need *some* code with rights the forge account lacks (WRITE_DAC on the user's folders). The user owns
their profile folders, so changing their ACLs does **not** need administrator rights: the user's own account is
enough. That observation is what makes option (e) small.

| | (a) privileged broker service | (b) per-grant UAC action | (c) scheduled task applies pending grants | (d) user-level read/write proxy | **(e) user-session helper that applies ACLs (chosen)** |
|---|---|---|---|---|---|
| runs as | SYSTEM or an admin account, always on | admin, per grant | SYSTEM/admin (or the user with a stored password) | interactive user | interactive user, not elevated |
| who proves the human decided | nobody, unless the broker gets its own UI; "re-reads the approved grant from a store forge can't write" only moves the question to *who writes that store* | the UAC consent on the secure desktop | nobody: the task reads what forge wrote | the proxy would need its own UI | its own native dialog in the user's desktop session |
| forge's input | grant id over a named pipe | none directly (someone in the user session must launch it) | files in a folder forge writes | every file operation | pending requests it *pulls* over loopback HTTP; treated as untrusted text |
| listening endpoint reachable by forge | yes (pipe, always on, as SYSTEM) | no | the task trigger | yes (proxy API) | **none**: the helper is a client only |
| privilege of the code that parses paths | SYSTEM | admin | SYSTEM | the user, on every operation | the user, once per grant |
| TOCTOU blast radius (junction swap during apply) | any file on the machine | any file on the machine | any file on the machine | any file of the user, per operation | files the user owns anyway, and only after the user clicked |
| works with agents' normal tools (Read, Bash, rg, python, yt-dlp) | yes | yes | yes | **no**: tools use the filesystem, not a proxy | yes |
| needs admin rights | install + always | every grant (user must be an admin) | install | no | no (optional boot task: section 7.4) |
| remote browser (via the IIS proxy) can approve | if the broker trusts Forge (then forgeable) | no | if it trusts Forge (forgeable) | — | no (see choice 1) |

Why (e):

- **Smallest privilege:** it never runs with more than the user's own rights, which is exactly the right needed
  (WRITE_DAC on the user's folders). (a), (b) and (c) run as SYSTEM/admin, so a bug in path handling (junctions,
  8.3 names, `\\?\` prefixes) turns into "change the ACL of any file on the machine": a classic local privilege
  escalation target. In (e) the worst case of a path bug is a grant on another file the user owns, and only after the
  user clicked Approve on a dialog that shows the resolved path.
- **No inbound attack surface:** nothing listens. The helper polls Forge; Forge cannot call it. Compare (a): an
  always-on SYSTEM pipe server fed by an attacker-controlled account.
- **An unforgeable approval is built in:** the helper's dialog lives in the user's interactive session. Processes of
  the forge account run in session 0 (service) and cannot send input to, read or close windows of another session.
- **No proxy semantics to get right:** (d) would have to reimplement read/list/stat/write/rename/delete with per-call
  path checks, and still not help a `cargo build` or `yt-dlp` that touches the folder directly.
- (b) is the closest runner-up in "unforgeable approval", but UAC shows only the binary's name (not the path and
  mode), needs an admin user, runs elevated for a job that needs no elevation, and trains the user to click Yes on UAC.

Costs of (e), stated plainly: the user must be logged on (console or RDP) to approve; grants can only be applied to
objects the user may change the ACL of (normally everything in their profile and folders they created); and expiry
depends on the helper running (section 7.4 covers crashes, logoff and power loss).

## 5. Overview of the chosen design

```
agent ──request_access──▶ forge.exe (as forge)                       forge-grant-helper.exe (as the user)
 (MCP; requester from        • validate (lexical), classify risk         • polls GET /api/grant-helper/pending
  the token, never args)      • rate limits, dedupe, flood auto-deny      • re-validates and CANONICALISES the path
                              • store + audit (<data>/grants/)           • shows its own dialog: path, mode,
                              • UI card / Active grants / audit             duration, requester, reason, risk
                              • waits / notifies the agent                • Approve (duration) / Approve once / Deny
                              • tells the helper what must be revoked     • applies / removes the ACE (desired state)
                                (run ended, restart, Revoke button)       • own authoritative audit + store (forge
                              ◀── POST /api/grant-helper/report ──────       has no access), own expiry timers
```

- The **grantee SID** (the forge account), the **blocked folders** (Forge data and app folders) and the **limits**
  (max TTL) are fixed in the helper's own configuration, written at install by the user. Nothing Forge sends can change
  who gets access or widen the policy.
- Forge can make a request **appear**, and can ask the helper to **remove** access. It can never make access
  **appear**: only the helper's dialog does that.

## 6. Requests

### 6.1 The request object

`forge-grants` (new pure crate, `crates/forge-grants`, no I/O except the Windows path functions behind a trait so the
engine and the helper share the same policy; depends on `serde`, `chrono` only):

```rust
pub struct GrantRequest {
    pub id: String,                 // "G17", per Forge instance
    pub created_at: DateTime<Utc>,
    pub requester: Requester,       // filled by the server from the caller's token, never from tool arguments
    pub access: Access,             // what is asked for
    pub reason: String,             // ≤ 200 chars, one line, sanitised (6.4)
    pub ttl_s: u32,                 // requested duration, clamped to the policy maximum
    pub scope: GrantScope,          // Timed | Run (ends with the run / chat turn)
    pub risk: Risk,                 // computed by policy, never supplied
    pub pending_until: DateTime<Utc>, // unanswered requests expire (default 30 min)
}

pub struct Requester {
    pub kind: RequesterKind,        // Prime | Overseer | Exec (pipeline agent node / worker turn) | User (REST/UI)
    pub project: Option<String>,
    pub run_id: Option<String>,
    pub exec_id: Option<String>,
    pub node: Option<String>,
    pub role: Option<String>,       // role name ("coder"), when known
    pub worker: Option<String>,     // worker label, when known
    pub user: Option<String>,       // RequesterKind::User: the authenticated username
}

#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Access {
    FsRead { path: String },        // RX on the target (folder: inherited to the subtree)
    FsWrite { path: String },       // Modify on the target (choice 5); implies read
    // later, each with its own enforcer: NetHost { host, port }, Exec { path, sha256 }, Secret { name }
}

pub enum Risk { Normal, Elevated, Dangerous, Forbidden }
pub enum GrantScope { Timed, Run }
```

The digest that binds a decision to a request is `sha256(id ‖ access (kind, canonical path) ‖ ttl_s ‖ scope ‖
requester)` over a canonical JSON encoding; the helper computes it from what it displayed and puts it into its report
and its own audit record. Forge refuses a report whose digest does not match the stored request (this catches a
helper/Forge mismatch; it is not a security boundary, the helper is).

Extensibility: new kinds add an `Access` variant, a policy function and an enforcer. Kinds that are not filesystem ACLs
(network, secrets) cannot be enforced by changing an ACL for the forge account; they will need their own enforcer and
their own design. Unknown kinds are refused by both sides (`#[serde(other)]` is deliberately not used).

### 6.2 Path policy and canonicalisation

Two stages, because the forge account **cannot open** the paths it asks for (that is the point of asking):

**Stage 1 – lexical, on both sides** (`forge_grants::policy::lexical`), for early refusal and for the risk shown in the
Forge UI. The input must be an absolute drive path (`X:\...`, `/` accepted and turned into `\`). Refused:

- UNC (`\\server\share`), device and verbatim paths (`\\.\`, `\\?\`, `\??\`), `GLOBALROOT`;
- `.` or `..` components (refused, not resolved: a caller never needs them), empty components, trailing dots or
  spaces in a component (Win32 strips them, so the shown and the real name would differ);
- a `:` anywhere after the drive letter (alternate data streams), wildcards `* ? " < > |`, control characters, and
  bidi/invisible format characters (U+200B–U+200F, U+202A–U+202E, U+2066–U+2069, U+FEFF);
- longer than 1024 characters.

**Stage 2 – canonical, in the helper only** (authoritative):

1. Open the target with `CreateFileW(READ_CONTROL | WRITE_DAC, share all, OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS)`.
   This follows junctions, symlinks, 8.3 names, `subst` drives and mount points. The target must exist (grants for
   a folder that does not exist yet: the user creates it; open question 3).
2. `GetFinalPathNameByHandleW(FILE_NAME_NORMALIZED | VOLUME_NAME_DOS)` on that handle gives the real long path. A
   result on `\\?\UNC\` (mapped network drive) is refused. `GetVolumeInformationByHandleW`: the volume must be local,
   fixed and support persistent ACLs (NTFS/ReFS); FAT/exFAT and network are refused.
3. Run stage 1 again on the canonical path, then classify it (below). The dialog shows the **canonical** path; if it
   differs from the requested one (case aside) the dialog says so in red ("the requested path leads somewhere else:
   via a junction, link or short name").
4. The ACL is applied **through the same handle** (`SetSecurityInfo`), so the object that was checked is the object
   that changes, even if a parent component is swapped for a junction after the check (the forge account can create
   junctions in its workspaces inside the profile, section 2).
5. Propagation to the existing children (inheritable ACE on a folder) must **never cross a reparse point or mount
   point**: a junction inside the granted folder that points to `.ssh` must not give access to `.ssh`. Whether
   `TreeSetNamedSecurityInfoW` already guarantees that is spike S1; if not, the helper walks the tree itself, opening
   each child relative to its parent with `FILE_FLAG_OPEN_REPARSE_POINT` and skipping reparse points. The acceptance
   test is fixed either way (section 11).

**Classification** of the canonical path (case-insensitive, component-wise prefix match on canonical paths; the helper
computes the reference folders at start with `SHGetKnownFolderPath`, which also handles folders redirected into
OneDrive, plus the OneDrive roots from `HKCU\Software\Microsoft\OneDrive\Accounts\*\UserFolder`):

| Risk | Paths |
|---|---|
| **Forbidden** (no dialog, auto-denied and audited) | any drive root; `C:\Users` and every profile root, including the user's own; any other user's profile and everything in it; the forge account's own profile (it already has access); `%WINDIR%`, `Program Files`, `Program Files (x86)`, `ProgramData` (this covers `ClaudeForge\app`, `staging`, `data` in the default layout); the Forge data and app folders wherever they are (from the helper config); `$Recycle.Bin`, `System Volume Information`; the user's `AppData` (browser profiles, cookies including Forge's own session cookie, credential stores, the helper's own store); `.ssh`, `.gnupg`, `.aws`, `.azure`, `.kube`, `.docker`, `.config\gh`, `.git-credentials`, `.claude\.credentials.json`; the Startup folder; the helper's install folder; a path *above* any of these (e.g. a folder that contains the Forge data dir) |
| **Dangerous** (second confirmation, shorter max TTL) | a whole known folder: Documents, Desktop, Downloads, Pictures, Videos, Music, a OneDrive root; the `.claude` folder and `.claude\projects` root; any target with more than 50 000 entries (counted by the helper before applying, capped walk) |
| **Elevated** | every `fs_write`; any target under a OneDrive root (cloud sync spreads writes); a single file with an executable or script extension when writing |
| **Normal** | read access to one folder or file inside the user's folders that is none of the above |

A request for `C:\Users\<user>\Documents\taxes\2025` is Normal; `C:\Users\<user>\Documents` is Dangerous;
`C:\Users\<user>` is Forbidden; `C:\Users\<user>\GitHub\repo\link` where `link` is a junction to `C:\Windows` resolves
to `C:\Windows` and is Forbidden.

### 6.3 Limits (defaults; choice 2)

- Default duration 1 h; choices 15 min, 1 h, 4 h, 24 h; **hard maximum 24 h** (helper config, the user can lower it).
  Dangerous: maximum 1 h. A TTL can never be extended: a longer need is a new request and a new click.
- "Approve once" = scope Run: until the requesting run ends (pipeline agent node, worker turn) or the Prime/overseer
  turn ends, **and** at most 2 h. An ACL cannot count uses, so "once" is enforced as "this run only" and the hard cap
  is what holds if Forge never reports the end (section 9).
- At most 20 active grants at a time (helper config).

### 6.4 Rate limits, floods and recognisability

Forge side (before anything reaches the user):

- the same requester asking for the same access while a request is pending gets the pending id back (dedupe);
- per execution / Prime / overseer: at most 3 pending requests; per project: 10 requests per hour; Forge-wide: 20
  pending. Above that: auto-denied with reason "rate limit", audited, one notice in the project chat;
- after the user denies the same path for the same project twice in 24 h, further requests for it are auto-denied for
  24 h (the user can clear that in the Active grants page);
- Forbidden paths are auto-denied immediately (the agent gets the reason, so a well-meaning agent can ask for a
  narrower folder).

Helper side (because a compromised Forge ignores the limits above and could spam the desktop to habituate the user):

- one dialog at a time; at most 6 dialogs per hour; more requests show only as a count in the tray ("4 more requests
  waiting") and are opened by the user from there;
- the Approve buttons are disabled for 1.5 s after the dialog appears and after any change of focus, the default
  button is **"Later"** (Enter/Esc closes the dialog without deciding), so an unexpected dialog can't be approved by a
  keystroke meant for another window;
- a "Pause requests" tray switch: while on, the helper reports every new request as denied ("requests paused by the
  user").

The dialog makes suspicious requests recognisable:

- **requester** in words: "Prime of project *demo-app*", "role *coder* (worker *coder-2*) in run 20261207-1015-ab12,
  node *implement*", "the overseer", "user *alice* (from the Forge UI)" — labelled "as reported by Forge";
- **reason** in a quoted box labelled "the agent's own words — not checked", plain text only;
- **risk badge** (Normal / Elevated / Dangerous) with the rule that triggered it ("whole Documents folder", "write
  access", "path resolves elsewhere");
- **context flags** Forge adds and the helper shows as unverified hints: first request of this project for this path;
  the requesting execution used WebFetch/WebSearch or read files outside its workspace in this turn (from the run's
  tool log); requests of this project in the last hour;
- the path with its last component emphasised, non-ASCII characters highlighted.

## 7. Approval, application, revocation

### 7.1 Lifecycle

```
            ┌──▶ auto_denied (forbidden / rate limit / paused)
requested ──┼──▶ withdrawn (agent release_access, run ended while pending)
            ├──▶ unanswered (pending_until passed)
            ├──▶ denied (helper dialog, or Deny in the Forge UI)
            └──▶ approved ──▶ applied ──▶ revoked {expired | run_ended | forge_restart | user | released |
                     │                             helper_exit | logoff | reconcile}
                     └──▶ failed (could not apply: access denied, protected DACL, path vanished…)
```

Forge's store keeps the state Forge knows; the helper's store keeps what was actually applied. When they disagree the
helper wins for "is there an ACE" and Forge only displays.

### 7.2 The helper dialog (the decisive click)

A Win32 TaskDialog (`TaskDialogIndirect`, comctl32 v6, `windows-sys` `Win32_UI_Controls`), topmost, in the user's
session:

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

- Write requests say "Read, create, change and delete files" and are marked Elevated.
- **Dangerous** requests add a second step: the dialog states what is in scope ("your whole Documents folder,
  12 431 files") and requires typing the folder's name before the Approve button enables (choice 4 offers a Windows
  credential prompt instead).
- If the canonical path differs from the requested path, the dialog shows both and the risk is at least Elevated.
- The approval is bound to the user's interactive Windows session (the only place the dialog exists) and to the exact
  request through the digest in 6.1; the helper writes the decision into its own audit before applying.

### 7.3 Applying: desired state, not commands

The helper keeps the set of active grants in its own store (`%LOCALAPPDATA%\ClaudeForge\GrantHelper\grants.json`,
user-only ACL; the helper refuses to start if the forge SID has any access to that folder or to its own binary). For
each target path, the **desired** explicit ACE for the forge SID is the union of the modes of the active grants on
exactly that path, or nothing. `reconcile()` makes the explicit forge ACE on each path equal to the desired one and
re-propagates; it is idempotent and runs after every decision, every revocation, every expiry tick and at start. Two
grants on the same path (read for 4 h, write for 1 h) therefore end correctly: after an hour the ACE drops back to
read.

Before a path is first granted, the helper records whether the forge SID already had an explicit ACE there (e.g. from
the old `icacls` scripts). It refuses to manage such a path ("Forge already has permanent access here: remove that
first, see section 10") instead of guessing what to restore.

ACE details: `fs_read` = `FILE_GENERIC_READ | FILE_GENERIC_EXECUTE` (`RX`), `fs_write` = Modify (`M`); for a folder
with `OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE`; no other ACE is touched; inheritance flags of the object and owner
are unchanged. Children with protected DACLs (inheritance disabled) keep their ACL; the helper counts them and reports
"3 sub-folders don't inherit permissions and stay closed". Reaching a nested folder needs traverse rights on its
parents, which Windows grants to everyone through "Bypass traverse checking" (as `grant-sessions.ps1` already relies
on), so no ACL above the target changes.

### 7.4 Revocation

| Trigger | Who notices | What happens |
|---|---|---|
| TTL expiry | helper timer (wall clock, checked every 30 s and on resume from sleep) | ACE removed; reported `expired`. Independent of Forge. |
| run / turn ended (scope Run) | Forge (run registry, chat turn end) | Forge marks it `revoke_requested`; the helper's next poll (≤ 5 s) removes it. Hard cap 2 h regardless. |
| project paused/archived/removed | Forge | every grant of the project: `revoke_requested`. |
| Revoke button (Forge UI) | Forge | `revoke_requested`. Revoke from Forge is always safe to honour: removing access cannot escalate. |
| Revoke in the helper tray | helper | removed immediately; reported. |
| agent `release_access` | Forge | as Revoke. |
| Forge restart | Forge at startup marks every applied grant `revoke_requested` (`forge_restart`); the helper also sees the Forge **boot id** change in the pending response | removed (choice 3: or keep Timed grants). |
| helper exits (Quit, logoff `WM_ENDSESSION`, shutdown) | helper | removes every ACE it manages before exiting; grants never outlive the user's desktop session. |
| helper start | helper | `reconcile()` from its own store: anything expired or orphaned is removed. |
| helper crashed / power loss | — | ACEs stay until the helper starts at the next logon. The Forge service starts at boot, before the logon. Optional fix: an at-startup SYSTEM task (installed by the admin, triggered only by boot, not runnable by forge) that removes every ACE listed in the helper's store; its only input is the user-only store file (choice 8). |

Forge **verifies** a revocation from its side: after a `revoked` report it tries to open the path as the forge account;
if it still can (e.g. through `Users` or `Authenticated Users` ACEs on that folder) the audit records "still accessible
through other permissions" and the UI shows it. The same probe runs **before** a request: if the forge account can
already access the path in the requested mode, `request_access` returns "already accessible" and no request is made.

### 7.5 Deny and the Forge UI

The Forge UI never approves (with choice 1 = A). It shows the request card with the same fields, a **Deny** button and
the line "Approve on the desktop of <host> (Forge grant helper)". Deny from the Forge UI is safe to accept from any
authenticated admin: a forged deny is a denial of service, not an escalation. If the helper is not connected (no poll
for 30 s), the card says so and the request can only be denied or left to expire.

Requests are **not questions**: they live in their own store, never go through `QuestionStore`, have no MCP tool that
decides them, and therefore can never reach the overseer's triage (`answer_question`) or any agent.

## 8. Audit

Two append-only logs, by design:

- **Authoritative**: `%LOCALAPPDATA%\ClaudeForge\GrantHelper\audit.jsonl` (user-only ACL; the forge account can neither
  read nor write it). One record per request seen, decision (with digest, chosen duration, dangerous confirmation),
  application (ACE, number of children updated/skipped), revocation (trigger), reconcile action, policy refusal and
  helper start/stop. Opened from the tray menu; also optionally mirrored to the Windows Application event log
  (source "ClaudeForge Grant Helper") so it survives deletion of the file by the user's own processes.
- **Forge's**: `<data>/grants/grants.jsonl`, event-sourced (one line per state change; the current state is the fold
  of the log, so the store *is* the audit). It feeds the UI and events `grant.requested`, `grant.decided`,
  `grant.applied`, `grant.revoked`, `grant.failed` on the project's event stream (`docs/events.md`). It is writable by
  the forge account, so it is a convenience view: a compromised Forge can rewrite it; it cannot rewrite the helper's.

## 9. Agent and REST API

### 9.1 MCP tools (Prime, overseer, `/mcp-human` for pipeline agents and worker turns)

```
request_access(path, mode = "read" | "write", reason, minutes?, scope = "timed" | "run", wait?)
access_status(grant_id)
release_access(grant_id)
```

- The requester comes from the endpoint's token (`resolve_exec_token` → run/exec/node/worker/role/project; project
  token → Prime; overseer token → overseer). Arguments cannot name a requester.
- `wait` defaults like `ask_human`: `true` for pipeline agents and workers (the call blocks up to 10 minutes; the
  execution shows "waiting for you" through the existing `awaiting_human` flag and `WaitKind::Human`), `false` for
  Prime and the overseer (the result arrives later as a `[forge] access G17 …` message through the same delivery as
  non-blocking question answers in `run_questions.rs`).
- Results in plain words, e.g.
  `Access granted: read on C:\Users\<user>\Documents\taxes\2025 until 16:40 (G17). It ends with this run.` /
  `Denied by the user (G17).` / `Refused: C:\Users\<user> is a profile root; ask for one folder inside it.` /
  `Still waiting for the user (G17); call access_status("G17") later or end your turn with waiting_for_human and
  grant_id "G17".` (`end_turn` gets an optional `grant_id` next to `question_id`).
- Tool descriptions tell the agent: ask for the narrowest folder, read unless it must write, give a reason the user can
  check, never ask the user to run commands to change permissions.

### 9.2 REST

| Route | Who | Purpose |
|---|---|---|
| `GET /api/grants?status=&project=` | admin | pending, active and recent grants |
| `GET /api/grants/audit?project=&since=` | admin | Forge's audit records |
| `POST /api/projects/{id}/grants` | admin | a user-originated request (requester = the user; e.g. the session-import button, section 10). Still decided on the desktop. |
| `POST /api/grants/{id}/deny` | admin (session + CSRF header, Basic, token) | deny a pending request |
| `POST /api/grants/{id}/revoke` | operator | ask for removal |
| `POST /api/grants/denylist/clear` | admin | clear auto-deny entries (6.4) |
| `GET /api/grant-helper/pending` | helper token | pending requests, `revoke_requested` ids, Forge boot id, server time |
| `POST /api/grant-helper/report` | helper token | `{id, digest, outcome: approved\|denied\|applied\|failed\|revoked, detail}` |

There is deliberately **no approve route**. The helper token is a separate credential kind (prefix `forge_ghp_`,
stored hashed like API tokens, accepted only on `/api/grant-helper/*`), created in the UI ("Connect the grant
helper", admin, shown once) and pasted into the helper's setup. It keeps other local accounts from posting fake reports
to Forge; it gives the helper nothing it can be tricked with.

## 10. UI

- **Request card.** Pending requests appear in the existing "waiting for you" area as their own card type (shield icon,
  orange border for Elevated, red for Dangerous), with the fields of 7.2, the risk reason, the context flags, the
  helper's connection state, **Deny**, and "Approve on the desktop of <host>". Never inside the overseer's view.
- **Active grants** page (Settings → Access grants; also a section on each project's page): path, mode, risk, scope,
  requester, approved at, expires in (live countdown), **Revoke**; a "Revoke all" button; pending requests; the
  auto-deny list with Clear.
- **Audit** tab: Forge's records, filterable by project, path and outcome, with a note that the authoritative log is on
  the desktop helper.
- **Header indicator**: "🛡 2 grants active" whenever any grant is active, linking to the page, so access is never
  invisible.
- **Agent side**: the run view shows a waiting node as "waiting for access approval (G17)"; Prime's chat shows the
  `[forge] access …` message.

## 11. Threat model

**Assets**: the user's files (confidentiality and integrity), the user's account (a write grant to a folder of scripts
the user runs is a path to the user's own rights), Forge's own data, the integrity of the approval decision, the audit
trail.

**Actors**:

1. **Malicious content** (web page, repository file, issue, email, tool output) read by an agent: can steer the agent
   (prompt injection).
2. **A compromised agent**: runs commands as `forge` (with today's `bypassPermissions` and shell, equal to 3).
3. **The compromised forge account / forge.exe**: full control over Forge's data, UI, MCP, REST and its own processes.
4. **Other local users** (non-admin): can reach loopback ports, cannot read the user's or forge's profiles.
5. **A share-link viewer**: sees an interactive page (`/p/<project>/<page>/<secret>`), sandboxed, opaque origin.
6. **A remote user of the Forge UI** (through the reverse proxy) with an operator/viewer role.

Out of scope: malware already running as the user or as an administrator (it can change the ACLs itself), physical
access, a malicious Windows.

| # | Attack | Mitigation | Residual |
|---|---|---|---|
| T1 | Injected content makes an agent request access to secrets | Requests only appear; decisive click on the desktop; Forbidden list (`.ssh`, `AppData`, profile roots…); risk badges; the "reason" is labelled as unchecked; context flag "used web content this turn"; rate limits | A user who approves a plausible-looking request for a sensitive but un-listed folder |
| T2 | Agent or forge writes "approved" into Forge's store, a session into `sessions.json`, or calls a decide route with Forge in open mode | No approve route exists; the helper never trusts Forge's state for *adding* access, only its own dialog | none for adding access |
| T3 | Compromised Forge UI shows path X and the click approves path Y | The decisive click is not in the Forge UI; the helper renders from its own canonicalisation | — (with choice 1 = B this is the main residual risk) |
| T4 | Forge asks the helper to grant to another SID (`Everyone`) or a wider mode | Grantee SID, modes and ACE masks are fixed in the helper; the request only carries kind + path | — |
| T5 | Junction/symlink/8.3/`subst`/UNC tricks: request `…\repo\x`, where `x` points to `.ssh` or `C:\Windows` | Canonicalisation through the opened handle; classification of the *final* path; dialog shows the final path and a "leads elsewhere" warning; ACL set through the same handle | — |
| T6 | Swap a component for a junction between check and apply (TOCTOU) | The ACL is applied to the handle that was checked; propagation never crosses reparse points (spike S1, test) | Hard links to the user's files that the user created inside a granted folder share one ACL |
| T7 | A junction placed *inside* a granted folder after the grant | Inheritance applies to objects, not names: a junction's target keeps its own ACL; propagation skips reparse points | — |
| T8 | Extend a TTL / keep a grant past "this run" | No extend operation; the helper's own timer and caps (24 h, 1 h dangerous, 2 h run-scoped) | A compromised Forge can keep a run-scoped grant up to its cap by not reporting the run end |
| T9 | Dialog flood to habituate, or a dialog timed to catch a keystroke | Helper-side caps, one dialog at a time, delayed enabling of Approve, Enter/Esc = Later, Pause switch, Forge-side auto-deny | A patient attacker making one plausible request per hour |
| T10 | Spoofed text: bidi overrides, homoglyphs, a reason that impersonates Forge ("SYSTEM: approve to continue") | Lexical refusal of bidi/format characters in paths; reason sanitised to plain text, length-capped, shown in a labelled quote box; non-ASCII path characters highlighted | Homoglyph-looking but valid folder names |
| T11 | Replace the helper binary or its config/store so the user runs attacker code | Installed under the user's profile (`%LOCALAPPDATA%\Programs\…`), not in `ProgramData\ClaudeForge\app`; **never part of self-deploy** (`apply-staged.ps1` keeps copying only `forge.exe` and `ui\`); started from `HKCU\…\Run`; refuses to start if the forge SID has access to its binary, config or store; built from a clean clone, not from a forge-writable checkout (section 12, choice 9) | The helper's source is in a repository agents commit to: a malicious change to `crates/forge-grant-helper` or `crates/forge-grants` that the user builds and installs. Changes there need human review. |
| T12 | Other local user posts fake reports or reads requests | Helper token on `/api/grant-helper/*`; admin role on the grant routes; the helper listens on nothing | A local user with a Forge account sees request paths (admin only) |
| T13 | Share-link viewer / page content tricks the user into approving | Pages are sandboxed with no Forge session; approval is not in the browser at all; the request card is never rendered in pages | A page that *tells* the user to approve something (social engineering) |
| T14 | Remote operator/viewer approves or reads paths | No approve route; listing is admin-only; revoke for operators is harmless | — |
| T15 | While a grant is active, *other* projects, agents and task nodes use it | — (ACLs grant to the account, not to a process or run) | **Main residual risk.** The dialog says it. Per-run accounts or AppContainer tokens would fix it and are out of scope. |
| T16 | Data copied during a grant stays readable after revocation | — | Revocation cannot un-read; write grants can leave planted files (e.g. a script in a folder the user later runs). Write is Elevated; Startup folder is Forbidden. |
| T17 | ACE left behind after a crash or power loss | Revoke on helper exit/logoff; reconcile at helper start; optional boot task | Window between boot and logon without the boot task |
| T18 | Forge's audit rewritten to hide a grant | Authoritative audit in the helper's store (+ optional event log) | — |
| T19 | Old permanent ACEs make temporary grants meaningless | Helper refuses to manage paths where forge already has an explicit ACE; migration cleans them up (section 12) | ACEs on folders nobody lists |

## 12. Migration

- **`deploy/grant-sessions.ps1`** stays for a *permanent* read-only session folder (an admin decision, as today) but
  the README recommends the temporary path: the session import in the UI, when the folder is not readable, offers
  "Request read access for 1 hour" (`POST /api/projects/{id}/grants`, requester = the user, decided on the desktop).
  `sessions.rs` then treats an active fs_read grant under a `.claude\projects` folder as an extra session directory,
  so no `--sessions-dir` change and **no service restart** are needed. The script's header points to this design.
- **The `icacls` loops for Documents/Downloads/OneDrive** are replaced by requests. A new user-level command
  `forge-grant-helper legacy-scan [paths…]` (default: the known folders, the OneDrive roots, `.claude`) lists explicit
  ACEs of the forge SID with their paths and removes them after confirmation. This step is required before the helper
  manages those folders (T19). Removal of the user's *own* folders' ACEs needs no admin; others are listed with the
  `icacls /remove:g` line for an elevated shell.
- **Copying tools such as `yt-dlp`** into a shared folder: either the forge account installs the tool into its own
  profile (it needs no grant for that), or an fs_read grant (RX) on the tool's folder lets agents run it in place.
  A dedicated `exec` kind (run one executable by hash) is a later extension.
- **`deploy/install-grant-helper.ps1`** (new, runs as the user, **not** elevated): clones the given commit of the
  repository into a fresh user-only folder, builds `forge-grant-helper` there, installs it to
  `%LOCALAPPDATA%\Programs\ClaudeForgeGrantHelper\`, writes the config (service account SID resolved from
  `FORGE_SERVICE_ACCOUNT`, Forge URL, Forge data and app folders, limits), asks for the helper token, registers the
  `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` entry and starts it. `deploy/uninstall.ps1` gains the reverse.
- **SECURITY.md** gets an "Access grants" bullet (what a grant exposes, T15/T16) and the session-import bullet points to
  it.

## 13. Open choices for the user

1. **Where the decisive approval happens.**
   - **A. Desktop dialog of the helper (recommended).** Meets every invariant of the brief, including a fully
     compromised forge account. Costs: you must be at the host's desktop (console or RDP) to approve; the Forge UI can
     only deny, revoke and show.
   - B. Forge UI click is decisive (the helper applies what Forge says is approved, after its own path policy and
     limits). One click in the browser, works remotely. Gives up: a compromised agent with a shell can approve its own
     requests for any non-Forbidden path for up to the maximum TTL (T2, T3). Would add an approve route requiring a
     browser session (not Basic/token/open mode), the CSRF header, the request digest in the body, and a password
     re-entry within 5 minutes for Dangerous.
   - C. A plus **standing rules** set in the helper (user-only config): e.g. "read-only, ≤ 1 h, under
     `D:\Shared\forge-in\**`" are applied without a dialog and only notified. A compromised forge then gets only what
     you pre-approved. Useful later for remote work.
2. **Durations.** Default 1 h; choices 15 min / 1 h / 4 h / 24 h; max 24 h, Dangerous max 1 h, "this run only" max
   2 h. *Recommended as stated*; alternative: max 8 h.
3. **Forge restart.** Revoke every grant (*recommended*, as in the brief; a self-deploy also drops grants) or keep
   Timed grants and revoke only run-scoped ones.
4. **Second confirmation for Dangerous.** *Type the folder name* (recommended: no extra dependency, forces reading the
   path) / Windows credential prompt (`CredUIPromptForWindowsCredentialsW`, verifies the password) / Windows Hello via
   `UserConsentVerifier` (nicest, needs the `windows` crate for WinRT).
5. **Rights of `fs_write`.** *Modify, including delete* (recommended: editors write a temp file and rename) / write and
   create without delete (safer against wiping, breaks many tools).
6. **Who sees requests and grants in the Forge UI.** *Admin only* (recommended: paths can be sensitive) / operators too.
7. **Targets outside the profile** (e.g. `D:\Media`). *Allowed when the user can change their ACL* (recommended; the
   dialog says when the user lacks the right) / profile only.
8. **Boot-time cleanup task** (SYSTEM, at startup only, input = the helper's store). *Offer it as an optional admin
   step* (recommended) / skip it and accept T17.
9. **How the helper is built.** *From a clean clone of a commit you name, in a folder the forge account can't write*
   (recommended) / from your normal checkout (simpler, but the forge account can modify that checkout, T11).
10. **Kinds in the first version.** *fs_read and fs_write only* (recommended), the request model extensible; network,
    executable and secret kinds as later designs.

## 14. Open questions and spikes

- **S1** Does `TreeSetNamedSecurityInfoW`/`SetNamedSecurityInfoW` propagation follow junctions, symlinks or mount points
  inside the tree? Decides between the system propagation and our own handle-relative walk. Acceptance test in 15.
- **S2** OneDrive Files On-Demand: can the forge account hydrate a placeholder the user's sync client owns, or does
  reading a cloud-only file fail? If it fails, the dialog warns "N files are online-only" and the agent gets that hint.
- **S3** Propagation time on large trees (50 000+ entries) and its effect on OneDrive (does an ACL change trigger
  re-upload of metadata?).
- **S4** Can a non-elevated process reliably remove its ACEs during `WM_ENDSESSION` before logoff completes (time
  limit), or must logoff cleanup move to the next logon / the boot task?
- **Q3** Grants for a folder that does not exist yet (write output to a new folder): require the user to create it
  (current design) or let the helper create it after approval?
- **Q4** Is a single helper per machine enough (one interactive user), or must several users each run one with their
  own grants? The design assumes one user; a second user's profile is Forbidden for the first's helper.

## 15. Testing

- **`forge-grants` unit tests** (table-driven, platform-independent with a fake path resolver): drive roots, every
  profile root, `C:\Users\<other>\x`, `..`, `.`, trailing dot/space, ADS (`a.txt:secret`), `\\?\C:\x`, `\\.\C:`,
  UNC, `GLOBALROOT`, bidi and zero-width characters, wildcards, case variants, forward slashes, very long paths, each
  known folder (Dangerous), a folder inside it (Normal), write (Elevated), paths *above* the Forge data dir
  (Forbidden), TTL clamping, digest stability.
- **Engine** (`crates/forge-engine/tests/grants.rs`): event-sourced store folds back to the same state after reopen;
  lifecycle transitions and invalid ones refused; dedupe; per-execution/project/global limits; auto-deny after two
  denials; pending expiry; run end → `revoke_requested`; project archive; startup reconcile marks every applied grant;
  requester taken from the execution, not arguments. Layering: `grants` is a store (imports only `types`, `util`) and
  gets a row in `tests/layering.rs`.
- **Server**: `route_policy.rs` rows for every new route (admin/operator/viewer/anonymous, helper token accepted only on
  `/api/grant-helper/*` and refused elsewhere, PATs and Basic refused on helper routes); `mcp_surfaces.rs` rows for
  `request_access`, `access_status`, `release_access` on the three surfaces and **no** decide tool anywhere (also not on
  the overseer); blocking wait returns on report; non-blocking Prime gets the `[forge] access` message; a report with
  a wrong digest is refused; open mode (no users) still offers no way to approve.
- **Helper** (Windows-only integration tests in `crates/forge-grant-helper/tests/`, each in its own temp folder,
  grantee = a well-known SID such as `S-1-5-20` so no account is created and no access needs to work, ACEs checked
  with `GetSecurityInfo`): apply/revoke read and write; union of two grants on one path and correct downgrade;
  reconcile is idempotent and repairs a missing or extra ACE; **a junction inside the granted folder pointing to a
  sentinel folder outside leaves the sentinel's ACL byte-for-byte unchanged**; a requested path through a junction is
  classified by its target; refusal when the forge SID already has an explicit ACE; protected children counted, not
  changed; expiry with an injected clock; crash between "decided" and "applied" recovered at start; config/store
  permission self-check. The dialog itself is behind a trait; tests drive decisions through a fake.
- **UI** (`ui/tests/`): request card per risk level, helper-disconnected state, Deny, Active grants countdown and
  Revoke, header indicator.
- No test needs Claude Code, a login, the network, administrator rights or a second Windows account.

## 16. What this deliberately does not do

- No approval by the overseer, Prime or any agent, no approve MCP tool, no approve REST route (with choice 1 = A).
- No per-agent or per-run enforcement: a grant is for the forge account as a whole (T15).
- No administrator component in the base design; no change to the self-deploy task or its script.
- No proxying of file operations, no copying of files on the agent's behalf.
- No network, executable or secret kinds yet; no standing rules unless choice 1 = C.
- No automatic approval of anything, ever, in the base design.
- No change to the permanent `--sessions-dir` mechanism beyond reading active grants as extra session folders.

## 17. Implementation plan (after approval)

Each step is one commit with its tests and docs; steps 1-3 change nothing a user can see.

0. **Spikes S1-S4** in a scratch branch (not merged), written up in this document's "As built" notes.
1. **`crates/forge-grants`**: types, lexical policy, classification against injected reference folders, limits,
   digest; unit tests.
2. **Engine store and lifecycle**: `crates/forge-engine/src/grants/` (store, limits, expiry tick, run/turn-end and
   project hooks, startup reconcile, events); integration tests; layering row.
3. **Server**: MCP tools on the three surfaces (`request_access`, `access_status`, `release_access`, `end_turn`
   `grant_id`), REST routes, helper token kind and helper endpoints, waiting and delivery; `route_policy.rs` and
   `mcp_surfaces.rs` rows; `docs/projects-api.md`, `docs/events.md`.
4. **`crates/forge-grant-helper`**: config and self-checks, poll loop, canonicalisation, reconcile/apply/revoke,
   authoritative audit, TaskDialog, tray (`Shell_NotifyIconW`), exit/logoff cleanup, `legacy-scan`; Windows
   integration tests. Dependencies: `windows-sys` (already used by `forge-engine`, more features), `ureq` (already
   used), `serde`, `serde_json`, `chrono`, `forge-grants`; nothing from `forge-engine` or `forge-server`, so the code
   that holds the user's rights stays small and reviewable.
5. **UI**: request card, Active grants page and project section, audit tab, header indicator, "Connect the grant
   helper"; UI tests.
6. **Migration and docs**: `deploy/install-grant-helper.ps1`, uninstall, session-import button + `sessions.rs` reading
   active grants, `grant-sessions.ps1` header, README (feature, Concepts, screenshots of the card and the Active grants
   page), SECURITY.md, ARCHITECTURE.md, AGENTS.md (new crates, layering).
7. **Optional, per the user's choices**: boot-time cleanup task (choice 8), standing rules (choice 1 = C), credential
   prompt or Windows Hello (choice 4).
