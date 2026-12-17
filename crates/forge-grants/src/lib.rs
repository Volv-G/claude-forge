//! Access grants (docs/design/access-grants.md): the pieces shared by Forge and the desktop grant helper.
//!
//! - [`request`]: the request object (requester, access kind, scope, risk) and its digest;
//! - [`path`]: lexical parsing of absolute Windows drive paths (stage 1 of 6.2);
//! - [`policy`]: classification of a path for a mode (Forbidden / Dangerous / Elevated / Normal), with the reference
//!   folders as input so it is testable on every platform;
//! - [`appdata`]: the AppData exception rules (secret and no-write folder lists, broad roots), shared by both sides;
//! - [`limits`]: durations, caps and clamping;
//! - [`pairing`]: the pairing-code flow (commit, sealed key, proof);
//! - [`channel`]: the HMAC of the helper↔Forge channel, nonce and clock checks;
//! - [`text`]: sanitising text from untrusted sources (reasons, labels) before it is shown.
//!
//! Pure: no I/O, no clock reads (callers pass `now`), no randomness.

pub mod appdata;
pub mod channel;
pub mod limits;
pub mod pairing;
pub mod path;
pub mod policy;
pub mod request;
pub mod text;

pub use limits::Limits;
pub use path::{PathError, WinPath};
pub use policy::{classify, Classification, Reference, TargetFacts};
pub use request::{digest, Access, GrantRequest, GrantScope, Mode, Requester, RequesterKind, Risk};
