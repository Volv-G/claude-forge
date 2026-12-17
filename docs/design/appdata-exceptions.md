# AppData exceptions for access grants

Status: design, round 1. Builds on [access-grants.md](access-grants.md) (6.2, the path policy). Small and
deliberately conservative: the default stays "AppData is never granted". There are two narrow ways in: an exact
folder on the user's allow-list, or a one-off exception the user confirms in the helper.

## Problem

Agents sometimes need a toolchain that lives in the user's AppData, for example a JDK plus an Android SDK in
`<profile>\AppData\Local\<toolchain-folder>`. Today every path under `AppData` is **Forbidden** for read and write,
so the request is auto-denied before any dialog opens. The user decided that specific AppData subfolders may be
granted. The rest of AppData (browser profiles, credential stores, Startup, messaging apps, Forge's and the helper's
own data) must stay out of reach, including through links and broad parents.

## How it works today

- `crates/forge-grants/src/policy.rs`: `SECRET_DIRS` contains `"AppData"`. In `forbidden()` every entry is checked
  with `hits()` ("is", "is inside", "contains"), relative to the profile from `folders_for()`, so any AppData path
  gives `Risk::Forbidden`. `classify()` is the one function that both sides call.
- Forge: `GrantStore::request` (`crates/forge-engine/src/grants/mod.rs`, about line 816) auto-denies a Forbidden
  estimate. `GrantStore::report` (about line 1138) refuses an `Approved` report whose risk is Forbidden. Forge's
  `Reference` comes from `reference_from_env` (`user: None`, which means the default layout of any profile).
- Helper: `inspect_request` (`crates/forge-grant-helper/src/inspect.rs`) parses the path, resolves it through an
  opened handle (`WinSecurity::resolve`: `GetFinalPathNameByHandleW`, which resolves junctions, symlinks, 8.3 names
  and `subst`, and refuses UNC), parses the canonical path again, then classifies it. If the result is not Forbidden
  it runs `tree::scan`. `Helper::consider` (`engine.rs`, about line 566) auto-denies a Forbidden result. Otherwise
  it builds the prompt (`dialog::build_prompt`) and shows the TaskDialog (`win/dialog.rs`).
- Lexical refusals that already exist (`path.rs`, `WinPath::parse`): `..` and `.`, trailing dots and spaces, `\\?\`,
  `\\.\`, `\??\`, GLOBALROOT, UNC (including `\\localhost\C$`), streams and wildcards. Comparisons are
  case-insensitive (`eq_ci`). `has_short_name()` detects 8.3 components, but only the helper can resolve them.
- `tree::apply` / `tree::scan` never cross a reparse point (`Kind::Reparse`, counted as `reparse_skipped`). They do
  set ACEs on files that have several hard links.
- Durations: `Limits` (maximum 24 h, Dangerous maximum 1 h with re-authentication). There are no permanent grants.
- The Forge UI cannot approve. `GrantRequestCard.tsx` only denies, and it already lists `risk_reasons`.

## Options considered

1. **Remove `AppData` from `SECRET_DIRS` and add a denylist.** Rejected: this is default-allow. Any AppData folder
   we forgot to list would become grantable.
2. **Allow-list only (no per-request exceptions).** Safe, but the user must edit a file before the first request,
   and the brief asks for a per-request exception as well.
3. **Chosen: default-deny with a structural rule set, a hard denylist, and two ways in.** An exact folder on the
   allow-list, or a per-request exception that the user confirms in a second, explicit step of the helper. One pure
   module in `forge-grants` decides, so Forge and the helper can't disagree.

Where the allow-list lives: **in the helper's config only** (`%LOCALAPPDATA%\ClaudeForge\GrantHelper\config.json`,
user-only, and the forge account can't write it). A Forge-side project or admin setting is rejected as the source of
truth. The forge account can edit Forge's own settings, so such a list would let the party asking for access widen
what it may ask for. Forge needs no list: it doesn't auto-deny a structurally allowed AppData path, it marks it as an
exception, and the helper decides.

## Design

### 1. Shared classification: `crates/forge-grants/src/appdata.rs` (new, pure)

```rust
pub enum AppData {
    /// Not under any AppData area of the profile.
    Outside,
    /// Never grantable: the reason in plain words.
    Refused(String),
    /// Grantable only as an exception. `allow_listed`: the canonical path is exactly an allow-list entry.
    Exception { allow_listed: bool },
}
pub fn check(path: &WinPath, mode: Mode, folders: &UserFolders, allow: &[WinPath]) -> AppData;
pub fn valid_allow_entry(path: &WinPath, folders: &UserFolders) -> Result<(), String>;
```

**Area roots:** `<profile>\AppData\Local`, `\Roaming` and `\LocalLow`, plus the redirected roots when the helper
knows them. `UserFolders` gains `appdata_local: Option<WinPath>` and `appdata_roaming: Option<WinPath>` (serde
default). The helper fills them from `FOLDERID_LocalAppData` / `FOLDERID_RoamingAppData` in `win/known.rs`, and
`UserFolders::defaults` derives them from the profile.

Rules, in order. The first that matches decides:

1. Not `<profile>\AppData`, not inside it, does not contain it, and not under a redirected area root: `Outside`.
2. A **broad root**: `AppData` itself, an area root, anything directly in `AppData` that is not an area (no area to
   anchor it), or a path that contains an area root. Result: `Refused`.
3. **Depth:** at least one component below an area root (`AppData\Local\<x>`). Rule 2 already covers shallower paths.
4. **Hard denylist** (all modes). Each entry is relative to every area root and is matched with the existing `hits()`.
   So the entry itself, everything inside it, **and every folder above it** are refused, which makes the parent of a
   denylisted folder (e.g. `Local\Google`, `Local\Microsoft`, `Local\Programs`) refused too:
   - browsers: `Google\Chrome`, `Google\Chrome Beta`, `Google\Chrome SxS`, `Chromium`, `Microsoft\Edge`, `Mozilla`,
     `BraveSoftware`, `Opera Software`, `Vivaldi`, `Thunderbird`;
   - Windows secrets: `Microsoft\Credentials`, `Microsoft\Protect`, `Microsoft\Vault`, `Microsoft\Crypto`,
     `Microsoft\SystemCertificates`, `Microsoft\TokenBroker`, `Microsoft\IdentityCache`, `Microsoft\OneDrive`,
     `Microsoft\Windows\PowerShell` (PSReadLine history), `Packages`, `Temp`;
   - Claude and Forge: `Claude`, `claude-cli`, `claude-cli-nodejs`, `AnthropicClaude`, `ClaudeForge`,
     `ClaudeForgeGrantHelper`, `Programs\ClaudeForgeGrantHelper`;
   - credentials of developer tools: `GitHub CLI`, `gh`, `GitCredentialManager`, `.IdentityService`, `gnupg`, `ssh`,
     `Code` and `Cursor` (their `globalStorage` holds tokens);
   - password managers: `1Password`, `Bitwarden`, `KeePass`, `KeePassXC`;
   - messaging and mail: `Discord`, `Slack`, `Microsoft\Teams`, `Signal`, `Telegram Desktop`, `WhatsApp`,
     `Microsoft\Outlook`.
5. **Write denylist** (code-autorun locations; read is still possible under rules 6 and 7):
   `Microsoft\Windows\Start Menu` (which includes `Programs\Startup`), `Microsoft\WindowsApps`, `npm`. These are
   matched with `hits()` as well.
6. The canonical path equals an entry of `allow` (case-insensitive, exact): `Exception { allow_listed: true }`.
7. Otherwise: `Exception { allow_listed: false }`.

8.3 safety net for Forge's lexical estimate: a profile component that `has_short_name()` and starts with `APPDAT`
(case-insensitive) is treated as `AppData`. The helper only ever classifies the canonical long path.

`valid_allow_entry` is "rules 1 to 4 give neither `Outside` nor `Refused` for `Mode::Read`". Entries that fail
are dropped when the list is loaded, with one log and audit line each.

### 2. `policy.rs` changes

- Remove `"AppData"` from `SECRET_DIRS`.
- `Reference` gains `#[serde(default)] appdata_allow: Vec<WinPath>`. Forge leaves it empty; the helper fills it
  from its config.
- In `forbidden()`, after the profile checks: `AppData::Refused(r)` means Forbidden with `r`.
- In `classify()`: for `Exception { allow_listed }`, raise **Elevated** for read and **Dangerous** for write
  (re-authentication, at most 1 h). The reason is "AppData exception (on your allow-list)" or "AppData exception
  (not on your allow-list)". `Classification` gains `#[serde(default)] appdata: Option<AppDataMark>` (`{ allow_listed:
  bool }`), so the prompt and the stores don't have to parse reasons.
- `lib.rs` exports `appdata`. The other rules (profile root, other users, Forge dirs and so on) run first and are
  unchanged.

### 3. Helper (`forge-grant-helper`)

- **Config:** `Config` gains `#[serde(default)] appdata_allow: Vec<String>` (exact canonical paths).
  `inspect::reference` parses the entries, keeps only those for which `valid_allow_entry` passes, and passes them in
  `Reference::appdata_allow`. `Helper::reference()` already builds the reference for each request, so it reloads
  the list from disk each time (one small file). That means a change through the CLI below takes effect without a
  restart.
- **Inspection** (`inspect.rs`): unchanged. Classification still runs on the canonical path from the opened handle,
  and the tree scan still runs only when the result is not Forbidden and never crosses reparse points.
- **Prompt** (`dialog.rs`): `Prompt` gains `appdata: Option<AppDataPrompt { allow_listed: bool }>`. `build_prompt`
  sets it, adds the title suffix "AppData exception", and adds a warning line: "This folder is inside your AppData,
  which is normally never shared. Exact path: <canonical>." The dialog already shows the canonical path, the
  requested path when it differs, the reason and the duration radios.
- **Extra approvals** (new `Ui` methods, with a fake in `fake.rs` and TaskDialogs in `win/dialog.rs` built on
  `ok_cancel`/`confirm`). They run in `Helper::consider` after `Decision::Approve` and before re-authentication:
  1. `confirm_appdata(&Prompt) -> AppDataChoice { Cancel, Once, Remember }`, shown when the path is **not**
     allow-listed. The text names the exact resolved path, the reason and "AppData exception", and offers
     "Allow this time" or "Allow this time and remember this folder (read)". `Remember` is offered only for read.
  2. `confirm_appdata_write(&Prompt) -> bool`, shown for **every** AppData write (allow-listed or not): "Allow
     WRITING in <path>? Programs may load code from AppData folders." The default button is Cancel.
  3. Cancel at either step works like a cancelled re-authentication: an audit `decision` record
     (`appdata_cancelled`), the request stays pending (`Considered::Later`), and nothing is approved.
- **Permanent:** "Remember" adds the canonical path to `appdata_allow`. It reloads the config, adds the entry,
  validates it and saves (load, modify, save, as `set_pairing_key` does), and writes the audit record
  `appdata_allow_add`. **Grants themselves stay time-limited** (the existing durations, at most 24 h for read). What
  is permanent is that the folder no longer needs the exception step. Removal: `forge-grant-helper appdata-allow
  list | add <path> | remove <path>` (new subcommand in `main.rs`/`app.rs`, logic in a pure `appdata_allow.rs` with
  tests). `add` resolves the path through `Security::resolve` and validates the canonical path. Both `add` and
  `remove` are audited.
- **Stored grant:** `StoredGrant` gains `#[serde(default)] appdata: bool`, and the audit `decision` record gains
  `appdata` and `appdata_choice`.
- **Re-check at apply time:** `apply_inner` (before `reconcile_path`), and the startup reconcile for active grants
  with `appdata: true`, call `recheck_appdata(g)`. It resolves `g.request.access.path()` again and requires the same
  canonical path (`same`) and the same `root_id`, then classifies again with a fresh reference. Forbidden, a
  different path or a different object means the grant fails: the ACEs are removed (`end_grant` + `reconcile_path`),
  the audit gets `appdata_recheck_failed`, and Forge gets a `Failed` report ("the AppData folder changed after
  approval: …").
- **Links inside the folder:** `tree::apply` already skips reparse points, so a junction or symlink inside the
  allowed folder that points to a denylisted or outside location gets no ACE, and the target's own DACL decides.
  For AppData grants `tree::apply` also gets `skip_hard_linked: true`, which skips files with `hard_links > 1`
  (`Security::inspect`) and counts them in a new `PassReport::linked_skipped`. A hard link is the same file as one
  that may sit in a denylisted folder. The dialog warns "N links inside are not followed" when `tree::scan` finds
  reparse points. `Scan` gains a `links` count.

### 4. Forge (`forge-engine`)

- `GrantStore::request`: no change in the code path. The shared `classify` no longer returns Forbidden for an
  exception path, so the request goes to the helper with risk Elevated or Dangerous and the "AppData exception"
  reason. Refused paths are still auto-denied with the shared reason.
- `GrantStore::report` (`Approved`): defence in depth. When `resolved_path` parses and
  `appdata::check(resolved, mode, defaults-of-its-profile, &[])` is `Refused`, the report is rejected with
  `GrantError::Invalid("an AppData folder that is never grantable")`. An `Exception` is accepted. Forge has no
  allow-list, so it can't tell "listed" from "once", and it doesn't need to.
- The UI needs no code change: `GrantRequestCard` already shows `risk_reasons`, which now include "AppData
  exception …". Approval stays in the helper only.

### 5. Data and wire

There is no wire change and no digest change. The new fields are optional, serde-default fields in the helper's
config and store, in `Reference`, `UserFolders` and `Classification`. Old stores and configs load unchanged.

## Tests

- **Shared case table:** `crates/forge-grants/tests/fixtures/appdata_cases.json`. Each row is `{path, mode, allow,
  forge, helper}` with the expected `forbidden | exception | exception_listed | outside`. `forge` is the lexical
  estimate and `helper` is the result after (fake) resolution. They differ only where Forge can't know (8.3 names,
  links), and there `forge` is `exception` or `elevated` and `helper` decides. Three runners read the same file
  (`std::fs` from `CARGO_MANIFEST_DIR`, no `include!`):
  - `crates/forge-grants/tests/policy.rs`: `classify` with the Forge reference and with the helper reference;
  - `crates/forge-engine/tests/it/grants*.rs` (the existing grants topic): `GrantStore::estimate` and `request`
    (auto-denied or not);
  - `crates/forge-grant-helper/tests/it/appdata.rs` (new topic): `Helper::consider` through `FakeSecurity`
    (auto-denied, dialog, exception step).
- **Cases** (generic profile `C:\Users\alice`, toolchain `AppData\Local\ExampleToolchain`):
  - traversal `…\Local\ExampleToolchain\..\Google\Chrome`, which is a lexical refusal on both sides;
  - mixed case `c:\users\ALICE\appdata\LOCAL\google\CHROME` refused, and `…\appdata\local\exampletoolchain` is an
    exception;
  - trailing dot or space (`…\ExampleToolchain.`, `…\ExampleToolchain `): lexical refusal;
  - 8.3: `C:\Users\alice\APPDAT~1\Local\Google\Chrome` is refused by Forge's safety net, and the helper resolves it
    to the long path and refuses it there too. `…\APPDAT~1\Local\EXAMPL~1` is an exception after resolution;
  - `\\?\C:\Users\alice\AppData\Local\ExampleToolchain`, `\\.\C:\…`, `\\localhost\C$\Users\alice\AppData\…`,
    `\\127.0.0.1\c$\…`: refused (device or UNC);
  - a junction `C:\work\jdk` pointing to `…\AppData\Local\Google\Chrome`, and a junction
    `…\Local\ExampleToolchain` pointing to `…\Roaming\Microsoft\Credentials`: refused by the helper after
    resolution;
  - a junction or symlink inside the allowed folder pointing outside it or into a denylisted folder: the grant is
    approved, the scan doesn't follow it, and `tree::apply` gives the link target no ACE (`FakeSecurity` log);
  - a hard-linked file inside the allowed folder: skipped, counted in `linked_skipped`;
  - broad roots: `AppData`, `AppData\Local`, `AppData\Roaming`, `AppData\LocalLow`, `AppData\Foo` refused;
  - parents of denylisted folders: `Local\Google`, `Local\Microsoft`, `Roaming\Microsoft\Windows`, `Local\Programs`
    refused;
  - `Roaming\Microsoft\Windows\Start Menu\Programs\Startup`: write refused, read is an exception;
  - allow-listed exact folder, read: `exception_listed`, risk Elevated, and no exception step in the helper;
  - its sub-folder: `exception` (not listed, because entries are exact);
  - write to an allow-listed folder: Dangerous, the write confirmation is shown, Cancel leaves the request pending;
  - an invalid allow-list entry (`AppData\Local`, `Local\Google`) is dropped at load.
- **Helper flow** (`tests/it/appdata.rs`, fake `Ui`): Once versus Remember (the config gains the entry and the next
  request skips the step), Cancel means Later, the audit records, and `appdata-allow add/remove/list`.
- **Re-check at apply time:** after approval, swap the folder for a junction to a denylisted folder (FakeSecurity):
  apply fails, no ACE is set, and Forge gets `Failed`.
- **Forge report guard:** an `Approved` report with a refused AppData `resolved_path` is rejected.
- No real-ACL suite is added. The existing opt-in `win_acl` suite is unchanged.

## Docs and version

- `docs/access-grants.md`: a new section "AppData folders (exceptions)" covering the two ways in, what is never
  granted, write, the `appdata-allow` command and the config field, with generic example paths.
- `docs/design/access-grants.md` 6.2: the AppData bullet points to this document instead of saying "the user's
  AppData".
- `crates/forge-grants/src/lib.rs` module list; the `forge-grants` line in `AGENTS.md` (it gains "the AppData exception
  rules").
- Helper version `0.2.2` -> `0.2.3` in `crates/forge-grant-helper/Cargo.toml` (and `Cargo.lock`). No tag.

## Not in scope

- Permanent grants (ACEs without an end). The allow-list makes the exception permanent, not the access.
- A Forge-side allow-list setting, or approving from the Forge UI (see Options).
- Exceptions anywhere else that is Forbidden (`.ssh`, `.claude`, system folders and so on).
- Skipping hard-linked files for non-AppData grants. That is a reasonable general hardening, but it is a separate
  change.
- Content-based detection of secrets inside an allowed folder. The denylist works on locations only.

## Open questions (decided here; the reviewer may overturn them)

1. "Permanent" is read as "remember this folder on the allow-list", with each grant still at most 24 h. A true
   permanent grant would contradict the model (T24 refuses unmanaged permanent ACEs).
2. AppData write is Dangerous (re-authentication, at most 1 h) **plus** the separate write confirmation. That is
   stricter than the brief's minimum. Elevated plus the confirmation would also meet it.
3. The allow-list lives only in the helper config. The brief's "project/admin setting" is met by the user-owned
   helper config, not by a Forge setting.
