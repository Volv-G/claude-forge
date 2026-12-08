//! Path helpers for Windows quirks and the user's home.

use std::ffi::OsString;
use std::path::PathBuf;

/// `s` without the `\\?\` prefix Windows adds when canonicalizing.
pub fn strip_verbatim(s: &str) -> &str {
    s.strip_prefix(r"\\?\").unwrap_or(s)
}

/// `p` without the `\\?\` prefix, except for `\\?\UNC\...` paths (stripping those would
/// make them wrong).
pub fn clean_verbatim(p: PathBuf) -> PathBuf {
    match p.to_string_lossy().strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC") => PathBuf::from(rest),
        _ => p,
    }
}

/// `true` for `C:\x`, `C:/x`, `\\srv\share`, `\\?\C:\x` and `/x` (whatever the platform we run on).
pub fn is_absolute_str(s: &str) -> bool {
    let b = s.as_bytes();
    s.starts_with('/') || s.starts_with('\\') || (b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':')
}

/// The home folder of the account: `USERPROFILE`, else `HOME`.
pub fn home_dir() -> Option<OsString> {
    std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verbatim_prefixes() {
        assert_eq!(strip_verbatim(r"\\?\C:\work"), r"C:\work");
        assert_eq!(strip_verbatim(r"C:\work"), r"C:\work");
        assert_eq!(strip_verbatim(r"\\?\UNC\srv\share"), r"UNC\srv\share", "the plain strip is for callers that don't see UNC paths");
        assert_eq!(clean_verbatim(PathBuf::from(r"\\?\C:\work")), PathBuf::from(r"C:\work"));
        assert_eq!(clean_verbatim(PathBuf::from(r"\\?\UNC\srv\share")), PathBuf::from(r"\\?\UNC\srv\share"));
        assert_eq!(clean_verbatim(PathBuf::from("/tmp/x")), PathBuf::from("/tmp/x"));
    }

    #[test]
    fn the_home_dir_is_some_where_tests_run() {
        assert!(home_dir().is_some());
    }
}
