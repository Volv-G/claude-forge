//! `forge-grant-helper`: the desktop grant helper (docs/design/access-grants.md). Windows only.
//!
//! ```text
//! forge-grant-helper [run]                 start the helper (tray); what the Run entry starts
//! forge-grant-helper init --forge-url <http://127.0.0.1:port> --grantee-sid <S-1-5-21-...>
//!                         [--forge-dir <path>]... [--forge-profile <path>] [--commit <sha>]
//! forge-grant-helper pair [--key <64 hex digits>]   store the pairing key (DPAPI); reads stdin without --key
//! forge-grant-helper selfcheck             print what the integrity self-check finds
//! forge-grant-helper legacy-scan [<path>...]  list (and offer to remove) old permanent ACEs of the forge account
//! forge-grant-helper uninstall             revoke everything and remove the Run entry, the config and the store
//! forge-grant-helper admin-setup [--remove]  elevated, optional: the at-startup SYSTEM cleanup task and the event-log source
//! forge-grant-helper boot-cleanup          what that task runs: remove the ACEs of every grant still in the store
//! --dir <folder>                           the helper's own folder (default %LOCALAPPDATA%\ClaudeForge\GrantHelper)
//! ```

#[cfg(windows)]
mod app;

fn main() {
    #[cfg(windows)]
    std::process::exit(app::main());
    #[cfg(not(windows))]
    {
        eprintln!("forge-grant-helper runs on Windows only (it changes Windows ACLs).");
        std::process::exit(1);
    }
}
