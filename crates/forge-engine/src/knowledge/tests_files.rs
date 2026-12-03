// Tests of the Markdown-file storage, feedback/decay and consolidation. Included into
// `tests.rs` (same module, so it shares `Env`, `env`, `req`, `opts`, `answer`).

fn notes_dir(e: &Env) -> PathBuf {
    e.projects.dir(&e.project).join("knowledge").join("notes")
}

fn sample_note(id: &str, title: &str, body: &str) -> Note {
    let now = Utc::now();
    Note {
        id: id.into(),
        scope: Scope::Project,
        title: title.into(),
        body: body.into(),
        tags: vec!["a".into()],
        author: Author::user("u"),
        source: Source::default(),
        refs: Refs::default(),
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
    }
}

/// A note written straight to the store (what `remember` would refuse as a duplicate).
fn put(e: &Env, scope: Scope, title: &str, body: &str, tags: &[&str]) -> Note {
    let db = e.k.db(scope, &e.project, true).unwrap().unwrap();
    let mut n = sample_note(&uuid::Uuid::new_v4().to_string(), title, body);
    n.scope = scope;
    n.tags = tags.iter().map(|t| t.to_string()).collect();
    db.put(&n).unwrap();
    e.k.embed_note(&db, &n);
    n
}

#[test]
fn markdown_round_trips_front_matter_and_unicode() {
    let mut n = sample_note("0a1b2c3d-1111-2222-3333-444455556666", "Café ☕ — naïve: «日本語» #1", "# Heading\n\nBody with ünïcode, `code`, a --- rule:\n\n---\n\nand *more*: yes\n- item");
    n.tags = vec!["wiki".into(), "ünï".into()];
    n.refs = Refs { files: vec!["src/a b.rs".into()], commit: Some("abcdef1234".into()) };
    n.author = Author { kind: "agent".into(), name: "investigator".into(), worker: Some("investigator".into()), worktree: Some("wt1".into()) };
    n.source = Source { run_id: Some("r1".into()), exec_id: Some("e1".into()), project: Some("demo".into()) };
    n.supersedes = Some("old-1".into());
    n.superseded_by = Some("new-1".into());
    n.status = Status::Superseded;
    n.meta = Meta {
        approval: Some(Approval { project: "demo".into(), question: "Q1".into() }),
        reject_reason: Some("because: ünï".into()),
        promoted_from: Some("p1".into()),
        merged_from: vec!["m1".into(), "m2".into()],
        archive_reason: Some("old".into()),
        original_author: Some(Author::user("orig")),
    };
    let text = files::to_markdown(&n).unwrap();
    assert!(text.starts_with("---\n") && text.contains("\nid: ") && text.contains("supersedes: old-1") && text.contains("superseded_by: new-1"), "{text}");
    assert!(text.contains("status: superseded") && text.contains("Café"), "{text}");
    let back = files::parse_markdown(Scope::Project, &n.id, &text, Utc::now()).unwrap();
    assert_eq!(back, n);
    // CRLF files (edited on Windows) and a BOM parse the same.
    let crlf = format!("\u{feff}{}", text.replace('\n', "\r\n"));
    assert_eq!(files::parse_markdown(Scope::Project, &n.id, &crlf, Utc::now()).unwrap(), n);
    // A plain Markdown file without front matter is a note titled by its first heading.
    let plain = files::parse_markdown(Scope::Global, "dropped", "# My finding\n\nSome text", Utc::now()).unwrap();
    assert_eq!((plain.title.as_str(), plain.body.as_str(), plain.status, plain.scope), ("My finding", "# My finding\n\nSome text", Status::Active, Scope::Global));
    // Broken YAML is an error (the file is skipped, not guessed at).
    assert!(files::parse_markdown(Scope::Project, "x", "---\ntitle: [unclosed\n---\nbody", Utc::now()).is_err());
    // Ids are file names: path tricks are refused.
    assert!(!files::valid_id("../x") && !files::valid_id("a/b") && files::valid_id("0a1b-2c_3d"));
}

#[test]
fn files_are_written_atomically_and_temp_files_are_ignored() {
    use files::NoteStore;
    let dir = std::env::temp_dir().join(format!("forge-kf-{}", rand::random::<u64>()));
    let store = files::FileStore::open(Scope::Project, &dir).unwrap();
    let mut n = sample_note("aaaa1111", "First", "one");
    store.write(&n).unwrap();
    n.body = "two".into();
    store.write(&n).unwrap();
    assert_eq!(store.read("aaaa1111").unwrap().unwrap().0.body, "two");
    let names: Vec<String> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().to_string()).collect();
    assert_eq!(names, vec!["aaaa1111.md".to_string()], "no temp files left behind");
    // A half-written temp file of a crashed writer and foreign files are not notes.
    std::fs::write(dir.join(".bbbb2222.md.tmp1234"), "---\nbroken").unwrap();
    std::fs::write(dir.join("readme.txt"), "x").unwrap();
    std::fs::write(dir.join(".hidden.md"), "x").unwrap();
    assert_eq!(store.scan().unwrap().len(), 1);
    // A failing write (a directory is in the way of the rename) cleans up its temp file and
    // leaves the other notes intact.
    std::fs::create_dir(dir.join("cccc3333.md")).unwrap();
    assert!(store.write(&sample_note("cccc3333", "Blocked", "x")).is_err());
    let temps = std::fs::read_dir(&dir).unwrap().filter(|e| e.as_ref().unwrap().file_name().to_string_lossy().contains(".tmp")).count();
    assert_eq!(temps, 1, "only the planted temp file remains");
    assert_eq!(store.read("aaaa1111").unwrap().unwrap().0.body, "two");
    assert!(store.get("../etc/passwd").unwrap().is_none());
}

#[test]
fn remember_writes_a_markdown_file_first() {
    let e = env(false);
    let n = e.k.remember(req(&e, Scope::Project, "Where deploys live", "In deploy/.")).unwrap().note;
    let text = std::fs::read_to_string(notes_dir(&e).join(format!("{}.md", n.id))).unwrap();
    assert!(text.contains(&format!("id: {}", n.id)) && text.contains("title: Where deploys live") && text.trim_end().ends_with("In deploy/."), "{text}");
    assert!(e.projects.dir(&e.project).join("knowledge").join("index.db").is_file());
}

#[test]
fn external_edits_are_picked_up_by_reindex() {
    let e = env(true);
    let a = e.k.remember(req(&e, Scope::Project, "Alpha topic", "alpha original zebra text")).unwrap().note;
    let b = e.k.remember(req(&e, Scope::Project, "Beta topic", "beta lemur content")).unwrap().note;
    assert_eq!(e.k.search(&e.project, "zebra", &opts(5)).unwrap().len(), 1);
    // An agent / the user edits a file with normal tools...
    let path = notes_dir(&e).join(format!("{}.md", a.id));
    let text = std::fs::read_to_string(&path).unwrap().replace("zebra", "giraffe");
    std::fs::write(&path, text).unwrap();
    // ...adds a plain Markdown file...
    std::fs::write(notes_dir(&e).join("handwritten.md"), "# Handwritten finding\n\nabout okapi migration").unwrap();
    // ...and deletes another note.
    std::fs::remove_file(notes_dir(&e).join(format!("{}.md", b.id))).unwrap();
    assert!(e.k.reindex(Scope::Project, &e.project).unwrap() >= 2);
    assert!(e.k.search(&e.project, "zebra", &opts(5)).unwrap().is_empty());
    assert_eq!(e.k.search(&e.project, "giraffe", &opts(5)).unwrap()[0].id, a.id);
    let hw = e.k.search(&e.project, "okapi", &opts(5)).unwrap();
    assert_eq!((hw.len(), hw[0].title.as_str()), (1, "Handwritten finding"));
    assert!(e.k.search(&e.project, "lemur", &opts(5)).unwrap().is_empty());
    // Re-embedded: every indexed note has a vector again.
    let st = e.k.status();
    assert_eq!(st["projects"][0]["counts"]["active"], 2);
    assert_eq!(st["projects"][0]["counts"]["missing_vectors"], 0);
    assert!(e.k.search(&e.project, "giraffe", &opts(5)).unwrap()[0].cosine.is_some());
    // A file that does not parse is skipped, the rest keeps working.
    std::fs::write(notes_dir(&e).join("broken.md"), "---\ntitle: [oops\n---\nx").unwrap();
    e.k.reindex(Scope::Project, &e.project).unwrap();
    assert_eq!(e.k.search(&e.project, "giraffe", &opts(5)).unwrap().len(), 1);
}

#[test]
fn the_cheap_sync_notices_changed_files_without_a_reindex() {
    let e = env(false);
    let a = e.k.remember(req(&e, Scope::Project, "Sync topic", "initial wombat")).unwrap().note;
    let db = e.k.db(Scope::Project, &e.project, false).unwrap().unwrap();
    let path = notes_dir(&e).join(format!("{}.md", a.id));
    std::fs::write(&path, std::fs::read_to_string(&path).unwrap().replace("wombat", "badger")).unwrap();
    assert_eq!(db.sync(false).unwrap().indexed, 1);
    assert_eq!(db.sync(false).unwrap().indexed, 0, "unchanged files are skipped by their stamp");
    assert_eq!(e.k.search(&e.project, "badger", &opts(5)).unwrap().len(), 1);
}

type Snap = (String, String, String, Vec<String>, Status, Option<String>, Option<String>);

fn snapshot(e: &Env) -> Vec<Snap> {
    let mut v: Vec<Snap> = e
        .k
        .list(Scope::Project, &e.project, &ListFilter::default())
        .unwrap()
        .into_iter()
        .map(|n| (n.note.id, n.note.title, n.note.body, n.note.tags, n.note.status, n.note.supersedes, n.note.superseded_by))
        .collect();
    v.sort_by(|a, b| a.0.cmp(&b.0));
    v
}

#[test]
fn the_index_can_be_deleted_and_rebuilt_from_the_files() {
    let e = env(true);
    let mut r = req(&e, Scope::Project, "Rebuild me", "first version about quokkas");
    r.tags = vec!["animals".into()];
    let a = e.k.remember(r).unwrap().note;
    e.k.remember(req(&e, Scope::Project, "REBUILD me!", "second version about quokkas and numbats")).unwrap();
    e.k.remember(req(&e, Scope::Project, "Other", "unrelated pelican facts")).unwrap();
    let before = snapshot(&e);
    let hits_before: Vec<String> = e.k.search(&e.project, "quokkas", &opts(5)).unwrap().into_iter().map(|h| h.id).collect();
    assert_eq!(before.len(), 3);
    // Delete the index (and the open handle to it).
    e.k.scopes.lock().unwrap().clear();
    let kdir = e.projects.dir(&e.project).join("knowledge");
    for f in std::fs::read_dir(&kdir).unwrap().flatten() {
        if f.file_name().to_string_lossy().starts_with("index.db") {
            std::fs::remove_file(f.path()).unwrap();
        }
    }
    assert!(!kdir.join("index.db").exists());
    assert_eq!(e.k.reindex(Scope::Project, &e.project).unwrap(), 3);
    assert_eq!(snapshot(&e), before, "same notes, revisions and statuses");
    let hits_after: Vec<String> = e.k.search(&e.project, "quokkas", &opts(5)).unwrap().into_iter().map(|h| h.id).collect();
    assert_eq!(hits_after, hits_before);
    assert_eq!(e.k.status()["projects"][0]["counts"]["vectors"], 3);
    assert_eq!(e.k.get(Scope::Project, &e.project, &a.id).unwrap().unwrap().note.status, Status::Superseded);
    // An old SQLite-as-store `knowledge.db` next to the notes is ignored, not read.
    std::fs::write(e.projects.dir(&e.project).join("knowledge.db"), b"SQLite format 3\0junk").unwrap();
    assert_eq!(e.k.reindex(Scope::Project, &e.project).unwrap(), 3);
}

#[test]
fn supersession_writes_a_new_file_and_keeps_the_old_one() {
    let e = env(false);
    let a = e.k.remember(req(&e, Scope::Project, "Release process", "tag then build")).unwrap().note;
    let mut r = req(&e, Scope::Project, "Release process", "tag, build, then deploy");
    r.update_id = Some(a.id.clone());
    let b = e.k.remember(r).unwrap();
    assert!(b.updated);
    let mut r = req(&e, Scope::Project, "Release process", "tag, build, deploy, verify");
    r.update_id = Some(b.note.id.clone());
    let c = e.k.remember(r).unwrap().note;
    let old_file = std::fs::read_to_string(notes_dir(&e).join(format!("{}.md", a.id))).unwrap();
    assert!(old_file.contains("status: superseded") && old_file.contains(&format!("superseded_by: {}", b.note.id)) && old_file.contains("tag then build"), "{old_file}");
    let new_file = std::fs::read_to_string(notes_dir(&e).join(format!("{}.md", c.id))).unwrap();
    assert!(new_file.contains(&format!("supersedes: {}", b.note.id)) && new_file.contains("status: active"), "{new_file}");
    // The chain reads the same from any revision, oldest first.
    let ids = vec![a.id.clone(), b.note.id.clone(), c.id.clone()];
    for from in &ids {
        let h = e.k.history(Scope::Project, &e.project, from).unwrap();
        assert_eq!(h.iter().map(|n| n.id.clone()).collect::<Vec<_>>(), ids);
    }
    assert_eq!(e.k.history(Scope::Project, &e.project, &a.id[..8]).unwrap().len(), 3, "by prefix");
    // Recall sees only the current revision.
    let hits = e.k.search(&e.project, "release process deploy", &opts(5)).unwrap();
    assert_eq!(hits.iter().map(|h| h.id.clone()).collect::<Vec<_>>(), vec![c.id.clone()]);
    assert!(e.k.search(&e.project, "tag then build", &opts(5)).unwrap().iter().all(|h| h.id == c.id));
    // Only an explicit delete removes a file.
    assert!(e.k.delete(Scope::Project, &e.project, &a.id).unwrap());
    assert!(!notes_dir(&e).join(format!("{}.md", a.id)).exists());
    assert!(notes_dir(&e).join(format!("{}.md", b.note.id)).exists());
}

// -- feedback and decay ---------------------------------------------------------------------

fn hit_with(id: &str, score: f64, used: u64, irrelevant: u64, tags: &[&str]) -> Hit {
    Hit {
        id: id.into(),
        scope: Scope::Project,
        title: id.into(),
        snippet: "a summary of the topic ".repeat(5),
        score,
        cosine: Some(0.9),
        bm25: None,
        tags: tags.iter().map(|t| t.to_string()).collect(),
        author: Author::default(),
        source: Source::default(),
        refs: Refs::default(),
        status: Status::Active,
        created_at: Utc::now(),
        updated_at: Utc::now(),
        age_days: 0,
        recall_count: 0,
        used,
        irrelevant,
        wrong: 0,
        stale: None,
    }
}

#[test]
fn rate_note_counts_and_decay_excludes_from_auto_recall_only() {
    let e = env(false);
    for i in 0..8 {
        e.k.remember(req(&e, Scope::Project, &format!("Filler {i}"), &format!("something about topic number{i} entirely"))).unwrap();
    }
    let noisy = e.k.remember(req(&e, Scope::Project, "merge_worktree basics", "merge_worktree rebases the worktree branch onto base")).unwrap().note;
    let good = e.k.remember(req(&e, Scope::Project, "merge_worktree gotchas", "merge_worktree fails when the worktree branch is dirty")).unwrap().note;
    let prompt = "Please fix merge_worktree rebasing the worktree branch";
    let ids = |e: &Env| e.k.auto_recall(&e.project, prompt).map(|a| a.ids).unwrap_or_default();
    assert!(ids(&e).contains(&noisy.id) && ids(&e).contains(&good.id));
    // Counters: used / irrelevant / wrong, last_used_at, kept in the index (not in the file).
    let r = e.k.rate(&e.project, &good.id[..8], Verdict::Used, "", "coder").unwrap();
    assert_eq!((r.used, r.irrelevant, r.wrong), (1, 0, 0));
    for _ in 0..4 {
        e.k.rate(&e.project, &noisy.id, Verdict::Irrelevant, "off topic", "coder").unwrap();
    }
    assert!(ids(&e).contains(&noisy.id), "4 irrelevant: still pushed");
    e.k.rate(&e.project, &noisy.id, Verdict::Irrelevant, "", "coder").unwrap();
    let n = e.k.get(Scope::Project, &e.project, &noisy.id).unwrap().unwrap().note;
    assert_eq!((n.used, n.irrelevant, n.wrong), (0, 5, 0));
    assert!(e.k.get(Scope::Project, &e.project, &good.id).unwrap().unwrap().note.last_used_at.is_some());
    assert!(!files::to_markdown(&n).unwrap().contains("irrelevant"), "the file holds knowledge, not feedback");
    // 5 irrelevant and never used: out of AUTO-recall, still found by recall.
    let after = ids(&e);
    assert!(!after.contains(&noisy.id) && after.contains(&good.id), "{after:?}");
    assert!(e.k.search(&e.project, "merge_worktree basics", &opts(5)).unwrap().iter().any(|h| h.id == noisy.id));
    // One `used` brings it back.
    e.k.rate(&e.project, &noisy.id, Verdict::Used, "", "coder").unwrap();
    assert!(ids(&e).contains(&noisy.id));
    // Counters survive a re-read of the files (the rows are kept).
    e.k.reindex(Scope::Project, &e.project).unwrap();
    assert_eq!(e.k.get(Scope::Project, &e.project, &noisy.id).unwrap().unwrap().note.irrelevant, 5);
    // wrong is counted; unknown ids fail.
    assert_eq!(e.k.rate(&e.project, &good.id, Verdict::Wrong, "outdated", "coder").unwrap().wrong, 1);
    assert!(e.k.rate(&e.project, "nope-nope", Verdict::Used, "", "x").is_err());
    assert!(Verdict::parse("USED").is_some() && Verdict::parse("meh").is_none());
}

#[test]
fn usefulness_factor_is_bayesian_floored_and_changes_the_ranking() {
    assert_eq!(usefulness(0, 0), 0.5);
    assert!((usefulness(3, 0) - 0.8).abs() < 1e-9);
    assert!((usefulness(0, 2) - 0.25).abs() < 1e-9);
    assert_eq!(usefulness(0, 50), 0.2, "floor");
    assert!(auto_excluded(0, 5) && !auto_excluded(1, 9) && !auto_excluded(0, 4));
    assert!(rarely_useful(0, 2) && !rarely_useful(3, 2) && !rarely_useful(0, 1));
    // Slightly better fused score, but often irrelevant: ranked below the proven note.
    let ranked = rank_for_auto_recall(vec![hit_with("meh", 0.9, 0, 3, &[]), hit_with("proven", 0.8, 4, 0, &[]), hit_with("excluded", 1.0, 0, 5, &[])], 3);
    assert_eq!(ranked.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(), vec!["proven", "meh"]);
    // Wiki pages come first when they match; notes that do not match never do.
    let ranked = rank_for_auto_recall(vec![hit_with("note", 0.9, 0, 0, &[]), hit_with("page", 0.5, 0, 0, &["wiki"])], 3);
    assert_eq!(ranked[0].id, "page");
    let mut weak = hit_with("weak", 0.9, 0, 0, &[]);
    weak.cosine = Some(0.1);
    assert!(rank_for_auto_recall(vec![weak], 3).is_empty());
    assert_eq!(rank_for_auto_recall((0..9).map(|i| hit_with(&i.to_string(), 0.5, 0, 0, &[])).collect(), 3).len(), 3);
}

#[test]
fn the_auto_recall_block_asks_for_ratings_and_marks_wiki_pages() {
    let (block, _) = render_block(&[hit_with("12345678-aaaa", 1.0, 0, 0, &["wiki"])], AUTO_RECALL_CHARS).unwrap();
    assert!(block.contains("rate_note") && block.contains("topic page") && block.chars().count() <= AUTO_RECALL_CHARS, "{block}");
}

#[test]
fn rarely_useful_filter_lists_only_such_notes() {
    let e = env(false);
    let a = e.k.remember(req(&e, Scope::Project, "Seldom useful", "alpha content")).unwrap().note;
    e.k.remember(req(&e, Scope::Project, "Fine", "beta content")).unwrap();
    for _ in 0..2 {
        e.k.rate(&e.project, &a.id, Verdict::Irrelevant, "", "x").unwrap();
    }
    let rare = e.k.browse(&e.project, ScopeSel::Project, "", Some(Status::Active), &[], false, true, 10).unwrap();
    assert_eq!(rare.len(), 1);
    assert_eq!((rare[0].id.as_str(), rare[0].irrelevant), (a.id.as_str(), 2));
}

// -- consolidation ----------------------------------------------------------------------------

#[test]
fn the_consolidate_pipeline_is_embedded_and_valid() {
    let lib = crate::library::FileLibrary { pipeline_dirs: vec![], component_dirs: vec![], builtin: true };
    let d = lib.pipeline(CONSOLIDATE_PIPELINE_NAME).expect("embedded");
    assert!(d.spec.is_some(), "{:?}", d.diagnostics);
    assert!(!d.diagnostics.iter().any(forge_pipeline::validate::is_blocking), "{:?}", d.diagnostics);
    assert!(lib.list_pipelines().iter().any(|p| p.name == "consolidate"));
    let spec = d.spec.unwrap();
    let inputs: Vec<&str> = spec.body.inputs.iter().map(|i| i.name.as_str()).collect();
    assert_eq!(inputs, vec!["scope", "worker"]);
    assert!(CONSOLIDATE_PIPELINE.contains("merged") && CONSOLIDATE_PIPELINE.contains("wiki_pages"));
}

#[test]
fn duplicate_clusters_are_found_by_title_and_by_vector_and_merged() {
    let e = env(true);
    let t1 = put(&e, Scope::Project, "How deploys work", "Run deploy_forge to build and stage the service.", &["ops"]);
    let t2 = put(&e, Scope::Project, "how DEPLOYS work?", "After the build the health endpoint must answer before the swap.", &["ops", "deploy"]);
    let v1 = put(&e, Scope::Project, "Worktree merging", "merge_worktree rebases the branch onto base and fast-forwards it.", &["git"]);
    let v2 = put(&e, Scope::Project, "Merging a worktree", "merge_worktree rebases the branch onto base and fast-forwards it.", &["git"]);
    let other = put(&e, Scope::Project, "Gardening", "Water the tomatoes in the morning.", &[]);
    let wiki = put(&e, Scope::Project, "Wiki: git", "Worktree merging. Merging a worktree.", &["wiki", "git"]);
    let clusters = e.k.duplicate_clusters(Scope::Project, &e.project).unwrap();
    let ids: Vec<Vec<String>> = clusters.iter().map(|c| c.iter().map(|n| n.id.clone()).collect::<std::collections::BTreeSet<_>>().into_iter().collect()).collect();
    let pair = |a: &Note, b: &Note| {
        let mut v = vec![a.id.clone(), b.id.clone()];
        v.sort();
        v
    };
    assert_eq!(clusters.len(), 2, "{ids:?}");
    assert!(ids.contains(&pair(&t1, &t2)), "same normalised title");
    assert!(ids.contains(&pair(&v1, &v2)), "vector similarity above 0.85");
    assert!(!ids.iter().flatten().any(|i| *i == other.id || *i == wiki.id), "unrelated notes and wiki pages are left alone");

    // The report offers them to the investigator.
    let cand = e.k.consolidation_candidates(Scope::Project, &e.project).unwrap();
    assert_eq!(cand["duplicate_clusters"].as_array().unwrap().len(), 2);
    assert_eq!(cand["wiki_pages"].as_array().unwrap().len(), 1);

    // Merge a cluster: one new note replaces both (recall, history, counters).
    e.k.rate(&e.project, &t1.id, Verdict::Used, "", "x").unwrap();
    e.k.rate(&e.project, &t2.id, Verdict::Used, "", "x").unwrap();
    let author = consolidate::author_of(Some("investigator"));
    let merged = e
        .k
        .merge_notes(Scope::Project, &e.project, &[t2.id.clone(), t1.id.clone()], "How deploys work", "Run deploy_forge; the health endpoint must answer before the swap.", &["ops".into(), "deploy".into()], &Refs::default(), author, Source::default())
        .unwrap();
    assert_eq!(merged.status, Status::Active);
    assert_eq!(merged.supersedes.as_deref(), Some(t1.id.as_str()), "oldest first");
    assert_eq!(merged.meta.merged_from, vec![t2.id.clone()]);
    assert_eq!(merged.used, 2, "feedback carried over");
    for old in [&t1, &t2] {
        let o = e.k.get(Scope::Project, &e.project, &old.id).unwrap().unwrap().note;
        assert_eq!((o.status, o.superseded_by.as_deref()), (Status::Superseded, Some(merged.id.as_str())));
    }
    let hits = e.k.search(&e.project, "deploy_forge health endpoint", &opts(5)).unwrap();
    assert_eq!(hits[0].id, merged.id);
    assert!(hits.iter().all(|h| h.id != t1.id && h.id != t2.id), "superseded notes are not recalled");
    assert_eq!(e.k.history(Scope::Project, &e.project, &merged.id).unwrap().len(), 2);
    assert_eq!(e.k.duplicate_clusters(Scope::Project, &e.project).unwrap().len(), 1);
    // Bad merges are refused: one note, a superseded note, a secret.
    let au = || consolidate::author_of(None);
    assert!(e.k.merge_notes(Scope::Project, &e.project, std::slice::from_ref(&v1.id), "t", "b", &[], &Refs::default(), au(), Source::default()).is_err());
    assert!(e.k.merge_notes(Scope::Project, &e.project, &[t1.id.clone(), v1.id.clone()], "t", "b", &[], &Refs::default(), au(), Source::default()).is_err());
    assert!(e.k.merge_notes(Scope::Project, &e.project, &[v1.id.clone(), v2.id.clone()], "t", "password=hunter2hunter2", &[], &Refs::default(), au(), Source::default()).is_err());
}

#[test]
fn notes_reported_wrong_are_candidates_and_can_be_confirmed_or_archived() {
    let e = env(false);
    let a = put(&e, Scope::Project, "Claim A", "the sky is green", &[]);
    let b = put(&e, Scope::Project, "Claim B", "water is dry", &[]);
    e.k.rate(&e.project, &a.id, Verdict::Wrong, "it is blue", "coder").unwrap();
    e.k.rate(&e.project, &b.id, Verdict::Wrong, "", "coder").unwrap();
    let cand = e.k.consolidation_candidates(Scope::Project, &e.project).unwrap();
    let review = cand["needs_review"].as_array().unwrap();
    assert_eq!(review.len(), 2);
    let ra = review.iter().find(|r| r["id"] == a.id.as_str()).unwrap();
    assert_eq!(ra["reason"], "reported wrong");
    assert_eq!(ra["comments"][0], "it is blue");
    // Re-verified, still right: the reports are forgotten.
    let n = e.k.confirm_note(Scope::Project, &e.project, &a.id, Some("abcdef1")).unwrap();
    assert_eq!((n.wrong, n.refs.commit.as_deref()), (0, Some("abcdef1")));
    // Not true: archived with a reason (file kept), no longer recalled.
    let n = e.k.archive_note(Scope::Project, &e.project, &b.id, "water is wet, checked in the docs").unwrap();
    assert_eq!(n.status, Status::Archived);
    assert!(std::fs::read_to_string(notes_dir(&e).join(format!("{}.md", b.id))).unwrap().contains("archive_reason: water is wet"));
    assert!(e.k.search(&e.project, "dry", &opts(5)).unwrap().is_empty());
    assert!(e.k.archive_note(Scope::Project, &e.project, &b.id, "again").is_err());
    assert_eq!(e.k.consolidation_candidates(Scope::Project, &e.project).unwrap()["needs_review"].as_array().unwrap().len(), 0);
}

#[test]
fn wiki_pages_are_created_updated_capped_and_preferred_by_auto_recall() {
    let e = env(false);
    let au = || consolidate::author_of(Some("investigator"));
    let (p, updated) = e.k.write_wiki(Scope::Project, &e.project, &consolidate::wiki_title("Deployments"), "Summary: see [Deploy basics](note:abc).", &[], &Refs::default(), au(), Source::default()).unwrap();
    assert!(!updated && p.tags.contains(&"wiki".to_string()) && p.title == "Wiki: Deployments");
    let (p2, updated) = e.k.write_wiki(Scope::Project, &e.project, "wiki: deployments", "Summary v2 about deployments.", &[], &Refs::default(), au(), Source::default()).unwrap();
    assert!(updated && p2.supersedes.as_deref() == Some(p.id.as_str()));
    for i in 0..9 {
        e.k.write_wiki(Scope::Project, &e.project, &format!("Wiki: topic {i}"), "text", &[], &Refs::default(), au(), Source::default()).unwrap();
    }
    assert!(e.k.write_wiki(Scope::Project, &e.project, "Wiki: one too many", "text", &[], &Refs::default(), au(), Source::default()).is_err());
    assert!(e.k.write_wiki(Scope::Project, &e.project, "Wiki: topic 3", "still allowed: an update", &[], &Refs::default(), au(), Source::default()).is_ok());
    // Auto-recall prefers the page that summarises the topic.
    for i in 0..8 {
        e.k.remember(req(&e, Scope::Project, &format!("Filler {i}"), &format!("something about topic number{i} entirely"))).unwrap();
    }
    e.k.remember(req(&e, Scope::Project, "Rollout details", "rollout of deployments uses staging first then the swap")).unwrap();
    let found = e.k.auto_recall(&e.project, "how do rollout deployments and staging work").expect("relevant");
    let first = e.k.get(Scope::Project, &e.project, &found.ids[0]).unwrap().unwrap().note;
    assert!(first.tags.contains(&"wiki".to_string()), "{}", found.block);
}

#[test]
fn global_changes_are_collected_per_run_and_applied_only_when_the_batch_is_approved() {
    let e = env(false);
    let g1 = put(&e, Scope::Global, "Rust tip", "use cargo test --workspace", &[]);
    let g2 = put(&e, Scope::Global, "rust tip!", "cargo test --workspace runs everything", &[]);
    let g3 = put(&e, Scope::Global, "Old tip", "obsolete advice", &[]);
    let merge = Change::Merge { ids: vec![g1.id.clone(), g2.id.clone()], title: "Rust tip".into(), body: "Use cargo test --workspace: it runs everything.".into(), tags: vec![], refs: Refs::default() };
    let archive = Change::Archive { id: g3.id.clone(), reason: "obsolete".into() };
    let wiki = Change::Wiki { title: "Wiki: rust".into(), body: "see Rust tip".into(), tags: vec![], refs: Refs::default() };
    for c in [&merge, &archive, &wiki] {
        e.k.check_global_change(c).unwrap();
    }
    assert!(e.k.check_global_change(&Change::Archive { id: "missing".into(), reason: "x".into() }).is_err());
    assert!(e.k.check_global_change(&Change::Merge { ids: vec![g1.id.clone()], title: "t".into(), body: "b".into(), tags: vec![], refs: Refs::default() }).is_err());
    // Proposals pile up without touching anything; one run's batch is taken once.
    assert_eq!(e.k.propose_global("run1", merge.clone()), 1);
    assert_eq!(e.k.propose_global("run1", archive.clone()), 2);
    e.k.propose_global("run2", wiki.clone());
    assert_eq!(e.k.get(Scope::Global, "", &g3.id).unwrap().unwrap().note.status, Status::Active);
    let batch = e.k.take_proposals("run1");
    assert_eq!(batch.len(), 2);
    assert!(e.k.take_proposals("run1").is_empty());
    assert!(batch[0].describe().contains("merge 2 notes") && batch[1].describe().contains("archive note"));
    let author = consolidate::author_of(Some("investigator"));

    // Rejected: nothing changes.
    e.k.save_proposals(&e.project, "Q1", &batch, &author, &Source::default()).unwrap();
    let q = answer(&e, "Q1", &["Reject"], None);
    e.k.on_question(&q);
    assert_eq!(e.k.get(Scope::Global, "", &g3.id).unwrap().unwrap().note.status, Status::Active);
    assert_eq!(e.k.get(Scope::Global, "", &g1.id).unwrap().unwrap().note.status, Status::Active);

    // Approved: everything in the batch is applied.
    e.k.save_proposals(&e.project, "Q2", &batch, &author, &Source::default()).unwrap();
    let q = answer(&e, "Q2", &["Approve"], None);
    e.k.on_question(&q);
    assert_eq!(e.k.get(Scope::Global, "", &g3.id).unwrap().unwrap().note.status, Status::Archived);
    assert_eq!(e.k.get(Scope::Global, "", &g1.id).unwrap().unwrap().note.status, Status::Superseded);
    let hits = e.k.search(&e.project, "cargo test workspace", &RecallOpts { scope: ScopeSel::Global, ..opts(5) }).unwrap();
    assert_eq!(hits.len(), 1);
    // Answering twice does nothing more (the proposal file is gone).
    e.k.on_question(&q);
}

#[test]
fn write_wiki_finds_an_existing_page_among_wiki_notes_only() {
    let e = env(false);
    let au = || consolidate::author_of(Some("investigator"));
    // A plain note with the very title of the page.
    let plain = put(&e, Scope::Project, "Wiki: Deploys", "a plain note, not a page", &[]);
    let (page, updated) = e.k.write_wiki(Scope::Project, &e.project, "Wiki: Deploys", "the page", &[], &Refs::default(), au(), Source::default()).unwrap();
    assert!(!updated, "the plain note must not be taken for the page");
    assert_ne!(page.id, plain.id);
    assert_eq!(e.k.get(Scope::Project, &e.project, &plain.id).unwrap().unwrap().note.status, Status::Active);
    // Writing again updates the page, not the plain note.
    let (page2, updated) = e.k.write_wiki(Scope::Project, &e.project, "wiki: deploys", "the page v2", &[], &Refs::default(), au(), Source::default()).unwrap();
    assert!(updated && page2.supersedes.as_deref() == Some(page.id.as_str()));
    assert_eq!(e.k.get(Scope::Project, &e.project, &plain.id).unwrap().unwrap().note.status, Status::Active);
}

#[test]
fn a_user_edit_makes_the_user_the_author_and_keeps_the_original_author() {
    let e = env(false);
    let agent = consolidate::author_of(Some("investigator"));
    let mut r = req(&e, Scope::Project, "Build tip", "run cargo build before the tests");
    r.author = agent.clone();
    let n = e.k.remember(r).unwrap().note;
    let patch = |body: &str, author: Option<Author>| NotePatch { body: Some(body.into()), author, ..Default::default() };
    // An agent-style edit (no author) keeps the author.
    let n2 = e.k.patch(Scope::Project, &e.project, &n.id, patch("run cargo build first, then the tests", None)).unwrap();
    assert_eq!((n2.author.clone(), n2.meta.original_author.clone()), (agent.clone(), None));
    // The user's edit: a new revision authored by the user.
    let n3 = e.k.patch(Scope::Project, &e.project, &n2.id, patch("always run cargo build before the tests", Some(Author::user("alice")))).unwrap();
    assert_eq!(n3.author, Author::user("alice"));
    assert_eq!(n3.meta.original_author, Some(agent.clone()));
    assert_eq!(n3.supersedes.as_deref(), Some(n2.id.as_str()));
    // The provenance is in the file's front matter and survives a reload; a second user edit keeps it.
    let text = std::fs::read_to_string(notes_dir(&e).join(format!("{}.md", n3.id))).unwrap();
    assert!(text.contains("original_author:"), "{text}");
    let n4 = e.k.patch(Scope::Project, &e.project, &n3.id, patch("always run cargo build before any tests", Some(Author::user("alice")))).unwrap();
    assert_eq!((n4.author.clone(), n4.meta.original_author.clone()), (Author::user("alice"), Some(agent.clone())));
    let parsed = files::parse_markdown(Scope::Project, &n4.id, &files::to_markdown(&n4).unwrap(), Utc::now()).unwrap();
    assert_eq!(parsed.meta.original_author, Some(agent));
}

#[test]
fn confirming_a_global_note_waits_for_approval_before_clearing_wrong_reports() {
    let e = env(false);
    let g = put(&e, Scope::Global, "Global claim", "water is wet", &[]);
    e.k.rate(&e.project, &g.id, Verdict::Wrong, "doubt", "coder").unwrap();
    let wrong = |e: &Env| e.k.get(Scope::Global, "", &g.id).unwrap().unwrap().note.wrong;
    assert_eq!(wrong(&e), 1);
    let c = Change::Confirm { id: g.id.clone() };
    e.k.check_global_change(&c).unwrap();
    assert!(e.k.check_global_change(&Change::Confirm { id: "missing".into() }).is_err());
    assert!(c.describe().contains("confirm note"));
    // Proposing changes nothing; a rejected batch changes nothing.
    e.k.propose_global("run1", c);
    assert_eq!(wrong(&e), 1);
    let batch = e.k.take_proposals("run1");
    let author = consolidate::author_of(Some("investigator"));
    e.k.save_proposals(&e.project, "Q1", &batch, &author, &Source::default()).unwrap();
    e.k.on_question(&answer(&e, "Q1", &["Reject"], None));
    assert_eq!(wrong(&e), 1);
    // Approved: the reports are cleared.
    e.k.save_proposals(&e.project, "Q2", &batch, &author, &Source::default()).unwrap();
    e.k.on_question(&answer(&e, "Q2", &["Approve"], None));
    assert_eq!(wrong(&e), 0);
}

#[test]
fn an_eleventh_wiki_page_is_refused_when_proposed_not_after_approval() {
    let e = env(false);
    let au = || consolidate::author_of(Some("investigator"));
    for i in 0..MAX_WIKI_PAGES {
        e.k.write_wiki(Scope::Global, "", &format!("Wiki: page {i}"), "body", &[], &Refs::default(), au(), Source::default()).unwrap();
    }
    let new_page = Change::Wiki { title: "Wiki: one too many".into(), body: "body".into(), tags: vec![], refs: Refs::default() };
    assert!(e.k.check_global_change(&new_page).is_err(), "apply would fail, so the proposal must too");
    // Updating an existing page is still fine.
    let update = Change::Wiki { title: "Wiki: page 0".into(), body: "newer".into(), tags: vec![], refs: Refs::default() };
    e.k.check_global_change(&update).unwrap();
}

#[test]
fn a_batch_is_applied_at_most_once_even_when_answered_concurrently() {
    let e = env(false);
    let store = QuestionStore::new(e.projects.clone(), &e.data);
    let author = consolidate::author_of(Some("investigator"));
    for round in 0..8 { // below the wiki page cap
        let (q, _) = store.ask(Some(e.project.clone()), None, Asker::prime(), &NewQuestion { question: "Approve?".into(), options: vec!["Approve".into(), "Reject".into()], ..Default::default() }).unwrap();
        let title = format!("Wiki: round {round}");
        let c = Change::Wiki { title: title.clone(), body: "body".into(), tags: vec![], refs: Refs::default() };
        e.k.save_proposals(&e.project, &q.id, &[c], &author, &Source::default()).unwrap();
        let barrier = Arc::new(std::sync::Barrier::new(6));
        let handles: Vec<_> = (0..6)
            .map(|_| {
                let (k, q, b) = (e.k.clone(), q.clone(), barrier.clone());
                std::thread::spawn(move || {
                    b.wait();
                    k.answer_proposals(&q, true)
                })
            })
            .collect();
        let claimed = handles.into_iter().map(|h| h.join().unwrap()).filter(|r| *r).count();
        assert_eq!(claimed, 1, "round {round}: exactly one caller owns the batch");
        let pages = e.k.list(Scope::Global, "", &ListFilter::default()).unwrap().iter().filter(|v| v.note.title == title).count();
        assert_eq!(pages, 1, "round {round}: the page was written once");
    }
}
