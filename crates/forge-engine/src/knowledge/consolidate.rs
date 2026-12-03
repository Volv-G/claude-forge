//! Feedback on notes and the scheduled consolidation ("dreaming"): duplicate clusters,
//! re-verification candidates, merges, archiving and topic wiki pages. The judgement
//! (which notes to merge, what a wiki page says) is the investigator's, in the embedded
//! `consolidate` pipeline; this module gives it the data and applies what it decides.
//! Changes to the global scope are collected per run and approved with ONE question.

use super::*;
use serde::{Deserialize, Serialize};

/// Most notes looked at for duplicates (the comparison is quadratic).
const MAX_CLUSTER_NOTES: usize = 1500;
const MAX_CLUSTERS: usize = 20;
const MAX_CLUSTER_SIZE: usize = 6;
const MAX_REVIEW: usize = 30;

/// A change to the global knowledge base a consolidation proposes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Change {
    Merge { ids: Vec<String>, title: String, body: String, tags: Vec<String>, refs: Refs },
    Archive { id: String, reason: String },
    /// The note was re-verified: forget its `wrong` reports.
    Confirm { id: String },
    /// Create or update the wiki page with this title.
    Wiki { title: String, body: String, tags: Vec<String>, refs: Refs },
}

impl Change {
    /// One line for the approval question.
    pub fn describe(&self) -> String {
        match self {
            Change::Merge { ids, title, .. } => format!("merge {} notes ({}) into \"{}\"", ids.len(), ids.iter().map(|i| short_id(i)).collect::<Vec<_>>().join(", "), title),
            Change::Archive { id, reason } => format!("archive note {} — {}", short_id(id), excerpt(reason, 160)),
            Change::Confirm { id } => format!("confirm note {} is still right (clears its wrong reports)", short_id(id)),
            Change::Wiki { title, .. } => format!("write topic page \"{title}\""),
        }
    }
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

#[derive(Serialize, Deserialize)]
struct ProposalFile {
    project: String,
    author: Author,
    source: Source,
    changes: Vec<Change>,
}

/// `Wiki: topic` (the prefix is added once).
pub fn wiki_title(topic: &str) -> String {
    let t = topic.trim();
    if t.to_lowercase().starts_with("wiki:") {
        t.to_string()
    } else {
        format!("Wiki: {t}")
    }
}

fn is_wiki(n: &Note) -> bool {
    n.tags.iter().any(|t| t == WIKI_TAG)
}

fn consolidation_author(worker: Option<&str>) -> Author {
    Author { kind: "agent".into(), name: "consolidation".into(), worker: worker.map(String::from), worktree: None }
}

impl Knowledge {
    // -- feedback ------------------------------------------------------------

    /// Record an agent's verdict on a recalled note (project note first, then global).
    pub fn rate(&self, project: &str, id: &str, verdict: Verdict, comment: &str, who: &str) -> Result<RateOut> {
        let comment: String = comment.trim().chars().take(500).collect();
        for scope in [Scope::Project, Scope::Global] {
            if scope == Scope::Project && project.is_empty() {
                continue;
            }
            let Some(db) = self.db(scope, project, false)? else { continue };
            let Some(n) = db.get(id)? else { continue };
            db.rate(&n.id, verdict, &comment, who)?;
            let n = db.get(&n.id)?.unwrap_or(n);
            return Ok(RateOut { id: n.id, scope, title: n.title, used: n.used, irrelevant: n.irrelevant, wrong: n.wrong });
        }
        bail!("note `{id}` not found")
    }

    // -- candidates ----------------------------------------------------------

    /// Groups of active notes that say the same: same normalised title or vector similarity
    /// above [`CLUSTER_COSINE`]. Oldest note first in each group. Wiki pages are left alone.
    pub fn duplicate_clusters(&self, scope: Scope, project: &str) -> Result<Vec<Vec<Note>>> {
        let Some(db) = self.db(scope, project, false)? else { return Ok(vec![]) };
        let notes: Vec<Note> = db.list(&ListFilter { status: Some(Status::Active), ..Default::default() })?.into_iter().filter(|n| !is_wiki(n)).take(MAX_CLUSTER_NOTES).collect();
        let mut parent: Vec<usize> = (0..notes.len()).collect();
        fn find(p: &mut [usize], mut i: usize) -> usize {
            while p[i] != i {
                p[i] = p[p[i]];
                i = p[i];
            }
            i
        }
        let mut by_title: HashMap<String, usize> = HashMap::new();
        for (i, n) in notes.iter().enumerate() {
            let t = guard::normalize_title(&n.title);
            if t.is_empty() {
                continue;
            }
            if let Some(&j) = by_title.get(&t) {
                let (a, b) = (find(&mut parent, i), find(&mut parent, j));
                parent[a] = b;
            } else {
                by_title.insert(t, i);
            }
        }
        if let Some(e) = self.embedder() {
            let vecs: HashMap<String, Vec<f32>> = db.active_vectors(&e.model())?.into_iter().collect();
            let with: Vec<(usize, &Vec<f32>)> = notes.iter().enumerate().filter_map(|(i, n)| vecs.get(&n.id).map(|v| (i, v))).collect();
            for (x, (i, vi)) in with.iter().enumerate() {
                for (j, vj) in &with[x + 1..] {
                    if vi.len() == vj.len() && embed::dot(vi, vj) > CLUSTER_COSINE {
                        let (a, b) = (find(&mut parent, *i), find(&mut parent, *j));
                        parent[a] = b;
                    }
                }
            }
        }
        let mut groups: HashMap<usize, Vec<Note>> = HashMap::new();
        for (i, n) in notes.into_iter().enumerate() {
            let r = find(&mut parent, i);
            groups.entry(r).or_default().push(n);
        }
        let mut out: Vec<Vec<Note>> = groups.into_values().filter(|g| g.len() >= 2).collect();
        for g in &mut out {
            g.sort_by(|a, b| a.created_at.cmp(&b.created_at).then_with(|| a.id.cmp(&b.id)));
            g.truncate(MAX_CLUSTER_SIZE);
        }
        out.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a[0].id.cmp(&b[0].id)));
        out.truncate(MAX_CLUSTERS);
        Ok(out)
    }

    /// What the consolidation looks at in a scope: duplicate clusters, notes to re-verify
    /// (stale references, reported wrong), the existing wiki pages and the main topics.
    pub fn consolidation_candidates(&self, scope: Scope, project: &str) -> Result<Value> {
        let Some(db) = self.db(scope, project, false)? else {
            return Ok(json!({"scope": scope.as_str(), "notes": 0, "duplicate_clusters": [], "needs_review": [], "wiki_pages": [], "topics": []}));
        };
        let active = db.list(&ListFilter { status: Some(Status::Active), ..Default::default() })?;
        let brief = |n: &Note| json!({"id": n.id, "title": n.title, "tags": n.tags, "updated_at": n.updated_at});
        let clusters: Vec<Value> = self.duplicate_clusters(scope, project)?.iter().map(|g| json!(g.iter().map(brief).collect::<Vec<_>>())).collect();
        let ws = if scope == Scope::Project { self.workspace(project) } else { None };
        let mut review = Vec::new();
        for n in active.iter().filter(|n| !is_wiki(n)) {
            let stale = ws.as_ref().and_then(|ws| self.fresh.is_stale(ws, &n.refs)) == Some(true);
            if !stale && n.wrong == 0 {
                continue;
            }
            let comments = db.rating_comments(&n.id, Verdict::Wrong).unwrap_or_default();
            let reason = match (stale, n.wrong > 0) {
                (true, true) => "stale and reported wrong",
                (true, false) => "stale: referenced files changed",
                _ => "reported wrong",
            };
            review.push(json!({"id": n.id, "title": n.title, "reason": reason, "wrong_reports": n.wrong, "comments": comments, "refs": n.refs}));
            if review.len() >= MAX_REVIEW {
                break;
            }
        }
        let wiki: Vec<Value> = active.iter().filter(|n| is_wiki(n)).map(|n| json!({"id": n.id, "title": n.title, "tags": n.tags, "updated_at": n.updated_at})).collect();
        let mut by_tag: HashMap<&str, Vec<&Note>> = HashMap::new();
        for n in active.iter().filter(|n| !is_wiki(n)) {
            for t in &n.tags {
                by_tag.entry(t.as_str()).or_default().push(n);
            }
        }
        let mut topics: Vec<(&str, Vec<&Note>)> = by_tag.into_iter().filter(|(_, v)| v.len() >= 2).collect();
        topics.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then_with(|| a.0.cmp(b.0)));
        topics.truncate(MAX_WIKI_PAGES);
        let topics: Vec<Value> = topics.iter().map(|(t, v)| json!({"tag": t, "count": v.len(), "notes": v.iter().take(30).map(|n| json!({"id": n.id, "title": n.title})).collect::<Vec<_>>()})).collect();
        Ok(json!({
            "scope": scope.as_str(),
            "notes": active.len(),
            "duplicate_clusters": clusters,
            "needs_review": review,
            "wiki_pages": wiki,
            "topics": topics,
            "wiki_page_cap": MAX_WIKI_PAGES,
        }))
    }

    // -- applying decisions ----------------------------------------------------

    fn active_note(&self, db: &ScopeStore, id: &str) -> Result<Note> {
        let n = db.get(id)?.ok_or_else(|| anyhow!("note `{id}` not found"))?;
        if n.status != Status::Active {
            bail!("note `{}` is {}, not active", n.id, n.status.as_str());
        }
        Ok(n)
    }

    /// Merge several active notes into one new revision that supersedes them all.
    #[allow(clippy::too_many_arguments)]
    pub fn merge_notes(&self, scope: Scope, project: &str, ids: &[String], title: &str, body: &str, tags: &[String], refs: &Refs, author: Author, source: Source) -> Result<Note> {
        let db = self.db(scope, project, false)?.ok_or_else(|| anyhow!("no notes in this scope"))?;
        let tags = guard::clean_tags(tags).map_err(|e| anyhow!(e))?;
        let (title, body) = (title.trim().to_string(), body.trim().to_string());
        guard::check_text(&title, &body, &tags).map_err(|e| anyhow!(e))?;
        let refs = Self::clean_refs(refs)?;
        let mut olds: Vec<Note> = Vec::new();
        for id in ids {
            let n = self.active_note(&db, id)?;
            if !olds.iter().any(|o| o.id == n.id) {
                olds.push(n);
            }
        }
        if olds.len() < 2 || olds.len() > 10 {
            bail!("a merge needs 2 to 10 distinct active notes");
        }
        olds.sort_by(|a, b| a.created_at.cmp(&b.created_at));
        self.supersede(&db, &olds, title, body, tags, refs, source, Status::Active, author)
    }

    /// Mark a note `archived` with a reason (kept on disk, never recalled).
    pub fn archive_note(&self, scope: Scope, project: &str, id: &str, reason: &str) -> Result<Note> {
        let db = self.db(scope, project, false)?.ok_or_else(|| anyhow!("no notes in this scope"))?;
        let mut n = self.active_note(&db, id)?;
        let reason = reason.trim();
        if reason.is_empty() {
            bail!("give a reason for archiving");
        }
        n.status = Status::Archived;
        n.meta.archive_reason = Some(reason.chars().take(500).collect());
        n.updated_at = Utc::now();
        db.put(&n)?;
        Ok(n)
    }

    /// A note was re-verified and is still right: forget the `wrong` reports and, with
    /// `commit`, record the commit it was checked against (so it is no longer stale).
    pub fn confirm_note(&self, scope: Scope, project: &str, id: &str, commit: Option<&str>) -> Result<Note> {
        let db = self.db(scope, project, false)?.ok_or_else(|| anyhow!("no notes in this scope"))?;
        let mut n = self.active_note(&db, id)?;
        if let Some(c) = commit.map(str::trim).filter(|c| !c.is_empty()) {
            n.refs = Self::clean_refs(&Refs { files: n.refs.files.clone(), commit: Some(c.to_string()) })?;
            n.updated_at = Utc::now();
            db.put(&n)?;
        }
        db.clear_wrong(&n.id)?;
        Ok(db.get(&n.id)?.unwrap_or(n))
    }

    /// Create the topic wiki page `title`, or write a new revision of it. Returns the
    /// note and whether an existing page was updated.
    #[allow(clippy::too_many_arguments)]
    pub fn write_wiki(&self, scope: Scope, project: &str, title: &str, body: &str, tags: &[String], refs: &Refs, author: Author, source: Source) -> Result<(Note, bool)> {
        let db = self.db(scope, project, true)?.unwrap();
        let mut tags: Vec<String> = tags.to_vec();
        tags.push(WIKI_TAG.to_string());
        let tags = guard::clean_tags(&tags).map_err(|e| anyhow!(e))?;
        let (title, body) = (title.trim().to_string(), body.trim().to_string());
        guard::check_text(&title, &body, &tags).map_err(|e| anyhow!(e))?;
        let refs = Self::clean_refs(refs)?;
        // Among wiki pages only: a plain note with the same title must not hide the page.
        let existing = Self::wiki_target(&db, &title)?;
        match existing {
            Some(old) => {
                let n = self.revise(&db, &old, title, body, tags, refs, source, Status::Active)?;
                Ok((n, true))
            }
            None => {
                let now = Utc::now();
                let n = Note {
                    id: uuid::Uuid::new_v4().to_string(),
                    scope,
                    title,
                    body,
                    tags,
                    author,
                    source,
                    refs,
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
                };
                db.put(&n)?;
                self.embed_note(&db, &n);
                Ok((n, false))
            }
        }
    }

    /// The active wiki page called `title`, if any; `Err` when a new page would exceed the cap.
    /// Shared by `write_wiki` and `check_global_change`, so they cannot disagree.
    fn wiki_target(db: &ScopeStore, title: &str) -> Result<Option<Note>> {
        let existing = db.find_all_by_norm_title(&guard::normalize_title(title))?.into_iter().find(|n| n.status == Status::Active && is_wiki(n));
        if existing.is_none() {
            let pages = db.list(&ListFilter { status: Some(Status::Active), tags: vec![WIKI_TAG.to_string()], ..Default::default() })?;
            if pages.len() >= MAX_WIKI_PAGES {
                bail!("at most {MAX_WIKI_PAGES} wiki pages: update an existing one");
            }
        }
        Ok(existing)
    }

    /// Apply one (approved) change to a scope.
    pub fn apply_change(&self, scope: Scope, project: &str, c: &Change, author: &Author, source: &Source) -> Result<String> {
        Ok(match c {
            Change::Merge { ids, title, body, tags, refs } => {
                let n = self.merge_notes(scope, project, ids, title, body, tags, refs, author.clone(), source.clone())?;
                format!("merged into {}", n.id)
            }
            Change::Archive { id, reason } => format!("archived {}", self.archive_note(scope, project, id, reason)?.id),
            Change::Confirm { id } => format!("confirmed {}", self.confirm_note(scope, project, id, None)?.id),
            Change::Wiki { title, body, tags, refs } => {
                let (n, updated) = self.write_wiki(scope, project, title, body, tags, refs, author.clone(), source.clone())?;
                format!("{} topic page {}", if updated { "updated" } else { "created" }, n.id)
            }
        })
    }

    // -- global changes: one question per run ----------------------------------

    /// Collect a proposed change to the global scope for `run_id` (nothing is written).
    pub fn propose_global(&self, run_id: &str, c: Change) -> usize {
        let mut p = self.proposals.lock().unwrap();
        let v = p.entry(run_id.to_string()).or_default();
        v.push(c);
        v.len()
    }

    /// The changes proposed so far in `run_id`, now removed from the collection.
    pub fn take_proposals(&self, run_id: &str) -> Vec<Change> {
        self.proposals.lock().unwrap().remove(run_id).unwrap_or_default()
    }

    fn proposal_path(&self, project: &str, question: &str) -> PathBuf {
        let clean = |s: &str| s.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' }).collect::<String>();
        self.data_dir.join("knowledge").join("proposals").join(format!("{}__{}.json", clean(project), clean(question)))
    }

    /// Remember the changes waiting for the answer to `question` of `project`.
    pub fn save_proposals(&self, project: &str, question: &str, changes: &[Change], author: &Author, source: &Source) -> Result<()> {
        let f = ProposalFile { project: project.to_string(), author: author.clone(), source: source.clone(), changes: changes.to_vec() };
        files::write_atomic(&self.proposal_path(project, question), &serde_json::to_vec_pretty(&f)?)
    }

    /// The answer to the batched question of a global consolidation: apply all or none.
    /// `true` when `q` was such a question.
    pub(super) fn answer_proposals(&self, q: &Question, approve: bool) -> bool {
        let Some(project) = q.project.as_deref() else { return false };
        // Read and remove under one lock: of several concurrent answers only one gets the batch.
        let path = self.proposal_path(project, &q.id);
        let text = {
            let _claim = self.batch_claim.lock().unwrap_or_else(|e| e.into_inner());
            let Ok(text) = std::fs::read_to_string(&path) else { return false };
            let _ = std::fs::remove_file(&path);
            text
        };
        let Ok(f) = serde_json::from_str::<ProposalFile>(&text) else { return true };
        if !approve {
            return true;
        }
        for c in &f.changes {
            if let Err(e) = self.apply_change(Scope::Global, "", c, &f.author, &f.source) {
                tracing::warn!("knowledge: applying approved global change ({}): {e:#}", c.describe());
            }
        }
        true
    }
}

/// The author recorded for notes written by a consolidation run.
pub fn author_of(worker: Option<&str>) -> Author {
    consolidation_author(worker)
}

impl Knowledge {
    /// Check a change against the global scope without writing anything, so a bad
    /// proposal fails when it is made, not after the user approved the batch.
    pub fn check_global_change(&self, c: &Change) -> Result<()> {
        let db = self.db(Scope::Global, "", false)?;
        let active = |id: &str| -> Result<Note> {
            let db = db.as_ref().ok_or_else(|| anyhow!("no global notes yet"))?;
            self.active_note(db, id)
        };
        match c {
            Change::Merge { ids, title, body, tags, refs } => {
                let tags = guard::clean_tags(tags).map_err(|e| anyhow!(e))?;
                guard::check_text(title.trim(), body.trim(), &tags).map_err(|e| anyhow!(e))?;
                Self::clean_refs(refs)?;
                let mut seen: Vec<String> = Vec::new();
                for id in ids {
                    let n = active(id)?;
                    if !seen.contains(&n.id) {
                        seen.push(n.id);
                    }
                }
                if seen.len() < 2 || seen.len() > 10 {
                    bail!("a merge needs 2 to 10 distinct active notes");
                }
            }
            Change::Confirm { id } => {
                active(id)?;
            }
            Change::Archive { id, reason } => {
                active(id)?;
                if reason.trim().is_empty() {
                    bail!("give a reason for archiving");
                }
            }
            Change::Wiki { title, body, tags, refs } => {
                let mut tags = tags.clone();
                tags.push(WIKI_TAG.into());
                let tags = guard::clean_tags(&tags).map_err(|e| anyhow!(e))?;
                guard::check_text(title.trim(), body.trim(), &tags).map_err(|e| anyhow!(e))?;
                Self::clean_refs(refs)?;
                if let Some(db) = db.as_ref() {
                    Self::wiki_target(db, title.trim())?;
                }
            }
        }
        Ok(())
    }
}
