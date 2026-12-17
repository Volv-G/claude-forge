//! `forge-grant-helper`: the desktop grant helper (docs/design/access-grants.md). Windows only.
//!
//! ```text
//! forge-grant-helper [run]                 start the helper (tray); what the Run entry starts
//! forge-grant-helper init --forge-url <http://127.0.0.1:port> --grantee-sid <S-1-5-21-...>
//!                         [--forge-dir <path>]... [--forge-profile <path>] [--commit <sha>]
//! forge-grant-helper pair [--key <64 hex digits>]   store the pairing key (DPAPI); reads stdin without --key
//! forge-grant-helper selfcheck             print what the integrity self-check finds
//! forge-grant-helper legacy-scan [<path>...]  list (and offer to remove) old permanent ACEs of the forge account
//! forge-grant-helper appdata-allow list | add <path> | remove <path>   the exact AppData folders that skip the exception step
//! forge-grant-helper install [--forge-url URL] [--service-account NAME] [--forge-data-dir D] [--forge-app-dir D]
//!                         [--forge-profile P] [--pairing-key-stdin]   self-install: copy this binary to
//!                         %LOCALAPPDATA%\Programs\ClaudeForgeGrantHelper, write the config, pair, register the Run
//!                         entry, self-check and start; refuses when elevated or as the service account
//! forge-grant-helper uninstall             revoke everything; remove the Run entry, the config, the store and the binary
//! forge-grant-helper --version             print the version
//! forge-grant-helper admin-setup [--remove]  elevated, optional: the at-startup SYSTEM cleanup task and the event-log source
//! forge-grant-helper boot-cleanup          what that task runs: remove the ACEs of every grant still in the store
//! forge-grant-helper fix-key-storage       DPAPI self-test and, if the key folder is damaged, the guided repair
//! forge-grant-helper undo-dpapi-repair     put back the permissions saved before the last repair (one UAC prompt)
//! forge-grant-helper repair-dpapi --user-sid <SID> [--undo]   the elevated repair action; takes no path (the UAC prompt runs it)
//! --relaunched                             added when an elevated start restarts itself as the user
//! --dir <folder>                           the helper's own folder (default %LOCALAPPDATA%\ClaudeForge\GrantHelper)
//! ```

#[cfg(windows)]
mod app;

fn main() {
    if std::env::args()
        .nth(1)
        .is_some_and(|a| a == "--version" || a == "-V")
    {
        println!("{}", forge_grant_helper::install::version_text());
        return;
    }
    #[cfg(windows)]
    std::process::exit(app::main());
    #[cfg(not(windows))]
    {
        eprintln!("forge-grant-helper runs on Windows only (it changes Windows ACLs).");
        std::process::exit(1);
    }
}
