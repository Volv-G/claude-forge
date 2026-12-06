//! The usage hold over REST and its overseer notices (docs/design/usage-limits.md sections 7.4, 8.1).

mod common;

use axum::http::StatusCode;
use common::*;
use forge_engine::chat::OVERSEER_ID;
use forge_engine::model::LogBody;
use forge_engine::types::usage_limit::{LimitScope, UsageLimit};
use forge_engine::usage_hold::HitBy;
use forge_server::auth::Role;
use forge_server::ServerOptions;
use serde_json::json;
use std::sync::{Arc, Mutex};
use std::time::Duration;

struct Recorder(Arc<Mutex<Vec<String>>>);

impl forge_engine::runtime::AgentRuntime for Recorder {
    fn name(&self) -> &'static str {
        "recorder"
    }
    fn describe(&self) -> String {
        "recorder".into()
    }
    fn run<'a>(&'a self, req: forge_engine::runtime::AgentRequest, _io: forge_engine::runtime::AgentIo) -> futures::future::BoxFuture<'a, Result<forge_engine::runtime::AgentResult, forge_engine::runtime::AgentError>> {
        self.0.lock().unwrap().push(req.prompt);
        Box::pin(async { Ok(forge_engine::runtime::AgentResult { subtype: "success".into(), ..Default::default() }) })
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn get_put_and_resume_the_hold() {
    let c = setup("usage-hold", &[("boss", Role::Admin), ("op", Role::Operator), ("view", Role::Viewer)], ServerOptions { require_auth: true, ..Default::default() });
    let (boss, op, view) = (basic("boss", "boss-password"), basic("op", "op-password"), basic("view", "view-password"));
    let get = || async { call(&c.app, "GET", "/api/usage-hold", &[("authorization", view.as_str())], None).await };

    let r = get().await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.body["hold"].is_null() && r.body["probing"] == json!(false) && r.body["lapsed"] == json!(false), "{}", r.body);
    assert_eq!(r.body["waiting"], json!({"agent_nodes": 0, "chats": 0}));
    assert!(r.body["summary"].as_str().unwrap().starts_with("no hold"));

    // Operators may not pause or resume Forge-wide.
    let until = (chrono::Utc::now() + chrono::Duration::hours(2)).to_rfc3339();
    let r = call(&c.app, "PUT", "/api/usage-hold", &[("authorization", op.as_str())], Some(json!({"until": until}))).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    // Validation.
    let past = (chrono::Utc::now() - chrono::Duration::minutes(5)).to_rfc3339();
    let r = call(&c.app, "PUT", "/api/usage-hold", &[("authorization", boss.as_str())], Some(json!({"until": past}))).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);
    let far = (chrono::Utc::now() + chrono::Duration::days(20)).to_rfc3339();
    let r = call(&c.app, "PUT", "/api/usage-hold", &[("authorization", boss.as_str())], Some(json!({"until": far}))).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = call(&c.app, "PUT", "/api/usage-hold", &[("authorization", boss.as_str())], Some(json!({"until": "tomorrow"}))).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);

    // A manual hold.
    let r = call(&c.app, "PUT", "/api/usage-hold", &[("authorization", boss.as_str())], Some(json!({"until": until, "note": "plan upgrade"}))).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!((r.body["hold"]["reason"].as_str(), r.body["hold"]["by"].as_str(), r.body["hold"]["message"].as_str()), (Some("manual"), Some("boss"), Some("plan upgrade")));
    assert!(r.body["summary"].as_str().unwrap().starts_with("held until"));
    assert!(c.engine.usage_hold().blocks_new_work());

    // Resume now: lapsed, the next agent session probes.
    assert_eq!(call(&c.app, "POST", "/api/usage-hold/resume", &[("authorization", op.as_str())], Some(json!({}))).await.status, StatusCode::FORBIDDEN);
    let r = call(&c.app, "POST", "/api/usage-hold/resume", &[("authorization", boss.as_str())], Some(json!({}))).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body["lapsed"], json!(true));
    assert!(r.body["summary"].as_str().unwrap().starts_with("lapsed"));
    assert!(!c.engine.usage_hold().blocks_new_work());
    assert_eq!(get().await.body["lapsed"], json!(true));
    let _ = std::fs::remove_dir_all(&c.data);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_overseer_hears_when_a_hold_starts_and_ends() {
    let c = setup("usage-hold-overseer", &[], ServerOptions::default());
    // The overseer's turns: a stand-in runtime records what it is told.
    let prompts = Arc::new(Mutex::new(Vec::<String>::new()));
    c.engine.register_runtime("claude-code", Arc::new(Recorder(prompts.clone())));
    c.chat.set_mcp_base("http://127.0.0.1:1".into());
    let hold = c.engine.usage_hold().clone();
    let limit = UsageLimit { scope: LimitScope::FiveHour, resets_at: Some(chrono::Utc::now() + chrono::Duration::hours(1)), tz: None, message: "You've hit your 5-hour limit".into() };
    hold.record_limit(&limit, HitBy { project: Some("demo".into()), run_id: Some("r1".into()), exec_id: Some("code#1".into()), chat: None });
    let notices = |start: &str| c.chat.entries(OVERSEER_ID).unwrap().1.iter().filter(|e| matches!(&e.body, LogBody::Notice { text, .. } if text.starts_with(start))).count();
    for _ in 0..100 {
        if notices("Claude usage limit reached (5-hour) by run `r1`") == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(notices("Claude usage limit reached (5-hour) by run `r1`"), 1);
    // A later limit while held is no new notice.
    hold.record_limit(&limit, HitBy::default());
    // The hold ends with a probe that succeeded: one message to the overseer.
    hold.resume_now("boss");
    let gate = hold.wait_clear(forge_engine::usage_hold::Waiter::AgentNode, &forge_engine::usage_hold::CancellationToken::new(), |_| {}).await.unwrap();
    assert!(gate.is_probe());
    hold.report(gate, &Ok(Default::default()), HitBy::default());
    let ended = || prompts.lock().unwrap().iter().filter(|p| p.contains("The Claude usage limit hold from")).count();
    for _ in 0..100 {
        if ended() > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(ended(), 1, "{:?}", prompts.lock().unwrap());
    assert!(prompts.lock().unwrap()[0].contains("(5-hour limit). 0 agent node(s) and 0 chat turn(s) resumed."), "{:?}", prompts.lock().unwrap());
    assert_eq!(notices("Claude usage limit reached"), 1);
    let _ = std::fs::remove_dir_all(&c.data);
}
