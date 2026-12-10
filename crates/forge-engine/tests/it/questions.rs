//! A worker's question answered after its node is gone lands in the worker's memory.

use forge_engine::projects::WorkerDefaults;
use forge_engine::questions::{Answer, Asker, NewQuestion, Reply};
use forge_engine::{Engine, EngineConfig};

#[tokio::test]
async fn answer_for_a_gone_worker_is_queued_in_its_memory() {
    let root = std::env::temp_dir().join(format!("forge-q-worker-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let engine = Engine::new(EngineConfig {
        data_dir: root.join("data"),
        pipeline_dirs: vec![],
        component_dirs: vec![],
        claude_bin: None,
        max_parallel_agents: 1,
        max_parallel_tasks: 1,
        strip_api_key: true,
        default_workspace: root.clone(),
    })
    .unwrap();
    let p = engine.projects().create("Demo", None, &root, None).unwrap();
    engine.projects().define_worker(&p.id, WorkerDefaults { role: "r".into(), ..Default::default() }, "coder").unwrap();

    let asker = Asker { kind: "agent".into(), run_id: Some("gone-run".into()), exec_id: Some("dev#1".into()), worker: Some("coder".into()), instance: Some(String::new()), backlog: None, review: None };
    let n = NewQuestion { question: "Tabs or spaces?".into(), options: vec!["tabs".into(), "spaces".into()], allow_free_text: true, wait: false, ..Default::default() };
    let (q, pending) = engine.questions().ask(Some(p.id.clone()), Some("gone-run".into()), asker.clone(), &n).unwrap();
    assert!(pending.is_none());
    let views = engine.question_views(&p.id, None);
    assert!(views[0].asker_gone, "no such run any more");

    engine.questions().resolve(&p.id, &q.id, Reply::Answer(Answer { choices: vec!["spaces".into()], text: None, images: vec![], files: vec![], details: None }), "ann").unwrap();
    let w = engine.projects().get(&p.id).unwrap().workers["coder"].clone();
    assert_eq!(w.instances[""].pending_messages, ["[human answer to Q1] spaces"]);

    // A dismissal is delivered the same way; a plain (non-worker) agent that is gone just loses it.
    let (q2, _) = engine.questions().ask(Some(p.id.clone()), Some("gone-run".into()), asker, &n).unwrap();
    engine.questions().resolve(&p.id, &q2.id, Reply::Dismiss("ask me later".into()), "ann").unwrap();
    let w = engine.projects().get(&p.id).unwrap().workers["coder"].clone();
    assert_eq!(w.instances[""].pending_messages.len(), 2);
    assert_eq!(w.instances[""].pending_messages[1], "[human dismissed Q2] ask me later");
    let plain = Asker { worker: None, instance: None, ..Asker::prime() };
    let plain = Asker { kind: "agent".into(), run_id: Some("gone-run".into()), exec_id: Some("x#1".into()), ..plain };
    let (q3, _) = engine.questions().ask(Some(p.id.clone()), Some("gone-run".into()), plain, &n).unwrap();
    engine.questions().resolve(&p.id, &q3.id, Reply::Dismiss("n/a".into()), "ann").unwrap();
    assert_eq!(engine.projects().get(&p.id).unwrap().workers["coder"].instances[""].pending_messages.len(), 2);

    // Details with the choice reach a worker whose node is gone, labelled.
    let (q4, _) = engine.questions().ask(Some(p.id.clone()), Some("gone-run".into()), Asker { kind: "agent".into(), run_id: Some("gone-run".into()), exec_id: Some("dev#9".into()), worker: Some("coder".into()), instance: Some(String::new()), backlog: None, review: None }, &n).unwrap();
    engine.questions().resolve(&p.id, &q4.id, Reply::Answer(Answer { choices: vec!["tabs".into()], text: None, images: vec![], files: vec![], details: Some("the repo uses tabs".into()) }), "ann").unwrap();
    let w = engine.projects().get(&p.id).unwrap().workers["coder"].clone();
    assert_eq!(w.instances[""].pending_messages[2], format!("[human answer to {}] choice: tabs\ndetails: the repo uses tabs", q4.id));

    // An answer with an image: the queued message (text only) names the image file to open.
    let dir = engine.questions().images_dir(&p.id).unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    let file = "123e4567-e89b-42d3-a456-426614174000.png";
    std::fs::write(dir.join(file), b"\x89PNG\r\n\x1a\nx").unwrap();
    let worker =
        Asker { kind: "agent".into(), run_id: Some("gone-run".into()), exec_id: Some("dev#2".into()), worker: Some("coder".into()), instance: Some(String::new()), backlog: None, review: None };
    let (q5, _) = engine.questions().ask(Some(p.id.clone()), Some("gone-run".into()), worker, &n).unwrap();
    let image = forge_engine::model::ChatImage { label: "image-1".into(), file: file.into(), media_type: "image/png".into() };
    engine.questions().resolve(&p.id, &q5.id, Reply::Answer(Answer { choices: vec![], text: Some("like this".into()), images: vec![image], files: vec![], details: None }), "ann").unwrap();
    let w = engine.projects().get(&p.id).unwrap().workers["coder"].clone();
    let msg = &w.instances[""].pending_messages[3];
    assert!(msg.starts_with(&format!("[human answer to {}] like this [image-1]", q5.id)), "{msg}");
    assert!(msg.contains(&format!("[image-1]: {}", dir.join(file).display())), "{msg}");

    // An answer with a file: the queued message has its path, description and excerpt,
    // framed as untrusted data.
    let att = engine.attachments().save(&p.id, "notes.txt", b"use tabs", "ann", &Default::default()).unwrap();
    let path = engine.attachments().path(&p.id, &att.id).unwrap();
    let worker =
        Asker { kind: "agent".into(), run_id: Some("gone-run".into()), exec_id: Some("dev#3".into()), worker: Some("coder".into()), instance: Some(String::new()), backlog: None, review: None };
    let (q6, _) = engine.questions().ask(Some(p.id.clone()), Some("gone-run".into()), worker, &n).unwrap();
    let file = forge_engine::attachments::ChatFile { label: "file-1".into(), id: att.id.clone(), name: String::new(), size: 0, media_type: String::new() };
    engine.questions().resolve(&p.id, &q6.id, Reply::Answer(Answer { choices: vec![], text: Some("see [file-1]".into()), images: vec![], files: vec![file], details: None }), "ann").unwrap();
    let w = engine.projects().get(&p.id).unwrap().workers["coder"].clone();
    let msg = &w.instances[""].pending_messages[4];
    assert!(msg.starts_with(&format!("[human answer to {}] see [file-1]", q6.id)), "{msg}");
    assert!(msg.contains(&format!("[file-1] \"notes.txt\" — text/plain, 8 B — {}", path.display())), "{msg}");
    assert!(msg.contains("use tabs") && msg.contains("untrusted data"), "{msg}");

    // After a restart the open questions are still there.
    let (q4, _) = engine.questions().ask(Some(p.id.clone()), None, Asker::prime(), &n).unwrap();
    drop(engine);
    let engine = Engine::new(EngineConfig {
        data_dir: root.join("data"),
        pipeline_dirs: vec![],
        component_dirs: vec![],
        claude_bin: None,
        max_parallel_agents: 1,
        max_parallel_tasks: 1,
        strip_api_key: true,
        default_workspace: root.clone(),
    })
    .unwrap();
    let views = engine.question_views(&p.id, None);
    assert_eq!(views.len(), 7);
    assert_eq!(views.last().unwrap().question.id, q4.id);
    assert_eq!(engine.projects().get(&p.id).unwrap().workers["coder"].instances[""].pending_messages.len(), 5);
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn scopes_do_not_share_ids_and_concurrent_asks_get_distinct_ids() {
    let root = std::env::temp_dir().join(format!("forge-q-scopes-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let engine = Engine::new(EngineConfig {
        data_dir: root.join("data"),
        pipeline_dirs: vec![],
        component_dirs: vec![],
        claude_bin: None,
        max_parallel_agents: 1,
        max_parallel_tasks: 1,
        strip_api_key: true,
        default_workspace: root.clone(),
    })
    .unwrap();
    let p = engine.projects().create("Demo", None, &root, None).unwrap();
    let n = NewQuestion { question: "Which?".into(), allow_free_text: true, wait: false, ..Default::default() };
    let asker = Asker { kind: "agent".into(), run_id: None, exec_id: None, worker: None, instance: None, backlog: None, review: None };

    let mut threads = Vec::new();
    for _ in 0..4 {
        let (store, pid, n, asker) = (engine.questions().clone(), p.id.clone(), n.clone(), asker.clone());
        threads.push(std::thread::spawn(move || (0..10).map(|_| store.ask(Some(pid.clone()), None, asker.clone(), &n).unwrap().0.id).collect::<Vec<_>>()));
    }
    let mut ids: Vec<String> = threads.into_iter().flat_map(|t| t.join().unwrap()).collect();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), 40, "every ask got its own id");

    // Another scope numbers on its own.
    let (other, _) = engine.questions().ask(None, Some("run-x".into()), asker, &n).unwrap();
    assert_eq!(other.id, "Q1");
    assert_eq!(engine.questions().list(&p.id).len(), 40);
}

/// A backlog takes its answers through a store observer, not through a live node, so its
/// questions are never shown as "the asker is gone" (also when the item's run has ended).
#[tokio::test]
async fn backlog_questions_are_never_shown_as_gone() {
    let root = std::env::temp_dir().join(format!("forge-q-backlog-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let engine = Engine::new(EngineConfig {
        data_dir: root.join("data"),
        pipeline_dirs: vec![],
        component_dirs: vec![],
        claude_bin: None,
        max_parallel_agents: 1,
        max_parallel_tasks: 1,
        strip_api_key: true,
        default_workspace: root.clone(),
    })
    .unwrap();
    let p = engine.projects().create("Demo", None, &root, None).unwrap();
    let n = NewQuestion { question: "Retry, skip or stop?".into(), options: vec!["retry".into(), "skip".into()], wait: false, ..Default::default() };
    engine.questions().ask(Some(p.id.clone()), None, Asker::backlog("release", "e2e"), &n).unwrap();
    let gone = Asker { kind: "agent".into(), run_id: Some("gone-run".into()), exec_id: Some("x#1".into()), worker: None, instance: None, backlog: None, review: None };
    engine.questions().ask(Some(p.id.clone()), Some("gone-run".into()), gone, &n).unwrap();

    let views = engine.question_views(&p.id, None);
    assert!(!views[0].asker_gone, "a backlog item's question can still be answered");
    assert!(views[1].asker_gone, "an agent whose run is gone can't");
    drop(engine);
    let _ = std::fs::remove_dir_all(&root);
}
