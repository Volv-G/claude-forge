# AppData exceptions for access grants

Status: design, round 2 (the round-1 review is answered at the end). Builds on
[access-grants.md](access-grants.md) (6.2, the path policy). Small and deliberately conservative: the default stays
"AppData is never granted". There are two narrow ways in: an exact folder on the user's allow-list, or a one-off
exception the user confirms in the helper.

## Problem

Agents sometimes need a toolchain that lives in the user's AppData, for example a JDK plus an Android SDK in
`<profile>\AppData\Local\<toolchain-folder>`. Today every path under `AppData` is **Forbidden** for read and write,
so the request is auto-denied before any dialog opens. The user decided that specific AppData subfolders may be
granted. The rest of AppData (browser profiles, cookies, credential stores, autorun locations, messaging and sync
clients, Forge's and the helper's own data) must stay out of reach, including through links, hard links and broad
parents.

## How it works today

- `crates/forge-grants/src/policy.rs`: `SECRET_DIRS` contains `"AppData"`. `forbidden()` checks every entry with
  `hits()` ("is", "is inside", "contains") relative to the profile from `folders_for()`, so any AppData path gives
  `Risk::Forbidden`. `classify()` is the one function both sides call.
- Forge: `GrantStore::request` (`crates/forge-engine/src/grants/mod.rs`, about line 816) auto-denies a Forbidden
  estimate. `GrantStore::report` (about line 1137) refuses an `Approved` report only when the risk the helper
  *reported* is Forbidden. It doesn't look at `resolved_path`. Forge's `Reference` comes from `reference_from_env`,
  with `user: None`, which means the default layout of any profile.
- Helper:
  - **Inspection:** `inspect_request` (`crates/forge-grant-helper/src/inspect.rs`) parses the path, resolves it
    through an opened handle and parses the canonical path again. `WinSecurity::resolve` uses
    `GetFinalPathNameByHandleW`, which resolves junctions, symlinks, 8.3 names and `subst`, and refuses UNC. The
    canonical path is then classified, and `tree::scan` runs only when the result is not Forbidden.
  - **Reference cache:** `Helper::reference()` (`engine.rs:227-238`) keeps the `Reference` in `rt.refs` for
    `REFERENCE_REFRESH_S` (3600 s), and builds it from `self.cfg`, the config loaded at start.
  - **Decision:** `Helper::consider` (about line 566) auto-denies a Forbidden result. Otherwise it builds the prompt
    (`dialog::build_prompt`) and shows the TaskDialog (`win/dialog.rs`).
  - **ACEs:** `apply_inner` calls `reconcile_path` (about line 884). It computes the desired ACEs from
    `active_on(path)` and calls `tree::apply` or `tree::remove`. The same function runs at startup and after a
    revocation.
- Lexical refusals that already exist (`path.rs`, `WinPath::parse`): `..` and `.`, trailing dots and spaces, `\\?\`,
  `\\.\`, `\??\`, GLOBALROOT, UNC (including `\\localhost\C$`), streams and wildcards. Comparisons are
  case-insensitive (`eq_ci`). `has_short_name()` detects 8.3 components; only the helper can resolve them.
- `tree::apply` / `tree::scan` never cross a reparse point (`Kind::Reparse`, counted as `reparse_skipped`), but they
  do set ACEs on files with several hard links. A **file target** with several hard links gets its ACE on the one
  security descriptor all its names share (`set_grantee(Target::Root)`).
- `Config::configured` (`config.rs:79`) keeps every field of an existing config on `install`/`init` and replaces only
  the URL, grantee, Forge dirs and Forge profile.
- Durations: `Limits` (maximum 24 h; Dangerous maximum 1 h with re-authentication). There are no permanent grants.
- The Forge UI cannot approve. `GrantRequestCard.tsx` only denies, and it already lists `risk_reasons`.

## Options considered

1. **Remove `AppData` from `SECRET_DIRS` and add a denylist.** Rejected: this is default-allow. Any AppData folder
   we forgot to list would become grantable.
2. **Allow-list only (no per-request exceptions).** Safe, but the user must edit a file before the first request,
   and the brief asks for a per-request exception as well.
3. **Chosen: default-deny with a structural rule set, a hard denylist, and two ways in.** An exact folder on the
   allow-list, or a per-request exception the user confirms in a second, explicit step of the helper. One pure
   module in `forge-grants` decides, so Forge and the helper can't disagree.

Where the allow-list lives: **with the helper only**, in a user-only file the forge account can't write. A Forge-side
project or admin setting is rejected as the source of truth: the forge account can edit Forge's own settings, so it
could widen what it may ask for. Forge needs no list. It doesn't auto-deny a structurally allowed AppData path; it
marks it as an exception, and the helper decides.

## Design

### 1. Shared classification: `crates/forge-grants/src/appdata.rs` (new, pure)

```rust
pub enum AppData {
    /// Not under any AppData area of the profile.
    Outside,
    /// Never grantable for this mode: the reason in plain words.
    Refused(String),
    /// Grantable only as an exception. `allow_listed`: the canonical path is exactly an allow-list entry.
    Exception { allow_listed: bool },
}
pub fn check(path: &WinPath, mode: Mode, folders: &UserFolders, allow: &[WinPath]) -> AppData;
/// Rules 1 to 5 for `Mode::Read` give neither `Outside` nor `Refused`.
pub fn valid_allow_entry(path: &WinPath, folders: &UserFolders) -> Result<(), String>;
/// Parse and validate allow-list entries; the invalid ones come back with their reason (for the audit).
pub fn allow_list(entries: &[String], folders: &UserFolders) -> (Vec<WinPath>, Vec<(String, String)>);
pub const SECRET: &[&str];      // never granted (read or write)
pub const NO_WRITE: &[&str];    // never written
```

**Area roots:** `<profile>\AppData\Local`, `\Roaming` and `\LocalLow`, plus the redirected roots when the helper
knows them. `UserFolders` gains `appdata_local: Option<WinPath>` and `appdata_roaming: Option<WinPath>` (serde
default). The helper fills them from `FOLDERID_LocalAppData` / `FOLDERID_RoamingAppData` in `win/known.rs`, and
`UserFolders::defaults` derives them from the profile.

Rules, in order. The first that matches decides:

1. Not `<profile>\AppData`, not inside it, does not contain it, and not under a redirected area root: `Outside`.
2. **Broad root:** `AppData` itself, an area root, anything directly in `AppData` that is not an area, or a path that
   contains an area root. Result: `Refused`.
3. **Depth:** at least one component below an area root (`AppData\Local\<x>`). Rule 2 already covers shallower
   paths.
4. **`SECRET`** (all modes). Each entry is relative to every area root and matched with `hits()`, so the entry
   itself, everything inside it, **and every folder above it** are refused. This makes the parent of a listed folder
   refused too (`Local\Google`, `Local\Microsoft`, `Local\Programs`, `Roaming\Microsoft\Windows`):
   - browsers and mail: `Google\Chrome`, `Google\Chrome Beta`, `Google\Chrome SxS`, `Chromium`, `Microsoft\Edge`,
     `Mozilla`, `BraveSoftware`, `Opera Software`, `Vivaldi`, `Thunderbird`, `Microsoft\Outlook`;
   - Windows secrets, cookies and caches: `Microsoft\Credentials`, `Microsoft\Protect`, `Microsoft\Vault`,
     `Microsoft\Crypto`, `Microsoft\SystemCertificates`, `Microsoft\TokenBroker`, `Microsoft\IdentityCache`,
     `Microsoft\OneDrive`, `Microsoft\Windows\PowerShell` (PSReadLine history), `Microsoft\Windows\INetCookies`,
     `Microsoft\Windows\INetCache`, `Microsoft\Windows\WebCache`, `Packages`, `Temp`;
   - Claude and Forge: `Claude`, `claude-cli`, `claude-cli-nodejs`, `AnthropicClaude`, `ClaudeForge`,
     `ClaudeForgeGrantHelper`, `Programs\ClaudeForgeGrantHelper`;
   - developer and cloud credentials: `GitHub CLI`, `gh`, `GitCredentialManager`, `.IdentityService`, `gnupg`, `ssh`,
     `gcloud`, `rclone`, `NuGet` (feed API keys), `FileZilla` (plaintext passwords), `Docker`, `Docker Desktop`;
   - editors with token stores (`globalStorage`): `Code`, `Code - Insiders`, `VSCodium`, `Cursor`, `Windsurf`;
   - password managers: `1Password`, `Bitwarden`, `KeePass`, `KeePassXC`;
   - messaging, meetings and sync: `Discord`, `Slack`, `Microsoft\Teams`, `Signal`, `Telegram Desktop`, `WhatsApp`,
     `Zoom`, `Element`, `Dropbox`, `Google\DriveFS`, `Box`, `Box Sync`.
5. **`NO_WRITE`** (code-autorun locations; read is still decided by rules 6 and 7). Matched with `hits()`, so a write
   to a folder that contains one is refused too:
   - `Microsoft`: the whole folder in every area. That covers Start Menu (with `Programs\Startup`), `Word\STARTUP`,
     `Excel\XLSTART`, `Templates` (Normal.dotm), `AddIns`, `Internet Explorer\Quick Launch` (taskbar pins) and
     `WindowsApps`. Reading stays possible where rule 4 allows it, for example
     `Local\Microsoft\WinGet\Packages\<x>` or `Local\Microsoft\dotnet`;
   - `npm` (global shims on `PATH`);
   - `Python` (the user site-packages; `.pth` files run at every interpreter start) and `Programs\Python`
     (installed interpreters and their site-packages).
6. The canonical path equals an entry of `allow` (case-insensitive, exact): `Exception { allow_listed: true }`.
7. Otherwise: `Exception { allow_listed: false }`.

8.3 safety net for Forge's lexical estimate: a profile component that `has_short_name()` and starts with `APPDAT`
(case-insensitive) is treated as `AppData`. The helper only ever classifies the canonical long path.

`SECRET` and `NO_WRITE` are the only two lists, one `const` each, so extending them is a one-line change.

### 2. `policy.rs` changes

- Remove `"AppData"` from `SECRET_DIRS`.
- `Reference` gains `#[serde(default)] appdata_allow: Vec<WinPath>`. Forge leaves it empty. The helper fills it fresh
  for every classification (section 3).
- In `forbidden()`, after the profile checks: `AppData::Refused(r)` means Forbidden with `r`.
- In `classify()`: for `Exception { allow_listed }`, raise **Elevated** for read and **Dangerous** for write
  (re-authentication, at most 1 h). The reason is "AppData exception (on your allow-list)" or "AppData exception
  (not on your allow-list)". The existing entry-count rule still applies: a target with more than 50 000 entries is
  Dangerous even for read.
- `Classification` gains `#[serde(default)] appdata: Option<AppDataMark>` (`{ allow_listed: bool }`), so the prompt
  and the stores don't parse reasons.
- `lib.rs` exports `appdata`. The other rules (profile root, other users, Forge dirs and so on) run first and are
  unchanged.

### 3. Helper (`forge-grant-helper`)

**The allow-list file and its freshness**

- **Where:** the list lives in its own file, `%LOCALAPPDATA%\ClaudeForge\GrantHelper\appdata-allow.json`
  (`{"paths": ["C:\\…"]}`), next to `config.json`, in the same user-only folder that the self-check (7.6) already
  covers. It is not a field of `config.json`. The config also holds the pairing key, and the running helper saves it
  (pairing, repair). A CLI process rewriting `config.json` at the same moment could lose either the key or the
  entry. A separate file has one writer per change, and nothing else ever writes it. `install`/`init`
  (`Config::configured`) never touch it, so reinstalling keeps the list.
- **Access:** a new trait `AllowList` in `Deps`:
  - `load() -> Result<Vec<String>, String>`: a missing file is an empty list; an unreadable or unparsable file is
    `Err`;
  - `add(&WinPath)` and `remove(&WinPath) -> bool`: read, modify, then write through a temp file and rename.

  The real implementation is `FileAllowList { path }`. The fake is an in-memory list shared with tests, which also
  stands in for "another process changed the file".
- **Always fresh:** the allow-list is **not** part of the cached reference. `Helper::reference()` still caches the
  known-folder part (`rt.refs`, 3600 s), but `consider` and `recheck_appdata` each call `self.allow.load()` and
  `appdata::allow_list(...)`, and put the result into a copy of the reference before classifying. A CLI `add` or
  `remove`, or a "Remember", therefore counts from the next request on, with no restart. Invalid entries are skipped
  with an `appdata_allow_invalid` audit record (at most once per entry and run). A `load()` error is audited and
  treated as an empty list. That fails closed: an exception is still possible, but only with the confirmation step.
- **CLI:** `forge-grant-helper appdata-allow list | add <path> | remove <path>`, a new subcommand in
  `main.rs`/`app.rs`, with the logic in a pure `appdata_allow.rs`. `add` resolves the path through
  `Security::resolve`, requires a folder, validates the canonical path with `valid_allow_entry`, and stores the
  canonical path. `remove` matches case-insensitively, on the canonical form when the folder still exists and on the
  literal form otherwise. Both are audited (`appdata_allow_add`, `appdata_allow_remove`, with `via: "cli"`).

**Inspection** (`inspect.rs`)

- Classification still runs on the canonical path from the opened handle. The tree scan still runs only when the
  result is not Forbidden, and never crosses reparse points.
- **New, for every grant:** when the target is a file, `sec.inspect(canonical)` is called, and `hard_links > 1` is a
  refusal (`Err`, never a dialog): "this file has several hard links; ask for its folder".
  `GetFinalPathNameByHandleW` returns the name the file was opened by, so a hard link to a secret file would
  otherwise classify by its harmless name. The ACE would then land on the shared security descriptor. This also
  closes the same bypass from outside AppData (`C:\work\cookies`).
- `tree::scan` also counts reparse points it doesn't follow (`Scan::links`).

**Prompt** (`dialog.rs`)

- `Prompt` gains `appdata: Option<AppDataPrompt { allow_listed: bool }>`.
- `build_prompt` sets it, adds the title suffix "AppData exception", and adds a warning line: "This folder is inside
  your AppData, which is normally never shared. Exact path: <canonical>." When `Scan::links > 0` it also adds
  "N links inside are not followed".
- The dialog already shows the canonical path, the requested path when it differs, the reason and the duration
  radios.

**Extra approvals**

These are new `Ui` methods, with a fake in `fake.rs` and TaskDialogs in `win/dialog.rs` built on `ok_cancel` and
`confirm`. They run in `Helper::consider` after `Decision::Approve` and before re-authentication:

1. `confirm_appdata(&Prompt) -> AppDataChoice { Cancel, Once, Remember }`, shown when the path is **not**
   allow-listed. It names the exact resolved path, the reason and "AppData exception", and offers "Allow this time"
   or "Allow this time and remember this folder (read)". `Remember` is offered only for read and only for a folder.
2. `confirm_appdata_write(&Prompt) -> bool`, shown for **every** AppData write, allow-listed or not: "Allow WRITING
   in <path>? Programs may load code from AppData folders." The default button is Cancel.
3. Cancel at either step works like a cancelled re-authentication. The audit gets a `decision` record
   (`appdata_cancelled`), the request stays pending (`Considered::Later`), and nothing is approved.

**Permanent:** "Remember" calls `self.allow.add(canonical)` and writes the audit record `appdata_allow_add`
(`via: "dialog"`). Grants themselves **stay time-limited**: the existing durations, at most 24 h for read. What is
permanent is that the folder no longer needs the exception step. Removal is `appdata-allow remove`.

**Stored grant:** `StoredGrant` gains `#[serde(default)] appdata: bool`. The audit `decision` record gains `appdata`
and `appdata_choice` (`listed`, `once` or `remember`).

**Re-check at apply time**

`recheck_appdata(g)` resolves `g.request.access.path()` again. It requires the same canonical path (`same`) and the
same `root_id`, and for a file target `hard_links == 1`. Then it classifies again with a fresh reference, including
a freshly loaded allow-list.

- **When:** in `apply_inner` before `reconcile_path`, and at startup for every active grant with `appdata: true`
  before the startup reconcile.
- **On failure:** the grant ends (`end_grant`) and its path is reconciled, which removes the ACEs or keeps only the
  other grants on it. The audit gets `appdata_recheck_failed`, and Forge gets a `Failed` report ("the AppData folder
  changed after approval: …").
- **Removing a folder from the allow-list** doesn't end an active grant. That grant was approved for its duration,
  and the re-check only refuses Forbidden or changed targets.

**Hard links inside the folder** (AppData grants only)

- `tree::apply` gets an options argument, `ApplyOpts { skip_hard_linked: bool }`. With it set, a child file with
  `hard_links > 1` (`Security::inspect`) gets no ACE and is counted in a new `PassReport::linked_skipped`.
- `reconcile_path` sets `skip_hard_linked` when **any** grant in `active_on(path)` has `appdata: true`. Every apply
  goes through `reconcile_path`: the first apply, the startup reconcile, and the re-apply after a revocation of
  another grant on the same path. So the rule holds in all three.
- `tree::remove` never skips. Removing an ACE is always safe.
- `PassReport::summary` adds ", N files with several hard links left alone". The text appears in the `applied` audit
  record and in the `Applied` report detail that Forge shows on the grant.
- Reparse points inside the folder are already skipped by `tree::apply`. A junction or symlink to a denylisted or
  outside location gets no ACE, and the target's own DACL decides.

### 4. Forge (`forge-engine`)

- `GrantStore::request`: no change in the code path. The shared `classify` no longer returns Forbidden for an
  exception path, so the request goes to the helper with risk Elevated or Dangerous and the "AppData exception"
  reason. Refused paths are still auto-denied with the shared reason.
- `GrantStore::report` (`Approved`): defence in depth. When `resolved_path` parses, Forge runs the shared `classify`
  on it, with Forge's reference and `TargetFacts::default()`. Today it only checks the risk the helper reported. If
  the result is Forbidden, including an `AppData::Refused`, the report is rejected with
  `GrantError::Invalid("the resolved path is never grantable: <reason>")`. An exception is accepted. Forge has no
  allow-list, so it can't tell "listed" from "once", and it doesn't need to.
- The UI needs no code change. `GrantRequestCard` already shows `risk_reasons`, which now include "AppData
  exception …". Approval stays in the helper only.

### 5. Data and wire

There is no wire change and no digest change. The new fields are optional, serde-default fields in `Reference`,
`UserFolders` and `Classification` and in the helper's store. There is one new helper file, `appdata-allow.json`.
Old stores and configs load unchanged.

## Tests

**Shared case table:** `crates/forge-grants/tests/fixtures/appdata_cases.json`.

- **Row format:** `{path, mode, allow, setup?, forge, helper}`. The expected values are
  `forbidden | exception | exception_listed | outside | refused_inspect`. `setup` describes fake objects for the
  helper: junction, hard link, file.
- **Forge versus helper:** `forge` is the lexical estimate and `helper` is the result after (fake) resolution. They
  differ only where Forge can't know: 8.3 names, links and hard links.
- **Runners:** three runners read the same file through `std::fs` from `CARGO_MANIFEST_DIR` (no `include!`):
  - `crates/forge-grants/tests/policy.rs`: `classify` with the Forge reference and with the helper reference;
  - `crates/forge-engine/tests/it/` (the existing grants topic): `GrantStore::estimate` and `request` (auto-denied or
    not);
  - `crates/forge-grant-helper/tests/it/appdata.rs` (new topic): `Helper::consider` through `FakeSecurity`
    (auto-denied, refused at inspection, dialog, exception step).

**Cases.** The generic profile is `C:\Users\alice` and the toolchain is `AppData\Local\ExampleToolchain`.

- **Lexical:**
  - traversal `…\Local\ExampleToolchain\..\Google\Chrome`: a lexical refusal on both sides;
  - mixed case: `c:\users\ALICE\appdata\LOCAL\google\CHROME` is refused, and `…\appdata\local\exampletoolchain` is
    an exception;
  - trailing dot or space (`…\ExampleToolchain.`, `…\ExampleToolchain `): a lexical refusal;
  - `\\?\C:\Users\alice\AppData\Local\ExampleToolchain`, `\\.\C:\…`, `\\localhost\C$\Users\alice\AppData\…` and
    `\\127.0.0.1\c$\…`: refused (device or UNC).
- **8.3 names:** `C:\Users\alice\APPDAT~1\Local\Google\Chrome` is refused by Forge's safety net, and the helper
  resolves it to the long path and refuses it there too. `…\APPDAT~1\Local\EXAMPL~1` is an exception after
  resolution.
- **Junctions and symlinks:**
  - a junction `C:\work\jdk` pointing to `…\AppData\Local\Google\Chrome`, and a junction `…\Local\ExampleToolchain`
    pointing to `…\Roaming\Microsoft\Credentials`: refused by the helper after resolution;
  - a junction or symlink inside the allowed folder pointing outside it or into a denylisted folder: approved. The
    scan counts the link and doesn't follow it, the warning is shown, and `tree::apply` gives the link target no ACE
    (checked in the `FakeSecurity` log).
- **Hard links:**
  - a hard-linked **file target** inside AppData (`…\Local\ExampleToolchain\x.dat`) and one outside
    (`C:\work\cookies`): both `refused_inspect`;
  - a hard-linked file **inside** an allowed AppData folder: skipped, counted in `linked_skipped`, and named in the
    summary;
  - with an AppData grant and a non-AppData grant on the same path, revoking the AppData grant makes the re-apply run
    without the skip, and revoking the other one keeps it;
  - `tree::remove` removes the ACE from a hard-linked file.
- **Broad roots:** `AppData`, `AppData\Local`, `AppData\Roaming`, `AppData\LocalLow` and `AppData\Foo` are refused.
- **Parents of denylisted folders:** `Local\Google`, `Local\Microsoft`, `Roaming\Microsoft\Windows` and
  `Local\Programs` are refused.
- **Every list entry:** a test walks every `SECRET` entry in every area and checks that read and write are refused
  for the entry, for a folder inside it and for its parent. It walks every `NO_WRITE` entry the same way and checks
  that write is refused for the entry, a folder inside it and its parent.
- **Specific rows:**
  - reading `Local\Microsoft\Windows\INetCookies` is refused;
  - writing `Roaming\Microsoft\Word\STARTUP`, `Roaming\Microsoft\Excel\XLSTART` and
    `Roaming\Microsoft\Windows\Start Menu\Programs\Startup` is refused;
  - reading `Local\Microsoft\WinGet\Packages\Example.Tool` is an exception, and writing it is refused;
  - writing `Roaming\Python\Python312\site-packages` and `Local\Programs\Python\Python312` is refused.
- **Allow-list:**
  - an allow-listed exact folder, read: `exception_listed`, risk Elevated, no exception step in the helper;
  - its sub-folder: `exception` (entries are exact);
  - an allow-listed folder with more than 50 000 entries (fake tree): Dangerous for read;
  - writing an allow-listed folder: Dangerous, the write confirmation is shown, and Cancel leaves the request
    pending;
  - invalid entries (`AppData\Local`, `Local\Google`, a path outside AppData) are skipped and audited;
  - an unparsable `appdata-allow.json` behaves as an empty list.

**Helper flow** (`tests/it/appdata.rs`, fake `Ui` and fake `AllowList`):

- **Once versus Remember:** after Remember, the list holds the canonical path and the next request skips the
  exception step. Cancel means Later. Check the audit records.
- **No restart for remove:** the folder is allow-listed and a request shows no exception step. Then the list is
  changed behind the helper's back, as `appdata-allow remove` from another process does. With the same `Helper` and
  the reference cache still warm, the next request shows the exception step again.
- **No restart for add:** the mirror case. After an external `add`, the next request skips the step.
- **CLI logic** (`appdata_allow.rs`): `add` validates and stores the canonical path, a symlink resolves to its
  target, and `add` refuses a file and an invalid path. `remove` is case-insensitive. Check `list`.

**Re-check at apply time:** after approval, swap the folder for a junction to a denylisted folder in
`FakeSecurity`. Apply fails, no ACE is set, and Forge gets `Failed`. The same happens at startup for an active grant.

**Config:** `tests/it/config_store.rs` checks that `Config::configured` with an existing config keeps every other
field. A test in `tests/it/install.rs` checks that `install`/`init` leave `appdata-allow.json` untouched.

**Forge report guard:** an `Approved` report whose `resolved_path` is refused (for example
`…\Local\Google\Chrome`) is rejected, and one with an exception path is accepted.

No real-ACL suite is added. The existing opt-in `win_acl` suite is unchanged.

## Docs and version

- **`docs/access-grants.md`:** a new section, "AppData folders (exceptions)", with generic example paths. It covers:
  - the two ways in, and what is never granted or never written (both lists, summarised);
  - read by default, and write with an extra confirmation plus re-authentication, at most 1 h;
  - `appdata-allow list|add|remove` and the `appdata-allow.json` file;
  - "Remember" makes the folder permanent on the list, while every grant still ends (at most 24 h);
  - a large toolchain (a JDK plus an Android SDK with an NDK) often has more than 50 000 entries. Then even a read
    grant is Dangerous: re-authentication and at most 1 h. That is intended, not a bug. Grant the sub-folder the
    agent needs, for example the JDK alone, to stay below the threshold;
  - file targets with several hard links are refused, and hard-linked files inside an AppData folder are left alone.
- **`docs/design/access-grants.md` 6.2:** the AppData bullet points to this document instead of saying "the user's
  AppData". Add one line on refusing hard-linked file targets.
- **Elsewhere:** the `crates/forge-grants/src/lib.rs` module list, and the `forge-grants` line in `AGENTS.md`, which
  gains "the AppData exception rules".
- **Version:** the helper goes from `0.2.2` to `0.2.3` in `crates/forge-grant-helper/Cargo.toml` (and `Cargo.lock`).
  No tag.

## Not in scope

- **Permanent grants** (ACEs without an end). The allow-list makes the exception permanent, not the access.
- A Forge-side allow-list setting, or approving from the Forge UI (see Options).
- Exceptions anywhere else that is Forbidden (`.ssh`, `.claude`, system folders and so on).
- **Skipping hard-linked child files for non-AppData grants.** File *targets* with hard links are refused for every
  grant, but children of a non-AppData folder keep today's behaviour. The general version is a separate hardening
  change.
- **Content-based detection** of secrets inside an allowed folder. The lists work on locations only.

## Decisions to call out to the user (the reviewer accepted them)

1. **"Permanent"** means "remember this folder on the allow-list". Each grant still ends after at most 24 h. A true
   permanent grant would contradict the model (T24 refuses unmanaged permanent ACEs).
2. **AppData write is stricter than the brief asked.** It is Dangerous (re-authentication, at most 1 h) **plus** a
   separate write confirmation, and the whole `Microsoft` folder of each area, `npm` and `Python` are never written.
3. **The allow-list lives only with the helper**, in `appdata-allow.json`, not in a Forge setting.

## Review round 1: answers

1. **The allow-list would not stay current: accepted.** The cached reference (`engine.rs:227-238`, 3600 s, built from
   the start-up config) no longer holds the list. `consider` and the re-check load it fresh through `AllowList` every
   time. Tests cover a remove and an add from outside with no restart.
   - **Deviation, with reason:** the list moved out of `config.json` into its own `appdata-allow.json`. The running
     helper rewrites `config.json` (pairing key), and a CLI writing the same file concurrently could lose data. The
     separate file keeps the review's intent: always read from disk, kept by reinstall and `init`, user-only.
2. **Hard-linked file target: accepted, for every grant.** `inspect_request` refuses it, and so does
   `recheck_appdata`. Skipping hard-linked children stays AppData-only, stated here and under Not in scope. The table
   has a row inside AppData and one outside.
3. **Write denylist: accepted, the simpler form.** Write is refused anywhere under `<area>\Microsoft` (read stays
   possible), plus `npm`, `Python` and `Programs\Python`. Rows cover Word STARTUP, Excel XLSTART, Startup and a
   readable WinGet package.
4. **Read denylist: accepted.** All the suggested entries are added to `SECRET`, one const. A test walks every entry,
   a folder inside it and its parent. There is an INetCookies row.
5. **Details: accepted.**
   - `reconcile_path` decides `skip_hard_linked` from `active_on(path)`, so it covers apply, startup and re-apply.
     `tree::remove` never skips.
   - `linked_skipped` is in `PassReport::summary`, which feeds the audit and Forge.
   - Reinstall and `init` keep the allow-list, with tests.
   - **Docs note:** the 50 000-entry case is in the docs section.
