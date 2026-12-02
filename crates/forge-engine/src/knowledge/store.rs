//! One SQLite database per scope: notes, an FTS5 index and embeddings, plus the
//! in-memory vector index. All methods block; call them from `spawn_blocking`.

use super::embed::dot;
use super::types::*;
use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS notes (
    id TEXT PRIMARY KEY,
    scope TEXT NOT NULL,
    title TEXT NOT NULL,
    norm_title TEXT NOT NULL DEFAULT '',
    body TEXT NOT NULL,
    tags TEXT NOT NULL DEFAULT '[]',
    author TEXT NOT NULL DEFAULT '{}',
    source TEXT NOT NULL DEFAULT '{}',
    refs TEXT NOT NULL DEFAULT '{}',
    status TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    recall_count INTEGER NOT NULL DEFAULT 0,
    last_recalled_at TEXT,
    meta TEXT NOT NULL DEFAULT '{}',
    supersedes TEXT,
    superseded_by TEXT
);
CREATE INDEX IF NOT EXISTS notes_status ON notes(status, updated_at);
CREATE VIRTUAL TABLE IF NOT EXISTS notes_fts USING fts5(title, body, tags, tokenize = 'porter unicode61 remove_diacritics 2');
CREATE VIRTUAL TABLE IF NOT EXISTS notes_vocab USING fts5vocab(notes_fts, 'row');
CREATE TABLE IF NOT EXISTS embeddings (
    note_id TEXT PRIMARY KEY REFERENCES notes(id) ON DELETE CASCADE,
    model TEXT NOT NULL,
    dim INTEGER NOT NULL,
    vector BLOB NOT NULL
);
"#;

const COLS: &str = "id, scope, title, body, tags, author, source, refs, status, created_at, updated_at, recall_count, last_recalled_at, meta, supersedes, superseded_by";

struct VecEntry {
    active: bool,
    v: Vec<f32>,
}

struct VecIndex {
    model: String,
    entries: HashMap<String, VecEntry>,
}

/// Where notes live (the source of truth). The search index (FTS5 + vectors) is kept
/// apart and can be rebuilt from it with [`ScopeDb::reindex`], so another backend (for
/// example Markdown files) can replace SQLite without touching search.
pub trait NoteStore {
    fn get(&self, id: &str) -> Result<Option<Note>>;
    /// Insert or replace a note (by id).
    fn put(&self, n: &Note) -> Result<()>;
    fn list(&self, f: &ListFilter) -> Result<Vec<Note>>;
    /// The revision chain through `id`, oldest first.
    fn history(&self, id: &str) -> Result<Vec<Note>>;
    fn delete(&self, id: &str) -> Result<bool>;
}

pub struct ScopeDb {
    scope: Scope,
    path: std::path::PathBuf,
    conn: Mutex<Connection>,
    vecs: Mutex<Option<VecIndex>>,
}

/// Counts for the status endpoint.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct ScopeCounts {
    pub active: u64,
    pub pending_approval: u64,
    pub rejected: u64,
    pub archived: u64,
    pub superseded: u64,
    pub vectors: u64,
    pub missing_vectors: u64,
    pub db_bytes: u64,
}

fn ts(s: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(s).map(|d| d.with_timezone(&Utc)).unwrap_or_else(|_| Utc::now())
}

fn json_of<T: serde::de::DeserializeOwned + Default>(s: &str) -> T {
    serde_json::from_str(s).unwrap_or_default()
}

fn row_note(scope: Scope, r: &rusqlite::Row) -> rusqlite::Result<Note> {
    Ok(Note {
        id: r.get(0)?,
        scope,
        title: r.get(2)?,
        body: r.get(3)?,
        tags: json_of(&r.get::<_, String>(4)?),
        author: json_of(&r.get::<_, String>(5)?),
        source: json_of(&r.get::<_, String>(6)?),
        refs: json_of(&r.get::<_, String>(7)?),
        status: Status::parse(&r.get::<_, String>(8)?).unwrap_or(Status::Archived),
        created_at: ts(&r.get::<_, String>(9)?),
        updated_at: ts(&r.get::<_, String>(10)?),
        recall_count: r.get::<_, i64>(11)?.max(0) as u64,
        last_recalled_at: r.get::<_, Option<String>>(12)?.map(|s| ts(&s)),
        meta: json_of(&r.get::<_, String>(13)?),
        supersedes: r.get(14)?,
        superseded_by: r.get(15)?,
    })
}

fn blob(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_le_bytes()).collect()
}

fn unblob(b: &[u8]) -> Vec<f32> {
    b.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}

/// Edit distance between `a` and `b`, or `None` if it exceeds `max`.
pub fn edit_distance(a: &str, b: &str, max: usize) -> Option<usize> {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    if a.len().abs_diff(b.len()) > max {
        return None;
    }
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut cur = vec![i; b.len() + 1];
        let mut best = cur[0];
        for j in 1..=b.len() {
            let sub = prev[j - 1] + usize::from(a[i - 1] != b[j - 1]);
            cur[j] = sub.min(prev[j] + 1).min(cur[j - 1] + 1);
            best = best.min(cur[j]);
        }
        if best > max {
            return None;
        }
        prev = cur;
    }
    (prev[b.len()] <= max).then_some(prev[b.len()])
}

impl NoteStore for ScopeDb {
    fn get(&self, id: &str) -> Result<Option<Note>> {
        ScopeDb::get(self, id)
    }
    fn put(&self, n: &Note) -> Result<()> {
        if self.conn().query_row("SELECT 1 FROM notes WHERE id = ?1", params![n.id], |_| Ok(())).optional()?.is_some() {
            self.update(n)
        } else {
            self.insert(n)
        }
    }
    fn list(&self, f: &ListFilter) -> Result<Vec<Note>> {
        ScopeDb::list(self, f)
    }
    fn history(&self, id: &str) -> Result<Vec<Note>> {
        let Some(mut cur) = ScopeDb::get(self, id)? else { return Ok(vec![]) };
        let mut chain = vec![cur.clone()];
        while let Some(prev) = cur.supersedes.clone() {
            match ScopeDb::get(self, &prev)? {
                Some(p) if !chain.iter().any(|c| c.id == p.id) => {
                    chain.insert(0, p.clone());
                    cur = p;
                }
                _ => break,
            }
        }
        let mut cur = chain.last().unwrap().clone();
        while let Some(next) = cur.superseded_by.clone() {
            match ScopeDb::get(self, &next)? {
                Some(n) if !chain.iter().any(|c| c.id == n.id) => {
                    chain.push(n.clone());
                    cur = n;
                }
                _ => break,
            }
        }
        Ok(chain)
    }
    fn delete(&self, id: &str) -> Result<bool> {
        ScopeDb::delete(self, id)
    }
}

impl ScopeDb {
    pub fn open(path: &Path, scope: Scope) -> Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        }
        let conn = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.execute_batch(SCHEMA)?;
        Ok(ScopeDb { scope, path: path.to_path_buf(), conn: Mutex::new(conn), vecs: Mutex::new(None) })
    }

    /// Rebuild the full-text index from the stored notes and drop vectors of notes that
    /// no longer exist (the caller re-embeds: see `Knowledge::reindex`).
    pub fn reindex(&self) -> Result<usize> {
        let notes = NoteStore::list(self, &ListFilter::default())?;
        let c = self.conn();
        let tx = c.unchecked_transaction()?;
        tx.execute("DELETE FROM notes_fts", [])?;
        let mut n_done = 0;
        for n in &notes {
            let rowid: i64 = tx.query_row("SELECT rowid FROM notes WHERE id = ?1", params![n.id], |r| r.get(0))?;
            tx.execute("INSERT INTO notes_fts(rowid, title, body, tags) VALUES (?1, ?2, ?3, ?4)", params![rowid, n.title, n.body, n.tags.join(" ")])?;
            n_done += 1;
        }
        tx.execute("DELETE FROM embeddings WHERE note_id NOT IN (SELECT id FROM notes)", [])?;
        tx.commit()?;
        drop(c);
        *self.vecs.lock().unwrap() = None;
        Ok(n_done)
    }

    pub fn scope(&self) -> Scope {
        self.scope
    }

    fn conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn write_fts(c: &Connection, rowid: i64, n: &Note) -> Result<()> {
        c.execute("DELETE FROM notes_fts WHERE rowid = ?1", params![rowid])?;
        c.execute(
            "INSERT INTO notes_fts(rowid, title, body, tags) VALUES (?1, ?2, ?3, ?4)",
            params![rowid, n.title, n.body, n.tags.join(" ")],
        )?;
        Ok(())
    }

    pub fn insert(&self, n: &Note) -> Result<()> {
        let c = self.conn();
        let tx = c.unchecked_transaction()?;
        tx.execute(
            &format!("INSERT INTO notes ({COLS}, norm_title) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17)"),
            params![
                n.id,
                n.scope.as_str(),
                n.title,
                n.body,
                serde_json::to_string(&n.tags)?,
                serde_json::to_string(&n.author)?,
                serde_json::to_string(&n.source)?,
                serde_json::to_string(&n.refs)?,
                n.status.as_str(),
                n.created_at.to_rfc3339(),
                n.updated_at.to_rfc3339(),
                n.recall_count as i64,
                n.last_recalled_at.map(|t| t.to_rfc3339()),
                serde_json::to_string(&n.meta)?,
                n.supersedes,
                n.superseded_by,
                super::guard::normalize_title(&n.title),
            ],
        )?;
        let rowid = tx.last_insert_rowid();
        Self::write_fts(&tx, rowid, n)?;
        tx.commit()?;
        drop(c);
        self.sync_vec_status(&n.id, n.status);
        Ok(())
    }

    /// Replace everything but `id`, `created_at`, `recall_count` and `last_recalled_at`.
    /// The stored vector is dropped when the text changed (the caller sets a new one).
    pub fn update(&self, n: &Note) -> Result<()> {
        let c = self.conn();
        let tx = c.unchecked_transaction()?;
        let old: Option<(i64, String, String)> = tx
            .query_row("SELECT rowid, title, body FROM notes WHERE id = ?1", params![n.id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .optional()?;
        let (rowid, old_title, old_body) = old.with_context(|| format!("note `{}` not found", n.id))?;
        tx.execute(
            "UPDATE notes SET title=?2, norm_title=?3, body=?4, tags=?5, author=?6, source=?7, refs=?8, status=?9, updated_at=?10, meta=?11, supersedes=?12, superseded_by=?13 WHERE id=?1",
            params![
                n.id,
                n.title,
                super::guard::normalize_title(&n.title),
                n.body,
                serde_json::to_string(&n.tags)?,
                serde_json::to_string(&n.author)?,
                serde_json::to_string(&n.source)?,
                serde_json::to_string(&n.refs)?,
                n.status.as_str(),
                n.updated_at.to_rfc3339(),
                serde_json::to_string(&n.meta)?,
                n.supersedes,
                n.superseded_by,
            ],
        )?;
        Self::write_fts(&tx, rowid, n)?;
        let text_changed = old_title != n.title || old_body != n.body;
        if text_changed {
            tx.execute("DELETE FROM embeddings WHERE note_id = ?1", params![n.id])?;
        }
        tx.commit()?;
        drop(c);
        if text_changed {
            if let Some(ix) = self.vecs.lock().unwrap().as_mut() {
                ix.entries.remove(&n.id);
            }
        }
        self.sync_vec_status(&n.id, n.status);
        Ok(())
    }

    fn sync_vec_status(&self, id: &str, status: Status) {
        if let Some(ix) = self.vecs.lock().unwrap().as_mut() {
            if let Some(e) = ix.entries.get_mut(id) {
                e.active = status == Status::Active;
            }
        }
    }

    /// A note by full id or by unique id prefix (at least 4 characters).
    pub fn get(&self, id: &str) -> Result<Option<Note>> {
        let c = self.conn();
        let scope = self.scope;
        let exact = c.query_row(&format!("SELECT {COLS} FROM notes WHERE id = ?1"), params![id], |r| row_note(scope, r)).optional()?;
        if exact.is_some() || id.len() < 4 || id.contains(['%', '_']) {
            return Ok(exact);
        }
        let mut st = c.prepare(&format!("SELECT {COLS} FROM notes WHERE id LIKE ?1 || '%' LIMIT 2"))?;
        let rows: Vec<Note> = st.query_map(params![id], |r| row_note(scope, r))?.collect::<Result<_, _>>()?;
        Ok(if rows.len() == 1 { rows.into_iter().next() } else { None })
    }

    pub fn delete(&self, id: &str) -> Result<bool> {
        let c = self.conn();
        let tx = c.unchecked_transaction()?;
        let rowid: Option<i64> = tx.query_row("SELECT rowid FROM notes WHERE id = ?1", params![id], |r| r.get(0)).optional()?;
        let Some(rowid) = rowid else { return Ok(false) };
        tx.execute("DELETE FROM notes_fts WHERE rowid = ?1", params![rowid])?;
        tx.execute("DELETE FROM embeddings WHERE note_id = ?1", params![id])?;
        tx.execute("DELETE FROM notes WHERE id = ?1", params![id])?;
        tx.commit()?;
        drop(c);
        if let Some(ix) = self.vecs.lock().unwrap().as_mut() {
            ix.entries.remove(id);
        }
        Ok(true)
    }

    pub fn list(&self, f: &ListFilter) -> Result<Vec<Note>> {
        let c = self.conn();
        let scope = self.scope;
        let status = f.status.map(|s| s.as_str().to_string());
        let mut st = c.prepare(&format!("SELECT {COLS} FROM notes WHERE (?1 IS NULL OR status = ?1) ORDER BY updated_at DESC, rowid DESC"))?;
        let mut out = Vec::new();
        let mut skipped = 0;
        for n in st.query_map(params![status], |r| row_note(scope, r))? {
            let n = n?;
            if !f.tags.iter().all(|t| n.tags.contains(t)) {
                continue;
            }
            if skipped < f.offset {
                skipped += 1;
                continue;
            }
            out.push(n);
            if f.limit > 0 && out.len() >= f.limit {
                break;
            }
        }
        Ok(out)
    }

    pub fn notes_by_ids(&self, ids: &[String]) -> Result<HashMap<String, Note>> {
        let mut out = HashMap::new();
        for id in ids {
            if let Some(n) = self.get(id)? {
                out.insert(n.id.clone(), n);
            }
        }
        Ok(out)
    }

    pub fn counts(&self) -> Result<ScopeCounts> {
        let c = self.conn();
        let mut out = ScopeCounts::default();
        let mut st = c.prepare("SELECT status, COUNT(*) FROM notes GROUP BY status")?;
        for r in st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as u64)))? {
            let (s, n) = r?;
            match Status::parse(&s) {
                Some(Status::Active) => out.active = n,
                Some(Status::PendingApproval) => out.pending_approval = n,
                Some(Status::Rejected) => out.rejected = n,
                Some(Status::Archived) => out.archived = n,
                Some(Status::Superseded) => out.superseded = n,
                None => {}
            }
        }
        out.vectors = c.query_row("SELECT COUNT(*) FROM embeddings", [], |r| r.get::<_, i64>(0))? as u64;
        out.missing_vectors = c.query_row("SELECT COUNT(*) FROM notes WHERE id NOT IN (SELECT note_id FROM embeddings)", [], |r| r.get::<_, i64>(0))? as u64;
        out.db_bytes = std::fs::metadata(&self.path).map(|m| m.len()).unwrap_or(0);
        Ok(out)
    }

    pub fn bump_recalled(&self, ids: &[String]) -> Result<()> {
        let c = self.conn();
        let now = Utc::now().to_rfc3339();
        for id in ids {
            c.execute("UPDATE notes SET recall_count = recall_count + 1, last_recalled_at = ?2 WHERE id = ?1", params![id, now])?;
        }
        Ok(())
    }

    /// The pending global note waiting for the answer to `question` of `project`.
    pub fn find_pending_by_question(&self, project: &str, question: &str) -> Result<Option<Note>> {
        let c = self.conn();
        let scope = self.scope;
        let mut st = c.prepare(&format!("SELECT {COLS} FROM notes WHERE status = 'pending_approval'"))?;
        let all: Vec<Note> = st.query_map([], |r| row_note(scope, r))?.collect::<Result<_, _>>()?;
        Ok(all.into_iter().find(|n| n.meta.approval.as_ref().is_some_and(|a| a.project == project && a.question == question)))
    }

    /// An active or pending note with this normalised title.
    pub fn find_by_norm_title(&self, norm: &str) -> Result<Option<Note>> {
        let c = self.conn();
        let scope = self.scope;
        c.query_row(
            &format!("SELECT {COLS} FROM notes WHERE norm_title = ?1 AND status IN ('active','pending_approval') ORDER BY updated_at DESC LIMIT 1"),
            params![norm],
            |r| row_note(scope, r),
        )
        .optional()
        .map_err(Into::into)
    }

    // -- full text ---------------------------------------------------------

    /// BM25 search of active notes with an FTS5 MATCH expression. Returns
    /// `(id, bm25 (higher = better), snippet)`.
    pub fn fts(&self, expr: &str, limit: usize) -> Result<Vec<(String, f64, String)>> {
        if expr.trim().is_empty() {
            return Ok(vec![]);
        }
        let c = self.conn();
        let mut st = c.prepare_cached(
            "SELECT n.id, -bm25(notes_fts, 8.0, 1.0, 4.0), snippet(notes_fts, 1, '⟦', '⟧', '…', 24)
             FROM notes_fts JOIN notes n ON n.rowid = notes_fts.rowid
             WHERE notes_fts MATCH ?1 AND n.status = 'active'
             ORDER BY bm25(notes_fts, 8.0, 1.0, 4.0) LIMIT ?2",
        )?;
        let rows = st.query_map(params![expr, limit as i64], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        rows.collect::<Result<_, _>>().map_err(Into::into)
    }

    /// Terms of the index close to `word` (typos, prefixes), best first, at most `max`.
    pub fn similar_terms(&self, word: &str, max: usize) -> Result<Vec<String>> {
        let word = word.to_lowercase();
        let n = word.chars().count();
        if n < 4 {
            return Ok(vec![]);
        }
        let allowed = if n >= 8 { 2 } else { 1 };
        let c = self.conn();
        let mut st = c.prepare_cached("SELECT term FROM notes_vocab")?;
        let mut found: Vec<(usize, String)> = Vec::new();
        for t in st.query_map([], |r| r.get::<_, String>(0))? {
            let t = t?;
            if t == word {
                return Ok(vec![]); // spelled right: nothing to correct
            }
            let tn = t.chars().count();
            if tn >= 3 && word.starts_with(&t) && tn + 2 >= n {
                found.push((1, t));
            } else if t.starts_with(&word) && tn <= n + 4 {
                found.push((1, t));
            } else if tn >= 4 && tn < n && tn * 2 >= n && edit_distance(&word.chars().take(tn).collect::<String>(), &t, 1).is_some() {
                // The index holds stems ("deploy" for "deployments"): compare with the word's start.
                found.push((1, t));
            } else if let Some(d) = edit_distance(&word, &t, allowed) {
                found.push((d, t));
            }
        }
        found.sort();
        Ok(found.into_iter().take(max).map(|(_, t)| t).collect())
    }

    // -- vectors -----------------------------------------------------------

    fn with_index<T>(&self, model: &str, f: impl FnOnce(&mut VecIndex) -> T) -> Result<T> {
        let mut g = self.vecs.lock().unwrap();
        if g.as_ref().is_none_or(|ix| ix.model != model) {
            let c = self.conn();
            let mut st = c.prepare("SELECT e.note_id, n.status = 'active', e.vector FROM embeddings e JOIN notes n ON n.id = e.note_id WHERE e.model = ?1")?;
            let mut entries = HashMap::new();
            for r in st.query_map(params![model], |r| Ok((r.get::<_, String>(0)?, r.get::<_, bool>(1)?, r.get::<_, Vec<u8>>(2)?)))? {
                let (id, active, b) = r?;
                entries.insert(id, VecEntry { active, v: unblob(&b) });
            }
            *g = Some(VecIndex { model: model.to_string(), entries });
        }
        Ok(f(g.as_mut().unwrap()))
    }

    pub fn set_vector(&self, id: &str, model: &str, v: &[f32]) -> Result<()> {
        let status: Option<String> = {
            let c = self.conn();
            c.execute(
                "INSERT INTO embeddings(note_id, model, dim, vector) VALUES (?1,?2,?3,?4)
                 ON CONFLICT(note_id) DO UPDATE SET model=?2, dim=?3, vector=?4",
                params![id, model, v.len() as i64, blob(v)],
            )?;
            c.query_row("SELECT status FROM notes WHERE id = ?1", params![id], |r| r.get(0)).optional()?
        };
        let active = status.as_deref() == Some("active");
        self.with_index(model, |ix| {
            ix.entries.insert(id.to_string(), VecEntry { active, v: v.to_vec() });
        })
    }

    /// Notes without a vector of `model` (missing, or made by another model): `(id, text)`.
    pub fn needing_vectors(&self, model: &str, limit: usize) -> Result<Vec<(String, String)>> {
        let c = self.conn();
        let mut st = c.prepare(
            "SELECT n.id, n.title || char(10) || n.body FROM notes n
             LEFT JOIN embeddings e ON e.note_id = n.id
             WHERE e.note_id IS NULL OR e.model <> ?1 LIMIT ?2",
        )?;
        let rows = st.query_map(params![model, limit as i64], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect::<Result<_, _>>().map_err(Into::into)
    }

    /// Active notes by cosine similarity to `q` (unit vector), best first.
    pub fn vector_search(&self, q: &[f32], model: &str, limit: usize) -> Result<Vec<(String, f32)>> {
        self.with_index(model, |ix| {
            let mut scored: Vec<(String, f32)> =
                ix.entries.iter().filter(|(_, e)| e.active && e.v.len() == q.len()).map(|(id, e)| (id.clone(), dot(q, &e.v))).collect();
            scored.sort_by(|a, b| b.1.total_cmp(&a.1));
            scored.truncate(limit);
            scored
        })
    }

    /// Unit vector of a note, if it has one for `model`.
    pub fn vector_of(&self, id: &str, model: &str) -> Result<Option<Vec<f32>>> {
        self.with_index(model, |ix| ix.entries.get(id).map(|e| e.v.clone()))
    }

    pub fn vector_len(&self, model: &str) -> usize {
        self.with_index(model, |ix| ix.entries.len()).unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(id: &str, title: &str, body: &str) -> Note {
        let now = Utc::now();
        Note {
            id: id.into(),
            scope: Scope::Project,
            title: title.into(),
            body: body.into(),
            tags: vec!["t".into()],
            author: Author::user("u"),
            source: Source::default(),
            refs: Refs::default(),
            status: Status::Active,
            created_at: now,
            updated_at: now,
            recall_count: 0,
            last_recalled_at: None,
            meta: Meta::default(),
            supersedes: None,
            superseded_by: None,
        }
    }

    fn db() -> ScopeDb {
        let dir = std::env::temp_dir().join(format!("forge-kdb-{}", rand::random::<u64>()));
        ScopeDb::open(&dir.join("k.db"), Scope::Project).unwrap()
    }

    #[test]
    fn edit_distances() {
        assert_eq!(edit_distance("kubernets", "kubernet", 2), Some(1));
        assert_eq!(edit_distance("abc", "xyz", 1), None);
        assert_eq!(edit_distance("same", "same", 1), Some(0));
    }

    #[test]
    fn insert_get_fts_update_delete() {
        let d = db();
        d.insert(&note("aaaa1111", "Merge worktree", "merge_worktree rebases the branch")).unwrap();
        d.insert(&note("bbbb2222", "Other", "nothing here")).unwrap();
        let hits = d.fts("\"merge\" OR \"worktree\"", 5).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].0, "aaaa1111");
        assert!(hits[0].2.contains('⟦'));
        assert_eq!(d.get("aaaa").unwrap().unwrap().id, "aaaa1111"); // prefix
        let mut n = d.get("aaaa1111").unwrap().unwrap();
        n.body = "totally different".into();
        d.update(&n).unwrap();
        assert!(d.fts("\"rebases\"", 5).unwrap().is_empty());
        assert_eq!(d.fts("\"different\"", 5).unwrap().len(), 1);
        assert!(d.delete("aaaa1111").unwrap());
        assert!(d.fts("\"different\"", 5).unwrap().is_empty());
        assert_eq!(d.counts().unwrap().active, 1);
    }

    #[test]
    fn vectors_follow_status_and_text() {
        let d = db();
        d.insert(&note("n1", "a", "b")).unwrap();
        d.set_vector("n1", "m", &[1.0, 0.0]).unwrap();
        assert_eq!(d.vector_search(&[1.0, 0.0], "m", 5).unwrap().len(), 1);
        let mut n = d.get("n1").unwrap().unwrap();
        n.status = Status::Archived;
        d.update(&n).unwrap();
        assert!(d.vector_search(&[1.0, 0.0], "m", 5).unwrap().is_empty());
        n.status = Status::Active;
        d.update(&n).unwrap();
        assert_eq!(d.vector_search(&[1.0, 0.0], "m", 5).unwrap().len(), 1);
        n.body = "changed".into();
        d.update(&n).unwrap();
        assert!(d.vector_search(&[1.0, 0.0], "m", 5).unwrap().is_empty());
        assert_eq!(d.needing_vectors("m", 10).unwrap().len(), 1);
    }

    #[test]
    fn similar_terms_find_typos_and_prefixes() {
        let d = db();
        d.insert(&note("n1", "Kubernetes ingress", "configuring deployments")).unwrap();
        assert!(!d.similar_terms("kubernets", 3).unwrap().is_empty());
        assert!(!d.similar_terms("deploymnts", 3).unwrap().is_empty());
        assert!(d.similar_terms("banana", 3).unwrap().is_empty());
    }
}
