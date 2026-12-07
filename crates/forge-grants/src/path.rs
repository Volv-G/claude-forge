//! Stage 1 of the path policy (design 6.2): lexical parsing of an absolute Windows drive path. Both Forge and the
//! helper run it; the helper runs it again on the canonical path it resolved through an opened handle.

use crate::text::{is_control_char, is_format_char, PATH_MAX};
use std::fmt;

/// Why a path is refused lexically. The message is shown to the agent (and in the audit).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathError {
    Empty,
    TooLong,
    NotAbsolute,
    Unc,
    Device,
    EmptyComponent,
    DotComponent,
    TrailingDotOrSpace(String),
    Stream,
    Wildcard(char),
    Control,
    Format,
}

impl fmt::Display for PathError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PathError::Empty => write!(f, "the path is empty"),
            PathError::TooLong => write!(f, "the path is longer than {PATH_MAX} characters"),
            PathError::NotAbsolute => write!(
                f,
                "the path must be an absolute drive path such as C:\\folder\\sub"
            ),
            PathError::Unc => write!(f, "network (UNC) paths are not allowed"),
            PathError::Device => write!(
                f,
                "device, verbatim (\\\\?\\, \\\\.\\, \\??\\) and GLOBALROOT paths are not allowed"
            ),
            PathError::EmptyComponent => {
                write!(f, "the path has an empty component (`\\\\` inside it)")
            }
            PathError::DotComponent => write!(
                f,
                "`.` and `..` components are not allowed: give the full path"
            ),
            PathError::TrailingDotOrSpace(c) => write!(
                f,
                "the component `{c}` ends in a dot or a space (Windows would strip it)"
            ),
            PathError::Stream => write!(
                f,
                "alternate data streams (`:` after the drive) are not allowed"
            ),
            PathError::Wildcard(c) => write!(f, "the character `{c}` is not allowed in a path"),
            PathError::Control => write!(f, "control characters are not allowed in a path"),
            PathError::Format => write!(
                f,
                "invisible or bidirectional format characters are not allowed in a path"
            ),
        }
    }
}

impl std::error::Error for PathError {}

/// A lexically valid absolute drive path: `X:\a\b`. The drive letter is upper case; components keep their case.
/// Comparisons ([`WinPath::same`], [`WinPath::starts_with`]) are case-insensitive and component-wise.
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct WinPath {
    drive: char,
    comps: Vec<String>,
}

impl WinPath {
    /// Parse and check a path (forward slashes are accepted and turned into backslashes; one trailing separator is
    /// ignored).
    pub fn parse(input: &str) -> Result<WinPath, PathError> {
        if input.is_empty() {
            return Err(PathError::Empty);
        }
        if input.chars().count() > PATH_MAX {
            return Err(PathError::TooLong);
        }
        let s = input.replace('/', "\\");
        if s.chars().any(is_format_char) {
            return Err(PathError::Format);
        }
        if s.chars().any(is_control_char) {
            return Err(PathError::Control);
        }
        if s.to_ascii_uppercase().contains("GLOBALROOT")
            || s.starts_with("\\??\\")
            || s.starts_with("\\\\?\\")
            || s.starts_with("\\\\.\\")
        {
            return Err(PathError::Device);
        }
        if s.starts_with("\\\\") {
            return Err(PathError::Unc);
        }
        let b = s.as_bytes();
        if b.len() < 3 || !b[0].is_ascii_alphabetic() || b[1] != b':' || b[2] != b'\\' {
            return Err(PathError::NotAbsolute);
        }
        let drive = (b[0] as char).to_ascii_uppercase();
        let mut rest = &s[3..];
        if let Some(r) = rest.strip_suffix('\\') {
            rest = r;
        }
        let mut comps = Vec::new();
        if !rest.is_empty() {
            for c in rest.split('\\') {
                if c.is_empty() {
                    return Err(PathError::EmptyComponent);
                }
                if c == "." || c == ".." {
                    return Err(PathError::DotComponent);
                }
                if c.ends_with('.') || c.ends_with(' ') {
                    return Err(PathError::TrailingDotOrSpace(c.to_string()));
                }
                if c.contains(':') {
                    return Err(PathError::Stream);
                }
                if let Some(w) = c
                    .chars()
                    .find(|ch| matches!(ch, '*' | '?' | '"' | '<' | '>' | '|'))
                {
                    return Err(PathError::Wildcard(w));
                }
                comps.push(c.to_string());
            }
        }
        Ok(WinPath { drive, comps })
    }

    /// The drive letter (upper case).
    pub fn drive(&self) -> char {
        self.drive
    }

    /// The components below the drive root.
    pub fn components(&self) -> &[String] {
        &self.comps
    }

    /// Is this a drive root (`X:\`)?
    pub fn is_drive_root(&self) -> bool {
        self.comps.is_empty()
    }

    /// The last component, if any.
    pub fn file_name(&self) -> Option<&str> {
        self.comps.last().map(String::as_str)
    }

    /// The parent folder (`None` for a drive root).
    pub fn parent(&self) -> Option<WinPath> {
        let mut comps = self.comps.clone();
        comps.pop()?;
        Some(WinPath {
            drive: self.drive,
            comps,
        })
    }

    /// This path with one more component. The component is not checked; use it for reference folders built from
    /// known names, not for input.
    pub fn join(&self, comp: &str) -> WinPath {
        let mut comps = self.comps.clone();
        comps.extend(
            comp.split(['\\', '/'])
                .filter(|c| !c.is_empty())
                .map(String::from),
        );
        WinPath {
            drive: self.drive,
            comps,
        }
    }

    /// The same path, case-insensitively.
    pub fn same(&self, other: &WinPath) -> bool {
        self.drive == other.drive
            && self.comps.len() == other.comps.len()
            && self
                .comps
                .iter()
                .zip(&other.comps)
                .all(|(a, b)| eq_ci(a, b))
    }

    /// Is `other` this path or a folder above it?
    pub fn starts_with(&self, other: &WinPath) -> bool {
        self.drive == other.drive
            && self.comps.len() >= other.comps.len()
            && self
                .comps
                .iter()
                .zip(&other.comps)
                .all(|(a, b)| eq_ci(a, b))
    }

    /// Is this path strictly inside `other`?
    pub fn is_inside(&self, other: &WinPath) -> bool {
        self.comps.len() > other.comps.len() && self.starts_with(other)
    }

    /// The components below `base`, if this path is `base` or inside it.
    pub fn relative_to(&self, base: &WinPath) -> Option<&[String]> {
        self.starts_with(base)
            .then(|| &self.comps[base.comps.len()..])
    }

    /// Does a component look like an 8.3 short name (`PROGRA~1`)? Only the helper can resolve it.
    pub fn has_short_name(&self) -> bool {
        self.comps.iter().any(|c| {
            let stem = c.split('.').next().unwrap_or("");
            stem.len() <= 8
                && stem.find('~').is_some_and(|i| {
                    stem[i + 1..]
                        .chars()
                        .next()
                        .is_some_and(|d| d.is_ascii_digit())
                })
        })
    }

    /// Do any characters fall outside printable ASCII (shown highlighted by the helper's dialog)?
    pub fn has_non_ascii(&self) -> bool {
        self.comps.iter().any(|c| !c.is_ascii())
    }
}

impl fmt::Display for WinPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:\\{}", self.drive, self.comps.join("\\"))
    }
}

/// Case-insensitive comparison of two path components.
pub(crate) fn eq_ci(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.eq_ignore_ascii_case(b) || a.to_lowercase() == b.to_lowercase()
}

impl TryFrom<String> for WinPath {
    type Error = PathError;
    fn try_from(s: String) -> Result<WinPath, PathError> {
        WinPath::parse(&s)
    }
}

impl From<WinPath> for String {
    fn from(p: WinPath) -> String {
        p.to_string()
    }
}
