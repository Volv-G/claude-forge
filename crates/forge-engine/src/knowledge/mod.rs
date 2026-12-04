//! The knowledge base: notes agents keep instead of re-investigating, searched
//! by hybrid full-text + vector search. See docs/knowledge.md.
//!
//! Everything here blocks (SQLite, embedding, git): call it from
//! `spawn_blocking`, or through [`Knowledge::run`].

pub mod embed;
pub mod fresh;
pub mod guard;
pub mod consolidate;
pub mod files;
pub mod scope;
pub mod store;
pub mod types;

use crate::projects::ProjectStore;
use crate::questions::{Question, QuestionStatus};
use anyhow::{anyhow, bail, Result};
use chrono::Utc;
use embed::{Embedder, ModelState};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use scope::ScopeStore;
use store::ScopeDb;
pub use consolidate::{Change, RateOut};
pub use types::*;

/// Lock a mutex, recovering the guard if another thread panicked while holding it
/// (the data behind these locks stays usable: caches, counters and handles).
pub(crate) fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// A note is auto-recalled when its cosine similarity reaches this...
pub const MIN_COSINE: f32 = 0.38;
/// ...or its BM25 score (title matches weigh 8x) reaches this.
pub const MIN_BM25: f64 = 4.0;
/// Vector candidates below this cosine are not results at all.
const FLOOR_COSINE: f32 = 0.2;
/// Cosine above which a new note is a duplicate of an existing one.
pub const DUPLICATE_COSINE: f32 = 0.9;
/// Hard cap of the auto-recall block, in characters.
pub const AUTO_RECALL_CHARS: usize = 1500;
const RRF_K: f64 = 60.0;
const CANDIDATES: usize = 50;
const MODEL_RETRY: std::time::Duration = std::time::Duration::from_secs(600);
const SYNC_INTERVAL: std::time::Duration = std::time::Duration::from_secs(60);

pub const INVESTIGATE_PIPELINE_NAME: &str = "investigate";
pub const INVESTIGATE_PIPELINE: &str = include_str!("investigate.yaml");
pub const CONSOLIDATE_PIPELINE_NAME: &str = "consolidate";
pub const CONSOLIDATE_PIPELINE: &str = include_str!("consolidate.yaml");
/// Cosine above which two notes are candidates for a merge by the consolidation.
pub const CLUSTER_COSINE: f32 = 0.85;
/// Most topic wiki pages a consolidation maintains.
pub const MAX_WIKI_PAGES: usize = 10;
/// `Worker::kind` of the only role that writes knowledge.
pub const KIND_INVESTIGATOR: &str = "investigator";
pub const NOT_INVESTIGATOR: &str = "only the investigator records knowledge; ask it via the `investigate` pipeline";

/// Preconditions of starting one of the knowledge pipelines (`investigate`, `consolidate`):
/// the project needs an investigator worker for them to run as. Other pipelines (and
/// inline ones) pass.
pub fn check_run_preconditions(pipeline: &str, inline: bool, arguments: &serde_json::Map<String, Value>, project: Option<&crate::projects::Project>) -> std::result::Result<(), String> {
    if inline || (pipeline != INVESTIGATE_PIPELINE_NAME && pipeline != CONSOLIDATE_PIPELINE_NAME) {
        return Ok(());
    }
    let worker = arguments.get("worker").and_then(Value::as_str).unwrap_or("investigator");
    match project.map(|p| p.workers.get(worker)) {
        Some(Some(w)) if w.kind.as_deref() == Some(KIND_INVESTIGATOR) => return Ok(()),
        // Missing and named like the built-in type: the run creates it from the type.
        Some(None) if worker == KIND_INVESTIGATOR => return Ok(()),
        _ => {}
    }
    Err(format!(
        "this project has no investigator worker `{worker}`: create it first, e.g. define_worker(name: \"{worker}\", type: \"investigator\")"
    ))
}

#[derive(Debug, Clone)]
struct ModelInfo {
    state: ModelState,
    name: Option<String>,
    dim: Option<usize>,
    error: Option<String>,
}

pub struct Knowledge {
    data_dir: PathBuf,
    projects: Arc<ProjectStore>,
    scopes: Mutex<HashMap<String, Arc<ScopeStore>>>,
    /// Global changes a consolidation run proposes, by run id (see `submit_global_changes`).
    proposals: Mutex<HashMap<String, Vec<Change>>>,
    /// Held while a saved batch is read and removed, so a batch is claimed by one caller only.
    batch_claim: Mutex<()>,
    embedder: RwLock<Option<Arc<dyn Embedder>>>,
    model: Mutex<ModelInfo>,
    fresh: fresh::Freshness,
    started: AtomicBool,
}

/// What `remember` was asked to write.
#[derive(Debug, Clone)]
pub struct RememberReq {
    pub project: String,
    pub scope: Scope,
    pub title: String,
    pub body: String,
    pub tags: Vec<String>,
    pub refs: Refs,
    pub update_id: Option<String>,
    pub author: Author,
    pub source: Source,
}

#[derive(Debug, Clone)]
pub struct RememberOut {
    pub note: Note,
    /// An existing note was updated instead of a new one created.
    pub updated: bool,
    /// A global note waits for the user's approval.
    pub pending_approval: bool,
    /// A global duplicate exists: nothing was written.
    pub duplicate_of: Option<String>,
}

/// User edits of a note.
#[derive(Debug, Clone, Default)]
pub struct NotePatch {
    pub title: Option<String>,
    pub body: Option<String>,
    pub tags: Option<Vec<String>>,
    pub refs: Option<Refs>,
    pub status: Option<Status>,
    /// Who makes the edit: a new revision then has this author when it differs from the
    /// previous one (the previous author is kept as `original_author`).
    pub author: Option<Author>,
}

#[derive(Debug, Clone)]
pub struct AutoRecall {
    pub block: String,
    pub ids: Vec<String>,
}

const STOP: &[&str] = &[
    "the", "and", "for", "with", "that", "this", "from", "are", "was", "not", "you", "your", "can", "has", "have", "but", "will", "how", "what", "when",
    "why", "into", "then", "than", "its", "our", "all", "any", "out", "one", "per", "via", "should", "would", "could", "also", "there", "their", "they",
    "them", "been", "were", "which", "who", "whom", "does", "did", "doing", "just", "more", "most", "some", "such", "only", "very", "about", "after",
    "before", "while", "where", "over", "under", "again", "once", "here", "these", "those", "each", "other", "own", "same", "too", "his", "her", "him",
];

/// Distinctive lowercase words of a query (at most 40).
pub fn query_words(q: &str) -> Vec<String> {
    let mut words: Vec<String> = Vec::new();
    for w in q.split(|c: char| !c.is_alphanumeric()) {
        let w = w.to_lowercase();
        if w.chars().count() < 2 || STOP.contains(&w.as_str()) || words.contains(&w) {
            continue;
        }
        words.push(w);
    }
    if words.len() > 40 {
        // Long texts (prompts): keep the longest, most distinctive words.
        let mut idx: Vec<usize> = (0..words.len()).collect();
        idx.sort_by_key(|&i| std::cmp::Reverse(words[i].chars().count()));
        idx.truncate(40);
        idx.sort();
        words = idx.into_iter().map(|i| words[i].clone()).collect();
    }
    words
}

/// FTS5 MATCH expression: every word, plus identifiers (`merge_worktree`) as phrases,
/// plus prefix matches for `extra` (typo corrections).
pub fn fts_expr(q: &str, extra: &[String]) -> String {
    let mut parts: Vec<String> = query_words(q).into_iter().map(|w| format!("\"{w}\"")).collect();
    let mut phrases = 0;
    for chunk in q.split_whitespace().filter(|c| c.len() <= 60) {
        let toks: Vec<String> = chunk.split(|c: char| !c.is_alphanumeric()).filter(|t| !t.is_empty()).map(str::to_lowercase).collect();
        if toks.len() >= 2 && phrases < 8 {
            parts.push(format!("\"{}\"", toks.join(" ")));
            phrases += 1;
        }
    }
    // Index terms are stems, and the tokenizer stems query terms again (deploy -> deploi):
    // search by a prefix that no stemming step touches.
    parts.extend(extra.iter().map(|t| {
        let mut p: String = t.chars().take(t.chars().count().saturating_sub(1).max(3)).collect();
        while p.chars().count() > 3 && p.ends_with(['y', 'i']) {
            p.pop();
        }
        format!("\"{p}\"*")
    }));
    parts.join(" OR ")
}

fn excerpt(body: &str, max: usize) -> String {
    let t: String = body.split_whitespace().collect::<Vec<_>>().join(" ");
    if t.chars().count() <= max {
        t
    } else {
        format!("{}…", t.chars().take(max).collect::<String>())
    }
}

fn hit_from(n: &Note, snippet: String, score: f64, cosine: Option<f32>, bm25: Option<f64>) -> Hit {
    Hit {
        id: n.id.clone(),
        scope: n.scope,
        title: n.title.clone(),
        snippet,
        score,
        cosine,
        bm25,
        tags: n.tags.clone(),
        author: n.author.clone(),
        source: n.source.clone(),
        refs: n.refs.clone(),
        status: n.status,
        created_at: n.created_at,
        updated_at: n.updated_at,
        age_days: (Utc::now() - n.updated_at).num_days().max(0),
        recall_count: n.recall_count,
        used: n.used,
        irrelevant: n.irrelevant,
        wrong: n.wrong,
        stale: None,
    }
}

/// Relevant enough to push into a prompt unasked.
pub fn is_relevant(h: &Hit) -> bool {
    h.cosine.is_some_and(|c| c >= MIN_COSINE) || h.bm25.is_some_and(|b| b >= MIN_BM25)
}

fn short_id(id: &str) -> &str {
    id.get(..8).unwrap_or(id)
}

/// The "Relevant knowledge" block for a system prompt: at most `cap` characters.
/// Returns the text and the ids of the notes that fit.
pub fn render_block(hits: &[Hit], cap: usize) -> Option<(String, Vec<String>)> {
    let header = "## Relevant knowledge\nNotes from the project's knowledge base that may help here (they can be outdated: verify what matters; `get_note` shows a whole note, `recall` searches). When done, rate notes you relied on (`used`) or that were irrelevant or wrong with `rate_note` (id, verdict): one short line.\n";
    let mut out = header.to_string();
    let mut used = out.chars().count();
    let mut ids = Vec::new();
    for h in hits {
        let marker = match (h.stale == Some(true), h.tags.iter().any(|t| t == WIKI_TAG)) {
            (true, _) => ", STALE: referenced files changed since",
            (false, true) => ", topic page",
            _ => "",
        };
        let head = format!("- **{}** ({}, id `{}`{marker}): ", excerpt(&h.title, 80), h.scope.as_str(), short_id(&h.id));
        let room = cap.saturating_sub(used + head.chars().count() + 1);
        if room < 40 {
            break;
        }
        let snippet = excerpt(&h.snippet.replace(['⟦', '⟧'], ""), room.min(240));
        let line = format!("{head}{snippet}\n");
        used += line.chars().count();
        out.push_str(&line);
        ids.push(h.id.clone());
    }
    if ids.is_empty() {
        return None;
    }
    Some((out, ids))
}

/// The hits to push into a prompt: relevant ones, never those agents keep calling irrelevant,
/// ranked by score times usefulness, topic wiki pages (which summarise) first. At most `k`.
pub fn rank_for_auto_recall(hits: Vec<Hit>, k: usize) -> Vec<Hit> {
    let mut hits: Vec<Hit> = hits.into_iter().filter(|h| is_relevant(h) && !auto_excluded(h.used, h.irrelevant)).collect();
    for h in &mut hits {
        h.score *= usefulness(h.used, h.irrelevant);
    }
    hits.sort_by(|a, b| b.score.total_cmp(&a.score));
    hits.sort_by_key(|h| !h.tags.iter().any(|t| t == WIKI_TAG)); // stable: wiki first
    hits.truncate(k);
    hits
}

/// Run `f` on a blocking thread when inside a Tokio runtime, else inline.
pub fn run_blocking(f: impl FnOnce() + Send + 'static) {
    match tokio::runtime::Handle::try_current() {
        Ok(h) => {
            h.spawn_blocking(f);
        }
        Err(_) => f(),
    }
}

impl Knowledge {
    pub fn new(data_dir: &Path, projects: Arc<ProjectStore>) -> Arc<Self> {
        Arc::new(Knowledge {
            data_dir: data_dir.to_path_buf(),
            projects,
            scopes: Mutex::new(HashMap::new()),
            proposals: Mutex::new(HashMap::new()),
            batch_claim: Mutex::new(()),
            embedder: RwLock::new(None),
            model: Mutex::new(ModelInfo { state: ModelState::NotStarted, name: None, dim: None, error: None }),
            fresh: fresh::Freshness::default(),
            started: AtomicBool::new(false),
        })
    }

    /// Run blocking knowledge work off the async runtime.
    pub async fn run<T: Send + 'static>(self: &Arc<Self>, f: impl FnOnce(&Knowledge) -> T + Send + 'static) -> T {
        let k = self.clone();
        tokio::task::spawn_blocking(move || f(&k)).await.expect("knowledge task panicked")
    }

    pub fn model_dir(&self) -> PathBuf {
        std::env::var_os("FORGE_KNOWLEDGE_MODEL_DIR").map(PathBuf::from).unwrap_or_else(|| self.data_dir.join("models"))
    }

    // -- model ---------------------------------------------------------------

    /// Use `e` for embeddings (the model is ready).
    pub fn set_embedder(&self, e: Arc<dyn Embedder>) {
        *lock(&self.model) = ModelInfo { state: ModelState::Ready, name: Some(e.model()), dim: Some(e.dim()), error: None };
        *self.embedder.write().unwrap() = Some(e);
    }

    pub fn embedder(&self) -> Option<Arc<dyn Embedder>> {
        self.embedder.read().unwrap().clone()
    }

    pub fn model_state(&self) -> ModelState {
        lock(&self.model).state
    }

    /// Load the local model on a background thread (downloading it on first use),
    /// then embed notes without vectors. Retries every 10 minutes while unavailable.
    pub fn start_model(self: &Arc<Self>) {
        if self.started.swap(true, Ordering::SeqCst) {
            return;
        }
        let k = self.clone();
        let spawned = std::thread::Builder::new().name("knowledge-model".into()).spawn(move || loop {
            if k.embedder().is_none() {
                lock(&k.model).state = ModelState::Downloading;
                let dir = k.model_dir();
                tracing::info!("knowledge: loading the embedding model from {}", dir.display());
                match embed::FastEmbedder::load(&dir) {
                    Ok(e) => {
                        k.set_embedder(Arc::new(e));
                        tracing::info!("knowledge: embedding model ready");
                    }
                    Err(e) => {
                        tracing::warn!("knowledge: embedding model unavailable, using full-text search only: {e:#}");
                        let mut m = lock(&k.model);
                        m.state = ModelState::Unavailable;
                        m.error = Some(format!("{e:#}"));
                        drop(m);
                        std::thread::sleep(MODEL_RETRY);
                        continue;
                    }
                }
            }
            if let Err(e) = k.backfill() {
                tracing::warn!("knowledge: embedding existing notes: {e:#}");
            }
            break;
        });
        if let Err(e) = spawned {
            tracing::warn!("knowledge: could not start the model thread: {e}");
        }
        // Note files are the source of truth: pick up edits made outside Forge (at startup,
        // then every minute) and embed what changed.
        let k = self.clone();
        let synced = std::thread::Builder::new().name("knowledge-sync".into()).spawn(move || loop {
            k.sync_all();
            if let Err(e) = k.backfill() {
                tracing::warn!("knowledge: embedding changed notes: {e:#}");
            }
            std::thread::sleep(SYNC_INTERVAL);
        });
        if let Err(e) = synced {
            tracing::warn!("knowledge: could not start the index sync thread: {e}");
        }
    }

    // -- scopes --------------------------------------------------------------

    /// The directory of a scope: `notes/` (the files) and `index.db` (the search index).
    fn scope_dir(&self, scope: Scope, project: &str) -> PathBuf {
        match scope {
            Scope::Global => self.data_dir.join("knowledge"),
            Scope::Project => self.projects.dir(project).join("knowledge"),
        }
    }

    /// The store of a scope; `None` if it doesn't exist yet. Never creates it.
    fn db_opt(&self, scope: Scope, project: &str) -> Result<Option<Arc<ScopeStore>>> {
        self.open_scope(scope, project, false)
    }

    /// The store of a scope, created if it doesn't exist yet.
    fn db_create(&self, scope: Scope, project: &str) -> Result<Arc<ScopeStore>> {
        self.open_scope(scope, project, true)?.ok_or_else(|| anyhow!("the knowledge store of this scope could not be created"))
    }

    /// The store of a scope; `None` if it doesn't exist yet and `create` is false.
    /// Files changed outside Forge are noticed here (at most every couple of seconds).
    fn open_scope(&self, scope: Scope, project: &str, create: bool) -> Result<Option<Arc<ScopeStore>>> {
        if scope == Scope::Project && self.projects.get(project).is_none() {
            bail!("project `{project}` not found");
        }
        let key = match scope {
            Scope::Global => "global".to_string(),
            Scope::Project => format!("p:{project}"),
        };
        let dir = self.scope_dir(scope, project);
        let (db, fresh_open) = {
            let mut scopes = lock(&self.scopes);
            if let Some(db) = scopes.get(&key) {
                if ScopeStore::exists(&dir) || create {
                    (db.clone(), false)
                } else {
                    scopes.remove(&key); // deleted from under us
                    return Ok(None);
                }
            } else {
                if !ScopeStore::exists(&dir) && !create {
                    return Ok(None);
                }
                let db = Arc::new(ScopeStore::open(scope, &dir)?);
                scopes.insert(key, db.clone());
                (db, true)
            }
        };
        if !fresh_open {
            if let Some(rep) = db.maybe_sync() {
                self.embed_changed(&db, &rep.changed);
            }
        }
        Ok(Some(db))
    }

    /// Embed a few notes whose text changed on disk (many: the background job does it).
    fn embed_changed(&self, db: &ScopeStore, ids: &[String]) {
        if ids.len() > 8 || self.embedder().is_none() {
            return;
        }
        for id in ids {
            if let Ok(Some(n)) = db.get(id) {
                self.embed_note(db, &n);
            }
        }
    }

    /// Re-read the files of a scope (all of them, changed or not) into the index and
    /// embed what lacks a vector. Returns the number of notes indexed.
    pub fn reindex(&self, scope: Scope, project: &str) -> Result<usize> {
        let Some(db) = self.db_opt(scope, project)? else { return Ok(0) };
        let rep = db.sync(true)?;
        self.backfill()?;
        Ok(rep.indexed)
    }

    /// Look for note files changed outside Forge in every scope (startup, periodically).
    pub fn sync_all(&self) {
        let mut stores: Vec<Arc<ScopeStore>> = Vec::new();
        for scope_project in std::iter::once(None).chain(self.projects.list().into_iter().map(|p| Some(p.id))) {
            let r = match &scope_project {
                None => self.db_opt(Scope::Global, ""),
                Some(p) => self.db_opt(Scope::Project, p),
            };
            match r {
                Ok(Some(db)) => stores.push(db),
                Ok(None) => {}
                Err(e) => tracing::warn!("knowledge: opening a scope: {e:#}"),
            }
        }
        for db in stores {
            match db.sync(false) {
                Ok(rep) if rep.indexed + rep.removed > 0 => tracing::info!("knowledge: re-indexed {} note(s), dropped {}", rep.indexed, rep.removed),
                Ok(_) => {}
                Err(e) => tracing::warn!("knowledge: syncing the index: {e:#}"),
            }
        }
    }

    fn selected(sel: ScopeSel) -> Vec<Scope> {
        match sel {
            ScopeSel::Project => vec![Scope::Project],
            ScopeSel::Global => vec![Scope::Global],
            ScopeSel::Both => vec![Scope::Project, Scope::Global],
        }
    }

    fn all_dbs(&self) -> Vec<(String, Arc<ScopeStore>)> {
        let mut out = Vec::new();
        if let Ok(Some(g)) = self.db_opt(Scope::Global, "") {
            out.push(("global".to_string(), g));
        }
        for p in self.projects.list() {
            if let Ok(Some(d)) = self.db_opt(Scope::Project, &p.id) {
                out.push((p.id, d));
            }
        }
        out
    }

    fn embed_one(&self, text: &str) -> Option<(String, Vec<f32>)> {
        let e = self.embedder()?;
        match e.embed(&[text.to_string()]) {
            Ok(mut v) => v.pop().map(|v| (e.model(), v)),
            Err(err) => {
                tracing::warn!("knowledge: embedding failed: {err:#}");
                None
            }
        }
    }

    fn note_text(title: &str, body: &str) -> String {
        format!("{title}\n{body}")
    }

    fn embed_note(&self, db: &ScopeStore, n: &Note) {
        if let Some((model, v)) = self.embed_one(&Self::note_text(&n.title, &n.body)) {
            if let Err(e) = db.set_vector(&n.id, &model, &v) {
                tracing::warn!("knowledge: storing a vector: {e:#}");
            }
        }
    }

    /// Embed notes that have no vector of the current model (new notes written while
    /// the model was unavailable, notes made by another model).
    pub fn backfill(&self) -> Result<usize> {
        let Some(e) = self.embedder() else { return Ok(0) };
        let model = e.model();
        let mut done = 0;
        for (_, db) in self.all_dbs() {
            loop {
                let batch = db.needing_vectors(&model, 32)?;
                if batch.is_empty() {
                    break;
                }
                let texts: Vec<String> = batch.iter().map(|(_, t)| t.clone()).collect();
                let vecs = e.embed(&texts)?;
                for ((id, _), v) in batch.iter().zip(vecs) {
                    db.set_vector(id, &model, &v)?;
                    done += 1;
                }
            }
        }
        Ok(done)
    }

    // -- search --------------------------------------------------------------

    fn search_scope(&self, db: &ScopeDb, query: &str, q: Option<&(String, Vec<f32>)>, o: &RecallOpts) -> Result<Vec<Hit>> {
        let expr = fts_expr(query, &[]);
        let mut fts = db.fts(&expr, CANDIDATES)?;
        if fts.len() < o.k.max(3) {
            // Typos and word fragments: add close terms of the index.
            let mut extra: Vec<String> = Vec::new();
            for w in query_words(query).into_iter().take(10) {
                extra.extend(db.similar_terms(&w, 3)?);
            }
            extra.dedup();
            if !extra.is_empty() {
                fts = db.fts(&fts_expr(query, &extra), CANDIDATES)?;
            }
        }
        let vec_hits: Vec<(String, f32)> = match q {
            Some((model, v)) => db.vector_search(v, model, CANDIDATES)?.into_iter().filter(|(_, c)| *c >= FLOOR_COSINE).collect(),
            None => vec![],
        };
        let mut score: HashMap<String, f64> = HashMap::new();
        for (rank, (id, _, _)) in fts.iter().enumerate() {
            *score.entry(id.clone()).or_default() += 1.0 / (RRF_K + rank as f64 + 1.0);
        }
        for (rank, (id, _)) in vec_hits.iter().enumerate() {
            *score.entry(id.clone()).or_default() += 1.0 / (RRF_K + rank as f64 + 1.0);
        }
        let mut ranked: Vec<(String, f64)> = score.into_iter().collect();
        ranked.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let ids: Vec<String> = ranked.iter().map(|(id, _)| id.clone()).collect();
        let notes = db.notes_by_ids(&ids)?;
        let max_rrf = if q.is_some() { 2.0 / (RRF_K + 1.0) } else { 1.0 / (RRF_K + 1.0) };
        let mut out = Vec::new();
        for (id, rrf) in ranked {
            let Some(n) = notes.get(&id) else { continue };
            if !o.tags.iter().all(|t| n.tags.contains(t)) {
                continue;
            }
            let f = fts.iter().find(|(i, _, _)| *i == id);
            let cosine = match q {
                Some((model, qv)) => vec_hits.iter().find(|(i, _)| *i == id).map(|(_, c)| *c).or_else(|| db.vector_of(&id, model).ok().flatten().map(|v| embed::dot(qv, &v))),
                None => None,
            };
            let snippet = match f {
                Some((_, _, s)) if !s.trim().is_empty() => s.clone(),
                _ => excerpt(&n.body, 200),
            };
            out.push(hit_from(n, snippet, (rrf / max_rrf).min(1.0), cosine, f.map(|(_, b, _)| *b)));
        }
        Ok(out)
    }

    /// Hybrid search (BM25 + vectors, fused) of active notes. `project` is the
    /// project whose scope is searched (and whose files decide staleness).
    pub fn search(&self, project: &str, query: &str, o: &RecallOpts) -> Result<Vec<Hit>> {
        let query = query.trim();
        if query.is_empty() {
            return Ok(vec![]);
        }
        let q = self.embed_one(embed::truncate_chars(query, embed::MAX_EMBED_CHARS));
        let mut hits: Vec<Hit> = Vec::new();
        for scope in Self::selected(o.scope) {
            if scope == Scope::Project && project.is_empty() {
                continue;
            }
            if let Some(db) = self.db_opt(scope, project)? {
                hits.extend(self.search_scope(&db, query, q.as_ref(), o)?);
            }
        }
        hits.sort_by(|a, b| b.score.total_cmp(&a.score));
        hits.truncate(o.k.max(1));
        self.add_freshness(project, &mut hits);
        if o.mark_recalled {
            self.mark_recalled(project, &hits);
        }
        Ok(hits)
    }

    fn add_freshness(&self, project: &str, hits: &mut [Hit]) {
        let Some(ws) = self.workspace(project) else { return };
        for h in hits.iter_mut().filter(|h| h.scope == Scope::Project) {
            h.stale = self.fresh.is_stale(&ws, &h.refs);
        }
    }

    fn workspace(&self, project: &str) -> Option<PathBuf> {
        self.projects.get(project).map(|p| PathBuf::from(p.workspace))
    }

    fn mark_recalled(&self, project: &str, hits: &[Hit]) {
        for scope in [Scope::Project, Scope::Global] {
            let ids: Vec<String> = hits.iter().filter(|h| h.scope == scope).map(|h| h.id.clone()).collect();
            if ids.is_empty() {
                continue;
            }
            if let Ok(Some(db)) = self.db_opt(scope, project) {
                if let Err(e) = db.bump_recalled(&ids) {
                    tracing::warn!("knowledge: counting recalls: {e:#}");
                }
            }
        }
    }

    /// Notes for the lists of the UI: with a query a search (active notes) or, for
    /// other statuses, a substring filter; without one the newest first.
    pub fn browse(&self, project: &str, scope: ScopeSel, q: &str, status: Option<Status>, tags: &[String], stale_only: bool, rare_only: bool, limit: usize) -> Result<Vec<Hit>> {
        let limit = limit.clamp(1, 500);
        let q = q.trim();
        let mut hits: Vec<Hit> = if !q.is_empty() && status.is_none_or(|s| s == Status::Active) {
            let o = RecallOpts { scope, k: limit, tags: tags.to_vec(), mark_recalled: false };
            self.search(project, q, &o)?
        } else {
            let words = query_words(q);
            let mut all = Vec::new();
            for s in Self::selected(scope) {
                if s == Scope::Project && project.is_empty() {
                    continue;
                }
                let Some(db) = self.db_opt(s, project)? else { continue };
                let f = ListFilter { status, tags: tags.to_vec(), limit: 0, offset: 0 };
                for n in db.list(&f)? {
                    let hay = format!("{} {} {}", n.title, n.body, n.tags.join(" ")).to_lowercase();
                    if words.iter().any(|w| hay.contains(w)) || words.is_empty() {
                        let snip = excerpt(&n.body, 200);
                        all.push(hit_from(&n, snip, 0.0, None, None));
                    }
                }
            }
            all.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
            all.truncate(limit);
            self.add_freshness(project, &mut all);
            all
        };
        if stale_only {
            hits.retain(|h| h.stale == Some(true));
        }
        if rare_only {
            hits.retain(|h| rarely_useful(h.used, h.irrelevant));
        }
        Ok(hits)
    }

    /// A note by id (or unique id prefix): the project's first, then the global one.
    pub fn find_note(&self, project: &str, id: &str) -> Result<Option<NoteView>> {
        for scope in [Scope::Project, Scope::Global] {
            if scope == Scope::Project && project.is_empty() {
                continue;
            }
            if let Some(n) = self.get(scope, project, id)? {
                return Ok(Some(n));
            }
        }
        Ok(None)
    }

    pub fn get(&self, scope: Scope, project: &str, id: &str) -> Result<Option<NoteView>> {
        let Some(db) = self.db_opt(scope, project)? else { return Ok(None) };
        Ok(db.get(id)?.map(|n| self.view(project, n)))
    }

    fn view(&self, project: &str, n: Note) -> NoteView {
        let stale = if n.scope == Scope::Project { self.workspace(project).and_then(|ws| self.fresh.is_stale(&ws, &n.refs)) } else { None };
        let age_days = (Utc::now() - n.updated_at).num_days().max(0);
        NoteView { note: n, stale, age_days }
    }

    pub fn list(&self, scope: Scope, project: &str, f: &ListFilter) -> Result<Vec<NoteView>> {
        let Some(db) = self.db_opt(scope, project)? else { return Ok(vec![]) };
        Ok(db.list(f)?.into_iter().map(|n| self.view(project, n)).collect())
    }

    // -- write ---------------------------------------------------------------

    fn clean_refs(refs: &Refs) -> Result<Refs> {
        let mut files: Vec<String> = Vec::new();
        for f in &refs.files {
            let f = f.trim().replace('\\', "/");
            if f.is_empty() {
                continue;
            }
            if f.chars().any(char::is_control) || f.len() > 300 {
                bail!("refs.files: bad path `{f}`");
            }
            if !files.contains(&f) {
                files.push(f);
            }
        }
        if files.len() > guard::MAX_FILES {
            bail!("refs.files: at most {} files", guard::MAX_FILES);
        }
        let commit = refs.commit.as_deref().map(str::trim).filter(|c| !c.is_empty());
        if let Some(c) = commit {
            if !(7..=64).contains(&c.len()) || !c.chars().all(|c| c.is_ascii_hexdigit()) {
                bail!("refs.commit must be a git commit sha (7-64 hex characters)");
            }
        }
        Ok(Refs { files, commit: commit.map(str::to_lowercase) })
    }

    /// Record a finding (see docs/knowledge.md): validates, refuses secrets, updates a
    /// near-duplicate instead of adding one. Global notes are created pending approval.
    pub fn remember(&self, r: RememberReq) -> Result<RememberOut> {
        let tags = guard::clean_tags(&r.tags)?;
        let (title, body) = (r.title.trim().to_string(), r.body.trim().to_string());
        guard::check_text(&title, &body, &tags)?;
        let refs = Self::clean_refs(&r.refs)?;
        let db = self.db_create(r.scope, &r.project)?;
        let text = Self::note_text(&title, &body);
        let vec = self.embed_one(&text);

        let existing = match &r.update_id {
            Some(id) => {
                if r.scope == Scope::Global {
                    bail!("global notes are changed by the user in the Knowledge page, not by agents");
                }
                Some(db.get(id)?.ok_or_else(|| anyhow!("note `{id}` not found in this project's knowledge base"))?)
            }
            None => {
                let by_title = db.find_by_norm_title(&guard::normalize_title(&title))?;
                match (by_title, &vec) {
                    (Some(n), _) => Some(n),
                    (None, Some((model, v))) => {
                        let near = db.vector_search(v, model, 1)?;
                        match near.first() {
                            Some((id, c)) if *c > DUPLICATE_COSINE => db.get(id)?,
                            _ => None,
                        }
                    }
                    (None, None) => None,
                }
            }
        };
        if let Some(old) = existing {
            if r.scope == Scope::Global {
                return Ok(RememberOut { duplicate_of: Some(old.id.clone()), note: old, updated: false, pending_approval: false });
            }
            if old.status == Status::Superseded {
                bail!("note `{}` was already replaced by `{}`: update that one", old.id, old.superseded_by.clone().unwrap_or_default());
            }
            let new = self.revise(&db, &old, title, body, tags, refs, r.source, Status::Active)?;
            return Ok(RememberOut { note: new, updated: true, pending_approval: false, duplicate_of: None });
        }
        let now = Utc::now();
        let pending = r.scope == Scope::Global;
        let n = Note {
            id: uuid::Uuid::new_v4().to_string(),
            scope: r.scope,
            title,
            body,
            tags,
            author: r.author,
            source: r.source,
            refs,
            status: if pending { Status::PendingApproval } else { Status::Active },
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
        };
        db.put(&n)?;
        if let Some((model, v)) = &vec {
            db.set_vector(&n.id, model, v)?;
        }
        Ok(RememberOut { note: n, updated: false, pending_approval: pending, duplicate_of: None })
    }

    /// Replace `old` by a new revision: a new note file with `supersedes: <old>`; the old
    /// file is kept (status `superseded`, `superseded_by` set). Recall only sees the new one.
    fn revise(&self, db: &ScopeStore, old: &Note, title: String, body: String, tags: Vec<String>, refs: Refs, source: Source, status: Status) -> Result<Note> {
        self.supersede(db, std::slice::from_ref(old), title, body, tags, refs, source, status, old.author.clone())
    }

    /// One new note replacing `olds` (the first is `supersedes`, the others `merged_from`).
    #[allow(clippy::too_many_arguments)]
    fn supersede(&self, db: &ScopeStore, olds: &[Note], title: String, body: String, tags: Vec<String>, refs: Refs, source: Source, status: Status, author: Author) -> Result<Note> {
        let first = &olds[0];
        let original_author = if author != first.author { first.meta.original_author.clone().or_else(|| Some(first.author.clone())) } else { first.meta.original_author.clone() };
        let new = Note {
            id: uuid::Uuid::new_v4().to_string(),
            scope: first.scope,
            title,
            body,
            tags,
            author,
            source,
            refs,
            status,
            created_at: olds.iter().map(|o| o.created_at).min().unwrap_or(first.created_at),
            updated_at: Utc::now(),
            recall_count: olds.iter().map(|o| o.recall_count).sum(),
            last_recalled_at: olds.iter().filter_map(|o| o.last_recalled_at).max(),
            used: olds.iter().map(|o| o.used).sum(),
            irrelevant: olds.iter().map(|o| o.irrelevant).sum(),
            wrong: 0,
            last_used_at: olds.iter().filter_map(|o| o.last_used_at).max(),
            meta: Meta {
                promoted_from: first.meta.promoted_from.clone(),
                merged_from: olds.iter().skip(1).map(|o| o.id.clone()).collect(),
                // A different author took over: keep who wrote it before.
                original_author,
                ..Meta::default()
            },
            supersedes: Some(first.id.clone()),
            superseded_by: None,
        };
        // New file first: a crash in between leaves two active notes, never none.
        db.put(&new)?;
        for old in olds {
            let mut old = old.clone();
            old.status = Status::Superseded;
            old.superseded_by = Some(new.id.clone());
            db.put(&old)?;
        }
        self.embed_note(db, &new);
        Ok(new)
    }

    /// The revisions of a note, oldest first.
    pub fn history(&self, scope: Scope, project: &str, id: &str) -> Result<Vec<Note>> {
        match self.db_opt(scope, project)? {
            Some(db) => db.history(id),
            None => Ok(vec![]),
        }
    }

    /// Remember which question approves a pending global note.
    pub fn attach_approval(&self, note_id: &str, project: &str, question: &str) -> Result<()> {
        let db = self.db_create(Scope::Global, "")?;
        let mut n = db.get(note_id)?.ok_or_else(|| anyhow!("note `{note_id}` not found"))?;
        n.meta.approval = Some(Approval { project: project.to_string(), question: question.to_string() });
        db.put(&n).map(|_| ())
    }

    /// Partial update of a note by an agent (a project note) or the user.
    pub fn patch(&self, scope: Scope, project: &str, id: &str, p: NotePatch) -> Result<Note> {
        let db = self.db_opt(scope, project)?.ok_or_else(|| anyhow!("note `{id}` not found"))?;
        let before = db.get(id)?.ok_or_else(|| anyhow!("note `{id}` not found"))?;
        let mut n = before.clone();
        if let Some(t) = p.title {
            n.title = t.trim().to_string();
        }
        if let Some(b) = p.body {
            n.body = b.trim().to_string();
        }
        if let Some(t) = p.tags {
            n.tags = guard::clean_tags(&t)?;
        }
        if let Some(r) = p.refs {
            n.refs = Self::clean_refs(&r)?;
        }
        guard::check_text(&n.title, &n.body, &n.tags)?;
        if let Some(s) = p.status {
            if s == Status::PendingApproval && n.status != Status::PendingApproval {
                bail!("a note can't be moved to pending approval");
            }
            if s == Status::Superseded && n.status != Status::Superseded {
                bail!("a note is superseded by writing a new revision, not by setting the status");
            }
        }
        if n.status == Status::Superseded {
            bail!("note `{id}` was replaced by `{}`: edit that one", n.superseded_by.clone().unwrap_or_default());
        }
        let text_changed = n.title != before.title || n.body != before.body || n.tags != before.tags || n.refs != before.refs;
        if before.status == Status::Active && text_changed {
            // Editing a published note writes a new revision.
            let status = p.status.unwrap_or(Status::Active);
            let author = p.author.unwrap_or_else(|| before.author.clone());
            return self.supersede(&db, std::slice::from_ref(&before), n.title, n.body, n.tags, n.refs, n.source, status, author);
        }
        if let Some(s) = p.status {
            n.status = s;
            if s == Status::Active {
                n.meta.reject_reason = None;
            }
        }
        n.updated_at = Utc::now();
        db.put(&n)?;
        self.embed_note(&db, &n);
        Ok(n)
    }

    pub fn delete(&self, scope: Scope, project: &str, id: &str) -> Result<bool> {
        match self.db_opt(scope, project)? {
            Some(db) => {
                let full = db.get(id)?.map(|n| n.id);
                match full {
                    Some(full) => db.delete(&full),
                    None => Ok(false),
                }
            }
            None => Ok(false),
        }
    }

    /// Copy a project note to the global knowledge base. `by_user`: the user's own
    /// promotion is the approval (active at once); an agent's needs approval.
    pub fn promote(&self, project: &str, id: &str, author: Author, source: Source, by_user: bool) -> Result<RememberOut> {
        let from = self.get(Scope::Project, project, id)?.ok_or_else(|| anyhow!("note `{id}` not found in this project's knowledge base"))?.note;
        if from.status != Status::Active {
            bail!("only active notes can be promoted (this one is {})", from.status.as_str());
        }
        let mut out = self.remember(RememberReq {
            project: project.to_string(),
            scope: Scope::Global,
            title: from.title.clone(),
            body: from.body.clone(),
            tags: from.tags.clone(),
            refs: Refs { files: from.refs.files.clone(), commit: from.refs.commit.clone() },
            update_id: None,
            author,
            source: Source { project: Some(project.to_string()), ..source },
        })?;
        if out.duplicate_of.is_some() {
            return Ok(out);
        }
        let db = self.db_create(Scope::Global, "")?;
        out.note.meta.promoted_from = Some(from.id);
        if by_user {
            out.note.status = Status::Active;
            out.pending_approval = false;
        }
        db.put(&out.note)?;
        Ok(out)
    }

    /// A question changed: if it was the approval of a pending global note, apply the answer.
    pub fn on_question(&self, q: &Question) {
        if !matches!(q.status, QuestionStatus::Answered | QuestionStatus::Dismissed) {
            return;
        }
        let Some(project) = q.project.as_deref() else { return };
        let choices: Vec<String> = q.answer.as_ref().map(|a| a.choices.iter().map(|c| c.to_lowercase()).collect()).unwrap_or_default();
        let approve = q.status == QuestionStatus::Answered && choices.iter().any(|c| c == "approve") && !choices.iter().any(|c| c == "reject");
        // The batched question of a global consolidation?
        if self.answer_proposals(q, approve) {
            return;
        }
        let Ok(Some(db)) = self.db_opt(Scope::Global, "") else { return };
        let Ok(Some(mut n)) = db.find_pending_by_question(project, &q.id) else { return };
        let text = q.answer.as_ref().and_then(|a| a.text.clone()).map(|t| t.trim().to_string()).filter(|t| !t.is_empty());
        if approve {
            if let Some(edited) = &text {
                match guard::check_text(&n.title, edited, &n.tags) {
                    Ok(()) => n.body = edited.clone(),
                    Err(e) => {
                        n.status = Status::Rejected;
                        n.meta.reject_reason = Some(format!("the edited version was refused: {e}"));
                    }
                }
            }
            if n.status == Status::PendingApproval {
                n.status = Status::Active;
            }
        } else {
            n.status = Status::Rejected;
            n.meta.reject_reason = text.or_else(|| q.explanation.clone());
        }
        n.updated_at = Utc::now();
        if let Err(e) = db.put(&n) {
            tracing::warn!("knowledge: applying the answer to {}: {e:#}", q.id);
            return;
        }
        if n.status == Status::Active {
            self.embed_note(&db, &n);
        }
    }

    // -- auto-recall -----------------------------------------------------------

    /// The "Relevant knowledge" block for `text` (a prompt), if the project has
    /// auto-recall on and relevant notes exist. Counts the recalls.
    pub fn auto_recall(&self, project: &str, text: &str) -> Option<AutoRecall> {
        let cfg = self.projects.get(project)?.knowledge;
        if !cfg.auto_recall || text.trim().is_empty() {
            return None;
        }
        let k = cfg.k.clamp(1, MAX_AUTO_K);
        let o = RecallOpts { scope: ScopeSel::Both, k: k * 4, tags: vec![], mark_recalled: false };
        let text = embed::truncate_chars(text, 4000);
        let hits = match self.search(project, text, &o) {
            Ok(h) => h,
            Err(e) => {
                tracing::warn!("knowledge: auto-recall: {e:#}");
                return None;
            }
        };
        let relevant = rank_for_auto_recall(hits, k);
        let (block, ids) = render_block(&relevant, AUTO_RECALL_CHARS)?;
        let used: Vec<Hit> = relevant.into_iter().filter(|h| ids.contains(&h.id)).collect();
        self.mark_recalled(project, &used);
        Some(AutoRecall { block, ids })
    }

    // -- status ----------------------------------------------------------------

    pub fn status(&self) -> Value {
        let m = lock(&self.model).clone();
        let counts = |db: &ScopeStore| serde_json::to_value(db.counts().unwrap_or_default()).unwrap_or(Value::Null);
        let mut projects = Vec::new();
        let mut global = Value::Null;
        for (id, db) in self.all_dbs() {
            if id == "global" {
                global = counts(&db);
            } else {
                projects.push(json!({"project": id, "counts": counts(&db)}));
            }
        }
        json!({
            "model": {
                "state": m.state,
                "name": m.name,
                "dim": m.dim,
                "error": m.error,
                "dir": self.model_dir().display().to_string(),
                "search": if m.state == ModelState::Ready { "hybrid" } else { "full-text only" },
            },
            "global": global,
            "projects": projects,
        })
    }
}

impl Knowledge {
    /// A project's worker named `name` that is an investigator?
    pub fn is_investigator(&self, project: &str, worker: Option<&str>) -> bool {
        let Some(w) = worker else { return false };
        self.projects.get(project).and_then(|p| p.workers.get(w).map(|w| w.kind.as_deref() == Some(KIND_INVESTIGATOR))).unwrap_or(false)
    }

    pub fn project_has_investigator(&self, project: &str, worker: &str) -> bool {
        self.is_investigator(project, Some(worker))
    }
}


#[cfg(test)]
mod tests;
