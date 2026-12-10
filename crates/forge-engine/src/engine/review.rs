//! The human review step and deciding reviews (docs/design/human-review.md sections 5.2-5.5
//! and 7): the step opens a review (and a Forge question for it), waits until a person
//! decides, and maps the decision to its outputs. The reviews store is the source of truth,
//! so a decision counts whether or not the run's driver is running.

use super::*;
use crate::questions::{AskerKind, QuestionStatus};
use crate::reviews::git as rgit;
use crate::reviews::{ChangedFile, Decision, NewReview, Review, ReviewComment, ReviewError, ReviewStatus, ReviewStore, Side, Subject};
use crate::types::review::{PolicySource, ResolvedPolicy, ReviewPolicy};
use forge_pipeline::{HumanReviewImpl, ReviewSubjectKind};
use tokio::sync::Notify;

/// The VS Code extension's id (`<publisher>.<name>` of `extensions/vscode/package.json`), for
/// `vscode://` links that open a review.
pub const VSCODE_EXTENSION_ID: &str = "claude-forge.forge-vscode";

/// What the engine needs of the backlog to resolve and waive policies (the engine must not
/// import the backlog; the backlog manager installs this at wiring time).
pub trait ReviewPolicyHooks: Send + Sync {
    /// The backlog's `human_review` setting.
    fn backlog_policy(&self, project: &str, backlog: &str) -> Option<ReviewPolicy>;
    /// Set the backlog's `human_review` to `never` ("approve going forward").
    fn waive_backlog(&self, project: &str, backlog: &str, actor: &str) -> Result<(), String>;
    /// Approving a review of this item (`<backlog>/<item>`) lets it merge (its merge policy is
    /// `ask` or `on_success`).
    fn merges(&self, project: &str, backlog_item: &str) -> bool;
}

/// Whether the loop that consumes a review's `feedback` can take another round (computed by the
/// scheduler when the step begins).
#[derive(Debug, Clone, Copy)]
pub(super) struct FeedbackRoom {
    pub(super) open: bool,
    /// The exempt budget (`max_exempt`) of the loop, for the message when it is used up.
    pub(super) rounds: u32,
}

impl Default for FeedbackRoom {
    fn default() -> Self {
        FeedbackRoom { open: true, rounds: 0 }
    }
}

/// The engine side of reviews: the store and what deciding needs.
pub(crate) struct ReviewHost {
    pub(crate) reviews: Arc<ReviewStore>,
    questions: Arc<QuestionStore>,
    registry: Arc<RunRegistry>,
    projects: Arc<ProjectStore>,
    events: Arc<Events>,
    hooks: RwLock<Option<Arc<dyn ReviewPolicyHooks>>>,
    pub(crate) instance_id: String,
    data_dir: PathBuf,
    /// Steps waiting for a decision, by `<scope>/<id>`.
    waiters: Mutex<HashMap<String, Arc<Notify>>>,
}

const OPT_APPROVE: &str = "Approve";
const OPT_APPROVE_MERGES: &str = "Approve (merges)";
const OPT_FORWARD: &str = "Approve — no more reviews for";
const OPT_CHANGES: &str = "Request changes";
const OPT_GIVE_UP: &str = "Give up";

fn waiter_key(scope: &str, id: &str) -> String {
    format!("{scope}/{id}")
}

/// Run slow synchronous work (git) without holding up the runtime's other tasks.
fn blocking<T>(f: impl FnOnce() -> T) -> T {
    match tokio::runtime::Handle::try_current() {
        Ok(h) if h.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => tokio::task::block_in_place(f),
        _ => f(),
    }
}

impl ReviewHost {
    pub(crate) fn new(
        reviews: Arc<ReviewStore>,
        questions: Arc<QuestionStore>,
        registry: Arc<RunRegistry>,
        projects: Arc<ProjectStore>,
        events: Arc<Events>,
        data_dir: PathBuf,
    ) -> Arc<Self> {
        let instance_id = crate::reviews::instance_id(&data_dir);
        let host = Arc::new(ReviewHost { reviews, questions, registry, projects, events, hooks: RwLock::new(None), instance_id, data_dir, waiters: Mutex::new(HashMap::new()) });
        // Every change wakes the step waiting on that review.
        let weak = Arc::downgrade(&host);
        host.reviews.add_observer(Arc::new(move |r| {
            if let Some(h) = weak.upgrade() {
                let w = h.waiters.lock().unwrap().get(&waiter_key(&r.scope(), &r.id)).cloned();
                if let Some(n) = w {
                    n.notify_waiters();
                }
            }
        }));
        // The answer to a review's question decides the review.
        let weak = Arc::downgrade(&host);
        host.questions.add_observer(Arc::new(move |q| {
            if q.asker.kind != AskerKind::Review || !matches!(q.status, QuestionStatus::Answered | QuestionStatus::Dismissed) {
                return;
            }
            let (Some(h), q) = (weak.upgrade(), q.clone()) else { return };
            crate::knowledge::run_blocking(move || h.on_question(&q));
        }));
        host
    }

    pub(crate) fn set_hooks(&self, hooks: Arc<dyn ReviewPolicyHooks>) {
        *self.hooks.write().unwrap() = Some(hooks);
    }

    fn hooks(&self) -> Option<Arc<dyn ReviewPolicyHooks>> {
        self.hooks.read().unwrap().clone()
    }

    /// The top-most ancestor of a run (the run family's root).
    pub(crate) fn root_run(&self, run_id: &str) -> String {
        let mut id = run_id.to_string();
        for _ in 0..16 {
            let parent = self.registry.find(&id).and_then(|h| h.state.lock().unwrap().parent.as_ref().map(|p| p.run_id.clone()));
            match parent {
                Some(p) => id = p,
                None => break,
            }
        }
        id
    }

    /// The nearest ancestor run's `human_review` argument (a parent passes its policy on to its
    /// children this way, also to project copies of a pipeline that don't wire it).
    fn inherited_input(&self, run_id: &str) -> Option<ReviewPolicy> {
        let mut id = self.registry.find(run_id).and_then(|h| h.state.lock().unwrap().parent.as_ref().map(|p| p.run_id.clone()));
        for _ in 0..16 {
            let h = self.registry.find(id.as_deref()?)?;
            let st = h.state.lock().unwrap();
            if let Some(Ok(Some(p))) = st.arguments.get("human_review").and_then(Value::as_str).map(ReviewPolicy::parse) {
                return Some(p);
            }
            id = st.parent.as_ref().map(|p| p.run_id.clone());
        }
        None
    }

    /// The policy a review step of `run_id` gets now, with `input` the step's `policy` input.
    /// The most specific level that is set wins: run family, input (the step's own, else an
    /// ancestor run's `human_review` argument), backlog, project, default.
    pub(crate) fn resolve_policy(&self, run_id: &str, input: Option<&str>) -> ResolvedPolicy {
        let root = self.root_run(run_id);
        if let Some(p) = self.registry.find(&root).and_then(|h| h.state.lock().unwrap().review_policy) {
            return ResolvedPolicy { policy: p, source: PolicySource::Run };
        }
        if let Some(Ok(Some(p))) = input.map(ReviewPolicy::parse) {
            return ResolvedPolicy { policy: p, source: PolicySource::Input };
        }
        if let Some(p) = self.inherited_input(run_id) {
            return ResolvedPolicy { policy: p, source: PolicySource::Input };
        }
        let (project, item) = self
            .registry
            .find(run_id)
            .map(|h| {
                let st = h.state.lock().unwrap();
                (st.project_id.clone(), st.backlog_item.clone())
            })
            .unwrap_or_default();
        if let (Some(project), Some(item)) = (project.as_deref(), item.as_deref()) {
            let backlog = item.split('/').next().unwrap_or(item);
            if let Some(p) = self.hooks().and_then(|h| h.backlog_policy(project, backlog)) {
                return ResolvedPolicy { policy: p, source: PolicySource::Backlog(backlog.to_string()) };
            }
        }
        if let Some(p) = project.as_deref().and_then(|p| self.projects.get(p)).and_then(|p| p.human_review) {
            return ResolvedPolicy { policy: p, source: PolicySource::Project };
        }
        ResolvedPolicy::default_never()
    }

    /// Set (or clear) the run family's policy on the root run of `run_id`; returns the root's id.
    pub(crate) fn set_run_policy(&self, run_id: &str, policy: Option<ReviewPolicy>, actor: &str) -> Result<String, EngineError> {
        let root = self.root_run(run_id);
        let h = self.registry.handle(&root)?;
        h.update_run(|r| r.review_policy = policy);
        let what = policy.map(|p| p.as_str()).unwrap_or("inherit");
        h.log(ROOT_EXECUTION_ID, LogBody::System { text: format!("human review policy of this run set to `{what}` by {actor}") });
        Ok(root)
    }

    fn emit(&self, project: Option<&str>, review: &str, ty: &str, data: Value, actor: Option<&str>) {
        let Some(project) = project else { return };
        let actor = actor.map(|a| Actor::new(crate::events::ActorKind::User, a)).unwrap_or_else(Actor::system);
        self.events.emit(ForgeEvent::new(project, EventSource::new(EventSourceKind::Review, Some(review.to_string())), ty, data).with_actor(actor));
    }

    /// The scope label of the "going forward" option.
    fn scope_label(&self, r: &Review) -> String {
        match &r.policy.source {
            PolicySource::Backlog(b) => format!("backlog `{b}`"),
            PolicySource::Project => match r.project.as_deref().and_then(|p| self.projects.get(p)) {
                Some(p) => format!("project `{}`", p.name),
                None => "the project".into(),
            },
            PolicySource::Run | PolicySource::Input | PolicySource::Default => "this run".into(),
        }
    }

    /// The options of a review's question (design section 5.2).
    pub(crate) fn options(&self, r: &Review) -> Vec<String> {
        let mut o = vec![if r.merges { OPT_APPROVE_MERGES } else { OPT_APPROVE }.to_string()];
        if r.policy.policy == ReviewPolicy::UntilWaived {
            o.push(format!("{OPT_FORWARD} {}", self.scope_label(r)));
        }
        o.push(if r.feedback_open { OPT_CHANGES } else { OPT_GIVE_UP }.to_string());
        o
    }

    /// Ask the review's Forge question; `note` explains why it is asked again.
    fn ask_question(&self, r: &Review, files: &[ChangedFile], note: Option<&str>) -> Option<String> {
        let mut ctx = String::new();
        if let Some(n) = note {
            ctx.push_str(&format!("**{n}**\n\n"));
        }
        if !r.summary.trim().is_empty() {
            ctx.push_str(r.summary.trim());
            ctx.push_str("\n\n");
        }
        if !files.is_empty() {
            ctx.push_str("Changed files:\n");
            for f in files.iter().take(50) {
                ctx.push_str(&format!("- {} {} (+{} -{})\n", f.status, f.path, f.additions, f.deletions));
            }
            if files.len() > 50 {
                ctx.push_str(&format!("- … and {} more\n", files.len() - 50));
            }
            ctx.push('\n');
        }
        if !r.feedback_open {
            ctx.push_str("The change-request budget of this loop is used up: approve as is, or give up.\n\n");
        }
        ctx.push_str(&format!("Policy: {} (from {}).\n", r.policy.policy.label(), r.policy.source.label()));
        if let Some(p) = &r.project {
            ctx.push_str(&format!("Review it on the run page: #/runs/{}?review={}\n", r.run_id, r.id));
            ctx.push_str(&format!("Or in VS Code: vscode://{VSCODE_EXTENSION_ID}/review?project={p}&review={}\n", r.id));
        }
        ctx.push_str("Free text is your message (with Request changes: the changes you ask for).");
        let n = NewQuestion {
            question: format!("Human review {}: {}", r.id, r.title),
            options: self.options(r),
            multiple: false,
            allow_free_text: true,
            allow_details: false,
            context: Some(ctx),
            wait: false,
            direct: true,
        };
        let asker = questions::Asker {
            kind: AskerKind::Review,
            run_id: Some(r.run_id.clone()),
            exec_id: Some(r.exec_id.clone()),
            worker: None,
            instance: None,
            backlog: None,
            review: Some(r.id.clone()),
        };
        match self.questions.ask(r.project.clone(), Some(r.run_id.clone()), asker, &n) {
            Ok((q, _)) => {
                let _ = self.reviews.update(&r.scope(), &r.id, |x| {
                    x.question = Some(q.id.clone());
                    Ok(())
                });
                Some(q.id)
            }
            Err(e) => {
                tracing::warn!("review {}: cannot ask its question: {e}", r.id);
                None
            }
        }
    }

    fn cancel_question(&self, r: &Review) {
        if let Some(q) = &r.question {
            let scope = r.scope();
            if self.questions.get(&scope, q).is_some_and(|q| q.status == QuestionStatus::Open) {
                let _ = self.questions.cancel(&scope, q);
            }
        }
    }

    /// The person answered or dismissed a review's question.
    fn on_question(&self, q: &Question) {
        let Some(id) = q.asker.review.as_deref() else { return };
        let scope = q.scope();
        let Some(r) = self.reviews.get(&scope, id) else { return };
        if r.status != ReviewStatus::Open || r.question.as_deref() != Some(q.id.as_str()) {
            return;
        }
        let by = q.resolved_by.clone().unwrap_or_else(|| "user".into());
        if q.status == QuestionStatus::Dismissed {
            // Dismissing hides the question; the review stays open in VS Code and on the run page.
            let note = q.explanation.clone().unwrap_or_default();
            let _ = self.reviews.update(&scope, id, |x| {
                x.comments.push(general_comment(x, format!("(question {} dismissed) {note}", q.id), &by));
                Ok(())
            });
            return;
        }
        let Some(a) = &q.answer else { return };
        let choice = a.choices.first().map(String::as_str).unwrap_or("");
        let decision = if choice.starts_with(OPT_FORWARD) {
            Decision::ApproveForward
        } else if choice == OPT_APPROVE || choice == OPT_APPROVE_MERGES {
            Decision::Approve
        } else if choice == OPT_GIVE_UP {
            Decision::GiveUp
        } else {
            Decision::RequestChanges
        };
        if let Err(e) = self.decide(&scope, id, decision, a.text.clone(), &by, "question") {
            // Not applicable (e.g. the files changed and the budget is used up): ask again, saying why.
            if let Some(r) = self.reviews.get(&scope, id).filter(|r| r.status == ReviewStatus::Open) {
                let files = self.files_of(&r).unwrap_or_default();
                self.ask_question(&r, &files, Some(&format!("Your answer to {} could not be applied: {}", q.id, e.message())));
            }
        }
    }

    pub(crate) fn files_of(&self, r: &Review) -> Result<Vec<ChangedFile>, ReviewError> {
        match &r.subject {
            Subject::Change { workspace, base_commit, .. } => rgit::files(Path::new(workspace), base_commit),
            Subject::Document { .. } => Ok(Vec::new()),
        }
    }

    /// Decide an open review (the single entry point: REST, the question, the extension).
    pub(crate) fn decide(&self, scope: &str, id: &str, decision: Decision, message: Option<String>, actor: &str, via: &str) -> Result<Review, ReviewError> {
        let r = self.reviews.get(scope, id).ok_or_else(|| ReviewError::NotFound(format!("review `{id}` not found")))?;
        if r.status != ReviewStatus::Open {
            return Err(ReviewError::conflict("not_open", format!("review `{id}` is already {}", r.status.as_str())));
        }
        match decision {
            Decision::RequestChanges if !r.feedback_open => {
                return Err(ReviewError::conflict("not_offered", "the change-request budget of this loop is used up: approve as is, or give up"));
            }
            Decision::GiveUp if r.feedback_open => {
                return Err(ReviewError::conflict("not_offered", "giving up is only offered when no further change requests are possible"));
            }
            Decision::ApproveForward if r.policy.policy != ReviewPolicy::UntilWaived => {
                return Err(ReviewError::conflict("not_offered", "\"approve going forward\" is only offered under the `until_waived` policy"));
            }
            _ => {}
        }
        let mut status = decision.status();
        let mut message = message.map(|m| m.trim().to_string()).filter(|m| !m.is_empty());
        let mut converted = None;
        if let (Decision::Approve | Decision::ApproveForward, Subject::Change { workspace, tree, .. }) = (decision, &r.subject) {
            let now = rgit::fingerprint(Path::new(workspace), &self.tmp_dir(&r.run_id))?;
            if &now != tree {
                if !r.feedback_open {
                    return Err(ReviewError::conflict(
                        "tree_changed_no_budget",
                        "the files changed during the review and the change-request budget is used up: revert your edits or give up",
                    ));
                }
                status = ReviewStatus::ChangesRequested;
                converted = Some("tree_changed".to_string());
                let note = format!("Files changed during the review (edited by {actor}); re-run the review, build and tests");
                message = Some(match message {
                    Some(m) => format!("{note}.\n{m}"),
                    None => note,
                });
            }
        }
        if status == ReviewStatus::ApprovedForward {
            self.waive(&r, actor)?;
        }
        let (r, _) = self.reviews.update(scope, id, |x| {
            if x.status != ReviewStatus::Open {
                return Err(ReviewError::conflict("not_open", format!("review `{}` is already {}", x.id, x.status.as_str())));
            }
            x.status = status;
            x.message = message.clone();
            x.converted = converted.clone();
            x.decided_by = Some(actor.to_string());
            x.decided_via = Some(via.to_string());
            x.decided_at = Some(Utc::now());
            Ok(())
        })?;
        self.cancel_question(&r);
        self.emit(
            r.project.as_deref(),
            &r.id,
            "review.decided",
            json!({"review": r.id, "project": r.project, "run": r.run_id, "decision": r.status.as_str(), "by": actor, "via": via, "converted": r.converted}),
            Some(actor),
        );
        Ok(r)
    }

    /// "Approve going forward": the level the `until_waived` policy came from becomes `never`.
    fn waive(&self, r: &Review, actor: &str) -> Result<(), ReviewError> {
        let (scope, id) = match &r.policy.source {
            PolicySource::Run | PolicySource::Input => {
                let root = self.set_run_policy(&r.run_id, Some(ReviewPolicy::Never), actor).map_err(|e| ReviewError::Internal(e.to_string()))?;
                ("run", root)
            }
            PolicySource::Backlog(b) => {
                let project = r.project.as_deref().ok_or_else(|| ReviewError::Internal("a backlog review without a project".into()))?;
                let hooks = self.hooks().ok_or_else(|| ReviewError::Internal("backlogs are not available".into()))?;
                hooks.waive_backlog(project, b, actor).map_err(ReviewError::Internal)?;
                ("backlog", b.clone())
            }
            PolicySource::Project => {
                let project = r.project.clone().ok_or_else(|| ReviewError::Internal("a project review without a project".into()))?;
                self.projects.update(&project, |p| p.human_review = Some(ReviewPolicy::Never)).map_err(|e| ReviewError::Internal(format!("{e:#}")))?;
                ("project", project)
            }
            PolicySource::Default => return Err(ReviewError::conflict("not_offered", "nothing to waive")),
        };
        if let Some(h) = self.registry.find(&r.run_id) {
            h.log(&r.exec_id, LogBody::System { text: format!("{actor} approved {} going forward: no more human reviews for {scope} `{id}`", r.id) });
        }
        self.emit(r.project.as_deref(), &r.id, "review.waived", json!({"scope": scope, "id": id, "by": actor, "review": r.id}), Some(actor));
        Ok(())
    }

    pub(crate) fn tmp_dir(&self, run_id: &str) -> PathBuf {
        self.data_dir.join("runs").join(run_id).join("review-tmp")
    }

    /// After a restart: open reviews whose run is missing or no longer running are cancelled
    /// ("run interrupted"); those of parked runs are left alone.
    pub(crate) fn cancel_orphans(&self, scopes: &[String]) {
        for scope in scopes {
            for r in self.reviews.list(scope).into_iter().filter(|r| r.status == ReviewStatus::Open) {
                let live = self.registry.find(&r.run_id).is_some_and(|h| h.state.lock().unwrap().status == RunStatus::Running);
                if !live {
                    if let Some(c) = self.reviews.cancel(scope, &r.id, "run interrupted") {
                        self.cancel_question(&c);
                    }
                }
            }
        }
    }
}

/// A comment on the review as a whole (no path), e.g. a dismissed question's explanation.
fn general_comment(r: &Review, body: String, author: &str) -> ReviewComment {
    let next = r.comments.iter().filter_map(|c| c.id.strip_prefix('C').and_then(|n| n.parse::<u64>().ok())).max().unwrap_or(0) + 1;
    ReviewComment { id: format!("C{next}"), path: String::new(), line: 0, side: Side::Head, body, author: author.to_string(), created_at: Utc::now(), round: r.round }
}

/// The text of `line` (1-based) on the head side, for the coder's feedback.
fn line_of(r: &Review, store: &ReviewStore, path: &str, line: u32) -> Option<String> {
    let text = match &r.subject {
        Subject::Change { workspace, .. } => std::fs::read_to_string(Path::new(workspace).join(path)).ok()?,
        Subject::Document { .. } => store.read_snapshot(&r.scope(), &r.id).ok()?,
    };
    text.lines().nth(line.checked_sub(1)? as usize).map(|l| l.trim_end().to_string())
}

/// The reviewer's message plus the comments.
pub(crate) fn comments_text(r: &Review) -> String {
    let mut out = String::new();
    if let Some(m) = &r.message {
        out.push_str(m);
    }
    for c in &r.comments {
        if !out.is_empty() {
            out.push('\n');
        }
        if c.path.is_empty() {
            out.push_str(&format!("- {}", c.body));
        } else {
            out.push_str(&format!("- {}:{}: {}", c.path, c.line, c.body));
        }
    }
    out
}

/// The feedback for the coder (design section 5.5).
pub(crate) fn feedback_text(r: &Review, store: &ReviewStore) -> String {
    let mut out = format!("Human review {} (round {}) requested changes. Address every point; reply to each in your summary.\n", r.id, r.round);
    if let Some(m) = &r.message {
        out.push_str(&format!("Message: {m}\n"));
    }
    for c in r.comments.iter().filter(|c| c.path.is_empty()) {
        out.push_str(&format!("Note: {}\n", c.body));
    }
    let lines: Vec<&ReviewComment> = r.comments.iter().filter(|c| !c.path.is_empty()).collect();
    if !lines.is_empty() {
        out.push_str("Line comments:\n");
        for c in lines {
            out.push_str(&format!("- {}:{}: {}\n", c.path, c.line, c.body));
            if c.side == Side::Head {
                if let Some(l) = line_of(r, store, &c.path, c.line) {
                    out.push_str(&format!("  > {}\n", l.trim()));
                }
            }
        }
    }
    out
}

/// The step's outputs for a decided review.
fn outputs_for(r: &Review, store: &ReviewStore) -> Value {
    let mut out = json!({"decision": r.status.as_str(), "comments": comments_text(r), "review_id": r.id});
    let m = out.as_object_mut().unwrap();
    match r.status {
        ReviewStatus::Approved | ReviewStatus::ApprovedForward => {
            m.insert("approved".into(), json!(true));
        }
        ReviewStatus::ChangesRequested => {
            m.insert("feedback".into(), json!(feedback_text(r, store)));
        }
        ReviewStatus::GivenUp => {
            m.insert("given_up".into(), json!(true));
        }
        _ => {}
    }
    out
}

fn render(t: &Option<String>, scope: &Value) -> Result<String, String> {
    match t {
        Some(s) => render_str(s, scope).map_err(|e| e.to_string()),
        None => Ok(String::new()),
    }
}

/// Capture what a new review is about (git for a change).
fn capture_subject(host: &ReviewHost, ctx: &RunCtx, imp: &HumanReviewImpl, scope: &Value) -> Result<Subject, String> {
    let workspace = ctx.workspace.clone();
    match imp.subject {
        ReviewSubjectKind::Change => {
            let top = crate::git::toplevel(&workspace).map_err(|e| format!("{e:#}"))?;
            let top = dunce_canonicalize(&top);
            let worktree = Some(ctx.worktree.clone()).filter(|w| !w.is_empty());
            let project = ctx.run.project_id.clone();
            let base_branch = match (&worktree, project.as_deref()) {
                (Some(wt), Some(p)) => ctx.projects.get(p).and_then(|p| p.worktrees.get(wt).map(|w| w.base.clone())),
                _ => None,
            };
            let run_base = ctx.run.state.lock().unwrap().base_commit.clone();
            let base_commit = rgit::base_commit(&top, base_branch.as_deref(), run_base.as_deref()).map_err(|e| e.to_string())?;
            let branch = crate::git::current_branch(&top).ok().flatten();
            let tree = rgit::fingerprint(&top, &host.tmp_dir(&ctx.run.id)).map_err(|e| e.to_string())?;
            if let Err(e) = rgit::mark_checkout(&top, &host.instance_id) {
                tracing::warn!("review: cannot mark the checkout: {e}");
            }
            Ok(Subject::Change { workspace: top.display().to_string(), worktree, branch, base_commit, tree })
        }
        ReviewSubjectKind::Document => {
            let path = render(&imp.document, scope)?.trim().replace('\\', "/");
            let path = Some(path).filter(|p| !p.is_empty());
            Ok(Subject::Document { workspace: workspace.display().to_string(), path, snapshot: String::new() })
        }
    }
}

/// The text of a document under review: the file (inside the workspace), else `content`.
fn document_text(workspace: &Path, path: Option<&str>, content: &str) -> Result<String, String> {
    if let Some(p) = path {
        let rel = Path::new(p);
        if rel.is_absolute() || rel.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
            return Err(format!("`document` must be a path inside the workspace: `{p}`"));
        }
        if let Ok(text) = std::fs::read_to_string(workspace.join(rel)) {
            return Ok(text);
        }
        if content.trim().is_empty() {
            return Err(format!("the document `{p}` doesn't exist in the workspace"));
        }
    }
    if content.trim().is_empty() {
        return Err("there is no document to review (`document` and `content` are empty)".into());
    }
    Ok(content.to_string())
}

/// The step alone owns its execution's "waiting for you" flag and its human wait time.
fn set_waiting(h: &RunHandle, exec_id: &str, waiting: bool) {
    h.update_exec(exec_id, |e| {
        if waiting && !e.awaiting_human {
            e.awaiting_human = true;
            e.human_since = Some(Utc::now());
        } else if !waiting && e.awaiting_human {
            e.awaiting_human = false;
            if let Some(since) = e.human_since.take() {
                let ms = (Utc::now() - since).num_milliseconds().max(0) as u64;
                e.add_wait(WaitKind::Human, ms);
            }
        }
    });
}

/// Run a `human_review` step (design section 5.3).
pub(super) async fn run_human_review(ctx: &RunCtx, exec_id: &str, imp: &HumanReviewImpl, scope: Value, cancel: CancellationToken, room: FeedbackRoom) -> Outcome {
    let host = ctx.reviews.clone();
    let sink = ctx.sink(exec_id);
    let run_id = ctx.run.id.clone();
    let (project, backlog_item) = {
        let st = ctx.run.state.lock().unwrap();
        (st.project_id.clone(), st.backlog_item.clone())
    };
    let rscope = ReviewStore::scope_of(project.as_deref(), &run_id);

    // 1. A review of this step exists: resumed, or decided while the run had no driver.
    let mut review = match host.reviews.find_for_exec(&rscope, &run_id, exec_id) {
        Some(r) if r.status.is_decided() => return finish(ctx, &host, exec_id, &r),
        Some(r) if r.status == ReviewStatus::Open => Some(r),
        _ => None,
    };

    if review.is_none() {
        // 2. Policy.
        let input = scope.pointer("/inputs/policy").and_then(Value::as_str);
        if let Some(Err(e)) = input.map(ReviewPolicy::parse) {
            return Outcome::failed(Value::Null, format!("input `policy`: {e}"));
        }
        let policy = host.resolve_policy(&run_id, input);
        if policy.policy == ReviewPolicy::Never {
            sink.system(format!("human review skipped: policy `never` from {}", policy.source.label()));
            return Outcome::ok(json!({"approved": true, "decision": "skipped", "comments": "", "review_id": ""}));
        }
        // 4. Create.
        let title = match render(&imp.title, &scope) {
            Ok(t) if !t.trim().is_empty() => t,
            Ok(_) => format!("{} ({exec_id})", ctx.run.state.lock().unwrap().pipeline_name),
            Err(e) => return Outcome::failed(Value::Null, format!("title: {e}")),
        };
        let summary = match render(&imp.summary, &scope) {
            Ok(s) => s,
            Err(e) => return Outcome::failed(Value::Null, format!("summary: {e}")),
        };
        let content = match render(&imp.content, &scope) {
            Ok(s) => s,
            Err(e) => return Outcome::failed(Value::Null, format!("content: {e}")),
        };
        let subject = match blocking(|| capture_subject(&host, ctx, imp, &scope)) {
            Ok(s) => s,
            Err(e) => return Outcome::failed(Value::Null, format!("cannot capture what to review: {e}")),
        };
        let doc = match &subject {
            Subject::Document { workspace, path, .. } => match document_text(Path::new(workspace), path.as_deref(), &content) {
                Ok(t) => Some(t),
                Err(e) => return Outcome::failed(Value::Null, e),
            },
            Subject::Change { .. } => None,
        };
        let merges = match (project.as_deref(), backlog_item.as_deref(), host.hooks()) {
            (Some(p), Some(item), Some(h)) => h.merges(p, item),
            _ => false,
        };
        let r = host.reviews.create(NewReview {
            project: project.clone(),
            run_id: run_id.clone(),
            exec_id: exec_id.to_string(),
            root_run: host.root_run(&run_id),
            backlog_item: backlog_item.clone(),
            title,
            summary,
            subject,
            policy,
            feedback_open: room.open,
            merges,
        });
        let r = match doc {
            None => r,
            Some(text) => {
                let saved = host.reviews.write_snapshot(&rscope, &r.id, &text).and_then(|name| {
                    host.reviews.update(&rscope, &r.id, |x| {
                        if let Subject::Document { snapshot, .. } = &mut x.subject {
                            *snapshot = name.clone();
                        }
                        Ok(())
                    })
                });
                match saved {
                    Ok((r, _)) => r,
                    Err(e) => {
                        host.reviews.cancel(&rscope, &r.id, &e.to_string());
                        return Outcome::failed(Value::Null, e.to_string());
                    }
                }
            }
        };
        let budget = if room.open { String::new() } else { format!("; the change-request budget of this loop ({} rounds) is used up", room.rounds) };
        sink.system(format!("human review {} opened (round {}, policy {}){budget}", r.id, r.round, r.policy.label()));
        host.emit(
            project.as_deref(),
            &r.id,
            "review.requested",
            json!({"review": r.id, "project": r.project, "run": r.run_id, "title": r.title, "round": r.round, "policy": r.policy}),
            None,
        );
        review = Some(r);
    }
    let review = review.expect("a review exists by now");
    ctx.run.update_exec(exec_id, |e| e.review = Some(review.id.clone()));

    // 5. Wait (asking the question if it is missing). The flag is up before the question exists.
    let notify = Arc::new(Notify::new());
    host.waiters.lock().unwrap().insert(waiter_key(&rscope, &review.id), notify.clone());
    set_waiting(&ctx.run, exec_id, true);
    if review.question.is_none() {
        let files = blocking(|| host.files_of(&review)).unwrap_or_default();
        host.ask_question(&review, &files, None);
    }
    ctx.park_check.notify_one();
    let decided = loop {
        let wake = notify.notified();
        tokio::pin!(wake);
        wake.as_mut().enable();
        match host.reviews.get(&rscope, &review.id) {
            Some(r) if r.status != ReviewStatus::Open => break Some(r),
            None => break None,
            _ => {}
        }
        tokio::select! {
            _ = &mut wake => {}
            _ = cancel.cancelled() => break None,
            // A safety net: read the store again now and then.
            _ = tokio::time::sleep(std::time::Duration::from_secs(30)) => {}
        }
    };
    host.waiters.lock().unwrap().remove(&waiter_key(&rscope, &review.id));
    match decided {
        Some(r) if r.status.is_decided() => finish(ctx, &host, exec_id, &r),
        _ => {
            // 6. Cancelled: the review and its question go with the step.
            set_waiting(&ctx.run, exec_id, false);
            let why = ctx.run.cancel_reasons.lock().unwrap().get(exec_id).cloned().unwrap_or_else(|| "the run was cancelled".into());
            let r = host.reviews.cancel(&rscope, &review.id, &why).or_else(|| host.reviews.get(&rscope, &review.id));
            if let Some(r) = r {
                host.cancel_question(&r);
            }
            Outcome::cancelled()
        }
    }
}

/// 7. Map a decided review to the step's outputs.
fn finish(ctx: &RunCtx, host: &ReviewHost, exec_id: &str, r: &Review) -> Outcome {
    ctx.run.update_exec(exec_id, |e| e.review = Some(r.id.clone()));
    set_waiting(&ctx.run, exec_id, false);
    host.cancel_question(r);
    let by = r.decided_by.clone().unwrap_or_default();
    let via = r.decided_via.clone().unwrap_or_default();
    ctx.sink(exec_id).system(format!("human review {}: {} by {by} ({via})", r.id, r.status.as_str()));
    Outcome::ok(outputs_for(r, &host.reviews))
}
