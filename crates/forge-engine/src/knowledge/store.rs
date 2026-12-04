//! The search index of one scope: FTS5, embeddings and the counters/feedback of notes,
//! plus the in-memory vector index. The notes themselves are Markdown files (see
//! `files.rs`); everything here can be deleted and rebuilt from them, except the
//! counters, which survive a schema bump (see `open`). All methods block; call them from `spawn_blocking`.

use super::embed::dot;
use super::lock;
use super::files::FileStamp;
use super::types::*;
use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;

/// Bump when the tables change: an index of another version is dropped and rebuilt.
const INDEX_VERSION: i64 = 3;

/// `ratings` is kept (its layout must stay compatible); the counters of `notes` are carried over
/// through `counters_carry` (see `ScopeDb::open`).
const DROP_ALL: &str = r#"
DROP TABLE IF EXISTS notes_vocab;
DROP TABLE IF EXISTS notes_fts;
DROP TABLE IF EXISTS embeddings;
DROP TABLE IF EXISTS notes;
"#;

const CARRY_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS counters_carry (
    id TEXT PRIMARY KEY,
    recall_count INTEGER NOT NULL DEFAULT 0,
    last_recalled_at TEXT,
    used INTEGER NOT NULL DEFAULT 0,
    irrelevant INTEGER NOT NULL DEFAULT 0,
    wrong INTEGER NOT NULL DEFAULT 0,
    last_used_at TEXT
);
"#;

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
    superseded_by TEXT,
    used INTEGER NOT NULL DEFAULT 0,
    irrelevant INTEGER NOT NULL DEFAULT 0,
    wrong INTEGER NOT NULL DEFAULT 0,
    last_used_at TEXT,
    file_mtime INTEGER NOT NULL DEFAULT 0,
    file_len INTEGER NOT NULL DEFAULT 0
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
CREATE TABLE IF NOT EXISTS ratings (
    note_id TEXT NOT NULL,
    verdict TEXT NOT NULL,
    comment TEXT NOT NULL DEFAULT '',
    who TEXT NOT NULL DEFAULT '',
    at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS ratings_note ON ratings(note_id);
"#;

const COLS: &str = "id, scope, title, body, tags, author, source, refs, status, created_at, updated_at, recall_count, last_recalled_at, meta, supersedes, superseded_by, used, irrelevant, wrong, last_used_at";

struct VecEntry {
    active: bool,
    v: Vec<f32>,
}

struct VecIndex {
    model: String,
    entries: HashMap<String, VecEntry>,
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
    let n = |i| r.get::<_, i64>(i).map(|v| v.max(0) as u64);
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
        recall_count: n(11)?,
        last_recalled_at: r.get::<_, Option<String>>(12)?.map(|s| ts(&s)),
        meta: json_of(&r.get::<_, String>(13)?),
        supersedes: r.get(14)?,
        superseded_by: r.get(15)?,
        used: n(16)?,
        irrelevant: n(17)?,
        wrong: n(18)?,
        last_used_at: r.get::<_, Option<String>>(19)?.map(|s| ts(&s)),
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

impl ScopeDb {
    /// Open (or create) the index at `path`. An index of another version is emptied.
    pub fn open(path: &Path, scope: Scope) -> Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        }
        let conn = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if version != INDEX_VERSION {
            // The counters live only here: park them in `counters_carry` before the drop. An
            // index too old to have the columns has nothing to carry.
            conn.execute_batch(CARRY_SCHEMA)?;
            let _ = conn.execute(
                "INSERT OR REPLACE INTO counters_carry SELECT id, recall_count, last_recalled_at, used, irrelevant, wrong, last_used_at FROM notes WHERE recall_count > 0 OR used > 0 OR irrelevant > 0 OR wrong > 0",
                [],
            );
            conn.execute_batch(DROP_ALL)?;
            conn.pragma_update(None, "user_version", INDEX_VERSION)?;
        }
        conn.execute_batch(SCHEMA)?;
        conn.execute_batch(CARRY_SCHEMA)?;
        Ok(ScopeDb { scope, path: path.to_path_buf(), conn: Mutex::new(conn), vecs: Mutex::new(None) })
    }

    pub fn scope(&self) -> Scope {
        self.scope
    }

    fn conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        lock(&self.conn)
    }

    fn write_fts(c: &Connection, rowid: i64, n: &Note) -> Result<()> {
        c.execute("DELETE FROM notes_fts WHERE rowid = ?1", params![rowid])?;
        c.execute(
            "INSERT INTO notes_fts(rowid, title, body, tags) VALUES (?1, ?2, ?3, ?4)",
            params![rowid, n.title, n.body, n.tags.join(" ")],
        )?;
        Ok(())
    }

    /// Ids and file stamps of the indexed notes.
    pub fn stamps(&self) -> Result<HashMap<String, FileStamp>> {
        let c = self.conn();
        let mut st = c.prepare("SELECT id, file_mtime, file_len FROM notes")?;
        let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, FileStamp { mtime_ns: r.get(1)?, len: r.get(2)? })))?;
        rows.collect::<Result<_, _>>().map_err(Into::into)
    }

    /// Index a note (new or changed on disk). The counters of an indexed note are kept;
    /// its vector is dropped when the text changed (the caller sets a new one).
    /// Returns `true` when the text changed or the note is new.
    pub fn upsert(&self, n: &Note, stamp: FileStamp) -> Result<bool> {
        let c = self.conn();
        let tx = c.unchecked_transaction()?;
        let old: Option<(i64, String, String)> = tx
            .query_row("SELECT rowid, title, body FROM notes WHERE id = ?1", params![n.id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .optional()?;
        let norm = super::guard::normalize_title(&n.title);
        let (rowid, text_changed) = match old {
            Some((rowid, old_title, old_body)) => {
                tx.execute(
                    "UPDATE notes SET title=?2, norm_title=?3, body=?4, tags=?5, author=?6, source=?7, refs=?8, status=?9, created_at=?10, updated_at=?11, meta=?12, supersedes=?13, superseded_by=?14, file_mtime=?15, file_len=?16 WHERE id=?1",
                    params![
                        n.id,
                        n.title,
                        norm,
                        n.body,
                        serde_json::to_string(&n.tags)?,
                        serde_json::to_string(&n.author)?,
                        serde_json::to_string(&n.source)?,
                        serde_json::to_string(&n.refs)?,
                        n.status.as_str(),
                        n.created_at.to_rfc3339(),
                        n.updated_at.to_rfc3339(),
                        serde_json::to_string(&n.meta)?,
                        n.supersedes,
                        n.superseded_by,
                        stamp.mtime_ns,
                        stamp.len,
                    ],
                )?;
                let changed = old_title != n.title || old_body != n.body;
                if changed {
                    tx.execute("DELETE FROM embeddings WHERE note_id = ?1", params![n.id])?;
                }
                (rowid, changed)
            }
            None => {
                tx.execute(
                    &format!("INSERT INTO notes ({COLS}, norm_title, file_mtime, file_len) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23)"),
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
                        n.used as i64,
                        n.irrelevant as i64,
                        n.wrong as i64,
                        n.last_used_at.map(|t| t.to_rfc3339()),
                        norm,
                        stamp.mtime_ns,
                        stamp.len,
                    ],
                )?;
                // A note re-indexed after a schema bump gets its carried counters back.
                tx.execute(
                    "UPDATE notes SET recall_count=c.recall_count, last_recalled_at=c.last_recalled_at, used=c.used, irrelevant=c.irrelevant, wrong=c.wrong, last_used_at=c.last_used_at FROM counters_carry c WHERE notes.id = ?1 AND c.id = notes.id",
                    params![n.id],
                )?;
                tx.execute("DELETE FROM counters_carry WHERE id = ?1", params![n.id])?;
                (tx.last_insert_rowid(), true)
            }
        };
        Self::write_fts(&tx, rowid, n)?;
        tx.commit()?;
        drop(c);
        if text_changed {
            if let Some(ix) = lock(&self.vecs).as_mut() {
                ix.entries.remove(&n.id);
            }
        }
        self.sync_vec_status(&n.id, n.status);
        Ok(text_changed)
    }

    fn sync_vec_status(&self, id: &str, status: Status) {
        if let Some(ix) = lock(&self.vecs).as_mut() {
            if let Some(e) = ix.entries.get_mut(id) {
                e.active = status == Status::Active;
            }
        }
    }

    /// A note row by full id or by unique id prefix (at least 4 characters).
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

    /// Drop a note from the index (its file is gone).
    pub fn remove(&self, id: &str) -> Result<bool> {
        let c = self.conn();
        let tx = c.unchecked_transaction()?;
        let rowid: Option<i64> = tx.query_row("SELECT rowid FROM notes WHERE id = ?1", params![id], |r| r.get(0)).optional()?;
        let Some(rowid) = rowid else { return Ok(false) };
        tx.execute("DELETE FROM notes_fts WHERE rowid = ?1", params![rowid])?;
        tx.execute("DELETE FROM embeddings WHERE note_id = ?1", params![id])?;
        tx.execute("DELETE FROM ratings WHERE note_id = ?1", params![id])?;
        tx.execute("DELETE FROM notes WHERE id = ?1", params![id])?;
        tx.commit()?;
        drop(c);
        if let Some(ix) = lock(&self.vecs).as_mut() {
            ix.entries.remove(id);
        }
        Ok(true)
    }

    /// Indexed notes, newest first (what the UI lists show).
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

    /// Carry the counters of an older revision over to its successor.
    pub fn copy_counters(&self, from: &Note, to_id: &str) -> Result<()> {
        let c = self.conn();
        c.execute(
            "UPDATE notes SET recall_count=?2, last_recalled_at=?3, used=?4, irrelevant=?5, last_used_at=?6 WHERE id=?1",
            params![to_id, from.recall_count as i64, from.last_recalled_at.map(|t| t.to_rfc3339()), from.used as i64, from.irrelevant as i64, from.last_used_at.map(|t| t.to_rfc3339())],
        )?;
        Ok(())
    }

    /// Record feedback on a note; returns `false` for an unknown id.
    pub fn rate(&self, id: &str, verdict: Verdict, comment: &str, who: &str) -> Result<bool> {
        let c = self.conn();
        let now = Utc::now().to_rfc3339();
        let col = match verdict {
            Verdict::Used => "used",
            Verdict::Irrelevant => "irrelevant",
            Verdict::Wrong => "wrong",
        };
        let n = c.execute(&format!("UPDATE notes SET {col} = {col} + 1 WHERE id = ?1"), params![id])?;
        if n == 0 {
            return Ok(false);
        }
        if verdict == Verdict::Used {
            c.execute("UPDATE notes SET last_used_at = ?2 WHERE id = ?1", params![id, now])?;
        }
        c.execute("INSERT INTO ratings(note_id, verdict, comment, who, at) VALUES (?1,?2,?3,?4,?5)", params![id, verdict.as_str(), comment, who, now])?;
        Ok(true)
    }

    /// Comments of the ratings with `verdict` for a note, newest first.
    pub fn rating_comments(&self, id: &str, verdict: Verdict) -> Result<Vec<String>> {
        let c = self.conn();
        let mut st = c.prepare("SELECT comment FROM ratings WHERE note_id = ?1 AND verdict = ?2 AND comment <> '' ORDER BY at DESC LIMIT 5")?;
        let rows = st.query_map(params![id, verdict.as_str()], |r| r.get::<_, String>(0))?;
        rows.collect::<Result<_, _>>().map_err(Into::into)
    }

    /// The note was checked and is fine: forget the `wrong` reports.
    pub fn clear_wrong(&self, id: &str) -> Result<()> {
        let c = self.conn();
        c.execute("UPDATE notes SET wrong = 0 WHERE id = ?1", params![id])?;
        c.execute("DELETE FROM ratings WHERE note_id = ?1 AND verdict = 'wrong'", params![id])?;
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

    /// All active or pending notes with this normalised title, newest first.
    pub fn find_all_by_norm_title(&self, norm: &str) -> Result<Vec<Note>> {
        let c = self.conn();
        let scope = self.scope;
        let mut st = c.prepare_cached(&format!("SELECT {COLS} FROM notes WHERE norm_title = ?1 AND status IN ('active','pending_approval') ORDER BY updated_at DESC"))?;
        let rows = st.query_map(params![norm], |r| row_note(scope, r))?;
        rows.collect::<std::result::Result<Vec<_>, _>>().map_err(Into::into)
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

    /// Lock order: `vecs` first, then `conn` (loading the index below takes `conn`
    /// while `vecs` is held). Never take `vecs` while holding `conn`.
    fn with_index<T>(&self, model: &str, f: impl FnOnce(&mut VecIndex) -> T) -> Result<T> {
        let mut g = lock(&self.vecs);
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

    /// Vectors of `model` of the active notes: `(id, unit vector)`.
    pub fn active_vectors(&self, model: &str) -> Result<Vec<(String, Vec<f32>)>> {
        self.with_index(model, |ix| ix.entries.iter().filter(|(_, e)| e.active).map(|(id, e)| (id.clone(), e.v.clone())).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn note(id: &str, title: &str, body: &str) -> Note {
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
            used: 0,
            irrelevant: 0,
            wrong: 0,
            last_used_at: None,
            meta: Meta::default(),
            supersedes: None,
            superseded_by: None,
        }
    }

    fn db() -> ScopeDb {
        let dir = std::env::temp_dir().join(format!("forge-kdb-{}", rand::random::<u64>()));
        ScopeDb::open(&dir.join("k.db"), Scope::Project).unwrap()
    }

    fn put(d: &ScopeDb, n: &Note) {
        d.upsert(n, FileStamp::default()).unwrap();
    }

    #[test]
    fn edit_distances() {
        assert_eq!(edit_distance("kubernets", "kubernet", 2), Some(1));
        assert_eq!(edit_distance("abc", "xyz", 1), None);
        assert_eq!(edit_distance("same", "same", 1), Some(0));
    }

    #[test]
    fn upsert_get_fts_remove_and_counters_survive_updates() {
        let d = db();
        put(&d, &note("aaaa1111", "Merge worktree", "merge_worktree rebases the branch"));
        put(&d, &note("bbbb2222", "Other", "nothing here"));
        let hits = d.fts("\"merge\" OR \"worktree\"", 5).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].0, "aaaa1111");
        assert!(hits[0].2.contains('⟦'));
        assert_eq!(d.get("aaaa").unwrap().unwrap().id, "aaaa1111"); // prefix
        assert!(d.rate("aaaa1111", Verdict::Used, "", "t").unwrap());
        let mut n = d.get("aaaa1111").unwrap().unwrap();
        n.body = "totally different".into();
        assert!(d.upsert(&n, FileStamp { mtime_ns: 5, len: 5 }).unwrap());
        assert_eq!(d.get("aaaa1111").unwrap().unwrap().used, 1, "counters are the index's own");
        assert_eq!(d.stamps().unwrap()["aaaa1111"], FileStamp { mtime_ns: 5, len: 5 });
        assert!(d.fts("\"rebases\"", 5).unwrap().is_empty());
        assert_eq!(d.fts("\"different\"", 5).unwrap().len(), 1);
        assert!(d.remove("aaaa1111").unwrap());
        assert!(d.fts("\"different\"", 5).unwrap().is_empty());
        assert_eq!(d.counts().unwrap().active, 1);
    }

    #[test]
    fn vectors_follow_status_and_text() {
        let d = db();
        put(&d, &note("n1", "a", "b"));
        d.set_vector("n1", "m", &[1.0, 0.0]).unwrap();
        assert_eq!(d.vector_search(&[1.0, 0.0], "m", 5).unwrap().len(), 1);
        let mut n = d.get("n1").unwrap().unwrap();
        n.status = Status::Archived;
        put(&d, &n);
        assert!(d.vector_search(&[1.0, 0.0], "m", 5).unwrap().is_empty());
        n.status = Status::Active;
        put(&d, &n);
        assert_eq!(d.vector_search(&[1.0, 0.0], "m", 5).unwrap().len(), 1);
        n.body = "changed".into();
        put(&d, &n);
        assert!(d.vector_search(&[1.0, 0.0], "m", 5).unwrap().is_empty());
        assert_eq!(d.needing_vectors("m", 10).unwrap().len(), 1);
    }

    #[test]
    fn similar_terms_find_typos_and_prefixes() {
        let d = db();
        put(&d, &note("n1", "Kubernetes ingress", "configuring deployments"));
        assert!(!d.similar_terms("kubernets", 3).unwrap().is_empty());
        assert!(!d.similar_terms("deploymnts", 3).unwrap().is_empty());
        assert!(d.similar_terms("banana", 3).unwrap().is_empty());
    }

    #[test]
    fn an_index_of_another_version_is_rebuilt_not_trusted() {
        let dir = std::env::temp_dir().join(format!("forge-kdb-{}", rand::random::<u64>()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("old.db");
        {
            // The layout of the first (SQLite-as-store) version: a `notes` table without the new columns.
            let c = Connection::open(&path).unwrap();
            c.execute_batch("CREATE TABLE notes (id TEXT PRIMARY KEY, title TEXT); INSERT INTO notes VALUES ('x','old');").unwrap();
        }
        let d = ScopeDb::open(&path, Scope::Project).unwrap();
        assert_eq!(d.counts().unwrap().active, 0);
        put(&d, &note("n1", "a", "b"));
        assert_eq!(d.list(&ListFilter::default()).unwrap().len(), 1);
    }

    #[test]
    fn a_version_bump_keeps_counters_and_ratings() {
        let dir = std::env::temp_dir().join(format!("forge-kdb-{}", rand::random::<u64>()));
        let path = dir.join("k.db");
        {
            let d = ScopeDb::open(&path, Scope::Project).unwrap();
            put(&d, &note("n1", "a", "b"));
            assert!(d.rate("n1", Verdict::Used, "great", "t").unwrap());
            assert!(d.rate("n1", Verdict::Wrong, "stale", "t").unwrap());
            d.bump_recalled(&["n1".to_string()]).unwrap();
            d.conn().pragma_update(None, "user_version", INDEX_VERSION - 1).unwrap();
        }
        let d = ScopeDb::open(&path, Scope::Project).unwrap();
        assert_eq!(d.counts().unwrap().active, 0, "the index itself was rebuilt");
        put(&d, &note("n1", "a", "b")); // the sync re-reads the note file
        let n = d.get("n1").unwrap().unwrap();
        assert_eq!((n.used, n.wrong, n.recall_count), (1, 1, 1));
        assert!(n.last_used_at.is_some() && n.last_recalled_at.is_some());
        assert_eq!(d.rating_comments("n1", Verdict::Used).unwrap(), vec!["great".to_string()]);
    }
}
