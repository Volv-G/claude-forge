# Access grants: installing and running the helper

Agents ask for temporary access to a folder or file with `request_access`; you approve on your desktop with the grant
helper (`forge-grant-helper`, a program that runs as you). Forge's UI shows, denies and revokes but never approves.
The design, the threat model and the reasons for every rule are in [design/access-grants.md](design/access-grants.md);
this page is the operator's view.

## Install (three steps)

1. In Forge, open **Access grants** and press **Download the grant helper** (the newest release; Forge serves no file).
2. **Double-click** the downloaded `forge-grant-helper-<version>.exe`, as your normal user. It offers to install (or upgrade),
   copies itself, registers the autostart entry and starts. No script, no key to copy.
3. The helper shows a **pairing code** (`ABCD-2345`) and opens Forge in your browser at `<forge>/#/grants/pair?code=...`.
   Check that the code matches and press **The code matches: pair**. The helper is paired a few seconds later.

How the pairing code works (`forge_grants::pairing`, server `helper_pairing.rs`): the helper makes a random 32-byte secret and sends only
its SHA-256 (the *commit*) to `POST /api/grant-helper/pair/start` (loopback only, no login, at most 6 codes a minute and 8 live ones). Forge answers an
8-character code valid 10 minutes. The secret travels only from the helper to your browser (in the opened link). When an
admin confirms in the browser session (`POST /api/grant-helper/pair/confirm`, browser session and `X-Forge-Request` header
like the key route; Basic and API tokens are refused), Forge checks the secret against the commit, makes the pairing key and
seals it under the secret (an HMAC one-time pad plus a MAC). The helper's poll (`POST /api/grant-helper/pair/poll`, with a
proof that it holds the secret) gets the sealed key once. A passive observer of the loopback connection sees the code, the
commit and the sealed key, and can open none of them; a code works once and expires; wrong codes or secrets are rate limited
(10 failures a minute, a code dies after 3 wrong secrets). Only the admin's confirming session can release a key. The
paste-a-key flow stays as the fallback: Forge's "Use a pairing key instead", the tray's "Pair again..." after the code flow
fails or is cancelled, `forge-grant-helper pair`. Pairing is an admin action (as the key route always was), not operator.

If Forge is reached through a proxy or another address than the helper's `forge_url` (loopback), the opened page is the
loopback URL: sign in to Forge there, or open `<your Forge address>/#/grants/pair?code=...&secret=...` yourself.

## Install the helper (no administrator rights)

Besides the double-click above, two more ways, both as the user who approves requests (not elevated, not the service account), in a normal PowerShell. Both
end in the same state because both run the same code (`forge-grant-helper.exe install`).

### Download install (no build)

Forge's UI (Access grants, "Connect the grant helper") shows the link to the newest `grant-helper-v*` GitHub release of this repository (Forge resolves it server-side from the GitHub API, cached for 10 minutes, `GET /api/grant-helper/release`; or the version pinned at build time),
the expected SHA256 when this build of the UI knows it, the one-line install command and your pairing key. Forge itself
serves no binary. The line it shows is, in essence:

```powershell
$ErrorActionPreference = 'Stop'
$d = "$env:LOCALAPPDATA\ClaudeForgeGrantHelper\download"; New-Item -ItemType Directory -Force $d | Out-Null
Invoke-WebRequest -Uri 'https://github.com/<owner>/<repo>/releases/download/grant-helper-v<version>/forge-grant-helper-<version>.exe' -OutFile "$d\forge-grant-helper-<version>.exe" -ErrorAction Stop
# (the real command also stops when the file is not a Windows executable: an MZ header check)
# optional, recommended: prove the file was built by this repository's release workflow (needs the GitHub CLI)
gh attestation verify "$d\forge-grant-helper-<version>.exe" -R <owner>/<repo>
& "$d\forge-grant-helper-<version>.exe" install
```

The release carries the same binary twice: as `forge-grant-helper-<version>.exe` and under the stable name
`forge-grant-helper.exe` (`SHA256SUMS` lists both). The release is marked as the repository's latest, so
`https://github.com/<owner>/<repo>/releases/latest/download/forge-grant-helper.exe` keeps working; the UI falls back to it
when the GitHub API can't be reached or lists no grant-helper release. The installed copy always has the fixed name
`forge-grant-helper.exe` in `%LOCALAPPDATA%\Programs\ClaudeForgeGrantHelper`. `FORGE_GRANT_HELPER_REPO=owner/repo` in the
server's environment overrides the repository the release is looked up in.

Compare the file's SHA256 with the release's `SHA256SUMS` as well (the UI's command does it when the hash is known).
The download folder is under your `%LOCALAPPDATA%`, which the `forge` account cannot write; do not download into a folder
it can write.

`forge-grant-helper.exe install [--forge-url URL] [--service-account NAME] [--forge-data-dir D] [--forge-app-dir D]
[--forge-profile P] [--pairing-key-stdin]`:

1. refuses when elevated and when run as the service account (by name or by SID) and checks every input before it
   changes anything;
2. copies itself to `%LOCALAPPDATA%\Programs\ClaudeForgeGrantHelper` (a running helper must be quit first);
3. writes the config (`%LOCALAPPDATA%\ClaudeForge\GrantHelper`): the service account's SID (`forge` by default), the Forge
   URL (loopback only, default `http://127.0.0.1:7300`), the never-grantable Forge data and app folders (defaults under
   `%ProgramData%\ClaudeForge`) and the service account's profile; an existing config keeps its limits and pairing key;
4. takes the pairing key from a hidden prompt (or from stdin with `--pairing-key-stdin`; the grouping with spaces that the
   UI shows is fine) and stores it encrypted with DPAPI; an empty answer pairs later;
5. registers the `HKCU\...\Run` entry, runs the self-check and starts the helper.

`forge-grant-helper.exe --version` prints the version, `forge-grant-helper.exe uninstall` is described below. To upgrade,
**double-click the newer download** (or run it without arguments), see below.

**Double-click: install or upgrade.** A helper started without any command from anywhere other than the installed
location (for example from Downloads) does not run; it asks first (OK / Cancel, nothing changes on Cancel):

| Installed | Question |
|---|---|
| nothing | "Install the Claude Forge grant helper <version>?" then the install above; the pairing key is asked in a dialog |
| older | "Upgrade the installed grant helper <old> to <new>?" |
| the same version | "The installed grant helper is already <version>." (information only) |
| newer | a warning, "Downgrade the installed helper ...?" (Cancel is the default) |
| unreadable version | a warning, "Replace it with <new>?" |

An upgrade refuses when elevated or as the service account, stops the running helper by the PID it wrote to its own
folder (`helper.pid`; it first checks that this PID still runs the installed binary, asks it to quit like the tray's
Quit, which revokes everything, and ends exactly that process only if it does not leave within 20 s; never by image
name), replaces the binary, keeps the config and the pairing key, makes the Run entry point at the installed binary,
runs the self-check and starts the helper. The integrity check is unchanged: the helper that the Run entry starts
(`... run`) still refuses to run from any other path; only this explicit dialog choice installs or replaces anything.

Upgrading from a version before 0.1.2: those helpers write no PID file and have no stop event, so the dialog can't stop
them. It then refuses and asks you to quit the helper from its tray icon (Quit) and run the file again; nothing is
replaced while a helper is running. From 0.1.2 on the upgrade stops the helper itself.

The tray menu has "Version <x> - Check for updates...": it shows the installed version and where the releases are
(the helper itself never contacts the internet).

**Why this is as safe as the clone install, and what it trusts.** What runs as you must not be something the `forge`
account chose. The downloaded file comes from GitHub's release of the repository, built by GitHub's CI from the tagged
commit with a scrubbed environment and none of the repository's cargo configuration (`.github/workflows/
grant-helper-release.yml`); the build provenance attestation lets you verify that with `gh attestation verify`. So the
trust root is GitHub CI (and the repository's maintainers and your check of the hash or attestation), not the forge
account and not a binary built on the machine the agents run on. The `forge` account is never in the path: the file goes
to a folder only you can write and the self-check keeps it that way. Without the attestation or hash check you trust
whatever your network and GitHub serve you at that moment; do the check. If you do not want to trust GitHub's runner, use
the clone install below, where you (and your toolchain) are the root. Releases are made by pushing a tag
`grant-helper-v<version>` (the version of `crates/forge-grant-helper/Cargo.toml`, independent of the workspace version); the workflow refuses a tag whose version the
binary does not report.

### Build from a clone (the auditable alternative)

Keep this one if you want to read what you run: you review the diff of every build input and build it yourself.

```powershell
$src = "$env:LOCALAPPDATA\ClaudeForgeGrantHelper\src"
git clone --no-checkout <remote> "$src\<commit>"
git -C "$src\<commit>" checkout <commit>
& "$src\<commit>\deploy\install-grant-helper.ps1"
```

Why a clone of your own, at a commit you chose: the normal checkout of Forge is writable by the `forge` account, so a
build from it would let that account choose what runs as you. The script refuses to run from anywhere else.

What `install-grant-helper.ps1` does, in order:

1. Shows the diff of every build input since the last installed commit (the first time, the files in full) and asks
   to continue. Inputs: `Cargo.toml`, `Cargo.lock`, `.cargo`, toolchain files, `crates/forge-grants`,
   `crates/forge-grant-helper` and the script itself.
2. Deletes the repository's own `.cargo\config.toml` (the `rust-lld` linker setting) from *your* clone, after you saw it
   in the diff. Any other cargo config is refused, not removed.
3. Checks the clone before anything is compiled: no `.cargo\config*` in the clone or in any folder above it, no
   `rust-toolchain` file, no `[patch]`/`[replace]` in the root `Cargo.toml`, every package of
   `cargo metadata --locked` reachable from the helper is one of the two helper crates or from crates.io, and `git`,
   `cargo`, `rustup` and `rustc` sit in folders only you, SYSTEM and Administrators can change. A failure stops the
   install and names the reason. Because the check refuses any cargo config above the clone, a
   `%USERPROFILE%\.cargo\config.toml` of your own also stops it: move it away for the install.
4. Builds with a scrubbed environment (no `RUSTC_WRAPPER`, `RUSTFLAGS`, `CARGO_*`, `SCCACHE_*`; `CARGO_HOME` is yours;
   a fresh target folder) with `cargo +stable build --release --locked -p forge-grant-helper`.
5. Runs the freshly built binary's `install` (the same code as the download install above, with `--commit` set to
   the commit you reviewed): it copies itself to `%LOCALAPPDATA%\Programs\ClaudeForgeGrantHelper`, writes the config
   (the service account's SID, the Forge URL, the never-grantable Forge folders, the installed commit), asks for the
   pairing key (Forge: Access grants, "Connect the grant helper"), registers the `HKCU\...\Run` entry, runs the
   self-check and starts the helper. The script keeps only what needs git, cargo and the clone.

Parameters: `-ServiceAccount` (default `forge`), `-ForgeUrl` (default `http://127.0.0.1:7300`), `-ForgeDataDir` and
`-ForgeAppDir` (defaults under `%ProgramData%\ClaudeForge`). To upgrade, quit the helper from its tray icon, make a new
clone at the new commit and run its script again.

`install-grant-helper.ps1 -CheckOnly -Clone <folder> -MetadataFile <file>` runs only the folder and metadata checks of
step 3 (no git, no network, no build, no change); the tests use it (`crates/forge-server/tests/it/install_checks.rs`).

## Manual test: re-authentication (env-gated, needs a person at the desktop)

Run after installing a helper build (0.1.1 or later) on a real Windows 11 session. Request a **Dangerous** read (for
example `C:\Users\<you>\Music`, 15 minutes) from the Forge UI or an agent, then:

1. Click **Approve** in the TaskDialog. Expect the Windows "Verify it's you" prompt (Hello / PIN / fingerprint / face),
   owned by a visible window. Sign in: the grant must be applied (`decision: approve`, `reauthenticated: true` in the audit).
2. Repeat with a wrong PIN until Windows gives up: expect a box naming the method and code with **Retry / Cancel**, an
   audit record `decision: reauth_failed` with `method`, `code`, `reason`, a tray notice, and on the request card in Forge
   "approval failed on the desktop: ...; try again". The request must still be pending. **Retry** must show the prompt again.
3. Close the prompt (Esc): expect `decision: reauth_cancelled`, nothing reported, the request still waiting.
4. On a machine without Hello or a PIN (or set `"reauth": "type_name"` in the helper config): expect the credential prompt
   or, last, the "type the folder name" dialog; `music`, ` Music `, `"Music"` and the full path all verify, `Musi` does not.
5. Check the audit (the tray's audit link) for each step and that no record contains a secret.

### Diagnosing a failed approval (0.1.3 and later)

The audit log answers "why" without guessing:

- `helper_start` records `version`, `session` (`console` or `remote`) and `reauth_mode`.
- Every Dangerous approval writes a `reauth` record with `attempts`: the availability check of Windows Hello
  (`Available`, `DeviceNotPresent`, `NotConfiguredForUser`, `DisabledByPolicy`, `DeviceBusy`) and then one entry per method
  tried (`windows_hello`, `windows_credentials`, `type_name`) with `outcome` (`verified`, `cancelled`, `failed`,
  `unsupported`), `code` (the `UserConsentVerificationResult` value, or the Win32 error of CredUI / `LogonUser`) and
  `reason`. The folder-name step only records match / no match, never what was typed. A `decision: reauth_failed` record
  always carries `method`, `code` and `reason`.
- Method order: in a **remote session** (Remote Desktop) Windows Hello is skipped, because it can't verify there, and the
  Windows password prompt comes first. On the console Hello is asked first when it reports itself available; if it ends
  in anything but Verified or Canceled (for example `RetriesExhausted`), the password prompt is offered next, naming the
  Hello result. The typed folder name stays the last resort. Every failure shows a box with **Retry**.
- `channel_unverified` ("can't verify Forge, pairing changed?") is written only when answers keep failing the MAC check
  for a minute. A Forge restart or deploy answers without a MAC for a few seconds (the reverse proxy or the router before
  the grant routes are mounted answers 404/5xx with a plain error page, since only the grant routes sign their answers);
  the helper treats such an answer as "Forge not reachable" and retries quietly.

The logic (method order, fall-through, folder-name comparison, the audit and Forge report) is covered by unit tests in
`crates/forge-grant-helper/src/reauth.rs` and `tests/it/engine.rs`; only the Windows prompts need the person.

## Optional admin step

At the end of the install you are offered (it is never required) one elevated step:
`forge-grant-helper admin-setup --dir <helper folder>` registers

- a scheduled task "ClaudeForge Grant Helper Boot Cleanup" (trigger: system start only, runs as SYSTEM) that removes the
  forge account's ACEs of every grant still listed in the helper's store (`forge-grant-helper boot-cleanup`). The forge
  account cannot run or edit it; its only input is the store only you can read. Without it, leftovers from a crash or
  power loss are removed when the helper starts at your next logon;
- the event-log source "ClaudeForge Grant Helper" (Application log). The helper's audit file
  (`%LOCALAPPDATA%\ClaudeForge\GrantHelper\audit.jsonl`) is the authoritative record; the source is registered for
  mirroring it, which the helper does not write yet.

`admin-setup --remove` (elevated) removes both. `deploy\uninstall.ps1` removes the task as well.

## AppData folders (exceptions)

Everything under your `AppData` is refused by default. Two narrow ways in, both decided by the helper (details:
[design/appdata-exceptions.md](design/appdata-exceptions.md)):

- **An exception you confirm.** A folder such as `C:\Users\<you>\AppData\Local\ExampleToolchain` (a JDK and an SDK, say)
  opens the normal approval dialog, marked "AppData exception", with the exact resolved path and the agent's reason. After
  "Approve" the helper asks once more: "Allow this time" or "Allow this time and remember this folder (read)".
- **Your allow-list.** An exact folder on the list needs no extra step. The list is the file
  `%LOCALAPPDATA%\ClaudeForge\GrantHelper\appdata-allow.json`, kept by `forge-grant-helper appdata-allow list`,
  `add <path>` and `remove <path>` (the helper resolves links and stores the real folder; changes count from the next
  request, no restart). "Remember" in the dialog does the same as `add`. Entries are exact: a sub-folder of a listed
  folder is an exception again. The list lives only with the helper; a Forge setting could not be trusted to widen it.

Rules, the same in Forge and the helper (`crates/forge-grants/src/appdata.rs`):

- **Never granted:** `AppData`, `Local`, `Roaming`, `LocalLow`, anything directly in `AppData`, and any folder that
  contains one of them. Only a folder at least one level below an area (`AppData\Local\<x>`) can be an exception.
- **Never granted, read or write:** browser profiles, mail, `Microsoft\Credentials`, `Protect`, `Vault`, `Crypto`, cookie
  and web caches, `Packages`, `Temp`, Claude, Forge and the helper's own data, GitHub CLI, git credential manager, ssh,
  gnupg, cloud CLIs, password managers, messaging and sync clients, editors' token stores (the full list is `SECRET` in
  `appdata.rs`). A folder that **contains** a listed folder is refused too (`Local\Google`, `Local\Microsoft`,
  `Local\Programs`), even on the allow-list.
- **Read only by default.** Writing asks for a separate confirmation every time (even on the allow-list), counts as
  Dangerous (re-authentication, at most 1 hour), and is never allowed under `Microsoft` (Startup, Office start-up folders,
  templates), `npm` or `Python` (`NO_WRITE`).
- **Time-limited.** "Remember" makes the *folder* permanent on the list; every grant still ends after at most 24 hours.
- **Links.** The helper classifies the real path (junctions, symlinks, 8.3 names resolved) and again before it applies the
  grant and at start; a folder swapped for a link into a secret one ends the grant. Links inside the folder are not
  followed (the dialog counts them) and files with several hard links inside get no access. A **file** with several hard
  links is refused for every grant: ask for its folder.
- **Large toolchains.** A JDK plus an Android SDK with an NDK often has more than 50 000 entries, which makes even a read
  grant Dangerous (re-authentication, at most 1 hour). That is intended; grant the sub-folder the agent needs (for example
  the JDK alone) to stay below the threshold.

## Old permanent grants and session folders

- `forge-grant-helper legacy-scan [<path>...]` lists permanent ACEs of the forge account on the known folders (Documents,
  Desktop, Downloads, Pictures, Videos, Music, the OneDrive roots, `.claude` and its session folders) and removes them
  after confirmation where you may; where you may not it prints the `icacls /remove:g` line for an elevated shell. The
  installer offers to run it. Run it before the helper manages those folders. These loops replace the hand-run `icacls`
  commands for personal folders; ask for a grant instead.
- `deploy\grant-sessions.ps1` stays for a *permanent* read-only session folder (an administrator's decision). For a
  one-off, ask for a read grant on the `.claude\projects\<folder>`.
- The `icacls` calls in `install-service.ps1` and `install-self-deploy.ps1` set up the service's own folders, not
  access to your files, and are unchanged.

## Uninstall

`forge-grant-helper.exe uninstall` (or `install-grant-helper.ps1 -Uninstall`, which also offers to remove the admin step),
as the same user: the helper revokes every grant, removes the Run entry, its config and store and its installed binary
(the audit stays). If a cleanup is still incomplete it keeps the config, store and binary and says so. The binary of a
running helper is renamed and deleted once the process exits; quit the tray icon too.

## Settings of the UI's install panel

The link and commands in Access grants come from the repository metadata of the UI build (`ui/package.json`,
`repository.url`) and can be changed when the UI is built: `VITE_GRANT_HELPER_RELEASES_URL` (an https `.../releases` URL,
e.g. of a fork), `VITE_GRANT_HELPER_VERSION` (pins `grant-helper-v<version>` instead of "latest") and
`VITE_GRANT_HELPER_SHA256` (the expected hash of that version, which adds a hash check to the install command).

### "Not paired: encrypting the key: CryptProtectData failed (5)" (0.1.4 and later)

The pairing key is stored encrypted with Windows DPAPI for your account. Error 5 is "access denied". Since 0.1.4:

- Install, upgrade, `pair` and a normal start refuse an elevated (administrator) token with: "Run this from a normal (not
  administrator) PowerShell or by double-clicking; the helper stores its key with your account's encryption." The check
  looks at `TokenElevation` and `TokenElevationType == Full` of the process token; a token that can't be read counts as
  elevated. Before 0.1.4 only install and upgrade checked, not `run` or `pair`.
- Every DPAPI failure writes a `dpapi_failed` audit record: `api`, `code`, `elevation`, `session_id`, `profile_loaded`
  (is `HKEY_USERS\<sid>` loaded), `flags`/`flag_names`, `token_type` (primary or impersonation), `token_restricted`,
  `integrity` (low, medium, high, ...), `thread_impersonating`, `master_key_dir_readable` (can
  `%APPDATA%\Microsoft\Protect\<sid>` be listed) and the message shown. The message names the likely cause: elevated,
  profile not loaded, restricted or impersonating token, unreadable master key folder (permissions damaged), or, for a
  stored key that can't be decrypted (password reset, other account), "pair again".
- The install encrypts the key before it copies anything; the config is written through a temp file and renamed, and the
  temp file is removed on failure, so a failed pairing never leaves a half-written config.
- When pairing failed the tray tooltip says "NOT PAIRED", the menu starts with "Not paired: <reason>", and the pairing
  item reads **Pair again...** (it asks for a new key).

The code between 0.1.1 and 0.1.3 does not touch DPAPI, the token or the key path (`win/dpapi.rs` is unchanged), so the
cause on a machine where 0.1.1 paired fine has to come from the environment; the `dpapi_failed` record tells which.

## Troubleshooting: what the helper fixes by itself (0.2.0 and later)

| What you see | What the helper does |
|---|---|
| Started elevated (double-click from an administrator context, an administrator shell) | Restarts itself as your normal user with the desktop shell's token (`CreateProcessWithTokenW`; no password, no scheduled task) and exits; the restarted process carries `--relaunched`, so a second elevated start refuses instead of looping. If there is no shell of your account (or it belongs to another user) it says so: "Run this from a normal (not administrator) PowerShell or by double-clicking". Audit: `elevated_relaunch`, `elevated_refused`. `uninstall`, `admin-setup`, `boot-cleanup` and `repair-dpapi` are not restarted. |
| The stored key can't be decrypted (`NTE_BAD_KEY_STATE`, password reset, config from another account) or encrypting fails | Shows "The helper needs to be paired again" with the pairing code at once (not only "not paired"). Audit: `pair_now`, `paired` or `pair_failed`. |
| `install` finds a config with an undecryptable key | The key is removed, a warning says so, and the started helper pairs again. It is never kept silently. |
| "Helper seen but rejected ... pairing key changed" in Forge (instead of "not connected") | The helper polls with a key Forge no longer has, usually because "Create pairing key" was used after the helper was paired (or an upgrade kept the old config). Forge records the refused poll (`GET /api/grant-helper`: `last_rejected_at`, `last_rejected_reason` = `stale_key`, `bad_signature`, `clock_skew` or `replayed`; one rate-limited `grant helper poll rejected` log line a minute, never a key). For `stale_key` Forge answers 401 with `{"code":"stale_key"}`; the helper (0.2.2 and later) recognises it on its first poll after a start or upgrade, marks itself NOT PAIRED (tooltip, menu **Pair again...**, status line) and opens the pairing-code dialog at once (audit `auto_repair`, then `paired`, `key_switched` or `pair_failed`). The pairing-code endpoints need no working key, so "Create pairing key" is not required: confirm the code in Forge. After a successful pairing the running helper uses the new key on its next poll (no restart). If the dialog is cancelled it comes back after 10 minutes; the tray item **Pair with Forge... / Pair again...** always runs the code flow. Older helpers (0.2.1) only notice after 3 unsigned answers over 60 s. |
| Windows key storage (DPAPI) is broken | At every start the helper protects and unprotects a few bytes (the self-test). If that fails with access denied or a bad key state it reads owner and ACL of `%APPDATA%\Microsoft\Protect` and `...\Protect\<your SID>`; expected: owner = you (for the SID folder), ACL inherited from `Roaming\Microsoft`, only SYSTEM, Administrators and you with full control. For a deviation it offers **Repair Windows key storage**. |

### Repair Windows key storage

After your confirmation the helper starts **one** UAC prompt that runs the fixed action
`forge-grant-helper.exe repair-dpapi --user-sid <your SID>`. It accepts no path (not even `--dir`; any other argument is
refused) and computes the folder from the SID's profile in the machine's profile list. It saves the ACLs
(`icacls /save` to `%LOCALAPPDATA%\ClaudeForge\GrantHelper\dpapi-acl-backup.txt`, the two top owners to
`dpapi-owner-backup.txt`; the previous backup is kept as `.previous.txt`), takes ownership as Administrators, resets the ACLs to
inherited and sets the owner back (you for the SID folder). Only `Protect\<SID>` (recursively) and the ACL of `Protect` itself
are touched, nothing else; every command is checked against those paths before it runs, the backup file is checked before a
restore (a hand-edited file that names another folder is refused), and links in the helper's folder are refused. Because the key folders are in your own profile, the elevated action first refuses to run if any folder from the profile down to `Protect\<SID>`, or anything inside the SID folder, is a junction or symlink (so a replaced folder can't redirect `takeown` or `icacls` to a system folder); an undo takes its two paths from the computed folders, only the owner SIDs come from the saved file. Forge never changes profile
ACLs. Then the self-test runs again as you. If it still fails the helper tells you to sign out and in with your **password**
(not PIN or Hello); as the last resort it offers **Create a new key**: `Preferred` is copied to `Preferred.forge-backup-<time>` and
renamed, with the warning that data encrypted with the old key (saved passwords, EFS files, credentials) can't be read afterwards.

An unreadable key folder is handled in two phases: the six folders down to the SID folder must be real directories (checked without reading the SID folder), then `takeown` and `icacls /reset` run on the SID folder alone, then the tree is scanned and any link or still-unreadable subfolder refuses before the recursive steps run.

Every step is in the audit (`dpapi_selftest`, `dpapi_diagnosis`, `dpapi_repair`, `dpapi_repair_step`, `dpapi_new_key`).
**Undo:** `forge-grant-helper.exe undo-dpapi-repair` (one UAC prompt) restores the saved ACLs and the two owners.
`forge-grant-helper.exe fix-key-storage` runs the self-test and the repair by hand.

### Pairing: who may confirm, and what to watch

Confirming a pairing code is an **admin** action in a **browser session** (as the pairing key always was), not operator, and
there is no session-age check beyond the code's 10-minute life and single use. `pair/start` and `pair/poll` need no login
(loopback only), so another local process can start codes and fill the 8 live slots (a nuisance, not a way to get a key:
the key is sealed under the helper's secret). The protection against confirming someone else's code is to confirm only
when the code on the page equals the one in the helper's own dialog. The confirm page removes the secret from the address
bar as soon as it loads.
