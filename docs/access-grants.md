# Access grants: installing and running the helper

Agents ask for temporary access to a folder or file with `request_access`; you approve on your desktop with the grant
helper (`forge-grant-helper`, a program that runs as you). Forge's UI shows, denies and revokes but never approves.
The design, the threat model and the reasons for every rule are in [design/access-grants.md](design/access-grants.md);
this page is the operator's view.

## Install the helper (no administrator rights)

Do this as the user who approves requests (not elevated, not the service account), in a normal PowerShell:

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
5. Installs the binary to `%LOCALAPPDATA%\Programs\ClaudeForgeGrantHelper`, writes the config
   (`%LOCALAPPDATA%\ClaudeForge\GrantHelper`: the service account's SID, the Forge URL, the Forge folders that are
   never grantable, the installed commit), asks for the pairing key (Forge: Access grants, "Connect the grant helper"),
   registers the `HKCU\...\Run` entry, runs the self-check and starts the helper.

Parameters: `-ServiceAccount` (default `forge`), `-ForgeUrl` (default `http://127.0.0.1:7300`), `-ForgeDataDir` and
`-ForgeAppDir` (defaults under `%ProgramData%\ClaudeForge`). To upgrade, quit the helper from its tray icon, make a new
clone at the new commit and run its script again.

`install-grant-helper.ps1 -CheckOnly -Clone <folder> -MetadataFile <file>` runs only the folder and metadata checks of
step 3 (no git, no network, no build, no change); the tests use it (`crates/forge-server/tests/it/install_checks.rs`).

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

`install-grant-helper.ps1 -Uninstall` (as the same user): the helper revokes every grant, removes the Run entry, its
config and store (the audit stays), and offers to remove the admin step. Quit the helper's tray icon and delete the
install folder afterwards.
