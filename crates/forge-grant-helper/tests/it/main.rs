//! Integration tests of the grant helper through its public API, against the in-memory security backend. Nothing
//! here needs an interactive desktop, administrator rights or real ACL changes: those are in `win_acl.rs` (ignored).

mod appdata;
mod cleanup;
mod common;
mod config_store;
mod dialog;
mod dpapi_repair;
mod engine;
mod expiry;
mod install;
mod keyerr;
mod link;
mod pairflow;
mod selfcheck;
mod tree;
mod upgrade;
#[cfg(windows)]
mod win_acl;
