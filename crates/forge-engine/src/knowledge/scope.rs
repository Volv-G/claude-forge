//! One scope of the knowledge base: the note files (source of truth) and the search
//! index built from them. Writes go file first, then index; files changed behind our
//! back are found by a cheap mtime/size comparison ([`ScopeStore::sync`]).

use super::files::{FileStamp, FileStore};
use super::lock;
use super::store::ScopeDb;
use super::types::*;
use anyhow::Result;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// How often reads look for files changed outside Forge.
const SYNC_EVERY: Duration = Duration::from_secs(2);

pub struct ScopeStore {
    files: FileStore,
    ix: ScopeDb,
    /// Held while writing and syncing, so the two don't interleave.
    lock: Mutex<()>,
    last_sync: Mutex<Option<Instant>>,
    /// Files that failed to parse, by the stamp they had (warn once per version).
    bad: Mutex<HashMap<String, FileStamp>>,
}

#[derive(Debug, Clone, Default)]
pub struct SyncReport {
    /// Notes new to the index or with changed text (they need a new vector).
    pub changed: Vec<String>,
    pub indexed: usize,
    pub removed: usize,
}

impl ScopeStore {
    /// The notes directory of a scope directory.
    pub fn notes_dir(dir: &Path) -> std::path::PathBuf {
        dir.join("notes")
    }

    pub fn exists(dir: &Path) -> bool {
        Self::notes_dir(dir).is_dir()
    }

    /// Open the scope in `dir` (`notes/` and `index.db`), creating what is missing, and
    /// bring the index up to date with the files.
    pub fn open(scope: Scope, dir: &Path) -> Result<Self> {
        let files = FileStore::open(scope, &Self::notes_dir(dir))?;
        let ix = ScopeDb::open(&dir.join("index.db"), scope)?;
        let s = ScopeStore { files, ix, lock: Mutex::new(()), last_sync: Mutex::new(None), bad: Mutex::new(HashMap::new()) };
        s.sync(false)?;
        Ok(s)
    }

    fn guard(&self) -> std::sync::MutexGuard<'_, ()> {
        lock(&self.lock)
    }

    pub fn get(&self, id: &str) -> Result<Option<Note>> {
        let Some(full) = self.files.resolve(id)? else { return Ok(None) };
        let Some((mut n, _)) = self.files.read(&full)? else { return Ok(None) };
        if let Some(row) = self.ix.get(&full)? {
            n.recall_count = row.recall_count;
            n.last_recalled_at = row.last_recalled_at;
            n.used = row.used;
            n.irrelevant = row.irrelevant;
            n.wrong = row.wrong;
            n.last_used_at = row.last_used_at;
        }
        Ok(Some(n))
    }

    /// Write the note file, then index it. `true`: the text changed (or the note is new),
    /// so its vector must be made again. For a new note the counters of `n` start the index row.
    pub fn put(&self, n: &Note) -> Result<bool> {
        let _g = self.guard();
        let stamp = self.files.write(n)?;
        self.ix.upsert(n, stamp)
    }

    /// Remove the file, then the index entry.
    pub fn delete(&self, id: &str) -> Result<bool> {
        let _g = self.guard();
        let had_file = self.files.delete(id)?;
        let had_row = self.ix.remove(id)?;
        Ok(had_file || had_row)
    }

    pub fn history(&self, id: &str) -> Result<Vec<Note>> {
        self.files.history(id)
    }

    // -- the index's reads and counters (the files are not involved) -----------------

    pub fn counts(&self) -> Result<super::store::ScopeCounts> {
        self.ix.counts()
    }

    pub fn bump_recalled(&self, ids: &[String]) -> Result<()> {
        self.ix.bump_recalled(ids)
    }

    pub fn rate(&self, id: &str, verdict: Verdict, comment: &str, who: &str) -> Result<bool> {
        self.ix.rate(id, verdict, comment, who)
    }

    pub fn rating_comments(&self, id: &str, verdict: Verdict) -> Result<Vec<String>> {
        self.ix.rating_comments(id, verdict)
    }

    pub fn clear_wrong(&self, id: &str) -> Result<()> {
        self.ix.clear_wrong(id)
    }

    pub fn find_pending_by_question(&self, project: &str, question: &str) -> Result<Option<Note>> {
        self.ix.find_pending_by_question(project, question)
    }

    pub fn find_by_norm_title(&self, norm: &str) -> Result<Option<Note>> {
        self.ix.find_by_norm_title(norm)
    }

    pub fn find_all_by_norm_title(&self, norm: &str) -> Result<Vec<Note>> {
        self.ix.find_all_by_norm_title(norm)
    }

    pub fn fts(&self, expr: &str, limit: usize) -> Result<Vec<(String, f64, String)>> {
        self.ix.fts(expr, limit)
    }

    pub fn similar_terms(&self, word: &str, max: usize) -> Result<Vec<String>> {
        self.ix.similar_terms(word, max)
    }

    pub fn notes_by_ids(&self, ids: &[String]) -> Result<std::collections::HashMap<String, Note>> {
        self.ix.notes_by_ids(ids)
    }

    // -- vectors ---------------------------------------------------------------------

    pub fn set_vector(&self, id: &str, model: &str, v: &[f32]) -> Result<()> {
        self.ix.set_vector(id, model, v)
    }

    pub fn needing_vectors(&self, model: &str, limit: usize) -> Result<Vec<(String, String)>> {
        self.ix.needing_vectors(model, limit)
    }

    pub fn vector_search(&self, q: &[f32], model: &str, limit: usize) -> Result<Vec<(String, f32)>> {
        self.ix.vector_search(q, model, limit)
    }

    pub fn vector_of(&self, id: &str, model: &str) -> Result<Option<Vec<f32>>> {
        self.ix.vector_of(id, model)
    }

    pub fn active_vectors(&self, model: &str) -> Result<Vec<(String, Vec<f32>)>> {
        self.ix.active_vectors(model)
    }

    /// Indexed notes, newest first (UI lists).
    pub fn list(&self, f: &ListFilter) -> Result<Vec<Note>> {
        self.ix.list(f)
    }

    /// Bring the index in line with the files: index new and changed files (all of them
    /// with `force`), drop entries of deleted files.
    pub fn sync(&self, force: bool) -> Result<SyncReport> {
        let _g = self.guard();
        *lock(&self.last_sync) = Some(Instant::now());
        let on_disk = self.files.scan()?;
        let known = self.ix.stamps()?;
        let mut rep = SyncReport::default();
        let mut seen = HashSet::new();
        for (id, stamp) in &on_disk {
            seen.insert(id.clone());
            if !force && known.get(id) == Some(stamp) {
                continue;
            }
            if lock(&self.bad).get(id) == Some(stamp) && !force {
                continue;
            }
            match self.files.read(id) {
                Ok(Some((n, st))) => {
                    lock(&self.bad).remove(id);
                    if self.ix.upsert(&n, st)? {
                        rep.changed.push(id.clone());
                    }
                    rep.indexed += 1;
                }
                Ok(None) => {}
                Err(e) => {
                    tracing::warn!("knowledge: not indexing note file {id}: {e:#}");
                    lock(&self.bad).insert(id.clone(), *stamp);
                }
            }
        }
        for id in known.keys() {
            if !seen.contains(id) {
                self.ix.remove(id)?;
                rep.removed += 1;
            }
        }
        Ok(rep)
    }

    /// [`sync`](Self::sync) at most every couple of seconds.
    pub fn maybe_sync(&self) -> Option<SyncReport> {
        let due = lock(&self.last_sync).is_none_or(|t| t.elapsed() >= SYNC_EVERY);
        if !due {
            return None;
        }
        match self.sync(false) {
            Ok(r) => Some(r),
            Err(e) => {
                tracing::warn!("knowledge: looking for changed note files: {e:#}");
                None
            }
        }
    }
}
