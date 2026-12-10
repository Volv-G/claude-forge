//! Asking the user to approve knowledge written by agents: a pending global note, or the batch
//! of global changes of a consolidation run.

use super::*;
use crate::knowledge::consolidate::Change;
use crate::knowledge::{Author, Note, Source};

impl Engine {
    /// A global note waits for the user: ask the approval question as the execution, link it to the
    /// note, and apply the answer right away if it came before the link existed.
    pub async fn ask_note_approval(&self, run_id: &str, exec_id: &str, project: &str, note: &Note) -> Result<Question, String> {
        let context = format!("{}\n\n---\nTags: {}\nProposed by: {}", note.body.chars().take(18_000).collect::<String>(), note.tags.join(", "), note.author.name);
        let q = NewQuestion {
            question: format!("Approve global note \"{}\"?", note.title),
            options: vec!["Approve".into(), "Reject".into()],
            multiple: false,
            allow_free_text: true,
            allow_details: false,
            context: Some(context),
            wait: false,
            direct: true,
        };
        let (question, _) = self.ask_human_exec(run_id, exec_id, &q).map_err(|e| e.to_string())?;
        let (id, qid, pr) = (note.id.clone(), question.id.clone(), project.to_string());
        let scope = question.scope();
        let questions = self.inner.questions.clone();
        self.inner
            .knowledge
            .run(move |k| {
                let _ = k.attach_approval(&id, &pr, &qid);
                // Answered before the link existed: apply it now.
                if let Some(q) = questions.get(&scope, &qid) {
                    k.on_question(&q);
                }
            })
            .await;
        Ok(question)
    }

    /// The proposed global changes of a run wait for the user: ask once for all of them, save them
    /// with the question and apply the answer right away if it came before they were saved.
    pub async fn ask_global_changes_approval(&self, run_id: &str, exec_id: &str, project: &str, changes: Vec<Change>, author: Author, source: Source) -> Result<Question, String> {
        let lines: Vec<String> = changes.iter().map(|c| format!("- {}", c.describe())).collect();
        let details: Vec<String> = changes
            .iter()
            .filter_map(|c| match c {
                Change::Merge { title, body, .. } | Change::Wiki { title, body, .. } => Some(format!("### {title}\n{}", body.chars().take(1500).collect::<String>())),
                Change::Archive { .. } | Change::Confirm { .. } => None,
            })
            .collect();
        let context = format!("{}\n\n{}", lines.join("\n"), details.join("\n\n")).chars().take(18_000).collect::<String>();
        let q = NewQuestion {
            question: format!("Apply {} proposed change(s) to the global knowledge base?", changes.len()),
            options: vec!["Approve".into(), "Reject".into()],
            multiple: false,
            allow_free_text: true,
            allow_details: false,
            context: Some(context),
            wait: false,
            direct: true,
        };
        let (question, _) = self.ask_human_exec(run_id, exec_id, &q).map_err(|e| e.to_string())?;
        let (qid, pr, scope) = (question.id.clone(), project.to_string(), question.scope());
        let questions = self.inner.questions.clone();
        self.inner
            .knowledge
            .run(move |k| {
                if let Err(e) = k.save_proposals(&pr, &qid, &changes, &author, &source) {
                    tracing::warn!("knowledge: saving the proposed global changes: {e:#}");
                }
                // Answered before the proposals were saved: apply the answer now.
                if let Some(q) = questions.get(&scope, &qid) {
                    k.on_question(&q);
                }
            })
            .await;
        Ok(question)
    }
}
