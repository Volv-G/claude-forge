//! Shared fixtures of the knowledge tests.

use super::embed::HashEmbedder;
use super::*;
use crate::projects::ProjectStore;
use crate::questions::{Answer, Asker, NewQuestion, QuestionStore, Reply};

/// A unique temp directory that removes itself (and only itself) on drop.
pub(crate) struct TempDir(PathBuf);

impl TempDir {
    pub(crate) fn new(prefix: &str) -> TempDir {
        let dir = std::env::temp_dir().join(format!("{prefix}-{}", rand::random::<u64>()));
        std::fs::create_dir_all(&dir).unwrap();
        TempDir(dir)
    }
}

impl std::ops::Deref for TempDir {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}

impl AsRef<Path> for TempDir {
    fn as_ref(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub(super) struct Env {
    pub(super) k: Arc<Knowledge>,
    pub(super) projects: Arc<ProjectStore>,
    pub(super) data: PathBuf,
    pub(super) ws: PathBuf,
    pub(super) project: String,
    /// Declared last: the folder is removed after the stores are dropped.
    _root: TempDir,
}

pub(super) fn env(embedder: bool) -> Env {
    let root = TempDir::new("forge-kb");
    let (data, ws) = (root.join("data"), root.join("ws"));
    std::fs::create_dir_all(&ws).unwrap();
    let projects = Arc::new(ProjectStore::open(&data).unwrap());
    let p = projects.create("demo", None, &ws, None).unwrap();
    let k = Knowledge::new(&data, projects.clone());
    if embedder {
        k.set_embedder(Arc::new(HashEmbedder::new().with_synonyms(&[("automobile", "car"), ("vehicle", "car")])));
    }
    Env { k, projects, data, ws, project: p.id, _root: root }
}

pub(super) fn req(e: &Env, scope: Scope, title: &str, body: &str) -> RememberReq {
    RememberReq {
        project: e.project.clone(),
        scope,
        title: title.into(),
        body: body.into(),
        tags: vec![],
        refs: Refs::default(),
        update_id: None,
        author: Author { kind: "agent".into(), name: "investigator".into(), worker: Some("investigator".into()), worktree: None },
        source: Source::default(),
    }
}

pub(super) fn opts(k: usize) -> RecallOpts {
    RecallOpts { scope: ScopeSel::Both, k, tags: vec![], mark_recalled: false }
}

pub(super) fn answer(e: &Env, q: &str, choices: &[&str], text: Option<&str>) -> crate::questions::Question {
    let store = QuestionStore::new(e.projects.clone(), &e.data);
    // Same question ids as the note's approval link: ask until we get `q`.
    loop {
        let (question, _) = store.ask(Some(e.project.clone()), None, Asker::prime(), &NewQuestion { question: "Approve?".into(), options: vec!["Approve".into(), "Reject".into()], allow_free_text: true, ..Default::default() }).unwrap();
        if question.id == q {
            let a = Answer { choices: choices.iter().map(|c| c.to_string()).collect(), text: text.map(String::from), images: vec![], files: vec![], details: None };
            return store.resolve(&e.project, q, Reply::Answer(a), "u").unwrap();
        }
    }
}

pub(super) fn git_ok(dir: &Path, args: &[&str]) -> String {
    // SLOW, not QUICK: under a full parallel test run on Windows a `git commit` can take longer than 10 s.
    let o = crate::git::run(dir, args, crate::git::SLOW).unwrap();
    assert!(o.ok, "{args:?}: {}", o.message());
    o.stdout.trim().to_string()
}
