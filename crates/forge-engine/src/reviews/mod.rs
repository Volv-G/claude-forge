//! Human reviews: a person reviews a run's change or a document and approves it, approves it
//! going forward, requests changes or gives up (docs/design/human-review.md).
//!
//! A store at the level of `questions`: reviews are kept per scope as an append-only
//! `reviews.jsonl` (the last line per id wins): `<project>/reviews.jsonl`, or
//! `<data>/runs/<run>/reviews.jsonl` for runs without a project. Document snapshots go to
//! `reviews/R<n>.md` next to it. Observers hear of every change after the store's lock is
//! released. The read helpers over a checkout (files, content, patch, the tree fingerprint)
//! are in [`git`].
//!
//! Layering: imports only `types`, `util`, `git`, `projects` and `questions`.

pub mod git;
mod model;
#[cfg(test)]
mod tests;

pub use model::*;

use crate::projects::ProjectStore;
use crate::questions::scope_key;
use chrono::Utc;
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub type Observer = Arc<dyn Fn(&Review) + Send + Sync>;

/// Largest document snapshot.
pub const MAX_SNAPSHOT_BYTES: usize = 1024 * 1024;

pub struct ReviewStore {
    projects: Arc<ProjectStore>,
    runs_dir: PathBuf,
    /// Scope -> its reviews, oldest first (loaded on first use).
    scopes: Mutex<HashMap<String, Vec<Review>>>,
    observers: Mutex<Vec<Observer>>,
}

impl ReviewStore {
    pub fn new(projects: Arc<ProjectStore>, data_dir: &Path) -> Arc<Self> {
        Arc::new(ReviewStore { projects, runs_dir: data_dir.join("runs"), scopes: Mutex::new(HashMap::new()), observers: Mutex::new(Vec::new()) })
    }

    /// The scope of a run's reviews: its project, or `run:<id>`.
    pub fn scope_of(project: Option<&str>, run_id: &str) -> String {
        scope_key(project, Some(run_id))
    }

    pub fn add_observer(&self, o: Observer) {
        self.observers.lock().unwrap().push(o);
    }

    fn notify(&self, r: &Review) {
        let obs = self.observers.lock().unwrap().clone();
        for o in obs {
            o(r);
        }
    }

    /// The folder a scope's reviews live in.
    fn dir(&self, scope: &str) -> PathBuf {
        match scope.strip_prefix("run:") {
            Some(run) => self.runs_dir.join(run),
            None => self.projects.dir(scope),
        }
    }

    fn file(&self, scope: &str) -> PathBuf {
        self.dir(scope).join("reviews.jsonl")
    }

    /// Where a document snapshot of a review is kept.
    pub fn snapshot_path(&self, scope: &str, id: &str) -> PathBuf {
        self.dir(scope).join("reviews").join(format!("{id}.md"))
    }

    /// Keep the text under review (at most [`MAX_SNAPSHOT_BYTES`]); returns the file name.
    pub fn write_snapshot(&self, scope: &str, id: &str, text: &str) -> Result<String, ReviewError> {
        if text.len() > MAX_SNAPSHOT_BYTES {
            return Err(ReviewError::TooLarge(format!("the document is larger than {} KB", MAX_SNAPSHOT_BYTES / 1024)));
        }
        let path = self.snapshot_path(scope, id);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| ReviewError::Internal(format!("cannot create {}: {e}", dir.display())))?;
        }
        std::fs::write(&path, text).map_err(|e| ReviewError::Internal(format!("cannot write {}: {e}", path.display())))?;
        Ok(format!("{id}.md"))
    }

    pub fn read_snapshot(&self, scope: &str, id: &str) -> Result<String, ReviewError> {
        std::fs::read_to_string(self.snapshot_path(scope, id)).map_err(|_| ReviewError::NotFound(format!("review `{id}` has no document snapshot")))
    }

    fn load(&self, scope: &str) -> Vec<Review> {
        let mut out: Vec<Review> = Vec::new();
        if let Ok(text) = std::fs::read_to_string(self.file(scope)) {
            for line in text.lines().filter(|l| !l.trim().is_empty()) {
                match serde_json::from_str::<Review>(line) {
                    Ok(r) => match out.iter_mut().find(|x| x.id == r.id) {
                        Some(slot) => *slot = r,
                        None => out.push(r),
                    },
                    Err(e) => tracing::warn!("reviews {scope}: skipping bad line: {e}"),
                }
            }
        }
        out
    }

    fn append(&self, scope: &str, r: &Review) {
        let path = self.file(scope);
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let line = match serde_json::to_string(r) {
            Ok(l) => l,
            Err(e) => return tracing::warn!("reviews: cannot serialize {}: {e}", r.id),
        };
        match std::fs::OpenOptions::new().create(true).append(true).open(&path) {
            Ok(mut f) => {
                if let Err(e) = writeln!(f, "{line}") {
                    tracing::warn!("reviews: cannot write {}: {e}", path.display());
                }
            }
            Err(e) => tracing::warn!("reviews: cannot write {}: {e}", path.display()),
        }
    }

    fn with_scope<T>(&self, scope: &str, f: impl FnOnce(&mut Vec<Review>) -> T) -> T {
        let mut scopes = self.scopes.lock().unwrap();
        if !scopes.contains_key(scope) {
            let loaded = self.load(scope);
            scopes.insert(scope.to_string(), loaded);
        }
        f(scopes.get_mut(scope).unwrap())
    }

    /// All reviews of a scope, oldest first.
    pub fn list(&self, scope: &str) -> Vec<Review> {
        self.with_scope(scope, |l| l.clone())
    }

    pub fn get(&self, scope: &str, id: &str) -> Option<Review> {
        self.with_scope(scope, |l| l.iter().find(|r| r.id == id).cloned())
    }

    /// The latest review of a step (in any status).
    pub fn find_for_exec(&self, scope: &str, run_id: &str, exec_id: &str) -> Option<Review> {
        self.with_scope(scope, |l| l.iter().rev().find(|r| r.run_id == run_id && r.exec_id == exec_id).cloned())
    }

    /// Every round of the step `r` belongs to, oldest first.
    pub fn rounds(&self, scope: &str, r: &Review) -> Vec<Review> {
        let mut v: Vec<Review> = self.with_scope(scope, |l| l.iter().filter(|x| x.same_step(r)).cloned().collect());
        v.sort_by_key(|x| x.round);
        v
    }

    /// Forget a deleted project's reviews (the files go with its folder).
    pub fn forget(&self, scope: &str) {
        self.scopes.lock().unwrap().remove(scope);
    }

    /// Open a review: the next id of its scope and the next round of its step.
    pub fn create(&self, n: NewReview) -> Review {
        let scope = Self::scope_of(n.project.as_deref(), &n.run_id);
        let r = self.with_scope(&scope, |list| {
            let next = list.iter().filter_map(|r| r.id.strip_prefix('R').and_then(|n| n.parse::<u64>().ok())).max().unwrap_or(0) + 1;
            let node = n.exec_id.split('#').next().unwrap_or(&n.exec_id).to_string();
            let round = 1 + list.iter().filter(|r| r.root_run == n.root_run && r.run_id == n.run_id && r.node() == node).count() as u32;
            let r = Review {
                id: format!("R{next}"),
                project: n.project,
                run_id: n.run_id,
                exec_id: n.exec_id,
                root_run: n.root_run,
                backlog_item: n.backlog_item,
                round,
                title: clip_chars(n.title.lines().next().unwrap_or("").trim(), MAX_TITLE_CHARS),
                summary: clip_chars(&n.summary, MAX_SUMMARY_CHARS),
                subject: n.subject,
                policy: n.policy,
                feedback_open: n.feedback_open,
                merges: n.merges,
                status: ReviewStatus::Open,
                comments: Vec::new(),
                message: None,
                converted: None,
                question: None,
                decided_by: None,
                decided_via: None,
                created_at: Utc::now(),
                decided_at: None,
            };
            list.push(r.clone());
            self.append(&scope, &r);
            r
        });
        self.notify(&r);
        r
    }

    /// Change a review: `f` edits it (or refuses); the new state is written and observers hear of it.
    pub fn update<T>(&self, scope: &str, id: &str, f: impl FnOnce(&mut Review) -> Result<T, ReviewError>) -> Result<(Review, T), ReviewError> {
        let (r, t) = self.with_scope(scope, |list| {
            let r = list.iter_mut().find(|r| r.id == id).ok_or_else(|| ReviewError::NotFound(format!("review `{id}` not found")))?;
            let mut next = r.clone();
            let t = f(&mut next)?;
            *r = next.clone();
            self.append(scope, &next);
            Ok::<_, ReviewError>((next, t))
        })?;
        self.notify(&r);
        Ok((r, t))
    }

    /// Record a decision on an open review (no checks beyond "open"; see `Engine::decide_review`).
    pub fn set_decision(&self, scope: &str, id: &str, status: ReviewStatus, message: Option<String>, by: &str, via: &str) -> Result<Review, ReviewError> {
        self.update(scope, id, |r| {
            if r.status != ReviewStatus::Open {
                return Err(ReviewError::conflict("not_open", format!("review `{}` is already {}", r.id, r.status.as_str())));
            }
            r.status = status;
            r.message = message.map(|m| clip_chars(m.trim(), MAX_COMMENT_CHARS)).filter(|m| !m.is_empty());
            r.decided_by = Some(by.to_string());
            r.decided_via = Some(via.to_string());
            r.decided_at = Some(Utc::now());
            Ok(())
        })
        .map(|(r, _)| r)
    }

    /// Cancel an open review (its run or step was cancelled); a closed one is left alone.
    pub fn cancel(&self, scope: &str, id: &str, why: &str) -> Option<Review> {
        self.update(scope, id, |r| {
            if r.status != ReviewStatus::Open {
                return Err(ReviewError::conflict("not_open", "closed"));
            }
            r.status = ReviewStatus::Cancelled;
            r.message = Some(why.to_string());
            r.decided_at = Some(Utc::now());
            Ok(())
        })
        .ok()
        .map(|(r, _)| r)
    }

    /// A reviewer's line comment on an open review.
    pub fn add_comment(&self, scope: &str, id: &str, c: NewComment, author: &str) -> Result<ReviewComment, ReviewError> {
        let path = c.path.trim().replace('\\', "/");
        let body = c.body.trim().to_string();
        if path.is_empty() {
            return Err(ReviewError::Invalid("a comment needs a `path`".into()));
        }
        if c.line == 0 {
            return Err(ReviewError::Invalid("`line` is 1-based".into()));
        }
        check_body(&body)?;
        self.update(scope, id, |r| {
            open_for_comments(r)?;
            if r.comments.len() >= MAX_COMMENTS {
                return Err(ReviewError::Invalid(format!("a review takes at most {MAX_COMMENTS} comments")));
            }
            let next = r.comments.iter().filter_map(|c| c.id.strip_prefix('C').and_then(|n| n.parse::<u64>().ok())).max().unwrap_or(0) + 1;
            let comment = ReviewComment { id: format!("C{next}"), path, line: c.line, side: c.side, body, author: author.to_string(), created_at: Utc::now(), round: r.round };
            r.comments.push(comment.clone());
            Ok(comment)
        })
        .map(|(_, c)| c)
    }

    /// Edit one's own comment on an open review.
    pub fn edit_comment(&self, scope: &str, id: &str, cid: &str, body: &str, actor: &str) -> Result<ReviewComment, ReviewError> {
        let body = body.trim().to_string();
        check_body(&body)?;
        self.update(scope, id, |r| {
            open_for_comments(r)?;
            let c = own_comment(r, cid, actor)?;
            c.body = body;
            Ok(c.clone())
        })
        .map(|(_, c)| c)
    }

    /// Delete one's own comment on an open review.
    pub fn delete_comment(&self, scope: &str, id: &str, cid: &str, actor: &str) -> Result<(), ReviewError> {
        self.update(scope, id, |r| {
            open_for_comments(r)?;
            own_comment(r, cid, actor)?;
            r.comments.retain(|c| c.id != cid);
            Ok(())
        })
        .map(|_| ())
    }
}

fn check_body(body: &str) -> Result<(), ReviewError> {
    if body.is_empty() {
        return Err(ReviewError::Invalid("the comment is empty".into()));
    }
    if body.chars().count() > MAX_COMMENT_CHARS {
        return Err(ReviewError::Invalid(format!("a comment is at most {MAX_COMMENT_CHARS} characters")));
    }
    Ok(())
}

fn open_for_comments(r: &Review) -> Result<(), ReviewError> {
    if r.status != ReviewStatus::Open {
        return Err(ReviewError::conflict("not_open", format!("review `{}` is {}: comments are closed", r.id, r.status.as_str())));
    }
    Ok(())
}

fn own_comment<'a>(r: &'a mut Review, cid: &str, actor: &str) -> Result<&'a mut ReviewComment, ReviewError> {
    let c = r.comments.iter_mut().find(|c| c.id == cid).ok_or_else(|| ReviewError::NotFound(format!("comment `{cid}` not found")))?;
    if c.author != actor {
        return Err(ReviewError::Forbidden("only the author can change a comment".into()));
    }
    Ok(c)
}

fn clip_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        s.chars().take(max).collect()
    }
}

/// This Forge's instance id (`<data>/instance_id`, a random id written on first start). A
/// checkout under review is marked with it, so the VS Code extension can tell the very
/// checkout from a same-path one of another Forge.
pub fn instance_id(data_dir: &Path) -> String {
    let path = data_dir.join("instance_id");
    if let Ok(s) = std::fs::read_to_string(&path) {
        let s = s.trim().to_string();
        if !s.is_empty() {
            return s;
        }
    }
    let id = format!("{:016x}{:016x}", rand::random::<u64>(), rand::random::<u64>());
    let _ = std::fs::create_dir_all(data_dir);
    if let Err(e) = std::fs::write(&path, &id) {
        tracing::warn!("cannot write {}: {e}", path.display());
    }
    id
}
