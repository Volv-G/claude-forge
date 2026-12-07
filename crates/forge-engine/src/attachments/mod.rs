//! File attachments of chat messages and answers (docs/design/file-attachments.md): one folder
//! per scope under the data dir, never in a repository or workspace:
//! `<data>/projects/<id>/attachments/` for a project, `<data>/overseer/attachments/` for the
//! overseer. Each file is `<folder>/<uuid>/<safe name>`, read-only; the metadata is in
//! `<folder>/index.json`. A leaf store: it imports only `types` and `util`.
//!
//! Privacy: files can be personal (a CV). Nothing here logs contents or original names.

pub mod policy;
pub mod render;
#[cfg(test)]
mod tests;

pub use crate::types::attachments::{valid_file_label, AttachmentSettings, AttachmentSettingsPatch, ChatFile, FileKind};
pub use policy::Refusal;

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// The overseer's scope (the same name as the overseer's questions scope).
pub const OVERSEER_SCOPE: &str = "_overseer";
/// Uploads never sent with a message or answer are deleted after this long.
pub const UNSENT_TTL_HOURS: i64 = 24;
const INDEX: &str = "index.json";

/// A stored attachment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attachment {
    /// A hyphenated uuid: the only key a client ever sends.
    pub id: String,
    /// The original name as uploaded (control and bidi characters removed, max 255 chars).
    pub name: String,
    /// The sanitised file name inside `<uuid>/`.
    pub stored: String,
    pub size: u64,
    /// From the extension and the sniffed kind, never from the client.
    pub media_type: String,
    pub kind: FileKind,
    pub uploaded_by: String,
    pub uploaded_at: DateTime<Utc>,
    /// Set when a message or answer referring to it was accepted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sent_at: Option<DateTime<Utc>>,
}

#[derive(Debug)]
pub enum AttachmentError {
    /// Refused by the type policy or a limit (the message is for the user).
    Refused(Refusal),
    NotFound,
    /// A bad request (scope without a folder, bad id or label).
    Invalid(String),
    Io(std::io::Error),
}

impl std::fmt::Display for AttachmentError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AttachmentError::Refused(r) => write!(f, "{r}"),
            AttachmentError::NotFound => write!(f, "attachment not found (it may have been deleted)"),
            AttachmentError::Invalid(m) => write!(f, "{m}"),
            AttachmentError::Io(e) => write!(f, "attachment storage failed: {e}"),
        }
    }
}

impl std::error::Error for AttachmentError {}

impl From<std::io::Error> for AttachmentError {
    fn from(e: std::io::Error) -> Self {
        AttachmentError::Io(e)
    }
}

impl From<Refusal> for AttachmentError {
    fn from(r: Refusal) -> Self {
        AttachmentError::Refused(r)
    }
}

type Result<T> = std::result::Result<T, AttachmentError>;

/// The attachments of every scope. One mutex guards all index reads and writes, so two uploads
/// can't both take the last free space of a project.
pub struct AttachmentStore {
    data_dir: PathBuf,
    lock: Mutex<()>,
}

/// A hyphenated uuid, as the store makes them.
pub fn valid_id(id: &str) -> bool {
    uuid::Uuid::parse_str(id).ok().is_some_and(|u| u.hyphenated().to_string() == id)
}

fn valid_scope(scope: &str) -> bool {
    scope == OVERSEER_SCOPE
        || (!scope.is_empty() && scope.len() <= 64 && !scope.starts_with('.') && scope.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'))
}

impl AttachmentStore {
    pub fn new(data_dir: &Path) -> Self {
        AttachmentStore { data_dir: data_dir.to_path_buf(), lock: Mutex::new(()) }
    }

    /// The folder of a scope: a project's or the overseer's. Runs without a project (`run:…`)
    /// have none and take no files.
    pub fn dir(&self, scope: &str) -> Option<PathBuf> {
        if scope == OVERSEER_SCOPE {
            return Some(self.data_dir.join("overseer").join("attachments"));
        }
        valid_scope(scope).then(|| self.data_dir.join("projects").join(scope).join("attachments"))
    }

    /// [`Self::dir`], created if missing (so it can be given to an agent as `--add-dir`).
    pub fn ensure_dir(&self, scope: &str) -> Option<PathBuf> {
        let d = self.dir(scope)?;
        std::fs::create_dir_all(&d).ok()?;
        Some(d)
    }

    fn need_dir(&self, scope: &str) -> Result<PathBuf> {
        self.dir(scope).ok_or_else(|| AttachmentError::Invalid("files can only be attached in a project or the overseer".into()))
    }

    fn read_index(dir: &Path) -> Vec<Attachment> {
        std::fs::read(dir.join(INDEX)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    fn write_index(dir: &Path, items: &[Attachment]) -> Result<()> {
        std::fs::create_dir_all(dir)?;
        let data = serde_json::to_vec_pretty(items).map_err(std::io::Error::other)?;
        crate::util::fsx::write_atomic_via(&dir.join(INDEX), &dir.join("index.json.tmp"), &data)?;
        Ok(())
    }

    /// Store an upload after checking its type (extension and content) and the limits (per
    /// file, project total).
    pub fn save(&self, scope: &str, original_name: &str, bytes: &[u8], by: &str, limits: &AttachmentSettings) -> Result<Attachment> {
        let dir = self.need_dir(scope)?;
        let name = policy::clean_original_name(original_name);
        let stored = policy::safe_file_name(original_name);
        let ext = policy::extension(&stored);
        let kind = policy::classify(&name, &ext, bytes, limits)?;
        let size = bytes.len() as u64;
        if size > limits.max_file_bytes() {
            return Err(Refusal::TooLarge { name, limit_mb: limits.max_file_mb }.into());
        }
        let _g = self.lock.lock().unwrap();
        let mut items = Self::read_index(&dir);
        let total: u64 = items.iter().map(|a| a.size).sum();
        if total + size > limits.max_project_bytes() {
            return Err(Refusal::ProjectFull { name, limit_mb: limits.max_project_mb }.into());
        }
        let id = uuid::Uuid::new_v4().hyphenated().to_string();
        let folder = dir.join(&id);
        std::fs::create_dir_all(&folder)?;
        let tmp = folder.join(".tmp");
        let path = folder.join(&stored);
        let written = std::fs::write(&tmp, bytes).and_then(|_| std::fs::rename(&tmp, &path)).and_then(|_| set_readonly(&path, true));
        if let Err(e) = written {
            let _ = remove_tree(&folder);
            return Err(e.into());
        }
        let a = Attachment {
            id,
            name,
            stored,
            size,
            media_type: policy::media_type(&ext, kind),
            kind,
            uploaded_by: by.to_string(),
            uploaded_at: Utc::now(),
            sent_at: None,
        };
        items.push(a.clone());
        if let Err(e) = Self::write_index(&dir, &items) {
            let _ = remove_tree(&folder);
            return Err(e);
        }
        tracing::info!(scope, id = %a.id, size, kind = ?kind, "attachment stored");
        Ok(a)
    }

    pub fn get(&self, scope: &str, id: &str) -> Result<Attachment> {
        let dir = self.need_dir(scope)?;
        if !valid_id(id) {
            return Err(AttachmentError::NotFound);
        }
        let _g = self.lock.lock().unwrap();
        Self::read_index(&dir).into_iter().find(|a| a.id == id).ok_or(AttachmentError::NotFound)
    }

    /// The file of an attachment (from the index, never from the request).
    pub fn path(&self, scope: &str, id: &str) -> Result<PathBuf> {
        let a = self.get(scope, id)?;
        Ok(self.need_dir(scope)?.join(&a.id).join(&a.stored))
    }

    /// The attachments of a scope, oldest first. Unsent uploads older than a day go first.
    pub fn list(&self, scope: &str) -> Result<Vec<Attachment>> {
        self.sweep_unsent(scope, Duration::hours(UNSENT_TTL_HOURS));
        let dir = self.need_dir(scope)?;
        let _g = self.lock.lock().unwrap();
        Ok(Self::read_index(&dir))
    }

    /// Delete one attachment (its folder and its index entry).
    pub fn delete(&self, scope: &str, id: &str) -> Result<Attachment> {
        let dir = self.need_dir(scope)?;
        if !valid_id(id) {
            return Err(AttachmentError::NotFound);
        }
        let _g = self.lock.lock().unwrap();
        let mut items = Self::read_index(&dir);
        let i = items.iter().position(|a| a.id == id).ok_or(AttachmentError::NotFound)?;
        let folder = dir.join(id);
        if folder.exists() {
            remove_tree(&folder)?;
        }
        let gone = items.remove(i);
        Self::write_index(&dir, &items)?;
        tracing::info!(scope, id, "attachment deleted");
        Ok(gone)
    }

    /// Mark attachments as sent (a message or answer referring to them was accepted), so the
    /// unsent sweep keeps them.
    pub fn mark_sent(&self, scope: &str, ids: &[String]) {
        let Some(dir) = self.dir(scope) else { return };
        if ids.is_empty() {
            return;
        }
        let _g = self.lock.lock().unwrap();
        let mut items = Self::read_index(&dir);
        let now = Utc::now();
        let mut changed = false;
        for a in items.iter_mut().filter(|a| a.sent_at.is_none() && ids.contains(&a.id)) {
            a.sent_at = Some(now);
            changed = true;
        }
        if changed {
            if let Err(e) = Self::write_index(&dir, &items) {
                tracing::warn!(scope, "couldn't mark attachments as sent: {e}");
            }
        }
    }

    /// Check a message's (or answer's) files: labels `file-<n>` (unique), stored attachments of
    /// the scope, the per-message count and size. Name, size and type come from the index, not
    /// from the client.
    pub fn validate_refs(&self, scope: &str, files: &[ChatFile], limits: &AttachmentSettings) -> Result<Vec<ChatFile>> {
        if files.is_empty() {
            return Ok(vec![]);
        }
        let dir = self.need_dir(scope)?;
        if files.len() > limits.max_files_per_message as usize {
            return Err(Refusal::TooManyFiles { limit: limits.max_files_per_message }.into());
        }
        let items = {
            let _g = self.lock.lock().unwrap();
            Self::read_index(&dir)
        };
        let mut out: Vec<ChatFile> = Vec::new();
        for f in files {
            if !valid_file_label(&f.label) {
                return Err(AttachmentError::Invalid(format!("invalid file label `{}`", f.label)));
            }
            if out.iter().any(|o| o.label == f.label) {
                return Err(AttachmentError::Invalid(format!("file label `{}` is used twice", f.label)));
            }
            if out.iter().any(|o| o.id == f.id) {
                return Err(AttachmentError::Invalid(format!("[{}] is attached twice", f.label)));
            }
            let a = items.iter().find(|a| a.id == f.id).ok_or_else(|| AttachmentError::Invalid(format!("[{}] was not uploaded (or was deleted)", f.label)))?;
            out.push(ChatFile { label: f.label.clone(), id: a.id.clone(), name: a.name.clone(), size: a.size, media_type: a.media_type.clone() });
        }
        if out.iter().map(|f| f.size).sum::<u64>() > limits.max_message_bytes() {
            return Err(Refusal::MessageTooLarge { limit_mb: limits.max_message_mb }.into());
        }
        Ok(out)
    }

    /// A message's files for the agent: path and description, an excerpt of small text files,
    /// framed as untrusted data (empty without files). A deleted file is named as deleted.
    pub fn render_for_agent(&self, scope: &str, files: &[ChatFile]) -> String {
        if files.is_empty() {
            return String::new();
        }
        let dir = self.dir(scope);
        let items = dir.as_deref().map(|d| {
            let _g = self.lock.lock().unwrap();
            Self::read_index(d)
        });
        let rendered: Vec<render::RenderItem> = files
            .iter()
            .map(|f| {
                let found = items.as_ref().and_then(|i| i.iter().find(|a| a.id == f.id));
                render::RenderItem {
                    label: f.label.clone(),
                    name: f.name.clone(),
                    size: f.size,
                    media_type: f.media_type.clone(),
                    kind: found.map(|a| a.kind),
                    path: found.zip(dir.as_ref()).map(|(a, d)| d.join(&a.id).join(&a.stored)),
                }
            })
            .collect();
        render::render_for_agent(&rendered)
    }

    /// Delete uploads never sent and older than `older_than` (a tab closed before sending).
    pub fn sweep_unsent(&self, scope: &str, older_than: Duration) -> usize {
        let Some(dir) = self.dir(scope) else { return 0 };
        let _g = self.lock.lock().unwrap();
        let items = Self::read_index(&dir);
        let cutoff = Utc::now() - older_than;
        let (stale, keep): (Vec<_>, Vec<_>) = items.into_iter().partition(|a| a.sent_at.is_none() && a.uploaded_at < cutoff);
        if stale.is_empty() {
            return 0;
        }
        let mut kept = keep;
        let mut removed = 0;
        for a in stale {
            if remove_tree(&dir.join(&a.id)).is_ok() || !dir.join(&a.id).exists() {
                removed += 1;
            } else {
                kept.push(a);
            }
        }
        if let Err(e) = Self::write_index(&dir, &kept) {
            tracing::warn!(scope, "couldn't update the attachment index: {e}");
        }
        removed
    }

    /// [`Self::sweep_unsent`] for every project and the overseer (at start).
    pub fn sweep_all_unsent(&self) {
        let ttl = Duration::hours(UNSENT_TTL_HOURS);
        self.sweep_unsent(OVERSEER_SCOPE, ttl);
        if let Ok(rd) = std::fs::read_dir(self.data_dir.join("projects")) {
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().to_string();
                if valid_scope(&name) && e.path().join("attachments").is_dir() {
                    self.sweep_unsent(&name, ttl);
                }
            }
        }
    }

    /// The total size of a scope's attachments.
    pub fn total_bytes(&self, scope: &str) -> u64 {
        let Some(dir) = self.dir(scope) else { return 0 };
        let _g = self.lock.lock().unwrap();
        Self::read_index(&dir).iter().map(|a| a.size).sum()
    }

    /// Delete every attachment of a scope (its whole folder).
    pub fn purge_scope(&self, scope: &str) -> std::io::Result<()> {
        let Some(dir) = self.dir(scope) else { return Ok(()) };
        let _g = self.lock.lock().unwrap();
        purge_dir(&dir)
    }
}

/// Remove an attachments folder with its read-only files (nothing to do when it's missing).
pub fn purge_dir(dir: &Path) -> std::io::Result<()> {
    if !dir.exists() {
        return Ok(());
    }
    remove_tree(dir)
}

/// `remove_dir_all` after clearing the read-only attribute of the files below `dir`.
fn remove_tree(dir: &Path) -> std::io::Result<()> {
    fn clear(dir: &Path) {
        if let Ok(rd) = std::fs::read_dir(dir) {
            for e in rd.flatten() {
                let p = e.path();
                match e.file_type() {
                    Ok(t) if t.is_dir() => clear(&p),
                    Ok(_) => {
                        let _ = set_readonly(&p, false);
                    }
                    Err(_) => {}
                }
            }
        }
    }
    clear(dir);
    std::fs::remove_dir_all(dir)
}

#[allow(clippy::permissions_set_readonly_false)]
fn set_readonly(path: &Path, ro: bool) -> std::io::Result<()> {
    let mut perm = std::fs::metadata(path)?.permissions();
    if perm.readonly() != ro {
        perm.set_readonly(ro);
        std::fs::set_permissions(path, perm)?;
    }
    Ok(())
}
