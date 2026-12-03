use super::embed::HashEmbedder;
use super::*;
use crate::git;
use crate::projects::ProjectStore;
use crate::questions::{Answer, Asker, NewQuestion, QuestionStore, Reply};

struct Env {
    k: Arc<Knowledge>,
    projects: Arc<ProjectStore>,
    data: PathBuf,
    ws: PathBuf,
    project: String,
}

fn env(embedder: bool) -> Env {
    let root = std::env::temp_dir().join(format!("forge-kb-{}", rand::random::<u64>()));
    let (data, ws) = (root.join("data"), root.join("ws"));
    std::fs::create_dir_all(&ws).unwrap();
    let projects = Arc::new(ProjectStore::open(&data).unwrap());
    let p = projects.create("demo", None, &ws, None).unwrap();
    let k = Knowledge::new(&data, projects.clone());
    if embedder {
        k.set_embedder(Arc::new(HashEmbedder::new().with_synonyms(&[("automobile", "car"), ("vehicle", "car")])));
    }
    Env { k, projects, data, ws, project: p.id }
}

fn req(e: &Env, scope: Scope, title: &str, body: &str) -> RememberReq {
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

fn opts(k: usize) -> RecallOpts {
    RecallOpts { scope: ScopeSel::Both, k, tags: vec![], mark_recalled: false }
}

#[test]
fn fts_finds_exact_identifiers_and_ranks_title_matches_first() {
    let e = env(false);
    e.k.remember(req(&e, Scope::Project, "How merge_worktree works", "It rebases the branch onto the base and fast-forwards.")).unwrap();
    e.k.remember(req(&e, Scope::Project, "Build setup", "Set CARGO_TARGET_DIR to a shared directory so builds are cached.")).unwrap();
    e.k.remember(req(&e, Scope::Project, "Unrelated", "Bananas are yellow; worktree is mentioned once here.")).unwrap();
    let hits = e.k.search(&e.project, "merge_worktree", &opts(5)).unwrap();
    assert_eq!(hits[0].title, "How merge_worktree works");
    let hits = e.k.search(&e.project, "CARGO_TARGET_DIR", &opts(5)).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].title, "Build setup");
    assert!(hits[0].snippet.contains('⟦'), "{}", hits[0].snippet);
    assert!(hits[0].cosine.is_none(), "no model: full-text only");
}

#[test]
fn vector_search_finds_notes_without_shared_words_and_fusion_prefers_both() {
    let e = env(true);
    e.k.remember(req(&e, Scope::Project, "Car maintenance", "Change the oil every year.")).unwrap();
    e.k.remember(req(&e, Scope::Project, "Gardening", "Water the tomatoes in the morning.")).unwrap();
    // "automobile" never occurs in a note: only the synonym-aware embedder links it to "car".
    let hits = e.k.search(&e.project, "automobile oil", &opts(5)).unwrap();
    assert_eq!(hits[0].title, "Car maintenance");
    assert!(hits[0].cosine.unwrap() > 0.5);
    let vector_only = e.k.search(&e.project, "automobile", &opts(5)).unwrap();
    assert_eq!(vector_only.len(), 1);
    assert!(vector_only[0].bm25.is_none());
    // Both rankers agree: the fused score of the double match beats a single match.
    assert!(hits[0].score > vector_only[0].score);
    assert!(hits.iter().all(|h| h.title != "Gardening"));
}

#[test]
fn typos_still_match() {
    let e = env(false);
    e.k.remember(req(&e, Scope::Project, "Kubernetes ingress", "Configure the ingress controller for deployments.")).unwrap();
    for q in ["kubernets", "deploymnts", "ingres"] {
        let hits = e.k.search(&e.project, q, &opts(5)).unwrap();
        assert_eq!(hits.len(), 1, "{q}");
    }
    assert!(e.k.search(&e.project, "banana", &opts(5)).unwrap().is_empty());
}

#[test]
fn only_active_notes_are_found() {
    let e = env(false);
    let n = e.k.remember(req(&e, Scope::Project, "Secret sauce", "sauce recipe details")).unwrap().note;
    assert_eq!(e.k.search(&e.project, "sauce", &opts(5)).unwrap().len(), 1);
    for st in [Status::Archived, Status::Rejected] {
        e.k.patch(Scope::Project, &e.project, &n.id, NotePatch { status: Some(st), ..Default::default() }).unwrap();
        assert!(e.k.search(&e.project, "sauce", &opts(5)).unwrap().is_empty(), "{st:?}");
    }
    e.k.patch(Scope::Project, &e.project, &n.id, NotePatch { status: Some(Status::Active), ..Default::default() }).unwrap();
    assert_eq!(e.k.search(&e.project, "sauce", &opts(5)).unwrap().len(), 1);
}

#[test]
fn remember_dedupes_into_a_new_revision_and_keeps_history() {
    let e = env(true);
    let a = e.k.remember(req(&e, Scope::Project, "How deploys work", "Run deploy_forge.")).unwrap();
    assert!(!a.updated);
    // Same normalised title -> a revision of the same note.
    let b = e.k.remember(req(&e, Scope::Project, "how DEPLOYS work!", "Run deploy_forge, then check the health endpoint.")).unwrap();
    assert!(b.updated);
    assert_eq!(b.note.supersedes.as_deref(), Some(a.note.id.as_str()));
    let old = e.k.get(Scope::Project, &e.project, &a.note.id).unwrap().unwrap().note;
    assert_eq!(old.status, Status::Superseded);
    assert_eq!(old.superseded_by.as_deref(), Some(b.note.id.as_str()));
    // Recall sees only the current revision.
    let hits = e.k.search(&e.project, "deploy_forge", &opts(5)).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].id, b.note.id);
    let hist = e.k.history(Scope::Project, &e.project, &b.note.id).unwrap();
    assert_eq!(hist.iter().map(|n| n.id.clone()).collect::<Vec<_>>(), vec![a.note.id.clone(), b.note.id.clone()]);
    // A near-duplicate by vector (different title, nearly the same words).
    let c = e.k.remember(req(&e, Scope::Project, "How deploys work now", "Run deploy_forge, then check the health endpoint.")).unwrap();
    assert!(c.updated, "cosine > 0.9 updates the existing note");
    assert_eq!(c.note.supersedes.as_deref(), Some(b.note.id.as_str()));
    // update_id of a superseded note is refused.
    let mut r = req(&e, Scope::Project, "x", "y");
    r.update_id = Some(a.note.id.clone());
    assert!(e.k.remember(r).unwrap_err().to_string().contains("already replaced"));
    // Unrelated notes are separate.
    assert!(!e.k.remember(req(&e, Scope::Project, "Gardening", "tomatoes need water")).unwrap().updated);
    assert_eq!(e.k.status()["projects"][0]["counts"]["active"], 2);
    assert_eq!(e.k.status()["projects"][0]["counts"]["superseded"], 2);
}

#[test]
fn secrets_and_limits_are_refused() {
    let e = env(false);
    for body in ["use sk-ant-api03-abcdefghijklmnop", "password=hunter2hunter2", "ghp_abcdefghijklmnopqrstuvwxyz0123456789", "-----BEGIN PRIVATE KEY-----\nxx"] {
        let err = e.k.remember(req(&e, Scope::Project, "t", body)).unwrap_err().to_string();
        assert!(err.contains("refused"), "{body}: {err}");
    }
    assert!(e.k.remember(req(&e, Scope::Project, &"x".repeat(201), "b")).is_err());
    assert!(e.k.remember(req(&e, Scope::Project, "t", &"x".repeat(20 * 1024 + 1))).is_err());
    let mut r = req(&e, Scope::Project, "t", "b");
    r.tags = (0..21).map(|i| format!("t{i}")).collect();
    assert!(e.k.remember(r).is_err());
    let mut r = req(&e, Scope::Project, "t", "b");
    r.refs.commit = Some("not-a-sha".into());
    assert!(e.k.remember(r).is_err());
    assert!(e.k.status()["projects"].as_array().unwrap().is_empty(), "nothing was written");
}

fn answer(e: &Env, q: &str, choices: &[&str], text: Option<&str>) -> crate::questions::Question {
    let store = QuestionStore::new(e.projects.clone(), &e.data);
    // Same question ids as the note's approval link: ask until we get `q`.
    loop {
        let (question, _) = store.ask(Some(e.project.clone()), None, Asker::prime(), &NewQuestion { question: "Approve?".into(), options: vec!["Approve".into(), "Reject".into()], allow_free_text: true, ..Default::default() }).unwrap();
        if question.id == q {
            let a = Answer { choices: choices.iter().map(|c| c.to_string()).collect(), text: text.map(String::from) };
            return store.resolve(&e.project, q, Reply::Answer(a), "u").unwrap();
        }
    }
}

#[test]
fn global_notes_wait_for_approval() {
    let e = env(false);
    let out = e.k.remember(req(&e, Scope::Global, "Windows paths", "Use forward slashes in git pathspecs.")).unwrap();
    assert!(out.pending_approval);
    assert_eq!(out.note.status, Status::PendingApproval);
    e.k.attach_approval(&out.note.id, &e.project, "Q1").unwrap();
    // Pending notes are not recalled.
    assert!(e.k.search(&e.project, "pathspecs", &opts(5)).unwrap().is_empty());
    // Approve (with an edited version).
    let q = answer(&e, "Q1", &["Approve"], Some("Use forward slashes in git pathspecs, even on Windows."));
    e.k.on_question(&q);
    let hits = e.k.search(&e.project, "pathspecs", &opts(5)).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].scope, Scope::Global);
    let n = e.k.get(Scope::Global, "", &out.note.id).unwrap().unwrap().note;
    assert!(n.body.contains("even on Windows"));

    // Reject: kept for reference with the reason.
    let out = e.k.remember(req(&e, Scope::Global, "Bad idea", "Delete everything.")).unwrap();
    e.k.attach_approval(&out.note.id, &e.project, "Q2").unwrap();
    let q = answer(&e, "Q2", &["Reject"], Some("too dangerous"));
    e.k.on_question(&q);
    let n = e.k.get(Scope::Global, "", &out.note.id).unwrap().unwrap().note;
    assert_eq!(n.status, Status::Rejected);
    assert_eq!(n.meta.reject_reason.as_deref(), Some("too dangerous"));
    assert!(e.k.search(&e.project, "everything", &opts(5)).unwrap().is_empty());

    // Free text alone rejects; a duplicate of a global note is not written twice.
    let dup = e.k.remember(req(&e, Scope::Global, "Windows paths", "again")).unwrap();
    assert_eq!(dup.duplicate_of.as_deref(), Some(hits[0].id.as_str()));
}

#[test]
fn promote_copies_a_project_note() {
    let e = env(false);
    let n = e.k.remember(req(&e, Scope::Project, "Rust tip", "Use cargo test --workspace.")).unwrap().note;
    let out = e.k.promote(&e.project, &n.id, Author::user("v"), Source::default(), false).unwrap();
    assert!(out.pending_approval);
    assert_eq!(out.note.meta.promoted_from.as_deref(), Some(n.id.as_str()));
    let by_user = e.k.promote(&e.project, &n.id, Author::user("v"), Source::default(), true).unwrap();
    assert!(by_user.duplicate_of.is_some(), "already in global (pending)");
    let n2 = e.k.remember(req(&e, Scope::Project, "Other tip", "Use npm test.")).unwrap().note;
    let active = e.k.promote(&e.project, &n2.id, Author::user("v"), Source::default(), true).unwrap();
    assert_eq!(active.note.status, Status::Active);
    assert_eq!(e.k.search(&e.project, "npm", &RecallOpts { scope: ScopeSel::Global, ..opts(5) }).unwrap().len(), 1);
}

fn git_ok(dir: &Path, args: &[&str]) -> String {
    let o = git::run(dir, args, git::QUICK).unwrap();
    assert!(o.ok, "{args:?}: {}", o.message());
    o.stdout.trim().to_string()
}

#[test]
fn stale_notes_are_marked_when_referenced_files_change() {
    let e = env(false);
    git_ok(&e.ws, &["init", "-q"]);
    for a in [["config", "user.email", "t@t"], ["config", "user.name", "t"], ["config", "commit.gpgsign", "false"]] {
        git_ok(&e.ws, &a);
    }
    std::fs::write(e.ws.join("chat.rs"), "1").unwrap();
    git_ok(&e.ws, &["add", "."]);
    git_ok(&e.ws, &["commit", "-qm", "one"]);
    let commit = git_ok(&e.ws, &["rev-parse", "HEAD"]);
    let mut r = req(&e, Scope::Project, "Chat internals", "The chat module batches messages.");
    r.refs = Refs { files: vec!["chat.rs".into()], commit: Some(commit) };
    e.k.remember(r).unwrap();
    let h = e.k.search(&e.project, "batches", &opts(5)).unwrap();
    assert_eq!(h[0].stale, Some(false));
    std::thread::sleep(std::time::Duration::from_millis(5100)); // HEAD cache ttl
    std::fs::write(e.ws.join("chat.rs"), "2").unwrap();
    git_ok(&e.ws, &["commit", "-qam", "two"]);
    let h = e.k.search(&e.project, "batches", &opts(5)).unwrap();
    assert_eq!(h[0].stale, Some(true));
    let stale_only = e.k.browse(&e.project, ScopeSel::Project, "", Some(Status::Active), &[], true, false, 10).unwrap();
    assert_eq!(stale_only.len(), 1);
    // A note without refs is never stale.
    e.k.remember(req(&e, Scope::Project, "Plain", "no refs here batches")).unwrap();
    assert!(e.k.search(&e.project, "plain", &opts(5)).unwrap()[0].stale.is_none());
}

#[test]
fn auto_recall_is_relevant_capped_and_configurable() {
    let e = env(false);
    for i in 0..3 {
        e.k.remember(req(&e, Scope::Project, &format!("merge_worktree detail {i}"), &format!("{} merge_worktree rebases the worktree branch {i}. ", "word ".repeat(120)))).unwrap();
    }
    e.k.remember(req(&e, Scope::Project, "Gardening", "tomatoes and basil")).unwrap();
    // Several unrelated notes make the matching terms rare enough to count.
    for i in 0..8 {
        e.k.remember(req(&e, Scope::Project, &format!("Filler {i}"), &format!("something about topic number{i} entirely"))).unwrap();
    }
    let found = e.k.auto_recall(&e.project, "Please fix merge_worktree rebasing the worktree branch").expect("relevant notes");
    assert!(found.ids.len() <= 3, "top 3");
    assert!(found.block.chars().count() <= AUTO_RECALL_CHARS, "{}", found.block.chars().count());
    assert!(found.block.contains("Relevant knowledge") && found.block.contains("merge_worktree"));
    // recall_count went up for the notes that were included.
    let n = e.k.get(Scope::Project, &e.project, &found.ids[0]).unwrap().unwrap().note;
    assert_eq!(n.recall_count, 1);
    // Nothing relevant: no block.
    assert!(e.k.auto_recall(&e.project, "translate this poem into french please").is_none());
    // Disabled per project.
    e.projects.update(&e.project, |p| p.knowledge.auto_recall = false).unwrap();
    assert!(e.k.auto_recall(&e.project, "Please fix merge_worktree rebasing").is_none());
    e.projects.update(&e.project, |p| {
        p.knowledge.auto_recall = true;
        p.knowledge.k = 1;
    })
    .unwrap();
    assert_eq!(e.k.auto_recall(&e.project, "merge_worktree rebases the worktree branch").unwrap().ids.len(), 1);
}

#[test]
fn render_block_never_exceeds_the_cap() {
    let hit = |i: usize| Hit {
        id: format!("{i:08}-aaaa-bbbb-cccc-dddddddddddd"),
        scope: Scope::Project,
        title: "t".repeat(300),
        snippet: "s ".repeat(500),
        score: 1.0,
        cosine: Some(0.9),
        bm25: None,
        tags: vec![],
        author: Author::default(),
        source: Source::default(),
        refs: Refs::default(),
        status: Status::Active,
        created_at: Utc::now(),
        updated_at: Utc::now(),
        age_days: 0,
        recall_count: 0,
        used: 0,
        irrelevant: 0,
        wrong: 0,
        stale: Some(true),
    };
    let hits: Vec<Hit> = (0..10).map(hit).collect();
    let (block, ids) = render_block(&hits, 1500).unwrap();
    assert!(block.chars().count() <= 1500);
    assert!(!ids.is_empty() && ids.len() < 10);
    assert!(block.contains("STALE"));
    assert!(render_block(&[], 1500).is_none());
}

#[test]
fn without_a_model_everything_works_full_text_only_and_backfills_later() {
    let e = env(false);
    assert_eq!(e.k.model_state(), embed::ModelState::NotStarted);
    e.k.remember(req(&e, Scope::Project, "Alpha note", "alpha content about widgets")).unwrap();
    let st = e.k.status();
    assert_eq!(st["model"]["state"], "not_started");
    assert_eq!(st["model"]["search"], "full-text only");
    assert_eq!(st["projects"][0]["counts"]["vectors"], 0);
    assert_eq!(st["projects"][0]["counts"]["missing_vectors"], 1);
    assert_eq!(e.k.search(&e.project, "widgets", &opts(5)).unwrap().len(), 1);
    // The model arrives: the background job embeds what is missing.
    e.k.set_embedder(Arc::new(HashEmbedder::new()));
    assert_eq!(e.k.backfill().unwrap(), 1);
    let st = e.k.status();
    assert_eq!(st["model"]["state"], "ready");
    assert_eq!(st["projects"][0]["counts"]["vectors"], 1);
    assert!(e.k.search(&e.project, "widgets", &opts(5)).unwrap()[0].cosine.is_some());
    // A different model name re-embeds everything.
    e.k.set_embedder(Arc::new(HashEmbedder::new().named("other-model")));
    assert_eq!(e.k.backfill().unwrap(), 1);
}

#[test]
fn user_edits_write_revisions_and_status_changes_do_not() {
    let e = env(false);
    let n = e.k.remember(req(&e, Scope::Project, "Title", "first body")).unwrap().note;
    let archived = e.k.patch(Scope::Project, &e.project, &n.id, NotePatch { status: Some(Status::Archived), ..Default::default() }).unwrap();
    assert_eq!(archived.id, n.id);
    let back = e.k.patch(Scope::Project, &e.project, &n.id, NotePatch { status: Some(Status::Active), ..Default::default() }).unwrap();
    assert_eq!(back.id, n.id);
    let edited = e.k.patch(Scope::Project, &e.project, &n.id, NotePatch { body: Some("second body".into()), ..Default::default() }).unwrap();
    assert_ne!(edited.id, n.id);
    assert_eq!(edited.supersedes.as_deref(), Some(n.id.as_str()));
    assert!(e.k.patch(Scope::Project, &e.project, &n.id, NotePatch { body: Some("again".into()), ..Default::default() }).is_err());
    assert_eq!(e.k.search(&e.project, "second", &opts(5)).unwrap().len(), 1);
    assert!(e.k.search(&e.project, "first", &opts(5)).unwrap().is_empty());
    assert!(e.k.delete(Scope::Project, &e.project, &edited.id).unwrap());
}

#[test]
fn the_investigate_pipeline_is_embedded_and_valid() {
    let lib = crate::library::FileLibrary { pipeline_dirs: vec![], component_dirs: vec![], builtin: true };
    let d = lib.pipeline(INVESTIGATE_PIPELINE_NAME).expect("embedded");
    assert!(d.spec.is_some(), "{:?}", d.diagnostics);
    assert!(!d.diagnostics.iter().any(forge_pipeline::validate::is_blocking), "{:?}", d.diagnostics);
    assert!(lib.list_pipelines().iter().any(|p| p.name == "investigate"));
    let plain = crate::library::FileLibrary { builtin: false, ..lib };
    assert!(plain.pipeline("investigate").is_none());
}

#[test]
fn query_words_and_expressions() {
    assert_eq!(query_words("the merge_worktree and CARGO_TARGET_DIR"), vec!["merge", "worktree", "cargo", "target", "dir"]);
    let expr = fts_expr("fix merge_worktree", &["kubernet".into()]);
    assert!(expr.contains("\"merge worktree\"") && expr.contains("\"kuberne\"*"), "{expr}");
    let long = (0..100).map(|i| format!("word{i}longer")).collect::<Vec<_>>().join(" ");
    assert!(query_words(&long).len() <= 40);
}

include!("tests_files.rs");

#[test]
fn knowledge_pipelines_need_an_investigator_worker_to_start() {
    let none = serde_json::Map::new();
    // Other and inline pipelines are not the knowledge module's business.
    assert!(check_run_preconditions("hello", false, &none, None).is_ok());
    assert!(check_run_preconditions(INVESTIGATE_PIPELINE_NAME, true, &none, None).is_ok());
    // Without a project (or without the worker) the knowledge pipelines refuse, naming the worker.
    for name in [INVESTIGATE_PIPELINE_NAME, CONSOLIDATE_PIPELINE_NAME] {
        let e = check_run_preconditions(name, false, &none, None).unwrap_err();
        assert!(e.contains("investigator worker `investigator`"), "{e}");
    }
    let mut args = serde_json::Map::new();
    args.insert("worker".into(), "scout".into());
    assert!(check_run_preconditions(INVESTIGATE_PIPELINE_NAME, false, &args, None).unwrap_err().contains("`scout`"));
}

#[test]
fn a_missing_investigator_named_like_the_type_can_be_created_by_the_run() {
    use crate::projects::{Project, Worker};
    let none = serde_json::Map::new();
    let mut p: Project = serde_json::from_value(serde_json::json!({"id": "demo", "name": "demo", "workspace": "/w", "created_at": "2026-01-01T00:00:00Z"})).unwrap();
    // Missing and named `investigator`: passes (the run creates it from the type).
    assert!(check_run_preconditions(INVESTIGATE_PIPELINE_NAME, false, &none, Some(&p)).is_ok());
    // Missing with another name: refused, with the type hint.
    let mut args = serde_json::Map::new();
    args.insert("worker".into(), "scout".into());
    let e = check_run_preconditions(INVESTIGATE_PIPELINE_NAME, false, &args, Some(&p)).unwrap_err();
    assert!(e.contains("type: \"investigator\""), "{e}");
    // An existing worker of that name that isn't an investigator: refused.
    let w: Worker = serde_json::from_value(serde_json::json!({"name": "investigator", "role": "x", "created_at": "2026-01-01T00:00:00Z"})).unwrap();
    p.workers.insert("investigator".into(), w);
    assert!(check_run_preconditions(INVESTIGATE_PIPELINE_NAME, false, &none, Some(&p)).is_err());
    p.workers.get_mut("investigator").unwrap().kind = Some(KIND_INVESTIGATOR.into());
    assert!(check_run_preconditions(INVESTIGATE_PIPELINE_NAME, false, &none, Some(&p)).is_ok());
}

#[test]
fn all_builtin_pipelines_are_embedded_and_valid() {
    let lib = crate::library::FileLibrary { pipeline_dirs: vec![], component_dirs: vec![], builtin: true };
    for name in ["investigate", "consolidate", "dev-loop", "design-loop"] {
        let d = lib.pipeline(name).unwrap_or_else(|| panic!("{name} embedded"));
        assert!(d.spec.is_some(), "{name}: {:?}", d.diagnostics);
        assert!(!d.diagnostics.iter().any(forge_pipeline::validate::is_blocking), "{name}: {:?}", d.diagnostics);
    }
    // Built-in workers named in the pipelines are built-in types.
    for (name, yaml) in crate::library::BUILTIN_PIPELINES {
        for line in yaml.lines().filter_map(|l| l.trim().strip_prefix("worker: ")) {
            if !line.contains("{{") && !line.starts_with("pipeline.") {
                assert!(crate::worker_types::worker_type(line.trim()).is_some(), "{name}: worker {line}");
            }
        }
    }
}
