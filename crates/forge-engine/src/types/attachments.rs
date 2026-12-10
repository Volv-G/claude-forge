//! File attachments: the per-project limits and type lists (`Project.attachments`), and the
//! reference a chat message or an answer carries (`ChatFile`). The store and the type policy
//! are in `crate::attachments` (docs/design/file-attachments.md).

use serde::{Deserialize, Serialize};

/// What kind of file an attachment is, from its extension and its content.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileKind {
    /// UTF-8 or UTF-16 text (documents, data, source code).
    Text,
    Pdf,
    /// docx, xlsx, pptx and the OpenDocument formats (zip containers).
    Office,
    /// A zip archive: stored as is, never extracted by Forge.
    Zip,
    Image,
    /// An extension only the project allows: no content check.
    Other,
}

/// A file attached to a chat message or an answer: a snapshot of the stored attachment, so a
/// deleted one still renders (as deleted). The message text refers to it as `[file-1]`, ....
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatFile {
    /// `file-<n>`.
    pub label: String,
    /// The attachment id (a uuid); the only part a client chooses.
    pub id: String,
    /// The original file name (filled in from the store, not from the client).
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub media_type: String,
}

/// `file-<n>` with n >= 1.
pub fn valid_file_label(label: &str) -> bool {
    label.strip_prefix("file-").is_some_and(|n| !n.is_empty() && n.len() <= 4 && n.bytes().all(|b| b.is_ascii_digit()) && !n.starts_with('0'))
}

pub const DEFAULT_MAX_FILE_MB: u32 = 25;
pub const DEFAULT_MAX_MESSAGE_MB: u32 = 50;
pub const DEFAULT_MAX_FILES_PER_MESSAGE: u32 = 10;
pub const DEFAULT_MAX_PROJECT_MB: u32 = 1024;
pub const DEFAULT_MAX_FILES_PER_PAGE: u32 = 50;
pub const DEFAULT_MAX_PAGE_MB: u32 = 200;
/// The server's upload ceiling: no project can allow a larger file.
pub const MAX_FILE_MB_CEILING: u32 = 100;
/// At most this many extensions in each of `allow` and `deny`.
pub const MAX_TYPE_LIST: usize = 100;

const MB: u64 = 1024 * 1024;

/// A project's attachment limits and type lists. The overseer uses the defaults.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AttachmentSettings {
    /// Largest single file, in MB (1..=100).
    pub max_file_mb: u32,
    /// All files of one message or answer together, in MB (1..=500).
    pub max_message_mb: u32,
    /// Files per message or answer (1..=50; images have their own limit).
    pub max_files_per_message: u32,
    /// All stored attachments of the project, in MB (1..=100000).
    pub max_project_mb: u32,
    /// Files one interactive page may hold (1..=500).
    pub max_files_per_page: u32,
    /// All files of one interactive page together, in MB (1..=5000).
    pub max_page_mb: u32,
    /// Extensions (lowercase, without the dot) accepted on top of the built-in list; this can
    /// override the built-in deny list (`ps1`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub allow: Vec<String>,
    /// Extensions refused even if built in or allowed.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub deny: Vec<String>,
}

impl Default for AttachmentSettings {
    fn default() -> Self {
        AttachmentSettings {
            max_file_mb: DEFAULT_MAX_FILE_MB,
            max_message_mb: DEFAULT_MAX_MESSAGE_MB,
            max_files_per_message: DEFAULT_MAX_FILES_PER_MESSAGE,
            max_project_mb: DEFAULT_MAX_PROJECT_MB,
            max_files_per_page: DEFAULT_MAX_FILES_PER_PAGE,
            max_page_mb: DEFAULT_MAX_PAGE_MB,
            allow: vec![],
            deny: vec![],
        }
    }
}

impl AttachmentSettings {
    pub fn is_default(&self) -> bool {
        *self == AttachmentSettings::default()
    }
    pub fn max_file_bytes(&self) -> u64 {
        self.max_file_mb as u64 * MB
    }
    pub fn max_message_bytes(&self) -> u64 {
        self.max_message_mb as u64 * MB
    }
    pub fn max_project_bytes(&self) -> u64 {
        self.max_project_mb as u64 * MB
    }
    pub fn max_page_bytes(&self) -> u64 {
        self.max_page_mb as u64 * MB
    }

    /// Apply a patch, checking the bounds and normalising the extension lists.
    pub fn patched(&self, p: &AttachmentSettingsPatch) -> Result<AttachmentSettings, String> {
        let mut s = self.clone();
        let bounded =
            |name: &str, v: u32, max: u32| if (1..=max).contains(&v) { Ok(v) } else { Err(format!("attachments.{name} must be between 1 and {max}")) };
        if let Some(v) = p.max_file_mb {
            s.max_file_mb = bounded("max_file_mb", v, MAX_FILE_MB_CEILING)?;
        }
        if let Some(v) = p.max_message_mb {
            s.max_message_mb = bounded("max_message_mb", v, 500)?;
        }
        if let Some(v) = p.max_files_per_message {
            s.max_files_per_message = bounded("max_files_per_message", v, 50)?;
        }
        if let Some(v) = p.max_project_mb {
            s.max_project_mb = bounded("max_project_mb", v, 100_000)?;
        }
        if let Some(v) = p.max_files_per_page {
            s.max_files_per_page = bounded("max_files_per_page", v, 500)?;
        }
        if let Some(v) = p.max_page_mb {
            s.max_page_mb = bounded("max_page_mb", v, 5000)?;
        }
        if let Some(v) = &p.allow {
            s.allow = normalize_extensions("allow", v)?;
        }
        if let Some(v) = &p.deny {
            s.deny = normalize_extensions("deny", v)?;
        }
        Ok(s)
    }
}

/// A change to [`AttachmentSettings`]: only the given fields change.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct AttachmentSettingsPatch {
    pub max_file_mb: Option<u32>,
    pub max_message_mb: Option<u32>,
    pub max_files_per_message: Option<u32>,
    pub max_project_mb: Option<u32>,
    pub max_files_per_page: Option<u32>,
    pub max_page_mb: Option<u32>,
    pub allow: Option<Vec<String>>,
    pub deny: Option<Vec<String>>,
}

/// Lowercase, without a leading dot, letters and digits only (max 16), deduplicated.
pub fn normalize_extensions(list: &str, v: &[String]) -> Result<Vec<String>, String> {
    if v.len() > MAX_TYPE_LIST {
        return Err(format!("attachments.{list} takes at most {MAX_TYPE_LIST} extensions"));
    }
    let mut out: Vec<String> = Vec::new();
    for e in v {
        let e = e.trim().trim_start_matches('.').to_ascii_lowercase();
        if e.is_empty() || e.len() > 16 || !e.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return Err(format!("attachments.{list}: `{e}` is not a file extension (letters and digits, without the dot)"));
        }
        if !out.contains(&e) {
            out.push(e);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_bounds_and_lists() {
        let d = AttachmentSettings::default();
        assert!(d.is_default());
        assert_eq!(serde_json::to_string(&d).unwrap(), r#"{"max_file_mb":25,"max_message_mb":50,"max_files_per_message":10,"max_project_mb":1024,"max_files_per_page":50,"max_page_mb":200}"#);
        let p = |j: &str| serde_json::from_str::<AttachmentSettingsPatch>(j).unwrap();
        for bad in [
            r#"{"max_file_mb":0}"#,
            r#"{"max_file_mb":101}"#,
            r#"{"max_message_mb":501}"#,
            r#"{"max_files_per_message":51}"#,
            r#"{"max_project_mb":100001}"#,
            r#"{"max_files_per_page":0}"#,
            r#"{"max_files_per_page":501}"#,
            r#"{"max_page_mb":5001}"#,
            r#"{"allow":["a.b"]}"#,
            r#"{"deny":[""]}"#,
        ] {
            assert!(d.patched(&p(bad)).is_err(), "{bad}");
        }
        let s = d.patched(&p(r#"{"max_file_mb":100,"allow":[".PS1","ps1"],"deny":["Zip"]}"#)).unwrap();
        assert_eq!((s.max_file_mb, s.allow.clone(), s.deny.clone()), (100, vec!["ps1".to_string()], vec!["zip".to_string()]));
        assert_eq!(s.max_file_bytes(), 100 * 1024 * 1024);
        let many: Vec<String> = (0..101).map(|i| format!("e{i}")).collect();
        assert!(normalize_extensions("allow", &many).is_err());
        // An old project without the setting loads the defaults.
        let old: AttachmentSettings = serde_json::from_str("{}").unwrap();
        assert!(old.is_default());
    }

    #[test]
    fn file_labels() {
        assert!(valid_file_label("file-1") && valid_file_label("file-20"));
        for bad in ["file-0", "file-", "file-01", "image-1", "file-1a", "file-12345"] {
            assert!(!valid_file_label(bad), "{bad}");
        }
    }
}
