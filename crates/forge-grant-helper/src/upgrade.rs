//! Install or upgrade by starting a downloaded binary without arguments (double-click in Downloads): what to ask the
//! user, and the small pure pieces around it (version parsing, the helper's PID file, the tray's update text). The
//! Windows parts (the dialog, stopping the running helper, restarting it) are in `app.rs` and `win/`.
//!
//! The tamper protection is not touched: a helper started through the `Run` entry (`... run`) from any other path still
//! refuses to run. Only the no-argument start of a binary outside the installed location gets this dialog, and only an
//! explicit "yes" changes anything.

use std::cmp::Ordering;
use std::path::{Path, PathBuf};

/// The file in the helper's own (user-only) folder that holds the PID of the running helper.
pub const PID_FILE: &str = "helper.pid";

/// A parsed `major.minor.patch[-pre]` version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    pub nums: [u64; 3],
    pub pre: Option<String>,
}

impl Version {
    pub fn parse(s: &str) -> Option<Version> {
        let s = s.trim().trim_start_matches('v');
        let (core, pre) = match s.split_once('-') {
            Some((c, p)) if !p.is_empty() => (c, Some(p.to_string())),
            Some(_) => return None,
            None => (s, None),
        };
        let mut it = core.split('.');
        let mut nums = [0u64; 3];
        for n in &mut nums {
            *n = it.next()?.parse().ok()?;
        }
        if it.next().is_some() {
            return None;
        }
        Some(Version { nums, pre })
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        self.nums
            .cmp(&other.nums)
            .then_with(|| match (&self.pre, &other.pre) {
                (None, None) => Ordering::Equal,
                // A release is newer than its pre-release.
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => a.cmp(b),
            })
    }
}

/// The version in the output of `forge-grant-helper --version` (`forge-grant-helper 0.1.2`).
pub fn parse_version_text(text: &str) -> Option<String> {
    let v = text.trim().strip_prefix("forge-grant-helper")?.trim();
    Version::parse(v).map(|_| v.to_string())
}

/// What a no-argument start of a binary outside the installed location offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Plan {
    /// No helper is installed: offer the install.
    Install,
    /// The installed helper has this very version: nothing to do (a reinstall is not offered).
    Same {
        version: String,
    },
    Upgrade {
        old: String,
        new: String,
    },
    /// The installed helper is newer than this binary.
    Downgrade {
        old: String,
        new: String,
    },
    /// A helper is installed but its version can't be read: offer to replace it, with a warning.
    Replace {
        new: String,
    },
}

/// Decide from the installed version (`None`: nothing installed; an unreadable version is `Some("")`) and this binary's.
pub fn plan(installed: Option<&str>, this: &str) -> Plan {
    let Some(old) = installed else {
        return Plan::Install;
    };
    let (Some(o), Some(n)) = (Version::parse(old), Version::parse(this)) else {
        return Plan::Replace {
            new: this.to_string(),
        };
    };
    match o.cmp(&n) {
        Ordering::Equal => Plan::Same {
            version: this.to_string(),
        },
        Ordering::Less => Plan::Upgrade {
            old: old.trim().to_string(),
            new: this.to_string(),
        },
        Ordering::Greater => Plan::Downgrade {
            old: old.trim().to_string(),
            new: this.to_string(),
        },
    }
}

/// What the dialog says. `confirm` is false when the box only informs (nothing to change).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    pub title: String,
    pub text: String,
    pub confirm: bool,
    /// The action needs the warning icon and a default of "cancel".
    pub warn: bool,
}

pub fn offer(p: &Plan) -> Offer {
    let title = "Claude Forge grant helper".to_string();
    match p {
        Plan::Install => Offer {
            title,
            text: format!(
                "Install the Claude Forge grant helper {}?\n\nIt is copied to your user profile and starts with Windows. You will be asked for the pairing key that Forge shows once (Access grants).\n\nOK installs it, Cancel changes nothing.",
                env!("CARGO_PKG_VERSION")
            ),
            confirm: true,
            warn: false,
        },
        Plan::Same { version } => Offer {
            title,
            text: format!("The installed grant helper is already {version}. Nothing to do."),
            confirm: false,
            warn: false,
        },
        Plan::Upgrade { old, new } => Offer {
            title,
            text: format!(
                "Upgrade the installed grant helper {old} to {new}?\n\nThe running helper is stopped (it removes all access it granted), the program is replaced, your configuration and pairing are kept, and the helper starts again.\n\nOK upgrades, Cancel changes nothing."
            ),
            confirm: true,
            warn: false,
        },
        Plan::Downgrade { old, new } => Offer {
            title,
            text: format!(
                "Warning: the installed grant helper {old} is NEWER than this file ({new}).\n\nDowngrade the installed helper to {new}? An older version may lack fixes. Your configuration and pairing are kept.\n\nOK downgrades, Cancel changes nothing."
            ),
            confirm: true,
            warn: true,
        },
        Plan::Replace { new } => Offer {
            title,
            text: format!(
                "Warning: a grant helper is installed but its version can't be read.\n\nReplace it with {new}? Your configuration and pairing are kept.\n\nOK replaces it, Cancel changes nothing."
            ),
            confirm: true,
            warn: true,
        },
    }
}

/// The text of the tray's "Check for updates" entry.
pub fn updates_text(version: &str, repository: &str) -> String {
    let releases = format!("{}/releases", repository.trim_end_matches('/'));
    format!(
        "Installed grant helper version: {version}\n\nThe helper does not contact the internet itself. Newer versions are at\n{releases}\n\nDownload forge-grant-helper-<version>.exe from the newest release, check it (SHA256SUMS, see the Forge page \"Connect the grant helper\") and double-click it: it offers the upgrade."
    )
}

/// The PID in the PID file, if it holds one.
pub fn parse_pid(text: &str) -> Option<u32> {
    text.trim().parse().ok().filter(|p| *p != 0)
}

pub fn pid_path(helper_dir: &Path) -> PathBuf {
    helper_dir.join(PID_FILE)
}

/// Copy `src` over the installed binary (the running helper must be stopped first), keeping config and pairing.
/// Returns an error text when the copy fails; the old binary is restored from a side copy then.
pub fn replace_binary(src: &Path, installed: &Path) -> Result<(), String> {
    let mut backup = installed.with_extension("exe.bak");
    let had = installed.exists();
    if had {
        // A leftover side copy (of an earlier failed upgrade) goes first; if it is locked, use another name.
        let _ = std::fs::remove_file(&backup);
        if backup.exists() {
            backup = installed.with_extension(format!("exe.{}.bak", std::process::id()));
        }
        std::fs::rename(installed, &backup).map_err(|e| format!("{}: {e}", installed.display()))?;
    } else if let Some(dir) = installed.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    match std::fs::copy(src, installed) {
        Ok(_) => {
            let _ = std::fs::remove_file(&backup);
            Ok(())
        }
        Err(e) => {
            if had {
                let _ = std::fs::remove_file(installed);
                let _ = std::fs::rename(&backup, installed);
            }
            Err(format!("can't write {}: {e}", installed.display()))
        }
    }
}
