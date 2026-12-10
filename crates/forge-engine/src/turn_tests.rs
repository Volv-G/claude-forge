//! Turn status, enforcement and restart recovery with a fake agent runtime.

use crate::chat::{ChatManager, OVERSEER_ID};
use crate::engine::EngineConfig;
use crate::model::{LogBody, RunStatus};
use crate::runtime::{AgentError, AgentIo, AgentRequest, AgentResult, AgentRuntime};
use crate::turn::{TurnState, TurnStatus};
use crate::Engine;
use futures::future::BoxFuture;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

type Call = Arc<dyn Fn() + Send + Sync>;

enum Act {
    Text(&'static str),
    Tool(&'static str),
    /// A tool call with an id.
    ToolId(&'static str, &'static str),
    /// The result of the tool call `id`: text and is_error.
    ToolRes(&'static str, &'static str, bool),
    Call(Call),
    /// The session is stopped (the runtime returns Cancelled).
    Cancel,
    /// The runtime fails.
    Fail(&'static str),
    /// Claude Code reports a compaction (`compact_boundary`).
    Compacted,
}

/// Plays one scripted session per `run` (an empty script: a plain reply).
#[derive(Default)]
struct Fake {
    scripts: Mutex<VecDeque<Vec<Act>>>,
    prompts: Mutex<Vec<String>>,
}

impl Fake {
    fn script(&self, acts: Vec<Act>) {
        self.scripts.lock().unwrap().push_back(acts);
    }
    fn prompts(&self) -> Vec<String> {
        self.prompts.lock().unwrap().clone()
    }
}

impl AgentRuntime for Fake {
    fn name(&self) -> &'static str {
        "fake"
    }
    fn describe(&self) -> String {
        "fake".into()
    }
    fn run<'a>(&'a self, req: AgentRequest, io: AgentIo) -> BoxFuture<'a, Result<AgentResult, AgentError>> {
        Box::pin(async move {
            self.prompts.lock().unwrap().push(req.prompt.clone());
            let acts = self.scripts.lock().unwrap().pop_front().unwrap_or_else(|| vec![Act::Text("ok")]);
            let mut last = None;
            for a in acts {
                match a {
                    Act::Text(t) => {
                        io.sink.log(LogBody::AgentText { text: t.into() });
                        last = Some(t.to_string());
                    }
                    Act::Tool(n) => io.sink.log(LogBody::ToolUse { id: "t".into(), name: n.into(), input: json!({}) }),
                    Act::ToolId(id, n) => io.sink.log(LogBody::ToolUse { id: id.into(), name: n.into(), input: json!({}) }),
                    Act::ToolRes(id, t, err) => io.sink.log(LogBody::ToolResult { tool_use_id: id.into(), content: t.into(), is_error: err }),
                    Act::Call(f) => f(),
                    Act::Compacted => io.sink.log(LogBody::System { text: "context compacted".into() }),
                    Act::Cancel => return Err(AgentError::Cancelled),
                    Act::Fail(m) => return Err(AgentError::Failed(m.into())),
                }
            }
            io.sink.log(LogBody::AgentResult { subtype: "success".into(), is_error: false, num_turns: 1, cost_usd: 0.0, cumulative_cost_usd: None, result: last.clone(), structured_output: None, turn: None, usage: None });
            Ok(AgentResult { session_id: Some("sess-1".into()), subtype: "success".into(), is_error: false, result: last, ..Default::default() })
        })
    }
}

struct Env {
    mgr: Arc<ChatManager>,
    engine: Engine,
    fake: Arc<Fake>,
    project: String,
    root: PathBuf,
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn env(tag: &str) -> Env {
    let root = std::env::temp_dir().join(format!("forge-turn-{tag}-{}", rand::random::<u32>()));
    let ws = root.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let engine = Engine::new(EngineConfig {
        data_dir: root.join("data"),
        pipeline_dirs: vec![],
        component_dirs: vec![],
        claude_bin: Some(root.join("no-such-claude")),
        max_parallel_agents: 2,
        max_parallel_tasks: 2,
        strip_api_key: true,
        default_workspace: ws.clone(),
    })
    .unwrap();
    let fake = Arc::new(Fake::default());
    engine.register_runtime("claude-code", fake.clone());
    let p = engine.projects().create("Demo", None, &ws, None).unwrap();
    let mgr = ChatManager::new(engine.clone());
    mgr.set_mcp_base("http://127.0.0.1:1".into());
    Env { mgr, engine, fake, project: p.id, root }
}

async fn until(what: &str, f: impl Fn() -> bool) {
    for _ in 0..1800 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("timed out waiting for {what}");
}

fn last_turn(e: &Env, id: &str) -> Option<TurnStatus> {
    e.mgr.primes().get(id).and_then(|p| p.last_turn)
}

fn finished(e: &Env, id: &str) -> bool {
    last_turn(e, id).is_some_and(|t| t.status != TurnState::Running) && !e.mgr.status(id).busy
}

fn result_turns(e: &Env, id: &str) -> Vec<Option<TurnStatus>> {
    e.mgr
        .entries(id)
        .unwrap()
        .1
        .into_iter()
        .filter_map(|x| match x.body {
            LogBody::AgentResult { turn, .. } => Some(turn),
            _ => None,
        })
        .collect()
}

fn end_turn_call(e: &Env, id: &str, args: Value) -> Act {
    let (mgr, id) = (e.mgr.clone(), id.to_string());
    Act::Call(Arc::new(move || {
        mgr.end_turn(&id, &args).unwrap();
    }))
}

#[tokio::test]
async fn plain_chat_reply_is_an_implicit_done_without_reprompt() {
    let e = env("plain");
    e.fake.script(vec![Act::Text("Hello! How can I help?")]);
    e.mgr.send_user(&e.project, "hi", "ann", vec![]).unwrap();
    until("turn end", || finished(&e, &e.project)).await;
    assert_eq!(e.fake.prompts().len(), 1);
    let t = last_turn(&e, &e.project).unwrap();
    assert_eq!((t.status, t.implicit, t.retries), (TurnState::Done, true, 0));
    assert_eq!(t.summary, "Hello! How can I help?");
    // stored on the transcript's agent_result and in the chat status
    assert_eq!(result_turns(&e, &e.project), vec![Some(t.clone())]);
    assert_eq!(e.mgr.status(&e.project).last_turn, Some(t));
}

#[tokio::test]
async fn end_turn_is_stored_on_transcript_and_project() {
    let e = env("end");
    e.fake.script(vec![Act::Tool("mcp__forge__list_runs"), Act::Call(Arc::new(|| {})), end_turn_call(&e, &e.project, json!({"status": "waiting_for_run", "summary": "started r1", "run_ids": ["r1"]})), Act::Text("Started.")]);
    e.mgr.send_user(&e.project, "go", "ann", vec![]).unwrap();
    until("turn end", || finished(&e, &e.project)).await;
    let t = last_turn(&e, &e.project).unwrap();
    assert_eq!((t.status, t.implicit, t.retries, t.run_ids.clone()), (TurnState::WaitingForRun, false, 0, vec!["r1".to_string()]));
    assert_eq!(e.fake.prompts().len(), 1, "no reprompt");
    assert_eq!(result_turns(&e, &e.project), vec![Some(t)]);
    // the project's stored Prime info carries it (REST project detail)
    let stored = e.engine.projects().get(&e.project).unwrap().prime.last_turn.unwrap();
    assert_eq!(stored.status, TurnState::WaitingForRun);
}

#[tokio::test]
async fn turn_without_end_turn_is_reminded_then_ends() {
    let e = env("remind");
    e.fake.script(vec![Act::Tool("Bash"), Act::Text("Tests pass.")]);
    e.fake.script(vec![end_turn_call(&e, &e.project, json!({"status": "done", "summary": "all committed"}))]);
    e.mgr.send_user(&e.project, "go", "ann", vec![]).unwrap();
    until("turn end", || finished(&e, &e.project)).await;
    let prompts = e.fake.prompts();
    assert_eq!(prompts.len(), 2);
    assert!(prompts[1].starts_with("[forge] Your turn ended without end_turn."), "{}", prompts[1]);
    let t = last_turn(&e, &e.project).unwrap();
    assert_eq!((t.status, t.retries, t.summary.as_str()), (TurnState::Done, 1, "all committed"));
    // the first attempt's result has no status, the last one does
    let turns = result_turns(&e, &e.project);
    assert_eq!(turns.len(), 2);
    assert!(turns[0].is_none() && turns[1].is_some());
}

#[tokio::test]
async fn reprompts_are_capped_then_unfinished_with_notifications() {
    let e = env("cap");
    for _ in 0..3 {
        e.fake.script(vec![Act::Tool("Bash"), Act::Text("Now I'll deploy:")]);
    }
    e.mgr.send_user(&e.project, "go", "ann", vec![]).unwrap();
    until("unfinished", || finished(&e, &e.project)).await;
    let t = last_turn(&e, &e.project).unwrap();
    assert_eq!((t.status, t.retries), (TurnState::Unfinished, 2));
    assert!(e.fake.prompts()[..3].iter().skip(1).all(|p| p.starts_with("[forge] Your turn ended without end_turn.")));
    let (_, entries) = e.mgr.entries(&e.project).unwrap();
    assert!(entries.iter().any(|x| matches!(&x.body, LogBody::Notice { text, level, .. } if level == "error" && text.contains("without calling end_turn"))));
    // the overseer was told (its turn ran with a [forge] message)
    until("overseer notified", || e.fake.prompts().iter().any(|p| p.contains("ended a turn without end_turn after 2 reminders"))).await;
    assert_eq!(result_turns(&e, &e.project).last().unwrap().as_ref().unwrap().status, TurnState::Unfinished);
}

#[tokio::test]
async fn end_turn_validation() {
    let e = env("validate");
    let m = &e.mgr;
    let p = e.project.as_str();
    assert!(m.end_turn(p, &json!({"status": "done"})).is_err());
    assert!(m.end_turn(p, &json!({"status": "unfinished", "summary": "x"})).unwrap_err().contains("set by Forge"));
    assert!(m.end_turn(p, &json!({"status": "blocked", "summary": "x"})).is_err());
    assert!(m.end_turn(p, &json!({"status": "waiting_for_run", "summary": "x"})).is_err());
    // waiting_for_human: needs an open question of the caller
    assert!(m.end_turn(p, &json!({"status": "waiting_for_human", "summary": "x"})).unwrap_err().contains("no open question"));
    assert!(m.end_turn(p, &json!({"status": "waiting_for_human", "summary": "x", "question_id": "Q9"})).unwrap_err().contains("not found"));
    let nq = crate::questions::NewQuestion { question: "Which?".into(), options: vec!["a".into(), "b".into()], allow_free_text: true, wait: false, ..Default::default() };
    let (q, _) = e.engine.ask_human_prime(p, &nq).unwrap();
    let t = m.end_turn(p, &json!({"status": "waiting_for_human", "summary": "asked"})).unwrap();
    assert_eq!(t.question_id.as_deref(), Some(q.id.as_str()));
    // a second open question makes the id mandatory
    let (q2, _) = e.engine.ask_human_prime(p, &nq).unwrap();
    assert!(m.end_turn(p, &json!({"status": "waiting_for_human", "summary": "x"})).unwrap_err().contains("several"));
    assert_eq!(m.end_turn(p, &json!({"status": "waiting_for_human", "summary": "x", "question_id": q2.id})).unwrap().question_id.as_deref(), Some(q2.id.as_str()));
    // the overseer's questions are a different scope: Prime's question is not found there
    assert!(m.end_turn(OVERSEER_ID, &json!({"status": "waiting_for_human", "summary": "x", "question_id": q.id})).is_err());
    // an answered question can't be waited for
    e.engine.questions().resolve(p, &q.id, crate::questions::Reply::Answer(crate::questions::Answer { choices: vec!["a".into()], text: None, images: vec![], files: vec![], details: None }), "ann").unwrap();
    assert!(m.end_turn(p, &json!({"status": "waiting_for_human", "summary": "x", "question_id": q.id})).unwrap_err().contains("not open"));
}

fn set_running(e: &Env, id: &str, recovery: bool) {
    let mut t = TurnStatus::running(chrono::Utc::now() - chrono::Duration::minutes(5), recovery);
    t.summary = String::new();
    e.mgr.primes().update(id, |p| p.last_turn = Some(t)).unwrap();
}

#[tokio::test]
async fn restart_recovery_marks_interrupted_and_reprompts_once() {
    let e = env("recover");
    let chat = e.mgr.chat(&e.project).unwrap();
    chat.append(LogBody::UserMessage { text: "deploy it".into(), author: Some("ann".into()), images: vec![], files: vec![], context: None, steer: false });
    chat.append(LogBody::AgentText { text: "Building first.".into() });
    set_running(&e, &e.project, false);
    e.fake.script(vec![end_turn_call(&e, &e.project, json!({"status": "done", "summary": "checked, finished"}))]);
    e.mgr.recover_interrupted();
    until("recovery turn", || finished(&e, &e.project)).await;
    let prompts = e.fake.prompts();
    assert_eq!(prompts.len(), 1);
    assert!(prompts[0].starts_with("[forge] Your previous turn was interrupted at ") && prompts[0].contains("Building first.") && prompts[0].contains("then call end_turn."), "{}", prompts[0]);
    let t = last_turn(&e, &e.project).unwrap();
    assert_eq!((t.status, t.recovery), (TurnState::Done, true));
    let turns = result_turns(&e, &e.project);
    assert_eq!(turns[0].as_ref().unwrap().status, TurnState::Interrupted);

    // Interrupted again during the recovery turn: only flagged, never a second re-prompt.
    set_running(&e, &e.project, true);
    e.mgr.recover_interrupted();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let recoveries = || e.fake.prompts().iter().filter(|p| p.starts_with("[forge] Your previous turn was interrupted")).count();
    assert_eq!(recoveries(), 1, "no second re-prompt");
    assert_eq!(last_turn(&e, &e.project).unwrap().status, TurnState::Interrupted);
    let (_, entries) = e.mgr.entries(&e.project).unwrap();
    assert!(entries.iter().any(|x| matches!(&x.body, LogBody::Notice { text, .. } if text.contains("interrupted too"))));
    // nothing to recover when no turn was running
    e.mgr.recover_interrupted();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(recoveries(), 1);
}

#[tokio::test]
async fn worker_turn_is_reminded_and_status_lands_on_instance_and_execution() {
    use crate::projects::WorkerDefaults;
    let e = env("worker");
    e.engine.projects().define_worker(&e.project, WorkerDefaults { role: "r".into(), ..Default::default() }, "coder").unwrap();
    let engine = e.engine.clone();
    let finish = Act::Call(Arc::new(move || {
        let run = engine.list_runs().remove(0);
        let exec = engine.get_run(&run.id).unwrap().executions.iter().find(|(_, x)| x.kind == crate::model::ExecKind::Agent).unwrap().0.clone();
        let r = engine.end_turn_exec(&run.id, &exec, &json!({"status": "blocked", "summary": "stuck", "reason": "no credentials"}));
        r.unwrap();
    }));
    e.fake.script(vec![Act::Tool("Bash"), Act::Text("Done with step one.")]);
    e.fake.script(vec![Act::Tool("Bash"), finish]);
    let run = e.mgr.start_worker_run(&e.project, "coder", None, "work".into(), None, None, None).unwrap();
    until("run end", || e.engine.get_run(&run.id).unwrap().status != RunStatus::Running).await;
    let prompts = e.fake.prompts();
    assert_eq!(prompts.len(), 2, "{prompts:?}");
    assert!(prompts[1].starts_with("[forge] Your turn ended without end_turn."), "{}", prompts[1]);
    let w = e.engine.projects().get(&e.project).unwrap().workers["coder"].clone();
    let lt = w.instances[""].last_turn.clone().unwrap();
    assert_eq!((lt.status, lt.retries, lt.reason.as_deref()), (TurnState::Blocked, 1, Some("no credentials")));
    let r = e.engine.get_run(&run.id).unwrap();
    let ex = r.executions.values().find(|x| x.kind == crate::model::ExecKind::Agent).unwrap();
    assert_eq!(ex.agent.as_ref().unwrap().last_turn.as_ref().unwrap().status, TurnState::Blocked);
    // activity exposes it
    let (_, inst) = e.engine.worker_activity(&e.project, "coder", None, 5).unwrap();
    assert_eq!(inst[0].last_turn.as_ref().unwrap().status, TurnState::Blocked);
}

#[tokio::test]
async fn worker_that_never_ends_its_turn_is_unfinished_and_reported() {
    use crate::projects::WorkerDefaults;
    let e = env("worker-unfinished");
    e.engine.projects().define_worker(&e.project, WorkerDefaults { role: "r".into(), ..Default::default() }, "coder").unwrap();
    for _ in 0..3 {
        e.fake.script(vec![Act::Tool("Bash"), Act::Text("Now I'll push:")]);
    }
    let run = e.mgr.start_worker_run(&e.project, "coder", None, "work".into(), None, None, None).unwrap();
    until("run end", || e.engine.get_run(&run.id).unwrap().status != RunStatus::Running).await;
    // 3 attempts of the worker (the overseer may also have been told meanwhile)
    assert!(e.fake.prompts().len() >= 3);
    let w = e.engine.projects().get(&e.project).unwrap().workers["coder"].clone();
    let lt = w.instances[""].last_turn.clone().unwrap();
    assert_eq!((lt.status, lt.retries), (TurnState::Unfinished, 2));
    until("chat notice", || {
        e.mgr.entries(&e.project).unwrap().1.iter().any(|x| matches!(&x.body, LogBody::Notice { text, .. } if text.contains("Worker `coder` ended a turn without calling end_turn")))
    })
    .await;
}

#[tokio::test]
async fn interrupted_worker_executions_are_recorded_on_the_instance_at_startup() {
    use crate::projects::WorkerDefaults;
    let e = env("worker-interrupted");
    e.engine.projects().define_worker(&e.project, WorkerDefaults { role: "r".into(), ..Default::default() }, "coder").unwrap();
    // A run left behind by a crash: a running agent execution of the worker.
    let started = chrono::Utc::now();
    let run = e
        .mgr
        .start_worker_run(&e.project, "coder", None, "work".into(), None, None, None)
        .unwrap();
    until("run end", || e.engine.get_run(&run.id).unwrap().status != RunStatus::Running).await;
    // Let the engine's background persistence settle so it can't overwrite the saved run below.
    tokio::time::sleep(Duration::from_millis(500)).await;
    let mut stored = e.engine.get_run(&run.id).unwrap();
    stored.status = RunStatus::Running;
    stored.ended_at = None;
    for x in stored.executions.values_mut() {
        x.status = crate::model::ExecStatus::Running;
        x.ended_at = None;
        if x.kind == crate::model::ExecKind::Agent {
            x.agent.as_mut().unwrap().last_turn = Some(TurnStatus::running(started, false));
        }
    }
    let data_dir = e.engine.config().data_dir.clone();
    crate::store::Store::new(&data_dir).unwrap().save_run(&stored).unwrap();
    e.engine.projects().update_worker(&e.project, "coder", |w| w.instances.entry(String::new()).or_default().last_turn = Some(TurnStatus::running(started, false))).unwrap();
    let engine2 = Engine::new(EngineConfig {
        data_dir,
        pipeline_dirs: vec![],
        component_dirs: vec![],
        claude_bin: Some(e.root.join("no-such-claude")),
        max_parallel_agents: 1,
        max_parallel_tasks: 1,
        strip_api_key: true,
        default_workspace: e.root.join("ws"),
    })
    .unwrap();
    let lt = engine2.projects().get(&e.project).unwrap().workers["coder"].instances[""].last_turn.clone().unwrap();
    assert_eq!(lt.status, TurnState::Interrupted);
    let r = engine2.get_run(&run.id).unwrap();
    assert_eq!(r.executions.values().find(|x| x.kind == crate::model::ExecKind::Agent).unwrap().agent.as_ref().unwrap().last_turn.as_ref().unwrap().status, TurnState::Interrupted);
}

#[tokio::test]
async fn plain_reply_ending_with_let_me_know_is_an_implicit_done() {
    let e = env("letmeknow");
    e.fake.script(vec![Act::Text("The server is running. Let me know if you need anything else.")]);
    e.mgr.send_user(&e.project, "status?", "ann", vec![]).unwrap();
    until("turn end", || finished(&e, &e.project)).await;
    assert_eq!(e.fake.prompts().len(), 1);
    let t = last_turn(&e, &e.project).unwrap();
    assert_eq!((t.status, t.implicit, t.retries), (TurnState::Done, true, 0));
}

#[tokio::test]
async fn turn_outcome_comes_from_the_turn_not_from_earlier_turns() {
    let e = env("outcome");
    let oks = Arc::new(Mutex::new(Vec::<bool>::new()));
    let sink = oks.clone();
    e.mgr.set_turn_hook(Arc::new(move |t| {
        if t.project != OVERSEER_ID {
            sink.lock().unwrap().push(t.ok);
        }
    }));
    let scripts: Vec<(Vec<Act>, bool)> = vec![
        (vec![Act::Text("fine")], true),
        // stopped after a successful turn: not ok
        (vec![Act::Cancel], false),
        (vec![Act::Fail("boom")], false),
        // a good turn after a failed one is ok again
        (vec![Act::Text("fine again")], true),
        // stopped after a good one again
        (vec![Act::Cancel], false),
    ];
    for (i, (acts, _)) in scripts.into_iter().enumerate() {
        e.fake.script(acts);
        e.mgr.send_user(&e.project, "go", "ann", vec![]).unwrap();
        until("turn end", || oks.lock().unwrap().len() == i + 1).await;
    }
    assert_eq!(*oks.lock().unwrap(), vec![true, false, false, true, false]);
    // the stopped turn is not an error of the chat, and does not stick
    assert!(e.mgr.status(&e.project).last_error.is_none());
}

#[tokio::test]
async fn compact_sends_the_slash_command_as_its_own_turn_without_touching_the_turn_status() {
    let e = env("compact");
    // nothing to compact before the first conversation
    assert!(e.mgr.compact(&e.project, None, "ann").unwrap_err().to_string().contains("no conversation"));
    e.fake.script(vec![Act::Text("Hello! How can I help?")]);
    e.mgr.send_user(&e.project, "hi", "ann", vec![]).unwrap();
    until("turn end", || finished(&e, &e.project)).await;
    let before = last_turn(&e, &e.project).unwrap();
    assert!(e.mgr.compact(&e.project, Some("a\nb"), "ann").is_err(), "one line only");

    e.fake.script(vec![Act::Compacted, Act::Text("Compacted.")]);
    e.mgr.compact(&e.project, Some("  keep the run ids "), "ann").unwrap();
    assert!(e.mgr.status(&e.project).busy);
    assert!(e.mgr.compact(&e.project, None, "ann").is_err(), "refused while busy");
    until("compaction end", || !e.mgr.status(&e.project).busy).await;
    assert_eq!(e.fake.prompts(), ["[ann] hi", "/compact keep the run ids"]);
    // no end_turn reminder, no new turn status
    assert_eq!(last_turn(&e, &e.project), Some(before));
    let st = e.mgr.status(&e.project);
    assert!(!st.compacting && st.last_error.is_none());
    let (_, entries) = e.mgr.entries(&e.project).unwrap();
    let notices: Vec<String> = entries.iter().filter_map(|x| if let LogBody::Notice { text, .. } = &x.body { Some(text.clone()) } else { None }).collect();
    assert!(notices.iter().any(|n| n.contains("started compacting Prime's context (focus: keep the run ids)")), "{notices:?}");
    assert!(notices.iter().any(|n| n.starts_with("Context compacted (ann)") && n.contains("Compacted.")), "{notices:?}");
    // a message sent afterwards is a normal turn in the same session
    e.mgr.send_user(&e.project, "next", "ann", vec![]).unwrap();
    until("next turn", || e.fake.prompts().len() == 3 && finished(&e, &e.project)).await;
    assert_eq!(e.mgr.primes().get(&e.project).unwrap().session_id.as_deref(), Some("sess-1"));
}

#[tokio::test]
async fn compact_is_refused_while_the_chat_is_busy() {
    let e = env("compact-busy");
    e.fake.script(vec![Act::Text("ok")]);
    e.mgr.send_user(&e.project, "hi", "ann", vec![]).unwrap();
    until("turn end", || finished(&e, &e.project)).await;
    e.mgr.hold_for_test(&e.project);
    let err = e.mgr.compact(&e.project, None, "ann").unwrap_err().to_string();
    assert!(err.contains("is working"), "{err}");
}

#[test]
fn context_size_counts_cached_input_tokens() {
    use crate::runtime::claude_code::context_tokens_of;
    let u = json!({"input_tokens": 5, "cache_read_input_tokens": 1000, "cache_creation_input_tokens": 20, "output_tokens": 9});
    assert_eq!(context_tokens_of(Some(&u)), Some(1025));
    assert_eq!(context_tokens_of(Some(&json!({}))), None);
    assert_eq!(context_tokens_of(None), None);
}

#[tokio::test]
async fn messages_sent_during_a_compaction_queue_and_run_as_a_separate_turn_after_it() {
    let e = env("compact-queue");
    e.fake.script(vec![Act::Text("ok")]);
    e.mgr.send_user(&e.project, "hi", "ann", vec![]).unwrap();
    until("turn end", || finished(&e, &e.project)).await;
    let (mgr, project) = (e.mgr.clone(), e.project.clone());
    let during = Act::Call(Arc::new(move || {
        assert_eq!(mgr.send_user(&project, "during", "ann", vec![]).unwrap(), crate::chat::Delivery::Queued);
        mgr.notify_prime(&project, "[forge] run r1 finished".into());
    }));
    e.fake.script(vec![during, Act::Compacted, Act::Text("Compacted.")]);
    e.mgr.compact(&e.project, None, "ann").unwrap();
    until("all turns", || e.fake.prompts().len() == 3 && finished(&e, &e.project)).await;
    let prompts = e.fake.prompts();
    assert_eq!(prompts[1], "/compact");
    assert!(prompts[2].contains("[ann] during") && prompts[2].contains("[forge] run r1 finished"), "{prompts:?}");
    assert!(!prompts[2].contains("sent while you were working"), "{prompts:?}");
}

#[tokio::test]
async fn cancelled_worker_turn_is_interrupted_not_unfinished_and_raises_no_notice() {
    use crate::projects::WorkerDefaults;
    let e = env("worker-cancelled");
    e.engine.projects().define_worker(&e.project, WorkerDefaults { role: "r".into(), ..Default::default() }, "coder").unwrap();
    e.fake.script(vec![Act::Tool("Bash"), Act::Cancel]);
    let run = e.mgr.start_worker_run(&e.project, "coder", None, "work".into(), None, None, None).unwrap();
    until("run end", || e.engine.get_run(&run.id).unwrap().status != RunStatus::Running).await;
    let lt = e.engine.projects().get(&e.project).unwrap().workers["coder"].instances[""].last_turn.clone().unwrap();
    assert_eq!((lt.status, lt.retries), (TurnState::Interrupted, 0));
    let r = e.engine.get_run(&run.id).unwrap();
    let ex = r.executions.values().find(|x| x.kind == crate::model::ExecKind::Agent).unwrap();
    assert_eq!(ex.agent.as_ref().unwrap().last_turn.as_ref().unwrap().status, TurnState::Interrupted);
    // The chat watcher reacts to the execution event asynchronously: give it time to (wrongly) post.
    tokio::time::sleep(Duration::from_millis(500)).await;
    let notices: Vec<String> = e.mgr.entries(&e.project).unwrap().1.into_iter().filter_map(|x| match x.body {
        LogBody::Notice { text, .. } => Some(text),
        _ => None,
    }).collect();
    assert!(!notices.iter().any(|t| t.contains("end_turn")), "{notices:?}");
    let overseer: Vec<String> = e.mgr.entries(OVERSEER_ID).map(|x| x.1).unwrap_or_default().into_iter().map(|x| format!("{:?}", x.body)).collect();
    assert!(!overseer.iter().any(|t| t.contains("without end_turn")), "{overseer:?}");
}

#[tokio::test]
async fn code_context_is_stored_on_the_entry_and_rendered_for_prime() {
    use crate::chat::SendUser;
    use crate::types::code_context::{CodeContext, CodeRange, CodeSource, PlaceInfo};
    let e = env("codectx");
    let context = CodeContext {
        source: CodeSource::Vscode,
        path: "src/retry.rs".into(),
        ranges: vec![CodeRange { start_line: 12, end_line: 14, code: Some("retry();\nretry();\n".into()), truncated: false }],
        language: Some("rust".into()),
        branch: Some("main".into()),
        commit: Some("1a2b3c4".into()),
        dirty: false,
        worktree: None,
    };
    let place = PlaceInfo { worktree: None, path: "C:/work/demo-app".into(), head: Some("1a2b3c4".into()) };
    let msg = SendUser { text: "  Why twice?  ".into(), author: "ann".into(), context: Some(context.clone()), place: Some(place), ..Default::default() };
    let sent = e.mgr.send_user_with(&e.project, msg).unwrap();
    until("turn end", || finished(&e, &e.project)).await;
    // The entry: the question as typed (trimmed), the context, and the seq returned.
    let entries = e.mgr.entries(&e.project).unwrap().1;
    let entry = entries.iter().find(|x| x.seq == sent.seq).expect("entry with the returned seq");
    match &entry.body {
        LogBody::UserMessage { text, context: Some(c), author, .. } => {
            assert_eq!(text, "Why twice?");
            assert_eq!(c, &context);
            assert_eq!(author.as_deref(), Some("ann"));
        }
        other => panic!("not a user message with context: {other:?}"),
    }
    // Prime's prompt: the rendered header with the place, the question and the code.
    let prompt = e.fake.prompts().join("\n");
    assert!(prompt.contains("[ann] (from VS Code) about `src/retry.rs:12-14` (rust), branch `main` @ 1a2b3c4; in the main workspace (C:/work/demo-app, HEAD 1a2b3c4)"), "{prompt}");
    assert!(prompt.contains("Why twice?\n`src/retry.rs:12-14`:\n```rust\nretry();\nretry();\n```"), "{prompt}");
    // Invalid contexts are refused; a context alone (no question) is a message.
    let mut bad = context.clone();
    bad.path = "../secret".into();
    let msg = SendUser { text: "q".into(), author: "ann".into(), context: Some(bad), ..Default::default() };
    assert!(e.mgr.send_user_with(&e.project, msg).is_err());
    let msg = SendUser { text: String::new(), author: "ann".into(), context: Some(context), ..Default::default() };
    assert!(e.mgr.send_user_with(&e.project, msg).is_ok());
}

const DENIED_TEXT: &str = "Claude requested permissions to use Bash, but you haven't granted it yet.";

/// A worker (`worker_type` `coder`) of the project, in a workspace that is a git repository.
fn guard_env(tag: &str) -> Env {
    use crate::projects::WorkerDefaults;
    let e = env(tag);
    let ws = e.root.join("ws");
    for args in [&["init", "-q"][..], &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "init"]] {
        crate::git::ok(&ws, args, Duration::from_secs(20)).unwrap();
    }
    e.engine.projects().define_worker(&e.project, WorkerDefaults { role: "r".into(), worker_type: Some("coder".into()), ..Default::default() }, "coder").unwrap();
    e
}

fn end_done(e: &Env) -> Act {
    let engine = e.engine.clone();
    Act::Call(Arc::new(move || {
        let run = engine.list_runs().into_iter().find(|r| r.status == RunStatus::Running).unwrap();
        let exec = engine.get_run(&run.id).unwrap().executions.iter().find(|(_, x)| x.kind == crate::model::ExecKind::Agent).unwrap().0.clone();
        engine.end_turn_exec(&run.id, &exec, &json!({"status": "done", "summary": "ok"})).unwrap();
    }))
}

async fn run_worker(e: &Env, task: &str) -> crate::model::Run {
    let run = e.mgr.start_worker_run(&e.project, "coder", None, task.into(), None, None, None).unwrap();
    until("run end", || e.engine.get_run(&run.id).unwrap().status != RunStatus::Running).await;
    e.engine.get_run(&run.id).unwrap()
}

fn agent_exec(r: &crate::model::Run) -> &crate::model::Execution {
    r.executions.values().find(|x| x.kind == crate::model::ExecKind::Agent).unwrap()
}

#[tokio::test]
async fn denied_tool_calls_without_a_change_fail_the_worker_run() {
    let e = guard_env("denied-fail");
    e.fake.script(vec![Act::ToolId("t1", "Bash"), Act::ToolRes("t1", DENIED_TEXT, true), Act::ToolId("t2", "Write"), Act::ToolRes("t2", "Permission to use Write has been denied.", true), Act::Text("Sorry, I could not do it."), end_done(&e)]);
    let r = run_worker(&e, "implement x").await;
    assert_eq!(r.status, RunStatus::Failed);
    let x = agent_exec(&r);
    let err = x.error.clone().unwrap();
    assert!(err.contains("denied by permissions") && err.contains("Bash:") && err.contains("Write:"), "{err}");
    assert_eq!(x.agent.as_ref().unwrap().denied_tools.len(), 2);
    assert_eq!(x.agent.as_ref().unwrap().denied_rules, ["Write"]);
}

#[tokio::test]
async fn denials_with_a_successful_edit_succeed_with_a_warning() {
    let e = guard_env("denied-edit");
    e.fake.script(vec![Act::ToolId("t1", "Bash"), Act::ToolRes("t1", DENIED_TEXT, true), Act::ToolId("t2", "Edit"), Act::ToolRes("t2", "ok", false), end_done(&e)]);
    let r = run_worker(&e, "implement x").await;
    assert_eq!(r.status, RunStatus::Succeeded);
    let a = agent_exec(&r).agent.clone().unwrap();
    assert_eq!(a.denied_tools.len(), 1);
    assert!(a.warnings.iter().any(|w| w.contains("denied by permissions")), "{:?}", a.warnings);
    assert_eq!(agent_exec(&r).outputs["warnings"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn a_coder_that_changed_nothing_gets_a_warning_unless_the_task_is_read_only() {
    let e = guard_env("nochange");
    e.fake.script(vec![Act::ToolId("t1", "Read"), Act::ToolRes("t1", "text", false), end_done(&e)]);
    let r = run_worker(&e, "implement x").await;
    assert_eq!(r.status, RunStatus::Succeeded);
    let x = agent_exec(&r);
    assert_eq!(x.agent.as_ref().unwrap().warnings, vec!["no files changed".to_string()]);
    assert_eq!(x.outputs["warnings"][0], "no files changed");

    e.fake.script(vec![Act::ToolId("t1", "Read"), Act::ToolRes("t1", "text", false), end_done(&e)]);
    let run = e.mgr.start_worker_run(&e.project, "coder", None, "Investigate this, read-only".into(), None, None, None).unwrap();
    until("second run end", || e.engine.get_run(&run.id).unwrap().status != RunStatus::Running).await;
    let r2 = e.engine.get_run(&run.id).unwrap();
    assert_eq!(r2.status, RunStatus::Succeeded);
    assert!(agent_exec(&r2).agent.as_ref().unwrap().warnings.is_empty());
}
