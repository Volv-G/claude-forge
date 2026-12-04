//! Hybrid search: full-text plus vectors, fused with reciprocal rank fusion.

use super::*;

pub(super) const STOP: &[&str] = &[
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

pub(super) fn excerpt(body: &str, max: usize) -> String {
    let t: String = body.split_whitespace().collect::<Vec<_>>().join(" ");
    if t.chars().count() <= max {
        t
    } else {
        format!("{}…", t.chars().take(max).collect::<String>())
    }
}

pub(super) fn hit_from(n: &Note, snippet: String, score: f64, cosine: Option<f32>, bm25: Option<f64>) -> Hit {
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

impl Knowledge {
    pub(super) fn search_scope(&self, db: &ScopeStore, query: &str, q: Option<&(String, Vec<f32>)>, o: &RecallOpts) -> Result<Vec<Hit>> {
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

    pub(super) fn add_freshness(&self, project: &str, hits: &mut [Hit]) {
        let Some(ws) = self.workspace(project) else { return };
        for h in hits.iter_mut().filter(|h| h.scope == Scope::Project) {
            h.stale = self.fresh.is_stale(&ws, &h.refs);
        }
    }
}
