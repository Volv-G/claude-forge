//! The subtree walker (6.2 step 5, spike S1): applying and removing ACEs object by object, never crossing a reparse
//! point, instead of trusting system propagation. The same walker serves the scans of 6.4 and the cleanup of 7.5.

use crate::security::{Child, Desired, Kind, SecError, SecResult, Security, SetOutcome, Target};

/// What an apply or remove pass did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PassReport {
    pub changed: u64,
    /// Children with protected DACLs left alone ("N sub-folders don't inherit permissions and stay closed").
    pub protected_skipped: u64,
    pub reparse_skipped: u64,
    /// Files with several hard links left alone (AppData grants only).
    pub linked_skipped: u64,
    /// Objects that could not be changed or listed (first few messages).
    pub errors: Vec<String>,
    pub error_count: u64,
}

impl PassReport {
    fn error(&mut self, e: String) {
        self.error_count += 1;
        if self.errors.len() < 5 {
            self.errors.push(e);
        }
    }

    /// One line for the audit and the report to Forge.
    pub fn summary(&self) -> String {
        let mut s = format!("{} objects updated", self.changed);
        if self.protected_skipped > 0 {
            s += &format!(
                ", {} folders don't inherit permissions and stay closed",
                self.protected_skipped
            );
        }
        if self.reparse_skipped > 0 {
            s += &format!(", {} links not followed", self.reparse_skipped);
        }
        if self.linked_skipped > 0 {
            s += &format!(
                ", {} files with several hard links left alone",
                self.linked_skipped
            );
        }
        if self.error_count > 0 {
            s += &format!(", {} objects could not be changed", self.error_count);
        }
        s
    }
}

/// Options of [`apply_with`].
#[derive(Debug, Clone, Copy, Default)]
pub struct ApplyOpts {
    /// A child file with several hard links gets no ACE (the ACE would land on the security descriptor its other
    /// names share).
    pub skip_hard_linked: bool,
}

/// Set the grantee's ACEs on the target and everything inside it. Errors on the target itself are returned; errors
/// on children are counted (a child owned by someone else can't be changed, the rest still is).
pub fn apply(
    sec: &dyn Security,
    root: &str,
    root_id: &str,
    sid: &str,
    desired: Desired,
) -> SecResult<PassReport> {
    apply_with(sec, root, root_id, sid, desired, ApplyOpts::default())
}

/// [`apply`] with options.
pub fn apply_with(
    sec: &dyn Security,
    root: &str,
    root_id: &str,
    sid: &str,
    desired: Desired,
    opts: ApplyOpts,
) -> SecResult<PassReport> {
    let mut rep = PassReport::default();
    sec.set_grantee(root, sid, Some(desired), Target::Root { id: root_id })?;
    rep.changed += 1;
    let mut stack = match sec.list_children(root) {
        Ok(c) => c,
        // A file target has no children.
        Err(SecError::NotFound(_)) | Err(SecError::Other(_)) => vec![],
        Err(e) => {
            rep.error(format!("{root}: {e}"));
            vec![]
        }
    };
    while let Some(child) = stack.pop() {
        if child.kind == Kind::Reparse {
            rep.reparse_skipped += 1;
            continue;
        }
        if opts.skip_hard_linked
            && child.kind == Kind::File
            && sec.inspect(&child.path).is_ok_and(|i| i.hard_links > 1)
        {
            rep.linked_skipped += 1;
            continue;
        }
        match sec.set_grantee(&child.path, sid, Some(desired), Target::Child) {
            Ok(SetOutcome::Done) => {
                rep.changed += 1;
                push_children(sec, &child, &mut stack, &mut rep);
            }
            Ok(SetOutcome::SkippedProtected) => rep.protected_skipped += 1,
            Ok(SetOutcome::SkippedReparse) => rep.reparse_skipped += 1,
            Err(e) => rep.error(format!("{}: {e}", child.path)),
        }
    }
    Ok(rep)
}

/// Remove the grantee's ACEs from the target and everything inside it (protected sub-folders included: forge can
/// have made a folder protected after the grant).
pub fn remove(sec: &dyn Security, root: &str, sid: &str) -> SecResult<PassReport> {
    let mut rep = PassReport::default();
    sec.set_grantee(root, sid, None, Target::Child)
        .map(|_| rep.changed += 1)
        .or_else(|e| match e {
            // The target is gone: nothing to remove.
            SecError::NotFound(_) => Ok(()),
            e => Err(e),
        })?;
    let mut stack = match sec.list_children(root) {
        Ok(c) => c,
        Err(SecError::NotFound(_)) | Err(SecError::Other(_)) => vec![],
        Err(e) => {
            rep.error(format!("{root}: {e}"));
            vec![]
        }
    };
    while let Some(child) = stack.pop() {
        if child.kind == Kind::Reparse {
            rep.reparse_skipped += 1;
            continue;
        }
        match sec.set_grantee(&child.path, sid, None, Target::Child) {
            Ok(_) => {
                rep.changed += 1;
                push_children(sec, &child, &mut stack, &mut rep);
            }
            Err(e) => {
                rep.error(format!("{}: {e}", child.path));
                // An object we can't change may still be a folder we can walk.
                push_children(sec, &child, &mut stack, &mut rep);
            }
        }
    }
    Ok(rep)
}

fn push_children(sec: &dyn Security, c: &Child, stack: &mut Vec<Child>, rep: &mut PassReport) {
    if c.kind != Kind::Dir {
        return;
    }
    match sec.list_children(&c.path) {
        Ok(kids) => stack.extend(kids),
        Err(e) => rep.error(format!("{}: {e}", c.path)),
    }
}

/// What a scan of a subtree found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Scan {
    /// Entries seen (stops one past `limit`).
    pub entries: u64,
    pub over_limit: bool,
    pub has_git: bool,
    pub has_scripts: bool,
    /// Links (reparse points) seen and not followed.
    pub links: u64,
}

/// Count the entries below `root` and look for code the user may run later (write warnings, 6.2). Stops after
/// `limit` entries. Never crosses a reparse point.
pub fn scan(sec: &dyn Security, root: &str, limit: u64, warnings: bool) -> Scan {
    let mut s = Scan::default();
    let prefix_len = root.trim_end_matches('\\').len() + 1;
    let mut stack = sec.list_children(root).unwrap_or_default();
    while let Some(c) = stack.pop() {
        s.entries += 1;
        if s.entries > limit {
            s.over_limit = true;
            break;
        }
        if warnings && !(s.has_git && s.has_scripts) {
            let rel = c.path.get(prefix_len..).unwrap_or(&c.path);
            let (g, sc) = forge_grants::policy::write_warnings([rel]);
            s.has_git |= g;
            s.has_scripts |= sc;
        }
        if c.kind == Kind::Reparse {
            s.links += 1;
        }
        if c.kind == Kind::Dir {
            if let Ok(kids) = sec.list_children(&c.path) {
                stack.extend(kids);
            }
        }
    }
    s
}
