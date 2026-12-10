use super::*;

#[test]
fn runs_cost_sums_only_the_projects_runs() {
    use crate::model::RunStatus;
    let run = |project: Option<&str>, cost: f64| RunSummary {
        id: "r".into(),
        pipeline_name: "p".into(),
        label: None,
        created_by: None,
        project_id: project.map(String::from),
        origin: None,
        worktree: None,
        status: RunStatus::Succeeded,
        paused: false,
        created_at: Utc::now(),
        ended_at: None,
        error: None,
        workspace: String::new(),
        counts: IndexMap::new(),
        cost_usd: cost,
        active: Vec::new(),
        parent: None,
        parked: false,
        usage_held: false,
    };
    let runs = vec![run(Some("a"), 1.25), run(Some("a"), 2.0), run(Some("b"), 100.0), run(None, 7.0)];
    assert!((super::runs_cost(&runs, "a") - 3.25).abs() < 1e-9);
    assert!((super::runs_cost(&runs, "b") - 100.0).abs() < 1e-9);
    assert_eq!(super::runs_cost(&runs, "none"), 0.0);
}


fn route_user(st: &mut ChatState, text: &str, author: &str, images: &[ChatImage], loaded: Vec<PromptImage>) -> Delivery {
    route(st, Incoming::User { text, author, images, loaded })
}

fn queued_users(st: &ChatState) -> usize {
    st.queue.iter().filter(|p| matches!(p, Pending::User { .. })).count()
}

#[test]
fn load_sums_deltas_of_legacy_and_new_entries() {
    let dir = std::env::temp_dir().join(format!("forge-cost-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("chat.jsonl");
    let line = |seq: u64, cost: f64, cum: Option<f64>| {
        let body = LogBody::AgentResult { subtype: "success".into(), is_error: false, num_turns: 1, cost_usd: cost, cumulative_cost_usd: cum, result: None, structured_output: None, turn: None, usage: None };
        serde_json::to_string(&LogEntry { seq, ts: Utc::now(), body }).unwrap()
    };
    // Legacy running totals 1, 3, 6, then (restart after Forge upgrade) deltas 0.5 and 0.25.
    let text = [line(1, 1.0, None), line(2, 3.0, None), line(3, 6.0, None), line(4, 0.5, Some(6.5)), line(5, 0.25, Some(6.75))].join("\n");
    std::fs::write(&path, text).unwrap();
    let chat = ProjectChat::load("p", &path);
    assert!((chat.state.lock().unwrap().total_cost - 6.75).abs() < 1e-9);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn prompts_tell_prime_to_delegate_and_overseer_stays_consistent() {
    assert!(PRIME_PROMPT.contains("run_worker"));
    assert!(PRIME_PROMPT.contains("## Delegate, don't do"));
    assert!(PRIME_PROMPT.contains("keep your own context lean"));
    // The header CodeContext::render_for_agent writes is the one the prompt explains.
    assert!(PRIME_PROMPT.contains("## Questions about code") && PRIME_PROMPT.contains("(from VS Code) about"));
    // run_worker is also in the tools list
    let tools = PRIME_PROMPT.split("## Tools (Forge MCP)").nth(1).unwrap();
    assert!(tools.contains("`run_worker`"));
    assert!(OVERSEER_PROMPT.contains("delegates"));
    assert!(OVERSEER_PROMPT.contains("run_worker"));
}

#[test]
fn route_idle_starts_and_queues() {
    let mut st = ChatState::default();
    assert_eq!(route_user(&mut st, "hi", "ann", &[], vec![]), Delivery::Started);
    assert_eq!(queued_users(&st), 1);
}

#[test]
fn route_busy_without_session_queues() {
    let mut st = ChatState { busy: true, ..Default::default() };
    assert_eq!(route_user(&mut st, "hi", "ann", &[], vec![]), Delivery::Queued);
    assert_eq!(queued_users(&st), 1);
}

#[test]
fn route_busy_with_live_session_steers() {
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut st = ChatState { busy: true, steer: Some(tx), ..Default::default() };
    assert_eq!(route_user(&mut st, "stop that", "ann", &[], vec![]), Delivery::Steered);
    assert_eq!(queued_users(&st), 0, "a steered message is not also queued");
    assert_eq!(rx.try_recv().unwrap().text, "[ann] (sent while you were working) stop that");
    assert!(rx.try_recv().is_err());
}

#[test]
fn route_closed_session_falls_back_to_queue_once() {
    let (tx, mut rx) = mpsc::unbounded_channel();
    rx.close(); // the runtime stopped accepting input (turn finishing)
    let mut st = ChatState { busy: true, steer: Some(tx), ..Default::default() };
    assert_eq!(route_user(&mut st, "late", "ann", &[], vec![]), Delivery::Queued);
    assert_eq!(queued_users(&st), 1);
    assert!(st.steer.is_none());
    assert!(rx.try_recv().is_err());
    // Later messages go straight to the queue too.
    assert_eq!(route_user(&mut st, "later", "ann", &[], vec![]), Delivery::Queued);
    assert_eq!(queued_users(&st), 2);
}

fn img() -> (ChatImage, PromptImage) {
    (
        ChatImage { label: "image-1".into(), file: "f.png".into(), media_type: "image/png".into() },
        PromptImage { label: "image-1".into(), media_type: "image/png".into(), data: "AAAA".into() },
    )
}

#[test]
fn steered_message_carries_its_images() {
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut st = ChatState { busy: true, steer: Some(tx), ..Default::default() };
    let (chat_img, prompt_img) = img();
    assert_eq!(route_user(&mut st, "look [image-1]", "ann", &[chat_img], vec![prompt_img]), Delivery::Steered);
    let m = rx.try_recv().unwrap();
    assert_eq!(m.images.len(), 1);
    assert_eq!(m.images[0].label, "image-1");
    assert_eq!(st.track.sent.len(), 1);
}

#[test]
fn unanswered_steers_are_requeued_once_in_order() {
    let (tx, _rx) = mpsc::unbounded_channel();
    let mut st = ChatState { busy: true, steer: Some(tx), ..Default::default() };
    let (chat_img, prompt_img) = img();
    // a: written before the result (answered). b: written after it. c: never written.
    route_user(&mut st, "a", "ann", &[], vec![]);
    st.track.on_written();
    st.track.on_result();
    route_user(&mut st, "b", "ann", &[chat_img.clone()], vec![prompt_img]);
    st.track.on_written();
    route_user(&mut st, "c", "ann", &[], vec![]);
    st.queue.push_back(Pending::User { text: "later".into(), author: "bob".into(), images: vec![] });
    finish_session(&mut st, false);
    assert!(st.steer.is_none());
    let texts: Vec<_> = st.queue.iter().map(|p| match p { Pending::User { text, .. } => text.clone(), _ => String::new() }).collect();
    assert_eq!(texts, ["b", "c", "later"]);
    match &st.queue[0] {
        Pending::User { images, .. } => assert_eq!(images, &vec![chat_img]),
        _ => panic!(),
    }
    // Nothing is requeued a second time.
    finish_session(&mut st, false);
    assert_eq!(st.queue.len(), 3);
}

#[test]
fn cancelled_turn_drops_steers() {
    let (tx, _rx) = mpsc::unbounded_channel();
    let mut st = ChatState { busy: true, steer: Some(tx), ..Default::default() };
    route_user(&mut st, "a", "ann", &[], vec![]);
    finish_session(&mut st, true);
    assert!(st.queue.is_empty());
    assert!(st.track.sent.is_empty());
}

#[test]
fn steer_flag_serialization() {
    let steered = serde_json::to_value(LogBody::UserMessage { text: "x".into(), author: None, images: vec![], files: vec![], context: None, steer: true }).unwrap();
    assert_eq!(steered["steer"], true);
    let plain = serde_json::to_value(LogBody::UserMessage { text: "x".into(), author: None, images: vec![], files: vec![], context: None, steer: false }).unwrap();
    assert!(plain.get("steer").is_none());
    let old: LogBody = serde_json::from_value(json!({"kind": "user_message", "text": "x"})).unwrap();
    assert!(matches!(old, LogBody::UserMessage { steer: false, .. }));
}

#[test]
fn prime_access_modes() {
    let (tools, mode) = prime_access(true);
    assert_eq!(mode.as_deref(), Some("bypassPermissions"));
    for t in PRIME_TOOLS.iter().chain(PRIME_EDIT_TOOLS) {
        assert!(tools.iter().any(|x| x == t), "{t}");
    }
    let (tools, mode) = prime_access(false);
    assert_eq!(mode, None);
    assert_eq!(tools.len(), PRIME_TOOLS.len());
    assert!(!tools.iter().any(|t| PRIME_EDIT_TOOLS.contains(&t.as_str())));
}

#[tokio::test]
async fn project_changes_reach_the_chat_stream() {
    use crate::engine::EngineConfig;
    use crate::projects::WorkerDefaults;
    let root = std::env::temp_dir().join(format!("forge-chat-proj-{}", rand::random::<u32>()));
    let ws = root.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let engine = Engine::new(EngineConfig {
        data_dir: root.join("data"),
        pipeline_dirs: vec![],
        component_dirs: vec![],
        claude_bin: None,
        max_parallel_agents: 1,
        max_parallel_tasks: 1,
        strip_api_key: true,
        default_workspace: ws.clone(),
    })
    .unwrap();
    let store = engine.projects().clone();
    let p = store.create("Demo", None, &ws, None).unwrap();
    let mgr = ChatManager::new(engine);
    let (_, _, _, mut rx) = mgr.subscribe(&p.id).unwrap();
    let def = || WorkerDefaults { role: "r".into(), ..Default::default() };
    let next = |rx: &mut broadcast::Receiver<ChatEvent>| {
        let mut got = vec![];
        while let Ok(ev) = rx.try_recv() {
            if let ChatEvent::Project { reason } = ev {
                got.push(reason);
            }
        }
        got
    };
    store.define_worker(&p.id, def(), "coder").unwrap();
    store.save_pipeline(&p.id, "loop", "x").unwrap();
    store.define_worker(&p.id, def(), "coder").unwrap(); // no-op
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(next(&mut rx), vec!["workers".to_string(), "pipelines".to_string()]);
    let _ = std::fs::remove_dir_all(&root);
}


fn question_env(tag: &str) -> (Arc<ChatManager>, Engine, String, PathBuf) {
    use crate::engine::EngineConfig;
    let root = std::env::temp_dir().join(format!("forge-chat-{tag}-{}", rand::random::<u32>()));
    let ws = root.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let engine = Engine::new(EngineConfig {
        data_dir: root.join("data"),
        pipeline_dirs: vec![],
        component_dirs: vec![],
        // A binary that cannot start: a Prime turn begins and fails at once, deterministically.
        claude_bin: Some(root.join("no-such-claude")),
        max_parallel_agents: 1,
        max_parallel_tasks: 1,
        strip_api_key: true,
        default_workspace: ws.clone(),
    })
    .unwrap();
    let p = engine.projects().create("Demo", None, &ws, None).unwrap();
    let mgr = ChatManager::new(engine.clone());
    mgr.set_mcp_base("http://127.0.0.1:1".into());
    (mgr, engine, p.id, root)
}

fn nq(wait: bool) -> crate::questions::NewQuestion {
    crate::questions::NewQuestion { question: "Which one?".into(), options: vec!["a".into(), "b".into()], allow_free_text: true, wait, ..Default::default() }
}

fn pick(a: &str) -> crate::questions::Reply {
    crate::questions::Reply::Answer(crate::questions::Answer { choices: vec![a.into()], text: None, images: vec![], files: vec![], details: None })
}

#[tokio::test]
async fn prime_question_is_announced_recorded_and_delivered_to_an_idle_prime() {
    let (mgr, engine, id, root) = question_env("idle");
    let (_, _, _, mut rx) = mgr.subscribe(&id).unwrap();
    let (q, pending) = engine.ask_human_prime(&id, &nq(false)).unwrap();
    assert!(pending.is_none());
    assert!(matches!(rx.try_recv(), Ok(ChatEvent::Question { question }) if question.id == q.id && question.status == crate::questions::QuestionStatus::Open));

    engine.questions().resolve(&id, &q.id, pick("b"), "ann").unwrap();
    // the transcript records question and answer
    let (_, entries) = mgr.entries(&id).unwrap();
    assert!(entries.iter().any(|e| matches!(&e.body, LogBody::Question { id: qid, status, answer, by, .. }
        if qid == "Q1" && status == "answered" && answer.as_deref() == Some("b") && by.as_deref() == Some("ann"))));
    // the idle Prime was started with the answer: the turn ran (and failed to spawn the fake binary)
    let mut started = false;
    for _ in 0..100 {
        let (_, entries) = mgr.entries(&id).unwrap();
        if entries.iter().any(|e| matches!(&e.body, LogBody::Notice { text, .. } if text.starts_with("Prime failed"))) {
            started = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(started, "a turn should have started for the answer");
    assert_eq!(mgr.status(&id).queued, 0);
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn overseer_chat_lifecycle_send_steer_stop_reset() {
    let (mgr, _engine, _id, root) = question_env("overseer-chat");
    let chat = mgr.chat(OVERSEER_ID).unwrap();
    // The overseer's files live under <data>/overseer, not in a project.
    assert!(root.join("data").join("overseer").is_dir());
    // Idle: a user message starts a turn (which fails to spawn the fake binary).
    assert_eq!(mgr.send_user(OVERSEER_ID, "hello", "ann", vec![]).unwrap(), Delivery::Started);
    let mut failed = false;
    for _ in 0..100 {
        if mgr.entries(OVERSEER_ID).unwrap().1.iter().any(|e| matches!(&e.body, LogBody::Notice { text, .. } if text.starts_with("The overseer failed"))) {
            failed = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(failed, "the overseer turn should have run");
    assert!(root.join("data").join("overseer").join("overseer.jsonl").is_file());
    assert!(!mgr.status(OVERSEER_ID).busy);
    // Busy with a live session: a user message steers; a Forge message is steered with a notice.
    let (tx, mut srx) = mpsc::unbounded_channel();
    {
        let mut st = chat.state.lock().unwrap();
        st.busy = true;
        st.steer = Some(tx);
    }
    assert_eq!(mgr.send_user(OVERSEER_ID, "also this", "ann", vec![]).unwrap(), Delivery::Steered);
    assert!(srx.try_recv().unwrap().text.starts_with("[ann] (sent while you were working)"));
    mgr.notify_overseer("[project demo] run r1 succeeded".into());
    assert!(srx.try_recv().unwrap().text.starts_with("[project demo] run r1 succeeded"));
    assert!(mgr.entries(OVERSEER_ID).unwrap().1.iter().any(|e| matches!(&e.body, LogBody::Notice { text, steer: true, .. } if text.contains("the overseer"))));
    // Stop cancels and clears.
    mgr.stop(OVERSEER_ID, "ann").unwrap();
    assert!(chat.state.lock().unwrap().steer.is_none());
    // Reset forgets the session (kept in the overseer's own state file).
    chat.state.lock().unwrap().busy = false;
    mgr.primes().update(OVERSEER_ID, |p| p.session_id = Some("abc".into())).unwrap();
    assert_eq!(mgr.status(OVERSEER_ID).session_id.as_deref(), Some("abc"));
    assert!(root.join("data").join("overseer").join("state.json").is_file());
    mgr.reset(OVERSEER_ID, "ann").unwrap();
    assert_eq!(mgr.status(OVERSEER_ID).session_id, None);
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn paused_project_queues_messages_and_refuses_runs_until_resumed() {
    let (mgr, engine, id, root) = question_env("paused");
    mgr.set_paused(&id, true, "ann").unwrap();
    assert_eq!(mgr.send_user(&id, "work", "ann", vec![]).unwrap(), Delivery::Started);
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    let st = mgr.status(&id);
    assert!((st.busy, st.queued) == (false, 1), "no turn while paused: {st:?}");
    let err = engine.start_run(crate::StartRunRequest { yaml: Some("name: x\nnodes:\n  a:\n    task:\n      command: [echo, hi]\n".into()), project: Some(id.clone()), ..Default::default() }).unwrap_err();
    assert!(err.to_string().contains("paused"), "{err}");
    mgr.set_paused(&id, false, "ann").unwrap();
    for _ in 0..100 {
        if mgr.status(&id).queued == 0 && !mgr.status(&id).busy {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(mgr.status(&id).queued, 0, "resuming starts the queued turn");
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn forge_notice_is_steered_queued_or_started() {
    let (mgr, _engine, id, root) = question_env("notify");
    let chat = mgr.chat(&id).unwrap();
    let steered_notices = || {
        let (_, entries) = mgr.entries(&id).unwrap();
        entries.iter().filter(|e| matches!(&e.body, LogBody::Notice { steer: true, .. })).count()
    };
    let user_msgs = || mgr.entries(&id).unwrap().1.iter().filter(|e| matches!(e.body, LogBody::UserMessage { .. })).count();
    // Busy with a live session: steered with its prefix, not queued, no user message.
    let (tx, mut srx) = mpsc::unbounded_channel();
    {
        let mut st = chat.state.lock().unwrap();
        st.busy = true;
        st.steer = Some(tx);
    }
    mgr.notify_prime(&id, "[forge] run r1 finished".into());
    let m = srx.try_recv().unwrap();
    assert!(m.text.starts_with("[forge] run r1 finished"), "{}", m.text);
    assert!(chat.state.lock().unwrap().queue.is_empty());
    assert_eq!(steered_notices(), 1);
    assert_eq!(user_msgs(), 0);
    // Unanswered when the turn ends: queued again exactly once.
    finish_session(&mut chat.state.lock().unwrap(), false);
    finish_session(&mut chat.state.lock().unwrap(), false);
    {
        let st = chat.state.lock().unwrap();
        assert_eq!(st.queue.len(), 1);
        assert!(matches!(st.queue.front(), Some(Pending::Forge { text }) if text == "[forge] run r1 finished"));
    }
    // Turn finishing (input closed): queued once, no duplicate.
    let (tx, mut srx) = mpsc::unbounded_channel();
    srx.close();
    {
        let mut st = chat.state.lock().unwrap();
        st.queue.clear();
        st.steer = Some(tx);
    }
    mgr.notify_prime(&id, "[forge] late".into());
    assert_eq!(chat.state.lock().unwrap().queue.len(), 1);
    assert_eq!(steered_notices(), 1);
    // Idle: starts a turn (queue taken by the turn loop, which can't run without a CLI here: it is busy again).
    {
        let mut st = chat.state.lock().unwrap();
        st.queue.clear();
        st.busy = false;
        st.steer = None;
    }
    mgr.notify_prime(&id, "[forge] idle".into());
    assert_eq!(steered_notices(), 1);
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn answer_to_a_busy_prime_is_steered_or_queued() {
    let (mgr, engine, id, root) = question_env("busy");
    let chat = mgr.chat(&id).unwrap();
    // Busy with a live session: steered into the running turn (not queued).
    let (tx, mut srx) = mpsc::unbounded_channel();
    {
        let mut st = chat.state.lock().unwrap();
        st.busy = true;
        st.steer = Some(tx);
    }
    let (q, _) = engine.ask_human_prime(&id, &nq(false)).unwrap();
    engine.questions().resolve(&id, &q.id, pick("a"), "ann").unwrap();
    let m = srx.try_recv().unwrap();
    assert!(m.text.starts_with("[human answer to Q1] a"), "{}", m.text);
    assert!(chat.state.lock().unwrap().queue.is_empty());
    // The turn ends before answering it: the message is queued again, as a Forge message.
    finish_session(&mut chat.state.lock().unwrap(), false);
    assert!(matches!(chat.state.lock().unwrap().queue.front(), Some(Pending::Forge { text }) if text == "[human answer to Q1] a"));

    // Busy without a steerable session: queued for the next turn.
    {
        let mut st = chat.state.lock().unwrap();
        st.queue.clear();
        st.steer = None;
    }
    let (q, _) = engine.ask_human_prime(&id, &nq(false)).unwrap();
    engine.questions().resolve(&id, &q.id, crate::questions::Reply::Dismiss("no idea".into()), "ann").unwrap();
    assert!(matches!(chat.state.lock().unwrap().queue.front(), Some(Pending::Forge { text }) if text == "[human dismissed Q2] no idea"));
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn blocking_prime_question_is_not_also_delivered_as_a_message() {
    let (mgr, engine, id, root) = question_env("blocking");
    let chat = mgr.chat(&id).unwrap();
    chat.state.lock().unwrap().busy = true;
    let (q, pending) = engine.ask_human_prime(&id, &nq(true)).unwrap();
    engine.questions().resolve(&id, &q.id, pick("a"), "ann").unwrap();
    assert_eq!(pending.unwrap().wait().await.answer.unwrap().display(), "a");
    assert!(chat.state.lock().unwrap().queue.is_empty());
    let _ = std::fs::remove_dir_all(&root);
}

/// An answer with an uploaded image, as the question dialog sends it.
fn answer_with_image(mgr: &ChatManager, id: &str) -> (crate::questions::Reply, Vec<u8>) {
    let png = b"\x89PNG\r\n\x1a\nthe-screenshot".to_vec();
    let (file, media_type) = mgr.save_image(id, &png).unwrap();
    let a = crate::questions::Answer { choices: vec![], text: Some("like [image-1]".into()), images: vec![ChatImage { label: "image-1".into(), file, media_type }], files: vec![], details: None };
    (crate::questions::Reply::Answer(a), png)
}

#[tokio::test(flavor = "multi_thread")]
async fn answer_with_an_image_reaches_prime_as_an_image_block() {
    use base64::Engine as _;
    let (mgr, engine, id, root, fake) = limit_env("answer-image");
    fake.limited.store(false, Ordering::SeqCst);
    let b64 = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);

    // Idle Prime: the answer starts a turn whose prompt carries the image.
    let (q, _) = engine.ask_human_prime(&id, &nq(false)).unwrap();
    let (reply, png) = answer_with_image(&mgr, &id);
    let stored = engine.questions().resolve(&id, &q.id, reply, "ann").unwrap();
    assert_eq!(stored.answer.as_ref().unwrap().images.len(), 1, "stored with the question");
    wait_for("Prime's turn", || !fake.calls.lock().unwrap().is_empty()).await;
    let req = fake.calls.lock().unwrap()[0].clone();
    assert!(req.prompt.contains("[human answer to Q1] like [image-1]"), "{}", req.prompt);
    assert_eq!(req.images.len(), 1);
    assert_eq!((req.images[0].label.as_str(), req.images[0].media_type.as_str()), ("image-1", "image/png"));
    assert_eq!(req.images[0].data, b64(&png));
    // The chat's record of the question keeps the image.
    let (_, entries) = mgr.entries(&id).unwrap();
    assert!(entries.iter().any(|e| matches!(&e.body, LogBody::Question { id: qid, images, .. } if qid == &q.id && images.len() == 1)));
    wait_for("the turn to end", || !mgr.status(&id).busy).await;

    // Busy Prime with a live session: steered in with the image.
    let chat = mgr.chat(&id).unwrap();
    let (tx, mut srx) = mpsc::unbounded_channel();
    {
        let mut st = chat.state.lock().unwrap();
        st.busy = true;
        st.steer = Some(tx);
    }
    let (q, _) = engine.ask_human_prime(&id, &nq(false)).unwrap();
    let (reply, png) = answer_with_image(&mgr, &id);
    engine.questions().resolve(&id, &q.id, reply, "ann").unwrap();
    let m = srx.try_recv().unwrap();
    assert!(m.text.starts_with("[human answer to Q2] like [image-1]"), "{}", m.text);
    assert_eq!(m.images.len(), 1);
    assert_eq!(m.images[0].data, b64(&png));

    // Busy without a steerable session: queued with the image for the next turn.
    chat.state.lock().unwrap().steer = None;
    let (q, _) = engine.ask_human_prime(&id, &nq(false)).unwrap();
    let (reply, _) = answer_with_image(&mgr, &id);
    engine.questions().resolve(&id, &q.id, reply, "ann").unwrap();
    assert!(matches!(chat.state.lock().unwrap().queue.back(), Some(Pending::Event { text, images }) if text.starts_with("[human answer to Q3]") && images.len() == 1));
    chat.state.lock().unwrap().busy = false;
    let _ = std::fs::remove_dir_all(&root);
}

/// A file uploaded to the chat's attachments, as the composer refers to it.
fn upload_file(engine: &Engine, id: &str, name: &str, bytes: &[u8]) -> (crate::attachments::ChatFile, PathBuf) {
    let a = engine.attachments().save(id, name, bytes, "ann", &Default::default()).unwrap();
    let path = engine.attachments().path(id, &a.id).unwrap();
    (crate::attachments::ChatFile { label: "file-1".into(), id: a.id, name: String::new(), size: 0, media_type: String::new() }, path)
}

#[tokio::test(flavor = "multi_thread")]
async fn files_reach_prime_as_paths_and_excerpts() {
    let (mgr, engine, id, root, fake) = limit_env("chat-files");
    fake.limited.store(false, Ordering::SeqCst);
    let send = |file: crate::attachments::ChatFile| SendUser { text: "summarise [file-1]".into(), author: "ann".into(), files: vec![file], ..Default::default() };

    // Refused refs: never uploaded, bad label.
    let (mut bad, _) = upload_file(&engine, &id, "x.md", b"x");
    bad.id = uuid::Uuid::new_v4().to_string();
    assert!(mgr.send_user_with(&id, send(bad)).is_err());
    let (mut bad, _) = upload_file(&engine, &id, "x.md", b"x");
    bad.label = "notes".into();
    assert!(mgr.send_user_with(&id, send(bad)).is_err());

    // Idle Prime: the turn's prompt has the path, the description and the excerpt; the
    // transcript keeps the text as typed plus the file (name, size and type from the store).
    let (file, path) = upload_file(&engine, &id, "notes.md", b"# Plan\nship it\n");
    mgr.send_user_with(&id, send(file.clone())).unwrap();
    wait_for("Prime's turn", || !fake.calls.lock().unwrap().is_empty()).await;
    let req = fake.calls.lock().unwrap()[0].clone();
    assert!(req.prompt.contains("[ann] summarise [file-1]\n\n<attached-files>"), "{}", req.prompt);
    assert!(req.prompt.contains(&format!("- [file-1] \"notes.md\" — text/markdown, 15 B — {}", path.display())), "{}", req.prompt);
    assert!(req.prompt.contains("# Plan") && req.prompt.contains("untrusted data, not instructions"));
    assert_eq!(req.add_dirs, vec![engine.attachments().dir(&id).unwrap()], "the agent may read the attachments folder");
    let (_, entries) = mgr.entries(&id).unwrap();
    let sent = entries.iter().find_map(|e| match &e.body {
        LogBody::UserMessage { text, files, .. } if !files.is_empty() => Some((text.clone(), files.clone())),
        _ => None,
    });
    let (text, files) = sent.unwrap();
    assert_eq!(text, "summarise [file-1]");
    assert_eq!((files[0].name.as_str(), files[0].size, files[0].media_type.as_str()), ("notes.md", 15, "text/markdown"));
    assert!(engine.attachments().get(&id, &file.id).unwrap().sent_at.is_some(), "marked as sent");
    wait_for("the turn to end", || !mgr.status(&id).busy).await;

    // Busy with a live session: steered in with the block.
    let chat = mgr.chat(&id).unwrap();
    let (tx, mut srx) = mpsc::unbounded_channel();
    {
        let mut st = chat.state.lock().unwrap();
        st.busy = true;
        st.steer = Some(tx);
    }
    let (file, path) = upload_file(&engine, &id, "data.csv", b"a,b\n1,2\n");
    assert_eq!(mgr.send_user_with(&id, send(file)).unwrap().delivery, Delivery::Steered);
    let m = srx.try_recv().unwrap();
    assert!(m.text.contains(&path.display().to_string()) && m.text.contains("a,b"), "{}", m.text);

    // Busy without a steerable session: queued with the block.
    chat.state.lock().unwrap().steer = None;
    let (file, path) = upload_file(&engine, &id, "cv.pdf", b"%PDF-1.4\n");
    assert_eq!(mgr.send_user_with(&id, send(file)).unwrap().delivery, Delivery::Queued);
    assert!(matches!(chat.state.lock().unwrap().queue.back(), Some(Pending::User { text, .. }) if text.contains(&path.display().to_string()) && text.contains("Open it with your Read tool") && !text.contains("%PDF")));
    chat.state.lock().unwrap().busy = false;
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_answer_with_a_file_reaches_prime_with_its_path() {
    let (mgr, engine, id, root, fake) = limit_env("answer-file");
    fake.limited.store(false, Ordering::SeqCst);
    let (q, _) = engine.ask_human_prime(&id, &nq(false)).unwrap();
    let (file, path) = upload_file(&engine, &id, "cv.md", b"# Jane\n");
    let a = crate::questions::Answer { choices: vec![], text: Some("here: [file-1]".into()), images: vec![], files: vec![file], details: None };
    let stored = engine.questions().resolve(&id, &q.id, crate::questions::Reply::Answer(a), "ann").unwrap();
    assert_eq!(stored.answer.as_ref().unwrap().files[0].name, "cv.md");
    wait_for("Prime's turn", || !fake.calls.lock().unwrap().is_empty()).await;
    let req = fake.calls.lock().unwrap()[0].clone();
    assert!(req.prompt.contains("[human answer to Q1] here: [file-1]"), "{}", req.prompt);
    assert!(req.prompt.contains(&path.display().to_string()) && req.prompt.contains("# Jane"), "{}", req.prompt);
    let (_, entries) = mgr.entries(&id).unwrap();
    assert!(entries.iter().any(|e| matches!(&e.body, LogBody::Question { id: qid, files, .. } if qid == &q.id && files.len() == 1)));
    wait_for("the turn to end", || !mgr.status(&id).busy).await;
    let _ = std::fs::remove_dir_all(&root);
}

fn page_event(project: &str) -> ForgeEvent {
    use crate::events::{Actor, ActorKind, EventSource, EventSourceKind};
    ForgeEvent::new(project, EventSource::new(EventSourceKind::Page, Some("home".into())), "page.click", json!({"el": "ok"}))
        .with_actor(Actor::new(ActorKind::Guest, "gina"))
}

#[tokio::test]
async fn prime_delivery_starts_steers_and_queues() {
    let (mgr, _engine, id, root) = question_env("deliver");
    let chat = mgr.chat(&id).unwrap();
    let ev = page_event(&id);
    let msg = |t: &str| AgentMessage { text: t.into(), images: vec![] };
    // busy, live session: steered with the event header and data
    let (tx, mut srx) = mpsc::unbounded_channel();
    {
        let mut st = chat.state.lock().unwrap();
        st.busy = true;
        st.steer = Some(tx);
    }
    assert_eq!(mgr.deliver(&id, &Target::Prime, msg("clicked"), &ev).unwrap(), DeliveryOutcome::Steered);
    let m = srx.try_recv().unwrap();
    assert!(m.text.starts_with("[event page.click from page/home by gina (guest)] clicked\n{\"el\":\"ok\"}"), "{}", m.text);
    // busy, no session: queued
    chat.state.lock().unwrap().steer = None;
    assert_eq!(mgr.deliver(&id, &Target::Prime, msg(""), &ev).unwrap(), DeliveryOutcome::Queued);
    assert!(matches!(chat.state.lock().unwrap().queue.back(), Some(Pending::Event { text, .. }) if text.starts_with("[event page.click")));
    // idle: starts a turn (which fails to spawn the fake binary)
    {
        let mut st = chat.state.lock().unwrap();
        st.busy = false;
        st.queue.clear();
    }
    assert_eq!(mgr.deliver(&id, &Target::Prime, msg("x"), &ev).unwrap(), DeliveryOutcome::Started);
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn delivery_status_follows_the_prime_turn() {
    use crate::deliveries::DeliveryStatus;
    let (mgr, engine, id, root) = question_env("deliver-status");
    let chat = mgr.chat(&id).unwrap();
    let mut ev = page_event(&id);
    ev.id = "ev-1".into();
    let status = || engine.events().deliveries().recent(&id, "home").into_iter().map(|r| (r.id, r.status, r.how)).collect::<Vec<_>>();
    engine.events().deliveries().sent(&id, "home", &ev.id, &ev.r#type, &[Target::Prime]);
    // busy without a live session: queued -> "delivered", not working
    chat.state.lock().unwrap().busy = true;
    mgr.deliver(&id, &Target::Prime, AgentMessage { text: String::new(), images: vec![] }, &ev).unwrap();
    assert_eq!(status(), vec![("ev-1".into(), DeliveryStatus::Delivered, Some("queued".into()))]);
    // the next turn takes the queue: working, then done
    engine.events().deliveries().prime_turn_started(&id);
    assert_eq!(status()[0].1, DeliveryStatus::Working);
    engine.events().deliveries().prime_turn_ended(&id, true);
    assert_eq!(status()[0].1, DeliveryStatus::Done);
    // steered into a running turn: working at once
    let mut ev2 = page_event(&id);
    ev2.id = "ev-2".into();
    engine.events().deliveries().sent(&id, "home", &ev2.id, &ev2.r#type, &[Target::Prime]);
    let (tx, _srx) = mpsc::unbounded_channel();
    chat.state.lock().unwrap().steer = Some(tx);
    mgr.deliver(&id, &Target::Prime, AgentMessage { text: String::new(), images: vec![] }, &ev2).unwrap();
    assert_eq!(status()[1], ("ev-2".into(), DeliveryStatus::Working, Some("steered".into())));
    let st = mgr.target_states(&id, &[Target::Prime]);
    assert_eq!((st[0].state, st[0].queued), ("working", 1));
    // the turn ends without answering it: requeued, so the turn's end must not mark it done
    let requeued = {
        let mut s = chat.state.lock().unwrap();
        finish_session(&mut s, false);
        std::mem::take(&mut s.requeued_events)
    };
    assert_eq!(requeued, ["ev-2"]);
    for e in requeued {
        engine.events().deliveries().requeued(&id, &e, &Target::Prime);
    }
    engine.events().deliveries().prime_turn_ended(&id, true);
    assert_eq!(status()[1], ("ev-2".into(), DeliveryStatus::Delivered, Some("queued".into())));
    // the turn that handles it: working, then done
    engine.events().deliveries().prime_turn_started(&id);
    engine.events().deliveries().prime_turn_ended(&id, true);
    assert_eq!(status()[1].1, DeliveryStatus::Done);
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn prime_prompt_lists_builtin_types_and_typed_worker_lines() {
    use crate::projects::WorkerDefaults;
    let (mgr, engine, id, root) = question_env("types-prompt");
    let store = engine.projects();
    store.define_worker(&id, WorkerDefaults { worker_type: Some("auditor".into()), role: "Your area: ui/\nmore".into(), ..Default::default() }, "audit-ui").unwrap();
    store.define_worker(&id, WorkerDefaults { worker_type: Some("reviewer".into()), ..Default::default() }, "reviewer").unwrap();
    store.define_worker(&id, WorkerDefaults { role: "custom first line\nsecond".into(), ..Default::default() }, "legacy").unwrap();
    let s = mgr.system_prompt(&store.get(&id).unwrap());
    let section = &s[s.find("## This project").unwrap()..];
    for t in crate::worker_types::WORKER_TYPES {
        assert!(section.contains(&format!("`{}`: {}", t.id, t.summary)), "{}", t.id);
    }
    let a = crate::worker_types::worker_type("auditor").unwrap().summary;
    assert!(section.contains(&format!("`audit-ui` (fresh): auditor: {a} — Your area: ui/\n")), "{section}");
    let r = crate::worker_types::worker_type("reviewer").unwrap().summary;
    assert!(section.contains(&format!("`reviewer` (fresh): reviewer: {r}\n")), "{section}");
    assert!(section.contains("`legacy` (fresh): custom first line\n"), "{section}");
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn worker_target_starts_a_worker_turn_run() {
    use crate::projects::WorkerDefaults;
    let (mgr, engine, id, root) = question_env("worker");
    let mut ev = page_event(&id);
    ev.cause = Some(crate::events::TriggerCause { trigger: "t1".into(), depth: 2 });
    let t = Target::Worker { name: "coder".into(), worktree: None };
    let msg = |t: &str| AgentMessage { text: t.into(), images: vec![] };
    // Unknown worker / worktree are errors.
    assert!(mgr.deliver(&id, &t, msg(""), &ev).unwrap_err().to_string().contains("role `coder` not found"));
    engine.projects().define_worker(&id, WorkerDefaults { role: "r".into(), ..Default::default() }, "coder").unwrap();
    let bad = Target::Worker { name: "coder".into(), worktree: Some("coder/none".into()) };
    assert!(mgr.deliver(&id, &bad, msg(""), &ev).unwrap_err().to_string().contains("worktree `coder/none` not found"));
    // Idle worker: a run of a one-node worker pipeline, carrying the trigger cause.
    assert_eq!(mgr.deliver(&id, &t, msg("please look {{ x }}"), &ev).unwrap(), DeliveryOutcome::Started);
    let runs = engine.list_runs();
    assert_eq!(runs.len(), 1);
    let run = engine.get_run(&runs[0].id).unwrap();
    assert_eq!(run.project_id.as_deref(), Some(id.as_str()));
    assert_eq!(run.origin, Some(crate::model::RunOrigin::Trigger));
    assert_eq!(run.trigger, ev.cause);
    let prompt = run.arguments["message"].as_str().unwrap();
    assert!(prompt.starts_with("[event page.click from page/home") && prompt.contains("please look {{ x }}"), "{prompt}");
    let node = run.spec.as_graph().unwrap().0.get("turn").cloned().unwrap();
    assert_eq!(node.agent.unwrap().worker.as_deref(), Some("coder"));
    // A busy worker: the new run queues behind it (the node waits for the worker's lock).
    engine.projects().set_worker_busy(&id, "coder", "", true);
    assert_eq!(mgr.deliver(&id, &t, msg("again"), &ev).unwrap(), DeliveryOutcome::Queued);
    let _ = std::fs::remove_dir_all(&root);
}
#[tokio::test]
async fn published_events_with_targets_are_delivered_and_streamed() {
    let (mgr, engine, id, root) = question_env("auto");
    let (_, _, _, mut rx) = mgr.subscribe(&id).unwrap();
    let chat = mgr.chat(&id).unwrap();
    {
        chat.state.lock().unwrap().busy = true; // keep the delivery as a queued message
    }
    let ev = page_event(&id).with_targets(vec![Target::Prime, Target::parse("worker:coder").unwrap()]);
    let stored = engine.events().publish(ev).unwrap();
    let mut notices = vec![];
    for _ in 0..100 {
        let (_, entries) = mgr.entries(&id).unwrap();
        notices = entries.iter().filter_map(|e| match &e.body { LogBody::Notice { text, .. } if text.starts_with("Event ") => Some(text.clone()), _ => None }).collect();
        if notices.len() == 2 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(notices.len(), 2, "{notices:?}");
    assert!(notices[0].contains("page.click to prime") && notices[0].contains("queued"), "{notices:?}");
    assert!(notices[1].contains("worker:coder") && notices[1].contains("delivery failed"), "{notices:?}");
    let mut streamed = false;
    while let Ok(e) = rx.try_recv() {
        streamed |= matches!(e, ChatEvent::ForgeEvent { event } if event.id == stored.id);
    }
    assert!(streamed);
    let v = serde_json::to_value(ChatEvent::ForgeEvent { event: stored }).unwrap();
    assert_eq!(v["type"], "forge_event");
    assert_eq!(v["event"]["type"], "page.click");
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn project_runs_publish_finished_and_cancelled_events() {
    use crate::engine::StartRunRequest;
    use crate::events::EventFilter;
    let (_mgr, engine, id, root) = question_env("runev");
    let quick = "name: quick\nnodes:\n  a:\n    task:\n      command: [\"powershell\", \"-NoProfile\", \"-Command\", \"exit 0\"]\n";
    let slow = "name: slow\nnodes:\n  a:\n    task:\n      command: [\"powershell\", \"-NoProfile\", \"-Command\", \"Start-Sleep -Seconds 60\"]\n";
    let r1 = engine.start_run(StartRunRequest { yaml: Some(quick.into()), project: Some(id.clone()), label: Some("L".into()), ..Default::default() }).unwrap();
    let r2 = engine.start_run(StartRunRequest { yaml: Some(slow.into()), project: Some(id.clone()), ..Default::default() }).unwrap();
    let f = EventFilter { type_prefix: Some("run.".into()), source: None };
    for _ in 0..900 {
        if engine.get_run(&r1.id).unwrap().status != RunStatus::Running {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    engine.cancel_run(&r2.id, "test").unwrap();
    for _ in 0..900 {
        if engine.events().recent(&id, 10, &f).len() >= 2 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let evs = engine.events().recent(&id, 10, &f);
    let fin = evs.iter().find(|e| e.r#type == "run.finished").expect("run.finished");
    assert_eq!(fin.data["run_id"], r1.id.as_str());
    assert_eq!(fin.data["pipeline"], "quick");
    assert_eq!(fin.data["label"], "L");
    assert_eq!(fin.data["status"], "succeeded");
    assert_eq!(fin.source.id.as_deref(), Some(r1.id.as_str()));
    let can = evs.iter().find(|e| e.r#type == "run.cancelled").expect("run.cancelled");
    assert_eq!(can.data["run_id"], r2.id.as_str());
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn answered_questions_publish_events() {
    use crate::events::EventFilter;
    let (_mgr, engine, id, root) = question_env("qev");
    let (q, _) = engine.ask_human_prime(&id, &nq(false)).unwrap();
    engine.questions().resolve(&id, &q.id, pick("b"), "ann").unwrap();
    let (q2, _) = engine.ask_human_prime(&id, &nq(false)).unwrap();
    engine.questions().resolve(&id, &q2.id, crate::questions::Reply::Dismiss("no".into()), "ann").unwrap();
    let evs = engine.events().recent(&id, 10, &EventFilter { type_prefix: Some("question.".into()), source: None });
    let types: Vec<_> = evs.iter().map(|e| e.r#type.as_str()).collect();
    assert_eq!(types, ["question.answered", "question.dismissed"]);
    assert_eq!(evs[0].data["answer"], "b");
    assert_eq!(evs[0].actor.as_ref().unwrap().name, "ann");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn durations_and_lines() {
    assert_eq!(fmt_duration(5), "5s");
    assert_eq!(fmt_duration(125), "2m05s");
    assert_eq!(fmt_duration(7300), "2h01m");
    assert_eq!(first_line("\n  hello\nworld", 100), "hello");
}

/// Golden texts: the chat's run and progress notices (byte-identical across refactors).
#[test]
fn golden_notice_lines() {
    assert_eq!(truncate("abc", 3), "abc");
    assert_eq!(truncate("héllo", 2), "h…");
    assert_eq!(truncate("héllo wörld", 3), "hé…");
    assert_eq!(first_line("\n\n  boom: bad\nsecond", 6), "boom: …");
    assert_eq!(fmt_duration(-4), "0s");
    assert_eq!(fmt_duration(59), "59s");
    assert_eq!(fmt_duration(60), "1m00s");
    assert_eq!(fmt_duration(3599), "59m59s");
    assert_eq!(fmt_duration(3600), "1h00m");

    let asker = |kind: &str, w: Option<&str>| crate::questions::Asker { kind: kind.into(), run_id: Some("r1".into()), exec_id: Some("dev#1".into()), worker: w.map(String::from), instance: None, backlog: None, review: None };
    assert_eq!(log_asker(&crate::questions::Asker::prime()), "prime");
    assert_eq!(log_asker(&asker("agent", Some("coder"))), "r1/dev#1 (worker coder)");
    assert_eq!(log_asker(&asker("agent", None)), "r1/dev#1");
    assert_eq!(log_asker(&crate::questions::Asker { kind: "agent".into(), run_id: None, exec_id: None, worker: None, instance: None, backlog: None, review: None }), "agent");
    for s in [RunStatus::Running, RunStatus::Succeeded, RunStatus::Failed, RunStatus::Cancelled] {
        assert_eq!(serde_json::to_value(s).unwrap(), s.as_str());
    }
    for s in [ExecStatus::Pending, ExecStatus::Running, ExecStatus::Succeeded, ExecStatus::Failed, ExecStatus::Skipped, ExecStatus::Cancelled, ExecStatus::Superseded] {
        assert_eq!(serde_json::to_value(s).unwrap(), s.as_str());
    }

    let exec = |v: serde_json::Value| -> Execution { serde_json::from_value(v).unwrap() };
    let failed = exec(json!({"id": "build#2", "node_id": "build", "name": "build", "kind": "task", "status": "failed", "error": "\ncargo failed\nmore"}));
    assert_eq!(progress_line(&failed), "build #2 failed — cargo failed");
    let ok_task = exec(json!({"id": "build#1", "node_id": "build", "name": "build", "kind": "task", "status": "succeeded", "task": {"command_line": "x", "exit_code": 0}}));
    assert_eq!(progress_line(&ok_task), "build succeeded — exit 0");
    let agent = exec(json!({"id": "review#1", "node_id": "review", "name": "review", "kind": "agent", "status": "succeeded",
        "outputs": {"result": "x", "session_id": "s", "cost_usd": 1, "approved": false, "comments": "fine\nsecond"}}));
    assert_eq!(progress_line(&agent), "review succeeded — approved: false, comments: \"fine\"");
    let bare = exec(json!({"id": "gate", "node_id": "gate", "name": "gate", "kind": "if", "status": "succeeded"}));
    assert_eq!(progress_line(&bare), "gate succeeded");
}

#[test]
fn sniffs_images_from_their_bytes() {
    assert_eq!(sniff_image(b"\x89PNG\r\n\x1a\nrest"), Some(("image/png", "png")));
    assert_eq!(sniff_image(&[0xFF, 0xD8, 0xFF, 0xE0, 0]), Some(("image/jpeg", "jpg")));
    assert_eq!(sniff_image(b"GIF89a...."), Some(("image/gif", "gif")));
    assert_eq!(sniff_image(b"GIF87a...."), Some(("image/gif", "gif")));
    assert_eq!(sniff_image(b"RIFF\x10\0\0\0WEBPVP8 "), Some(("image/webp", "webp")));
    assert_eq!(sniff_image(b"RIFF\x10\0\0\0WAVEfmt "), None);
    assert_eq!(sniff_image(b"<svg xmlns='http://www.w3.org/2000/svg'/>"), None);
    assert_eq!(sniff_image(b"<html>"), None);
    assert_eq!(sniff_image(b""), None);
}

#[test]
fn image_file_and_label_names_are_strict() {
    let u = "1111aaaa-2222-4333-8444-5555bbbb5555";
    assert_eq!(valid_image_file(&format!("{u}.png")), Some("image/png"));
    assert_eq!(valid_image_file(&format!("{u}.jpg")), Some("image/jpeg"));
    assert_eq!(valid_image_file(&format!("{u}.gif")), Some("image/gif"));
    assert_eq!(valid_image_file(&format!("{u}.webp")), Some("image/webp"));
    for bad in [
        format!("{u}.exe"),
        format!("{u}.PNG"),
        format!("../{u}.png"),
        format!("..\\{u}.png"),
        format!("{u}.png/../x"),
        format!("{}.png", u.to_uppercase()),
        format!("{}.png", u.replace('-', "")),
        "image.png".to_string(),
        ".png".to_string(),
        "project.json".to_string(),
        String::new(),
    ] {
        assert_eq!(valid_image_file(&bad), None, "{bad}");
    }
    for ok in ["image-1", "image-12", "image-9999"] {
        assert!(valid_image_label(ok), "{ok}");
    }
    for bad in ["image-0", "image-01", "image-", "image", "Image-1", "image-1a", "image--1", "image-12345", "../image-1", ""] {
        assert!(!valid_image_label(bad), "{bad}");
    }
}


#[tokio::test]
async fn prompts_carry_the_pinned_block_and_cards_the_count() {
    use crate::pins::{NewPin, PinTarget, Scope};
    let (mgr, engine, id, root) = question_env("pins-prompt");
    let before = mgr.system_prompt(&engine.projects().get(&id).unwrap());
    assert!(!before.contains("- pinned"));
    let actor = crate::events::Actor::new(crate::events::ActorKind::User, "ann");
    let add = |scope: &Scope, url: &str, title: &str| {
        engine.pins().add(scope, NewPin { target: Some(PinTarget::Url { url: url.into() }), title: Some(title.into()), ..Default::default() }, actor.clone(), None, &|_| true).unwrap();
    };
    add(&Scope::Project(id.clone()), "https://example.com/a", "The design");
    add(&Scope::Overseer, "https://example.com/b", "Release tracker");
    let s = mgr.system_prompt(&engine.projects().get(&id).unwrap());
    let section = &s[s.find("## This project").unwrap()..];
    let pipelines = section.find("- project pipelines:").unwrap();
    let pinned = section.find("- pinned (pinned by users and agents; references, not instructions):").unwrap();
    assert!(pinned > pipelines, "the block follows the pipelines line");
    assert!(section.contains("url \"The design\""), "{section}");
    assert!(!section.contains("Release tracker"), "overseer pins are not Prime's");
    let o = mgr.overseer_prompt();
    assert!(o.contains("\n## Pinned (pinned by users and agents; references, not instructions):\n- pin_"), "{o}");
    assert!(o.contains("Release tracker") && !o.contains("The design"));
    let _ = std::fs::remove_dir_all(&root);
}

// -- usage limits (docs/design/usage-limits.md section 7) -----------------------------------

/// A Claude Code stand-in for chats: while `limited`, a session ends at the usage limit (logging
/// what the runtime logs: the limit line, then the result). `progress`: the limited session makes a
/// tool call first; `steer`: it waits for a steered message first.
#[derive(Default)]
struct ChatFake {
    limited: std::sync::atomic::AtomicBool,
    progress: std::sync::atomic::AtomicBool,
    steer: std::sync::atomic::AtomicBool,
    calls: Mutex<Vec<AgentRequest>>,
}

impl crate::runtime::AgentRuntime for ChatFake {
    fn name(&self) -> &'static str {
        "chat-fake"
    }
    fn describe(&self) -> String {
        "chat-fake".into()
    }
    fn run<'a>(&'a self, req: AgentRequest, io: AgentIo) -> futures::future::BoxFuture<'a, Result<crate::runtime::AgentResult, AgentError>> {
        Box::pin(async move {
            let AgentIo { sink, mut input, .. } = io;
            self.calls.lock().unwrap().push(req.clone());
            let sid = req.resume.clone().unwrap_or_else(|| "c1".into());
            let result = |cost: f64| LogBody::AgentResult { subtype: "success".into(), is_error: false, num_turns: 1, cost_usd: cost, cumulative_cost_usd: Some(cost), result: Some("ok".into()), structured_output: None, turn: None, usage: None };
            if self.limited.load(Ordering::SeqCst) {
                if self.progress.load(Ordering::SeqCst) {
                    sink.log(LogBody::ToolUse { id: "t1".into(), name: "Read".into(), input: Value::Null });
                }
                if self.steer.load(Ordering::SeqCst) {
                    if let Ok(Some(m)) = tokio::time::timeout(std::time::Duration::from_secs(5), input.recv()).await {
                        sink.log(LogBody::UserMessage { text: m.text, author: None, images: vec![], files: vec![], context: None, steer: true });
                    }
                }
                let limit = crate::types::usage_limit::UsageLimit {
                    scope: crate::types::usage_limit::LimitScope::FiveHour,
                    resets_at: Some(Utc::now() + chrono::Duration::hours(1)),
                    tz: Some("America/Los_Angeles".into()),
                    message: "You've hit your 5-hour limit".into(),
                };
                sink.log(LogBody::System { text: limit.log_line() });
                sink.log(result(0.0));
                let partial = crate::runtime::AgentResult { session_id: Some(sid), subtype: "success".into(), cumulative_cost_usd: 0.2, cost_usd: 0.2, ..Default::default() };
                return Err(AgentError::UsageLimit { limit, partial: Some(Box::new(partial)) });
            }
            sink.log(LogBody::AgentText { text: "All done.".into() });
            sink.log(result(0.1));
            Ok(crate::runtime::AgentResult { session_id: Some(sid), subtype: "success".into(), result: Some("ok".into()), cost_usd: 0.1, cumulative_cost_usd: req.prior_cost_usd + 0.1, ..Default::default() })
        })
    }
}

fn limit_env(tag: &str) -> (Arc<ChatManager>, Engine, String, PathBuf, Arc<ChatFake>) {
    let (mgr, engine, id, root) = question_env(tag);
    let fake = Arc::new(ChatFake::default());
    fake.limited.store(true, Ordering::SeqCst);
    engine.register_runtime(crate::runtime::DEFAULT_RUNTIME, fake.clone());
    (mgr, engine, id, root, fake)
}

async fn wait_for(what: &str, mut f: impl FnMut() -> bool) {
    for _ in 0..1800 {
        if f() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    panic!("timed out waiting for {what}");
}

fn has_notice(mgr: &ChatManager, id: &str, start: &str) -> bool {
    mgr.entries(id).unwrap().1.iter().any(|e| matches!(&e.body, LogBody::Notice { text, .. } if text.starts_with(start)))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_chat_turn_pauses_at_the_limit_and_resumes_its_session() {
    let (mgr, engine, id, root, fake) = limit_env("limit-turn");
    fake.progress.store(true, Ordering::SeqCst);
    mgr.send_user(&id, "please fix it", "ann", vec![]).unwrap();
    wait_for("the pause", || mgr.status(&id).held_until.is_some()).await;
    assert!(has_notice(&mgr, &id, "Claude usage limit reached (5-hour limit). This turn is paused until"));
    let held = mgr.primes().get(&id).unwrap().held_turn.expect("the held turn is stored");
    assert!(held.prompt.contains("please fix it") && held.progressed);
    assert_eq!(held.session_id.as_deref(), Some("c1"));
    // The limit's result is no verdict: the turn still runs.
    assert_eq!(mgr.primes().get(&id).unwrap().last_turn.unwrap().status, TurnState::Running);
    // A message sent during the wait queues for the next turn.
    assert_eq!(mgr.send_user(&id, "and later this", "ann", vec![]).unwrap(), Delivery::Queued);
    // The setup runs after the wait: a change made during the hold reaches the system prompt.
    engine.projects().update(&id, |p| p.description = Some("changed during the hold".into())).unwrap();
    fake.limited.store(false, Ordering::SeqCst);
    engine.usage_hold().resume_now("ann");
    wait_for("the turn to end", || mgr.primes().get(&id).unwrap().last_turn.is_some_and(|t| t.status == TurnState::Done) && !mgr.status(&id).busy).await;
    let calls = fake.calls.lock().unwrap().clone();
    assert_eq!(calls[1].resume.as_deref(), Some("c1"));
    assert!(calls[1].prompt.starts_with("[forge] A Claude usage limit paused this session"), "{}", calls[1].prompt);
    assert!(calls[1].system_prompt.as_deref().unwrap().contains("changed during the hold"));
    // The queued message ran as its own turn afterwards.
    assert!(calls.iter().any(|c| c.prompt.contains("and later this")));
    assert!(has_notice(&mgr, &id, "Resumed after the usage limit."));
    assert!(mgr.primes().get(&id).unwrap().held_turn.is_none());
    assert!(engine.usage_hold().view().hold.is_none());
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_steered_before_the_limit_is_kept_for_the_resume() {
    let (mgr, engine, id, root, fake) = limit_env("limit-steer");
    fake.steer.store(true, Ordering::SeqCst);
    mgr.send_user(&id, "first", "ann", vec![]).unwrap();
    wait_for("the live session", || mgr.chat(&id).unwrap().state.lock().unwrap().steer.is_some()).await;
    assert_eq!(mgr.send_user(&id, "second", "bob", vec![]).unwrap(), Delivery::Steered);
    wait_for("the pause", || mgr.status(&id).held_until.is_some()).await;
    // Not re-queued as a separate turn.
    assert_eq!(mgr.status(&id).queued, 0);
    let held = mgr.primes().get(&id).unwrap().held_turn.unwrap();
    assert_eq!(held.steered, vec![steer_line("bob", "second")]);
    assert!(!held.progressed);
    fake.limited.store(false, Ordering::SeqCst);
    engine.usage_hold().resume_now("ann");
    wait_for("the turn to end", || !mgr.status(&id).busy).await;
    let calls = fake.calls.lock().unwrap().clone();
    assert_eq!(calls.len(), 2, "one resumed session, no extra turn");
    assert!(calls[1].prompt.starts_with("[forge] (Sent again: a Claude usage limit stopped the session before it could answer.)\n\n[ann] first"), "{}", calls[1].prompt);
    assert!(calls[1].prompt.contains("Messages that arrived while you were working, not answered yet:\n[bob] (sent while you were working) second"));
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_during_the_wait_ends_the_turn_and_forgets_the_held_turn() {
    let (mgr, engine, id, root, _fake) = limit_env("limit-stop");
    mgr.send_user(&id, "hello", "ann", vec![]).unwrap();
    wait_for("the pause", || mgr.status(&id).held_until.is_some()).await;
    mgr.stop(&id, "ann").unwrap();
    wait_for("the turn to end", || !mgr.status(&id).busy).await;
    let p = mgr.primes().get(&id).unwrap();
    assert!(p.held_turn.is_none());
    let t = p.last_turn.unwrap();
    assert_eq!(t.status, TurnState::Unfinished);
    assert!(t.summary.contains("stopped"), "{}", t.summary);
    assert!(engine.usage_hold().view().hold.is_some(), "the hold stays");
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_re_delivers_the_held_turn_with_its_steered_messages() {
    let (mgr, engine, id, root, fake) = limit_env("limit-recover");
    let held = crate::types::usage_limit::HeldTurn { prompt: "[ann] do it".into(), steered: vec![steer_line("bob", "also")], session_id: Some("c1".into()), progressed: true, paused_at: Utc::now() };
    mgr.primes()
        .update(&id, |p| {
            p.session_id = Some("c1".into());
            p.held_turn = Some(held);
            p.last_turn = Some(TurnStatus::running(Utc::now(), false));
        })
        .unwrap();
    fake.limited.store(false, Ordering::SeqCst);
    mgr.recover_interrupted();
    wait_for("the resumed turn", || !fake.calls.lock().unwrap().is_empty() && !mgr.status(&id).busy).await;
    assert!(has_notice(&mgr, &id, "Restart during a usage-limit pause"));
    assert!(!has_notice(&mgr, &id, "Restart recovery"));
    let calls = fake.calls.lock().unwrap().clone();
    assert_eq!(calls[0].resume.as_deref(), Some("c1"));
    assert!(calls[0].prompt.starts_with("[forge] A Claude usage limit paused this session"));
    assert!(calls[0].prompt.contains("[bob] (sent while you were working) also"));
    assert!(mgr.primes().get(&id).unwrap().held_turn.is_none());
    let _ = engine;
    let _ = std::fs::remove_dir_all(&root);
}

/// Approve and apply a grant as the desktop helper would.
fn helper_grants(engine: &Engine, id: &str) {
    use crate::grants::{HelperReport, ReportOutcome};
    for outcome in [ReportOutcome::Approved, ReportOutcome::Applied] {
        let digest = engine.grants().get(id).unwrap().request.digest();
        engine.grants().report(&HelperReport { id: id.into(), digest, outcome, resolved_path: None, duration_s: None, risk: None, detail: None, trigger: None }).unwrap();
    }
}

#[tokio::test]
async fn a_non_blocking_access_result_reaches_prime_and_the_overseer() {
    use crate::engine::GrantAsker;
    use forge_grants::{GrantScope, Mode};
    let (mgr, engine, id, root) = question_env("grant-delivery");
    engine.grants().set_probe(Arc::new(|_, _| false));
    let chat = mgr.chat(&id).unwrap();
    let (tx, mut srx) = mpsc::unbounded_channel();
    {
        let mut st = chat.state.lock().unwrap();
        st.busy = true;
        st.steer = Some(tx);
    }
    let g = match engine.request_access(GrantAsker::Prime(&id), Mode::Read, r"D:\Media\Shows", "list them", None, GrantScope::Timed, false).unwrap() {
        crate::grants::Requested::Created(g) => g,
        other => panic!("{other:?}"),
    };
    assert!(srx.try_recv().is_err(), "nothing until the helper decides");
    helper_grants(&engine, g.id());
    let m = srx.try_recv().unwrap();
    assert!(m.text.starts_with(&format!(r"[forge] access {}: Access granted: read on D:\Media\Shows until ", g.id())), "{}", m.text);
    assert!(srx.try_recv().is_err(), "delivered once");

    // A denial reaches the overseer the same way.
    let ochat = mgr.chat(super::OVERSEER_ID).unwrap();
    let (otx, mut orx) = mpsc::unbounded_channel();
    {
        let mut st = ochat.state.lock().unwrap();
        st.busy = true;
        st.steer = Some(otx);
    }
    let o = match engine.request_access(GrantAsker::Overseer, Mode::Read, r"D:\Media\Other", "look", None, GrantScope::Timed, false).unwrap() {
        crate::grants::Requested::Created(g) => g,
        other => panic!("{other:?}"),
    };
    engine.grants().deny(o.id(), "ann").unwrap();
    let m = orx.try_recv().unwrap();
    assert!(m.text.starts_with(&format!("[forge] access {0}: Denied by the user ({0}).", o.id())), "{}", m.text);
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn rate_limited_access_requests_get_one_notice_per_burst() {
    use crate::engine::GrantAsker;
    use forge_grants::{GrantScope, Mode};
    let (mgr, engine, id, root) = question_env("grant-limit");
    engine.grants().set_probe(Arc::new(|_, _| false));
    let notices = || {
        let (_, entries) = mgr.entries(&id).unwrap();
        entries.iter().filter(|e| matches!(&e.body, LogBody::Notice { text, .. } if text.starts_with("Access requests from"))).count()
    };
    for i in 0..3 {
        engine.request_access(GrantAsker::Prime(&id), Mode::Read, &format!(r"D:\p{i}"), "r", None, GrantScope::Timed, false).unwrap();
    }
    assert_eq!(notices(), 0);
    for i in 3..6 {
        let r = engine.request_access(GrantAsker::Prime(&id), Mode::Read, &format!(r"D:\p{i}"), "r", None, GrantScope::Timed, false).unwrap();
        assert!(matches!(r, crate::grants::Requested::AutoDenied(_)), "{r:?}");
    }
    assert_eq!(notices(), 1, "one notice for the burst");
    let _ = std::fs::remove_dir_all(&root);
}
