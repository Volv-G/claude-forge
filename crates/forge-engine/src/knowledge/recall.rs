//! Auto-recall into Prime and worker prompts, and feedback on recalled notes.

use super::*;

#[derive(Debug, Clone)]
pub struct AutoRecall {
    pub block: String,
    pub ids: Vec<String>,
}

/// Relevant enough to push into a prompt unasked.
pub fn is_relevant(h: &Hit) -> bool {
    h.cosine.is_some_and(|c| c >= MIN_COSINE) || h.bm25.is_some_and(|b| b >= MIN_BM25)
}

pub(super) fn short_id(id: &str) -> &str {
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

#[derive(Debug, Clone, Serialize)]
pub struct RateOut {
    pub id: String,
    pub scope: Scope,
    pub title: String,
    pub used: u64,
    pub irrelevant: u64,
    pub wrong: u64,
}

impl Knowledge {
    pub(super) fn mark_recalled(&self, project: &str, hits: &[Hit]) {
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

    /// Record an agent's verdict on a recalled note (project note first, then global).
    pub fn rate(&self, project: &str, id: &str, verdict: Verdict, comment: &str, who: &str) -> Result<RateOut> {
        let comment: String = comment.trim().chars().take(500).collect();
        for scope in [Scope::Project, Scope::Global] {
            if scope == Scope::Project && project.is_empty() {
                continue;
            }
            let Some(db) = self.db_opt(scope, project)? else { continue };
            let Some(n) = db.get(id)? else { continue };
            db.rate(&n.id, verdict, &comment, who)?;
            let n = db.get(&n.id)?.unwrap_or(n);
            return Ok(RateOut { id: n.id, scope, title: n.title, used: n.used, irrelevant: n.irrelevant, wrong: n.wrong });
        }
        bail!("note `{id}` not found")
    }
}
