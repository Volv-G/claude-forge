//! Notes as Markdown files: the source of truth of the knowledge base.
//!
//! One file per note, `<scope dir>/notes/<id>.md`: a YAML front matter (id, title, tags,
//! author, source, refs, status, supersedes, superseded_by, created_at, updated_at, and a
//! few optional extras) and the Markdown body. Files are written atomically (temp file +
//! rename). Counters (recalls, feedback) are not part of the file: they live in the index.

use super::types::*;
use anyhow::{anyhow, bail, Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Where notes live (the source of truth). The search index (FTS5 + vectors) is kept
/// apart and can be rebuilt from it.
pub trait NoteStore {
    fn get(&self, id: &str) -> Result<Option<Note>>;
    /// Insert or replace a note (by id).
    fn put(&self, n: &Note) -> Result<()>;
    fn list(&self, f: &ListFilter) -> Result<Vec<Note>>;
    /// The revision chain through `id`, oldest first.
    fn history(&self, id: &str) -> Result<Vec<Note>>;
    fn delete(&self, id: &str) -> Result<bool>;
}

/// What the file system says about a note file: to tell cheaply whether it changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FileStamp {
    pub mtime_ns: i64,
    pub len: i64,
}

impl FileStamp {
    fn of(m: &std::fs::Metadata) -> FileStamp {
        let mtime_ns = m
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_nanos().min(i64::MAX as u128) as i64)
            .unwrap_or(0);
        FileStamp { mtime_ns, len: m.len() as i64 }
    }
}

/// A note id is a file name: letters, digits, `-` and `_` only.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 80 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

#[derive(Serialize, Deserialize)]
struct Front {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    author: Option<Author>,
    #[serde(default)]
    source: Source,
    #[serde(default)]
    refs: Refs,
    #[serde(default)]
    status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    supersedes: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    superseded_by: Option<String>,
    #[serde(default)]
    created_at: Option<DateTime<Utc>>,
    #[serde(default)]
    updated_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    merged_from: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    approval: Option<Approval>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reject_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    promoted_from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    archive_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    original_author: Option<Author>,
}

/// The text of a note file.
pub fn to_markdown(n: &Note) -> Result<String> {
    let front = Front {
        id: Some(n.id.clone()),
        title: Some(n.title.clone()),
        tags: n.tags.clone(),
        author: Some(n.author.clone()),
        source: n.source.clone(),
        refs: n.refs.clone(),
        status: Some(n.status.as_str().to_string()),
        supersedes: n.supersedes.clone(),
        superseded_by: n.superseded_by.clone(),
        created_at: Some(n.created_at),
        updated_at: Some(n.updated_at),
        merged_from: n.meta.merged_from.clone(),
        approval: n.meta.approval.clone(),
        reject_reason: n.meta.reject_reason.clone(),
        promoted_from: n.meta.promoted_from.clone(),
        archive_reason: n.meta.archive_reason.clone(),
        original_author: n.meta.original_author.clone(),
    };
    let yaml = serde_yaml::to_string(&front).context("serialising the front matter")?;
    Ok(format!("---\n{}---\n\n{}\n", yaml, n.body.trim()))
}

/// Split `---\n<yaml>\n---\n<body>`; `None` when the text has no front matter.
fn split_front(text: &str) -> Option<(&str, &str)> {
    let rest = text.strip_prefix("---\n")?;
    let mut pos = 0;
    for line in rest.split_inclusive('\n') {
        if line.trim_end() == "---" {
            return Some((&rest[..pos], &rest[pos + line.len()..]));
        }
        pos += line.len();
    }
    None
}

/// Parse a note file. `stem` (the file name without `.md`) is the id when the front matter
/// has none and wins when it differs; `mtime` fills missing dates. A file without front matter
/// (a plain Markdown file somebody dropped in) is a note titled by its first heading.
pub fn parse_markdown(scope: Scope, stem: &str, text: &str, mtime: DateTime<Utc>) -> Result<Note> {
    let text = text.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    let (front, body) = match split_front(&text) {
        Some((yaml, body)) => {
            let front: Front = if yaml.trim().is_empty() { serde_yaml::from_str("{}")? } else { serde_yaml::from_str(yaml).map_err(|e| anyhow!("front matter: {e}"))? };
            (front, body.to_string())
        }
        None => (serde_yaml::from_str::<Front>("{}")?, text.clone()),
    };
    let body = body.trim().to_string();
    let title = front
        .title
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .or_else(|| body.lines().find_map(|l| l.strip_prefix("# ").map(|t| t.trim().to_string())).filter(|t| !t.is_empty()))
        .unwrap_or_else(|| stem.to_string());
    let tags = super::guard::clean_tags(&front.tags).unwrap_or(front.tags);
    let status = front.status.as_deref().and_then(Status::parse).unwrap_or(Status::Active);
    let _ = front.id; // the file name is the id
    Ok(Note {
        id: stem.to_string(),
        scope,
        title,
        body,
        tags,
        author: front.author.unwrap_or_else(|| Author { kind: "user".into(), name: "file".into(), worker: None, worktree: None }),
        source: front.source,
        refs: front.refs,
        status,
        created_at: front.created_at.unwrap_or(mtime),
        updated_at: front.updated_at.unwrap_or(mtime),
        recall_count: 0,
        last_recalled_at: None,
        used: 0,
        irrelevant: 0,
        wrong: 0,
        last_used_at: None,
        meta: Meta {
            approval: front.approval,
            reject_reason: front.reject_reason,
            promoted_from: front.promoted_from,
            merged_from: front.merged_from,
            archive_reason: front.archive_reason,
            original_author: front.original_author,
        },
        supersedes: front.supersedes.filter(|s| !s.trim().is_empty()),
        superseded_by: front.superseded_by.filter(|s| !s.trim().is_empty()),
    })
}

/// Write `data` to `path` atomically: a temp file in the same directory, then a rename.
pub fn write_atomic(path: &Path, data: &[u8]) -> Result<()> {
    use std::io::Write;
    let dir = path.parent().ok_or_else(|| anyhow!("no parent directory"))?;
    std::fs::create_dir_all(dir)?;
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("note");
    let tmp = dir.join(format!(".{name}.tmp{:08x}", rand::random::<u32>()));
    let res = (|| -> Result<()> {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
        drop(f);
        // Another process (an editor, a virus scanner) may hold the target for a moment.
        let mut last = None;
        for attempt in 0..5 {
            match std::fs::rename(&tmp, path) {
                Ok(()) => return Ok(()),
                Err(e) => {
                    last = Some(e);
                    std::thread::sleep(std::time::Duration::from_millis(20 * (attempt + 1)));
                }
            }
        }
        Err(last.unwrap().into())
    })();
    if res.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    res
}

/// The notes directory of one scope.
pub struct FileStore {
    scope: Scope,
    dir: PathBuf,
}

impl FileStore {
    pub fn open(scope: Scope, dir: &Path) -> Result<FileStore> {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        Ok(FileStore { scope, dir: dir.to_path_buf() })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn path_of(&self, id: &str) -> Result<PathBuf> {
        if !valid_id(id) {
            bail!("bad note id `{id}`");
        }
        Ok(self.dir.join(format!("{id}.md")))
    }

    /// Ids and stamps of all note files (temp files and other files are ignored).
    pub fn scan(&self) -> Result<Vec<(String, FileStamp)>> {
        let mut out = Vec::new();
        let rd = match std::fs::read_dir(&self.dir) {
            Ok(r) => r,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(out),
            Err(e) => return Err(e.into()),
        };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            let Some(stem) = name.strip_suffix(".md") else { continue };
            if stem.starts_with('.') || !valid_id(stem) {
                continue;
            }
            if let Ok(m) = e.metadata() {
                if m.is_file() {
                    out.push((stem.to_string(), FileStamp::of(&m)));
                }
            }
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(out)
    }

    /// Read a note file by exact id, with its stamp.
    pub fn read(&self, id: &str) -> Result<Option<(Note, FileStamp)>> {
        let path = self.path_of(id)?;
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(anyhow!("reading {}: {e}", path.display())),
        };
        let m = std::fs::metadata(&path)?;
        let stamp = FileStamp::of(&m);
        let mtime = m.modified().map(DateTime::<Utc>::from).unwrap_or_else(|_| Utc::now());
        let n = parse_markdown(self.scope, id, &text, mtime).with_context(|| format!("parsing {}", path.display()))?;
        Ok(Some((n, stamp)))
    }

    /// Write a note file atomically; returns the new stamp.
    pub fn write(&self, n: &Note) -> Result<FileStamp> {
        let path = self.path_of(&n.id)?;
        write_atomic(&path, to_markdown(n)?.as_bytes())?;
        Ok(FileStamp::of(&std::fs::metadata(&path)?))
    }

    /// The full id for an exact id or a unique id prefix (at least 4 characters).
    pub fn resolve(&self, id: &str) -> Result<Option<String>> {
        if !valid_id(id) {
            return Ok(None);
        }
        if self.path_of(id)?.is_file() {
            return Ok(Some(id.to_string()));
        }
        if id.len() < 4 {
            return Ok(None);
        }
        let hits: Vec<String> = self.scan()?.into_iter().map(|(i, _)| i).filter(|i| i.starts_with(id)).take(2).collect();
        Ok(if hits.len() == 1 { hits.into_iter().next() } else { None })
    }
}

impl NoteStore for FileStore {
    fn get(&self, id: &str) -> Result<Option<Note>> {
        match self.resolve(id)? {
            Some(full) => Ok(self.read(&full)?.map(|(n, _)| n)),
            None => Ok(None),
        }
    }
    fn put(&self, n: &Note) -> Result<()> {
        self.write(n).map(|_| ())
    }
    fn list(&self, f: &ListFilter) -> Result<Vec<Note>> {
        let mut all = Vec::new();
        for (id, _) in self.scan()? {
            match self.read(&id) {
                Ok(Some((n, _))) => all.push(n),
                Ok(None) => {}
                Err(e) => tracing::warn!("knowledge: skipping note file {id}: {e:#}"),
            }
        }
        all.sort_by(|a, b| b.updated_at.cmp(&a.updated_at).then_with(|| a.id.cmp(&b.id)));
        let it = all.into_iter().filter(|n| f.status.is_none_or(|s| n.status == s) && f.tags.iter().all(|t| n.tags.contains(t))).skip(f.offset);
        Ok(if f.limit > 0 { it.take(f.limit).collect() } else { it.collect() })
    }
    fn history(&self, id: &str) -> Result<Vec<Note>> {
        let Some(mut cur) = NoteStore::get(self, id)? else { return Ok(vec![]) };
        let mut chain = vec![cur.clone()];
        while let Some(prev) = cur.supersedes.clone() {
            match self.read(&prev).ok().flatten() {
                Some((p, _)) if !chain.iter().any(|c| c.id == p.id) => {
                    chain.insert(0, p.clone());
                    cur = p;
                }
                _ => break,
            }
        }
        let mut cur = chain.last().unwrap().clone();
        while let Some(next) = cur.superseded_by.clone() {
            match self.read(&next).ok().flatten() {
                Some((n, _)) if !chain.iter().any(|c| c.id == n.id) => {
                    chain.push(n.clone());
                    cur = n;
                }
                _ => break,
            }
        }
        Ok(chain)
    }
    fn delete(&self, id: &str) -> Result<bool> {
        let path = self.path_of(id)?;
        match std::fs::remove_file(&path) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e.into()),
        }
    }
}
