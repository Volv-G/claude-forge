//! Cleanup after a write grant (design 7.5): what Forge created during the grant must not stay a foothold.
//!
//! Walks the target (never crossing a reparse point) and, for every object owned by the grantee: deletes reparse
//! points it created; takes ordinary objects over (owner to the user, DACL back to inherited); deletes files and
//! empty folders that lock the user out after the user confirmed; lists non-empty locked folders with the elevated
//! commands (and offers the quarantine rename). Hard-linked files are reported and left alone.

use crate::security::{Child, Kind, SecError, Security};

/// The questions cleanup asks the user. `None` (no UI: the helper is exiting) means nothing is asked and nothing
/// that needs a confirmation is done.
pub trait CleanupUi {
    /// "Forge created N files you can't open: delete them?"
    fn confirm_delete(&self, grant_id: &str, items: &[String]) -> bool;
    /// Rename a locked non-empty folder to `<name>.forge-quarantine-<id>`?
    fn offer_quarantine(&self, grant_id: &str, path: &str) -> bool;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Incomplete {
    /// Where the folder is now (after a quarantine rename) or was.
    pub path: String,
    pub quarantined: bool,
    /// The commands an administrator runs.
    pub commands: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CleanupReport {
    pub taken_over: u64,
    pub reparse_deleted: u64,
    pub deleted: Vec<String>,
    /// Files with more than one hard link: shared with another name, left unchanged.
    pub hardlinks_skipped: Vec<String>,
    pub incomplete: Vec<Incomplete>,
    pub errors: Vec<String>,
    /// Locked-out items that need the user's confirmation, found while no UI was available (the helper is exiting): the
    /// cleanup stays pending and is resumed at the next start.
    pub unconfirmed: Vec<String>,
}

impl CleanupReport {
    pub fn complete(&self) -> bool {
        self.incomplete.is_empty() && self.unconfirmed.is_empty()
    }

    pub fn summary(&self) -> String {
        let mut s = format!(
            "{} objects handed over, {} links removed, {} deleted",
            self.taken_over,
            self.reparse_deleted,
            self.deleted.len()
        );
        if !self.hardlinks_skipped.is_empty() {
            s += &format!(
                ", {} hard-linked files left unchanged",
                self.hardlinks_skipped.len()
            );
        }
        if !self.incomplete.is_empty() {
            s += &format!(", {} folders need an administrator", self.incomplete.len());
        }
        if !self.errors.is_empty() {
            s += &format!(", {} errors", self.errors.len());
        }
        s
    }
}

/// The commands an administrator runs for a folder that locks the user out.
pub fn admin_commands(path: &str, is_dir: bool) -> Vec<String> {
    if is_dir {
        vec![
            format!("takeown /f \"{path}\" /r /d y"),
            format!("icacls \"{path}\" /reset /t /c"),
        ]
    } else {
        vec![
            format!("takeown /f \"{path}\""),
            format!("icacls \"{path}\" /reset"),
        ]
    }
}

pub fn quarantine_name(path: &str, grant_id: &str) -> String {
    let name = path
        .trim_end_matches('\\')
        .rsplit('\\')
        .next()
        .unwrap_or("folder");
    format!("{name}.forge-quarantine-{grant_id}")
}

/// Run the cleanup of `root` for the grant `grant_id`.
pub fn run(
    sec: &dyn Security,
    root: &str,
    grantee: &str,
    user: &str,
    grant_id: &str,
    ui: Option<&dyn CleanupUi>,
) -> CleanupReport {
    let mut rep = CleanupReport::default();

    // Pre-order list of everything below the root that we can reach; processing in reverse puts children first.
    let mut order: Vec<Child> = vec![];
    let mut stack = match sec.list_children(root) {
        Ok(c) => c,
        Err(SecError::AccessDenied(_)) => vec![],
        Err(_) => vec![],
    };
    while let Some(c) = stack.pop() {
        if c.kind == Kind::Dir {
            match sec.list_children(&c.path) {
                Ok(kids) => stack.extend(kids),
                // A folder we can't list: handled by its owner below.
                Err(SecError::AccessDenied(_)) => {}
                Err(e) => rep.errors.push(format!("{}: {e}", c.path)),
            }
        }
        order.push(c);
    }

    let mut deletable: Vec<(String, bool)> = vec![];
    for c in order.iter().rev() {
        let info = match sec.inspect(&c.path) {
            Ok(i) => i,
            Err(e) => {
                rep.errors.push(format!("{}: {e}", c.path));
                continue;
            }
        };
        if info.owner != grantee {
            continue;
        }
        match c.kind {
            Kind::Reparse => match sec.delete_reparse(&c.path) {
                Ok(()) => rep.reparse_deleted += 1,
                Err(e) => rep.errors.push(format!("{}: {e}", c.path)),
            },
            Kind::File | Kind::Dir => {
                if c.kind == Kind::File && info.hard_links > 1 {
                    rep.hardlinks_skipped.push(c.path.clone());
                    continue;
                }
                match sec.take_over(&c.path, user) {
                    Ok(()) => rep.taken_over += 1,
                    // The user can't take it over: it locks the user out (case 3).
                    Err(SecError::AccessDenied(_)) => {
                        deletable.push((c.path.clone(), c.kind == Kind::Dir))
                    }
                    Err(e) => rep.errors.push(format!("{}: {e}", c.path)),
                }
            }
        }
    }
    // The target itself, if forge owns it (it normally doesn't).
    if let Ok(info) = sec.inspect(root) {
        if info.owner == grantee && sec.take_over(root, user).is_ok() {
            rep.taken_over += 1;
        }
    }

    // Case 3: locked-out files and folders, deleted after the user confirms. A folder the user can't list may be
    // empty or not; deleting a non-empty one fails harmlessly and it goes the quarantine way below.
    let mut locked: Vec<String> = vec![];
    if !deletable.is_empty() {
        let names: Vec<String> = deletable
            .iter()
            .map(|(p, d)| {
                if *d {
                    format!("{p}\\ (folder)")
                } else {
                    p.clone()
                }
            })
            .collect();
        if ui.is_none() {
            rep.unconfirmed = names;
            return rep;
        }
        let confirmed = ui.is_some_and(|u| u.confirm_delete(grant_id, &names));
        for (path, is_dir) in deletable {
            if confirmed {
                match sec.delete_entry(&path) {
                    Ok(()) => {
                        rep.deleted.push(path);
                        continue;
                    }
                    Err(e) => rep.errors.push(format!("{path}: {e}")),
                }
            }
            if is_dir {
                locked.push(path);
            } else {
                rep.incomplete.push(Incomplete {
                    commands: admin_commands(&path, false),
                    path,
                    quarantined: false,
                });
            }
        }
    }

    // Folders only an administrator can remove: the quarantine rename contains them. Locked folders nested in a
    // locked folder are not reachable: only the outermost one is listed.
    let lowered: Vec<String> = locked.iter().map(|p| p.to_lowercase()).collect();
    for path in &locked {
        let lp = path.to_lowercase();
        if lowered
            .iter()
            .any(|o| *o != lp && lp.starts_with(&format!("{o}\\")))
        {
            continue;
        }
        let mut inc = Incomplete {
            path: path.clone(),
            quarantined: false,
            commands: vec![],
        };
        if ui.is_some_and(|u| u.offer_quarantine(grant_id, path)) {
            match sec.rename(path, &quarantine_name(path, grant_id)) {
                Ok(new_path) => {
                    inc.path = new_path;
                    inc.quarantined = true;
                }
                Err(e) => rep.errors.push(format!("{path}: quarantine: {e}")),
            }
        }
        inc.commands = admin_commands(&inc.path, true);
        rep.incomplete.push(inc);
    }
    rep
}
