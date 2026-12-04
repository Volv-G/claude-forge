//! Approval of global notes and of the batched global changes of a consolidation run.

use super::*;

#[derive(Serialize, Deserialize)]
pub(super) struct ProposalFile {
    project: String,
    author: Author,
    source: Source,
    changes: Vec<Change>,
}

/// What approval needs to know of an answered question.
pub struct ApprovalAnswer {
    pub project: Option<String>,
    pub question: String,
    /// The question was answered or dismissed (anything else changes nothing).
    pub resolved: bool,
    pub answered: bool,
    /// The chosen options, lowercased.
    pub choices: Vec<String>,
    /// The free text of the answer.
    pub text: Option<String>,
    /// The explanation of a dismissal.
    pub explanation: Option<String>,
}

impl From<&Question> for ApprovalAnswer {
    fn from(q: &Question) -> Self {
        ApprovalAnswer {
            project: q.project.clone(),
            question: q.id.clone(),
            resolved: matches!(q.status, QuestionStatus::Answered | QuestionStatus::Dismissed),
            answered: q.status == QuestionStatus::Answered,
            choices: q.answer.as_ref().map(|a| a.choices.iter().map(|c| c.to_lowercase()).collect()).unwrap_or_default(),
            text: q.answer.as_ref().and_then(|a| a.text.clone()).map(|t| t.trim().to_string()).filter(|t| !t.is_empty()),
            explanation: q.explanation.clone(),
        }
    }
}

impl Knowledge {
    /// A question changed: if it was the approval of a pending global note, apply the answer.
    pub fn on_question(&self, q: &Question) {
        self.on_answer(&ApprovalAnswer::from(q));
    }

    /// [`Self::on_question`] on what approval needs of the question.
    pub fn on_answer(&self, a: &ApprovalAnswer) {
        if !a.resolved {
            return;
        }
        let Some(project) = a.project.as_deref() else { return };
        let approve = a.answered && a.choices.iter().any(|c| c == "approve") && !a.choices.iter().any(|c| c == "reject");
        // The batched question of a global consolidation?
        if self.answer_proposals(project, &a.question, approve) {
            return;
        }
        let Ok(Some(db)) = self.db_opt(Scope::Global, "") else { return };
        let Ok(Some(mut n)) = db.find_pending_by_question(project, &a.question) else { return };
        let text = a.text.clone();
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
            n.meta.reject_reason = text.or_else(|| a.explanation.clone());
        }
        n.updated_at = Utc::now();
        if let Err(e) = db.put(&n) {
            tracing::warn!("knowledge: applying the answer to {}: {e:#}", a.question);
            return;
        }
        if n.status == Status::Active {
            self.embed_note(&db, &n);
        }
    }

    /// Remember which question approves a pending global note.
    pub fn attach_approval(&self, note_id: &str, project: &str, question: &str) -> Result<()> {
        let db = self.db_create(Scope::Global, "")?;
        let mut n = db.get(note_id)?.ok_or_else(|| anyhow!("note `{note_id}` not found"))?;
        n.meta.approval = Some(Approval { project: project.to_string(), question: question.to_string() });
        db.put(&n).map(|_| ())
    }

    /// Collect a proposed change to the global scope for `run_id` (nothing is written).
    pub fn propose_global(&self, run_id: &str, c: Change) -> usize {
        let mut p = lock(&self.proposals);
        let v = p.entry(run_id.to_string()).or_default();
        v.push(c);
        v.len()
    }

    /// The changes proposed so far in `run_id`, now removed from the collection.
    pub fn take_proposals(&self, run_id: &str) -> Vec<Change> {
        lock(&self.proposals).remove(run_id).unwrap_or_default()
    }

    pub(super) fn proposal_path(&self, project: &str, question: &str) -> PathBuf {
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
    pub(super) fn answer_proposals(&self, project: &str, question: &str, approve: bool) -> bool {
        // Read and remove under one lock: of several concurrent answers only one gets the batch.
        let path = self.proposal_path(project, question);
        let text = {
            let _claim = lock(&self.batch_claim);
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

    /// Check a change against the global scope without writing anything, so a bad
    /// proposal fails when it is made, not after the user approved the batch.
    pub fn check_global_change(&self, c: &Change) -> Result<()> {
        let db = self.db_opt(Scope::Global, "")?;
        let active = |id: &str| -> Result<Note> {
            let db = db.as_ref().ok_or_else(|| anyhow!("no global notes yet"))?;
            self.active_note(db, id)
        };
        match c {
            Change::Merge { ids, title, body, tags, refs } => {
                let tags = guard::clean_tags(tags)?;
                guard::check_text(title.trim(), body.trim(), &tags)?;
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
                let tags = guard::clean_tags(&tags)?;
                guard::check_text(title.trim(), body.trim(), &tags)?;
                Self::clean_refs(refs)?;
                if let Some(db) = db.as_ref() {
                    Self::wiki_target(db, title.trim())?;
                }
            }
        }
        Ok(())
    }
}
