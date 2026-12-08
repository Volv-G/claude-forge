//! Everything that touches files and ACLs, behind one trait. The real implementation is `win::WinSecurity`
//! (Windows only, exercised by the ignored suites); [`crate::fake::FakeSecurity`] simulates owners, DACLs, junctions and
//! protected folders in memory, so every branch of the apply, revoke and cleanup logic runs in the default suite.

use forge_grants::policy::UserFolders;
use forge_grants::WinPath;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SecError {
    NotFound(String),
    /// The caller may not do this (no `WRITE_DAC`, no `WRITE_OWNER`, can't list a folder).
    AccessDenied(String),
    /// The target is refused (network, FAT, not a local fixed volume).
    Refused(String),
    Other(String),
}

impl std::fmt::Display for SecError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SecError::NotFound(m) => write!(f, "not found: {m}"),
            SecError::AccessDenied(m) => write!(f, "access denied: {m}"),
            SecError::Refused(m) => write!(f, "refused: {m}"),
            SecError::Other(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for SecError {}

pub type SecResult<T> = Result<T, SecError>;

/// A target after canonicalisation (6.2 stage 2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    /// The real long path (a junction, symlink, 8.3 name or `subst` drive is resolved).
    pub canonical: String,
    pub is_dir: bool,
    /// An opaque identity of the object (volume serial and file index): applying checks that the object it opens is
    /// the one that was checked (6.2 step 4).
    pub id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    File,
    Dir,
    /// A junction, symlink or other reparse point: listed, never followed.
    Reparse,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Child {
    pub path: String,
    pub kind: Kind,
}

/// What the cleanup and the lockout watch need to know about one object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Info {
    pub kind: Kind,
    /// Owner SID.
    pub owner: String,
    /// The DACL does not inherit from the parent.
    pub dacl_protected: bool,
    pub hard_links: u32,
    /// The user has access through the DACL.
    pub user_access: bool,
    /// The grantee has an ACE in the DACL (explicit or inherited).
    pub grantee_ace: bool,
}

/// The ACEs the grantee should have on an object: `Read` (RX) always, `Write` adds Modify (no `WRITE_DAC`, no
/// `WRITE_OWNER`) and the `OWNER RIGHTS` ACE (6.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Desired {
    pub write: bool,
}

/// Which object `set_grantee` works on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target<'a> {
    /// The granted target itself: its identity must equal `id` (taken when it was resolved).
    Root { id: &'a str },
    /// An object inside the target: found by listing, opened without following a reparse point, protected DACLs
    /// are left alone when adding.
    Child,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetOutcome {
    Done,
    /// A child with a protected DACL: it keeps its ACL (7.3).
    SkippedProtected,
    /// A reparse point: never changed.
    SkippedReparse,
}

/// What the policy needs besides the helper's own config.
#[derive(Debug, Clone)]
pub struct RefBase {
    /// `C:\Users` (where the profiles are).
    pub profiles_dirs: Vec<WinPath>,
    /// The interactive user's known folders and OneDrive roots.
    pub user: UserFolders,
    /// `%WINDIR%`, `Program Files`, `Program Files (x86)`, `ProgramData`.
    pub system_dirs: Vec<WinPath>,
}

pub trait Security: Send + Sync {
    /// The SID of the interactive user (the helper's own).
    fn user_sid(&self) -> String;

    /// Open the target, follow junctions, symlinks, 8.3 names and `subst` drives, read the final path and refuse
    /// network, FAT and other volumes without persistent ACLs. The target must exist.
    fn resolve(&self, requested: &str) -> SecResult<Resolved>;

    /// The reference folders (known folders, OneDrive roots, system folders).
    fn reference_base(&self) -> SecResult<RefBase>;

    fn inspect(&self, path: &str) -> SecResult<Info>;

    /// The entries of a folder (never follows a reparse point: asked for one it fails).
    fn list_children(&self, dir: &str) -> SecResult<Vec<Child>>;

    /// Does the grantee have an *explicit* ACE on this object (an old permanent grant)?
    fn explicit_grantee_ace(&self, path: &str, sid: &str) -> SecResult<bool>;

    /// Make the object's ACEs for `sid` equal `desired`: remove every allow ACE of the grantee (explicit or
    /// inherited) and the `OWNER RIGHTS` ACE this helper added, then add the desired explicit ones (folders:
    /// inherited by files and sub-folders). `None` removes. No other ACE, no owner and no inheritance flag changes.
    fn set_grantee(
        &self,
        path: &str,
        sid: &str,
        desired: Option<Desired>,
        target: Target<'_>,
    ) -> SecResult<SetOutcome>;

    /// Cleanup case 2: owner to `user_sid`, explicit ACEs removed, DACL back to inherited only. Fails with
    /// `AccessDenied` when the user can't take the object over.
    fn take_over(&self, path: &str, user_sid: &str) -> SecResult<()>;

    /// Delete a reparse point itself, never its target.
    fn delete_reparse(&self, path: &str) -> SecResult<()>;

    /// Delete a file or an empty folder through the parent's `FILE_DELETE_CHILD` right.
    fn delete_entry(&self, path: &str) -> SecResult<()>;

    /// Rename a folder to `new_name` in the same parent; returns the new path.
    fn rename(&self, path: &str, new_name: &str) -> SecResult<String>;
}
