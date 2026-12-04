//! Reading notes: get, list, browse and history.

use super::*;

impl Knowledge {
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

    pub(super) fn view(&self, project: &str, n: Note) -> NoteView {
        let stale = if n.scope == Scope::Project { self.workspace(project).and_then(|ws| self.fresh.is_stale(&ws, &n.refs)) } else { None };
        let age_days = (Utc::now() - n.updated_at).num_days().max(0);
        NoteView { note: n, stale, age_days }
    }

    pub fn list(&self, scope: Scope, project: &str, f: &ListFilter) -> Result<Vec<NoteView>> {
        let Some(db) = self.db_opt(scope, project)? else { return Ok(vec![]) };
        Ok(db.list(f)?.into_iter().map(|n| self.view(project, n)).collect())
    }

    /// The revisions of a note, oldest first.
    pub fn history(&self, scope: Scope, project: &str, id: &str) -> Result<Vec<Note>> {
        match self.db_opt(scope, project)? {
            Some(db) => db.history(id),
            None => Ok(vec![]),
        }
    }
}
