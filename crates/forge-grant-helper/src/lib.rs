//! The Forge grant helper (docs/design/access-grants.md, sections 5-9): a client that runs as the interactive user,
//! polls Forge for access requests, shows its own approval dialog and applies and removes ACL entries for the forge
//! account. Nothing listens; Forge can make a request appear and ask for removal, never add access.
//!
//! Layers (everything above `win` is platform independent and tested against fakes):
//!
//! - [`config`], [`clock`], [`audit`], [`store`]: the helper's own, user-only state;
//! - [`security`]: the trait for everything that touches ACLs and files, with [`fake`] as the in-memory backend;
//! - [`appdata_allow`]: the user's allow-list of exact AppData folders (its own file, read for every request);
//! - [`tree`], [`cleanup`], [`inspect`]: the subtree walker, the ownership cleanup (7.5), target classification (6.2);
//! - [`link`]: the MAC'd channel to Forge with its size caps (9.3); [`dialog`]: what the user is shown (6.5, 7.2);
//! - [`install`]: self-install and uninstall (files, config, Run entry) behind traits, tested with fakes;
//! - [`pairflow`], [`relaunch`], [`dpapi_repair`]: pairing with a code, the restart of an elevated start as the user, the
//!   diagnosis and repair of Windows key storage (all decisions pure, the Windows calls behind traits);
//! - [`selfcheck`]: helper integrity (7.6); [`engine`]: the state machine (7.1-7.4);
//! - `win` (Windows only): the real backend, DPAPI, TaskDialog, re-authentication, tray, known folders.

pub mod appdata_allow;
pub mod audit;
pub mod cleanup;
pub mod clock;
pub mod config;
pub mod dialog;
pub mod dpapi_repair;
pub mod engine;
pub mod fake;
pub mod inspect;
pub mod install;
pub mod keyerr;
pub mod link;
pub mod pairflow;
pub mod reauth;
pub mod relaunch;
pub mod security;
pub mod selfcheck;
pub mod store;
pub mod tree;
pub mod upgrade;

#[cfg(windows)]
pub mod win;
