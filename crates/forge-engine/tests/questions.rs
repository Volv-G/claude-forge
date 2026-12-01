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

    let asker = Asker { kind: "agent".into(), run_id: Some("gone-run".into()), exec_id: Some("dev#1".into()), worker: Some("coder".into()), instance: Some(String::new()) };
    let n = NewQuestion { question: "Tabs or spaces?".into(), options: vec!["tabs".into(), "spaces".into()], allow_free_text: true, wait: false, ..Default::default() };
    let (q, pending) = engine.questions().ask(Some(p.id.clone()), Some("gone-run".into()), asker.clone(), &n).unwrap();
    assert!(pending.is_none());
    let views = engine.question_views(&p.id, None);
    assert!(views[0].asker_gone, "no such run any more");

    engine.questions().resolve(&p.id, &q.id, Reply::Answer(Answer { choices: vec!["spaces".into()], text: None }), "ann").unwrap();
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
    assert_eq!(views.len(), 4);
    assert_eq!(views.last().unwrap().question.id, q4.id);
    assert_eq!(engine.projects().get(&p.id).unwrap().workers["coder"].instances[""].pending_messages.len(), 2);
    let _ = std::fs::remove_dir_all(&root);
}
