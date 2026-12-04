//! Writing notes: remember, update, patch, delete and promote.

use super::*;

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

impl Knowledge {
    pub(super) fn clean_refs(refs: &Refs) -> Result<Refs> {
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
        let pending = r.scope == Scope::Global;
        let n = Note {
            tags,
            source: r.source,
            refs,
            status: if pending { Status::PendingApproval } else { Status::Active },
            ..Note::new(uuid::Uuid::new_v4().to_string(), r.scope, title, body, r.author)
        };
        db.put(&n)?;
        if let Some((model, v)) = &vec {
            db.set_vector(&n.id, model, v)?;
        }
        Ok(RememberOut { note: n, updated: false, pending_approval: pending, duplicate_of: None })
    }

    /// Replace `old` by a new revision: a new note file with `supersedes: <old>`; the old
    /// file is kept (status `superseded`, `superseded_by` set). Recall only sees the new one.
    pub(super) fn revise(&self, db: &ScopeStore, old: &Note, title: String, body: String, tags: Vec<String>, refs: Refs, source: Source, status: Status) -> Result<Note> {
        self.supersede(db, std::slice::from_ref(old), title, body, tags, refs, source, status, old.author.clone())
    }

    /// One new note replacing `olds` (the first is `supersedes`, the others `merged_from`).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn supersede(&self, db: &ScopeStore, olds: &[Note], title: String, body: String, tags: Vec<String>, refs: Refs, source: Source, status: Status, author: Author) -> Result<Note> {
        let first = &olds[0];
        let original_author = if author != first.author { first.meta.original_author.clone().or_else(|| Some(first.author.clone())) } else { first.meta.original_author.clone() };
        let new = Note {
            tags,
            source,
            refs,
            status,
            created_at: olds.iter().map(|o| o.created_at).min().unwrap_or(first.created_at),
            recall_count: olds.iter().map(|o| o.recall_count).sum(),
            last_recalled_at: olds.iter().filter_map(|o| o.last_recalled_at).max(),
            used: olds.iter().map(|o| o.used).sum(),
            irrelevant: olds.iter().map(|o| o.irrelevant).sum(),
            last_used_at: olds.iter().filter_map(|o| o.last_used_at).max(),
            meta: Meta {
                promoted_from: first.meta.promoted_from.clone(),
                merged_from: olds.iter().skip(1).map(|o| o.id.clone()).collect(),
                // A different author took over: keep who wrote it before.
                original_author,
                ..Meta::default()
            },
            supersedes: Some(first.id.clone()),
            ..Note::new(uuid::Uuid::new_v4().to_string(), first.scope, title, body, author)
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
}
