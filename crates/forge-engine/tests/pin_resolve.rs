//! Pins against a live engine: preparing refs (existence, `ts`, project membership) and the views.

use forge_engine::chat::{ChatManager, OVERSEER_ID};
use forge_engine::events::{Actor, ActorKind};
use forge_engine::pin_resolve::PinResolver;
use forge_engine::pins::parse::parse_ref;
use forge_engine::pins::{Caller, NewPin, PinError, Scope};
use forge_engine::{Engine, EngineConfig, LogBody, RunStatus, StartRunRequest};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

struct Env {
    engine: Engine,
    resolver: Arc<PinResolver>,
    chat: Arc<ChatManager>,
    root: PathBuf,
    project: String,
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn env(tag: &str) -> Env {
    let root = std::env::temp_dir().join(format!("forge-pinres-{tag}-{}", rand_id()));
    let ws = root.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let engine = Engine::new(EngineConfig {
        data_dir: root.join("data"),
        pipeline_dirs: vec![],
        component_dirs: vec![],
        claude_bin: None,
        max_parallel_agents: 1,
        max_parallel_tasks: 2,
        strip_api_key: true,
        default_workspace: ws.clone(),
    })
    .unwrap();
    let project = engine.projects().create("Demo", None, &ws, None).unwrap().id;
    let chat = ChatManager::new(engine.clone());
    Env { resolver: PinResolver::new(chat.clone()), engine, chat, root, project }
}

fn rand_id() -> u128 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos() ^ std::process::id() as u128
}

async fn run_in(e: &Env, project: Option<&str>) -> String {
    let req = StartRunRequest { yaml: Some("nodes:\n  hello: { task: { script: echo hi } }\n".into()), project: project.map(String::from), label: Some("greeting".into()), ..Default::default() };
    let id = e.engine.start_run(req).unwrap_or_else(|_| panic!("start")).id;
    for _ in 0..200 {
        if e.engine.get_run(&id).unwrap().status != RunStatus::Running {
            return id;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("run did not finish");
}

fn prep(e: &Env, scope: &Scope, text: &str, caller: &Caller) -> Result<forge_engine::pin_resolve::Prepared, PinError> {
    e.resolver.prepare(scope, parse_ref(text, scope, caller)?)
}

fn actor() -> Actor {
    Actor::new(ActorKind::User, "ann")
}

#[tokio::test(flavor = "multi_thread")]
async fn chat_messages_get_their_ts_and_last_resolves() {
    let e = env("chat");
    let s = Scope::Project(e.project.clone());
    let chat = e.chat.chat(&e.project).unwrap();
    let user = chat.append(LogBody::UserMessage { text: "we decide:\n  use  X".into(), author: Some("ann".into()), images: vec![], steer: false });
    let agent = chat.append(LogBody::AgentText { text: "ok, X it is".into() });
    let link = format!("https://f/#/projects/{}?msg={}", e.project, user.seq);
    let p = prep(&e, &s, &link, &Caller::User).unwrap();
    assert_eq!(p.title.as_deref(), Some("ann: we decide: use X"));
    match p.target {
        forge_engine::pins::PinTarget::ChatMessage { seq, ts, .. } => assert_eq!((seq, ts), (user.seq, Some(user.ts))),
        t => panic!("{t:?}"),
    }
    let last = prep(&e, &s, "chat:last", &Caller::Prime).unwrap();
    assert!(matches!(last.target, forge_engine::pins::PinTarget::ChatMessage { seq, .. } if seq == agent.seq));
    let last_user = prep(&e, &s, "chat:last-user", &Caller::Prime).unwrap();
    assert!(matches!(last_user.target, forge_engine::pins::PinTarget::ChatMessage { seq, .. } if seq == user.seq));
    assert!(matches!(prep(&e, &s, "chat:999", &Caller::Prime), Err(PinError::NotFound(_))));
    // Views: the list has no excerpt, a single pin has.
    let (pin, _) = e.engine.pins().add(&s, NewPin { target: Some(p.target), title: p.title, ..Default::default() }, actor(), None, &|_| true).unwrap();
    let list = e.resolver.views(std::slice::from_ref(&pin), false);
    assert_eq!(list[0]["missing"], false);
    assert_eq!(list[0]["resolved"]["author"], "ann");
    assert_eq!(list[0]["resolved"]["kind"], "user");
    assert!(list[0]["resolved"].get("excerpt").is_none());
    assert_eq!(list[0]["href"], format!("#/projects/{}?msg={}", e.project, user.seq));
    let one = e.resolver.view(&pin, true);
    assert_eq!(one["resolved"]["excerpt"], "we decide: use X");
    // A message whose ts no longer matches its seq is missing.
    let mut stale = pin.clone();
    if let forge_engine::pins::PinTarget::ChatMessage { ts, .. } = &mut stale.target {
        *ts = Some(chrono::Utc::now() + chrono::Duration::days(1));
    }
    assert_eq!(e.resolver.view(&stale, false)["missing"], true);
}

#[tokio::test(flavor = "multi_thread")]
async fn overseer_chat_and_scopes() {
    let e = env("overseer");
    let o = e.chat.chat(OVERSEER_ID).unwrap();
    let m = o.append(LogBody::AgentText { text: "incident thread".into() });
    let p = prep(&e, &Scope::Overseer, &format!("overseer-chat:{}", m.seq), &Caller::Overseer).unwrap();
    assert_eq!(p.title.as_deref(), Some("overseer: incident thread"));
    // Overseer scope may point into any project's chat.
    let pc = e.chat.chat(&e.project).unwrap().append(LogBody::AgentText { text: "hi".into() });
    let link = format!("https://f/#/projects/{}?msg={}", e.project, pc.seq);
    assert!(prep(&e, &Scope::Overseer, &link, &Caller::Overseer).is_ok());
    assert!(matches!(prep(&e, &Scope::Overseer, "https://f/#/projects/nope?msg=1", &Caller::Overseer), Err(PinError::NotFound(_))));
}

#[tokio::test(flavor = "multi_thread")]
async fn runs_executions_and_log_entries() {
    let e = env("runs");
    let s = Scope::Project(e.project.clone());
    let mine = run_in(&e, Some(&e.project)).await;
    let other = run_in(&e, None).await;
    let r = prep(&e, &s, &format!("run:{mine}"), &Caller::User).unwrap();
    assert_eq!(r.title.as_deref().map(|t| t.ends_with("greeting")), Some(true));
    // A run outside the project is not found there, but the overseer scope reaches it.
    assert!(matches!(prep(&e, &s, &format!("run:{other}"), &Caller::User), Err(PinError::NotFound(_))));
    assert!(prep(&e, &Scope::Overseer, &format!("run:{other}"), &Caller::Overseer).is_ok());
    assert!(matches!(prep(&e, &s, "run:nope", &Caller::User), Err(PinError::NotFound(_))));
    let x = prep(&e, &s, &format!("exec:{mine}/hello#1"), &Caller::User).unwrap();
    assert!(x.title.unwrap().contains("hello"));
    assert!(matches!(prep(&e, &s, &format!("exec:{mine}/nope#1"), &Caller::User), Err(PinError::NotFound(_))));
    let log = e.engine.read_log(&mine, "hello#1").unwrap();
    let entry = log.iter().find(|l| matches!(&l.body, LogBody::Stdout { text } if text.contains("hi"))).expect("stdout entry");
    let l = prep(&e, &s, &format!("log:{mine}/hello#1#{}", entry.seq), &Caller::User).unwrap();
    assert_eq!(l.title.as_deref(), Some("hello: hi"));
    assert!(matches!(prep(&e, &s, &format!("log:{mine}/hello#1#9999"), &Caller::User), Err(PinError::NotFound(_))));
    // A worker's short form resolves from its token's identity.
    let w = Caller::Worker { run_id: mine.clone(), exec_id: "hello#1".into() };
    assert!(prep(&e, &s, &format!("log:{}", entry.seq), &w).is_ok());
    assert!(prep(&e, &s, "exec:", &w).is_ok());

    // Views.
    let mut pins = vec![];
    for t in [r.target, x.target, l.target] {
        pins.push(e.engine.pins().add(&s, NewPin { target: Some(t), ..Default::default() }, actor(), None, &|_| true).unwrap().0);
    }
    let views = e.resolver.views(&pins, false);
    assert!(views.iter().all(|v| v["missing"] == false), "{views:?}");
    let by_kind = |k: &str| views.iter().find(|v| v["target"]["kind"] == k).unwrap().clone();
    assert_eq!(by_kind("run")["resolved"]["status"], "succeeded");
    assert_eq!(by_kind("run")["resolved"]["label"], "greeting");
    assert_eq!(by_kind("execution")["resolved"]["node"], "hello");
    assert_eq!(by_kind("log_entry")["resolved"]["node"], "hello");
    assert!(by_kind("log_entry")["resolved"].get("excerpt").is_none());
    assert_eq!(e.resolver.view(&pins[2], true)["resolved"]["excerpt"], "hi");
    // A pin whose run is gone is missing.
    let gone = e.engine.pins().add(&s, NewPin { target: Some(forge_engine::pins::PinTarget::Run { run_id: "20200101-000000-0000".into() }), ..Default::default() }, actor(), None, &|_| true).unwrap().0;
    let v = e.resolver.view(&gone, false);
    assert_eq!(v["missing"], true);
    assert_eq!(v["title"], gone.title.as_str());
}
