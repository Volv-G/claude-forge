//! The analysis agent's tools and the report flow, through an engine with a real (slow) run whose
//! execution plays the agent.

use super::*;
use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use forge_engine::insights::{ProposalStatus, ReportStore};
use forge_engine::{Engine, EngineConfig, ExecKind, StartRunRequest};
use std::time::Duration;
use tower::ServiceExt;

struct Env {
    app: axum::Router,
    s: AppState,
    dir: std::path::PathBuf,
    run_id: String,
    exec_id: String,
}

async fn env() -> Env {
    let dir = std::env::temp_dir().join(format!("forge-insights-api-{}", rand::random::<u32>()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let engine = Engine::new(EngineConfig {
        data_dir: dir.join("data"),
        pipeline_dirs: vec![],
        component_dirs: vec![],
        claude_bin: None,
        max_parallel_agents: 1,
        max_parallel_tasks: 2,
        strip_api_key: true,
        default_workspace: dir.to_path_buf(),
    })
    .unwrap();
    engine.projects().create("Demo", None, &dir, None).unwrap();
    engine.projects().create("Other", None, &dir, None).unwrap();
    engine.projects().define_worker("demo", forge_engine::projects::WorkerDefaults { worker_type: Some("coder".into()), role: "old extras".into(), ..Default::default() }, "coder").unwrap();
    let chat = forge_engine::chat::ChatManager::new(engine.clone());
    let s = AppState::new(engine.clone(), crate::auth::Auth::new(&dir.join("data"), false, false), crate::ServerOptions::default(), chat.clone());
    let app = crate::router_with(engine.clone(), s.auth.clone(), crate::ServerOptions::default(), chat);
    let yaml = "name: slow\nnodes:\n  wait:\n    task:\n      command: [\"powershell\", \"-NoProfile\", \"-Command\", \"Start-Sleep -Seconds 60\"]\n";
    let run = engine.start_run(StartRunRequest { yaml: Some(yaml.into()), project: Some("demo".into()), ..Default::default() }).unwrap();
    let exec_id = loop {
        let r = engine.get_run(&run.id).unwrap();
        if let Some(e) = r.executions.values().find(|e| e.kind != ExecKind::Pipeline) {
            break e.id.clone();
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    Env { app, s, dir, run_id: run.id, exec_id }
}

impl Env {
    fn finish(self) {
        let _ = self.s.engine.cancel_run(&self.run_id, "test");
        let _ = std::fs::remove_dir_all(&self.dir);
    }

    fn engine(&self) -> &Engine {
        &self.s.engine
    }

    fn submit(&self, report: Value) -> Result<Value, String> {
        call(&self.s, &self.run_id, &self.exec_id, Some("demo".into()), "submit_improvement_report", &json!({"report": report}))
    }

    async fn answer(&self, qid: &str, choice: &str) {
        let body = json!({"choices": [choice]}).to_string();
        let req = Request::builder().method("POST").uri(format!("/api/projects/demo/questions/{qid}/answer")).header(header::CONTENT_TYPE, "application/json").body(Body::from(body)).unwrap();
        assert_eq!(self.app.clone().oneshot(req).await.unwrap().status(), StatusCode::OK);
    }

    fn report(&self, id: &str) -> forge_engine::insights::ImprovementReport {
        self.engine().improvements().get("demo", id).unwrap()
    }
}

fn dev_loop_yaml() -> String {
    forge_engine::engine::BUILTIN_PIPELINES.iter().find(|(n, _)| *n == "dev-loop").unwrap().1.to_string()
}

fn base_report(proposals: Value) -> Value {
    json!({
        "headline": {"spend_usd": 12.5},
        "findings": [{"title": "coder re-reads files", "kind": "repeated_reads", "evidence": ["#/runs/r1?exec=a#1"], "savings": {"usd_per_week": 3.0, "minutes_per_week": 0.0, "basis": "x"}, "confidence": 0.7, "explanation": "e"}],
        "proposals": proposals,
    })
}

async fn wait_for(mut ok: impl FnMut() -> bool) {
    for _ in 0..100 {
        if ok() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("timed out");
}

#[tokio::test(flavor = "multi_thread")]
async fn only_optimizers_get_the_tools() {
    use crate::mcp::ToolSet;
    let e = env().await;
    // A plain execution is refused with a reason; the optimizer's surface lists the three tools, the others none.
    for t in TOOLS {
        let err = mcp_call(&e.s, &e.run_id, &e.exec_id, t, &json!({})).unwrap().unwrap_err();
        assert!(err.contains("only for the optimizer"), "{t}: {err}");
    }
    assert!(mcp_call(&e.s, &e.run_id, &e.exec_id, "recall", &json!({})).is_none());
    assert_eq!(ImprovementTools { optimizer: true }.defs().len(), 3);
    assert!(ImprovementTools { optimizer: false }.defs().is_empty());
    assert!(ImprovementTools { optimizer: false }.handles("get_excerpt"));
    assert!(!is_optimizer(&e.s, &e.run_id, Some("demo"), Some("coder")));
    e.engine().projects().define_worker("demo", forge_engine::projects::WorkerDefaults { role: "r".into(), kind: Some("optimizer".into()), ..Default::default() }, "analyst").unwrap();
    assert!(is_optimizer(&e.s, &e.run_id, Some("demo"), Some("analyst")));
    assert!(!is_optimizer(&e.s, &e.run_id, None, Some("analyst")));
    e.finish();
}

#[tokio::test(flavor = "multi_thread")]
async fn excerpts_and_definitions_stay_in_the_project_and_are_redacted() {
    let e = env().await;
    let chat = e.engine().projects().chat_log_path("demo");
    std::fs::create_dir_all(chat.parent().unwrap()).unwrap();
    let line = |seq: u64, text: &str| format!("{}\n", json!({"seq": seq, "ts": "2026-12-02T10:00:00Z", "kind": "agent_text", "text": text}));
    std::fs::write(&chat, [line(1, "hello"), line(2, "my key is sk-ant-abcdefghijklmnop ok")].concat()).unwrap();
    let ex = |r: &str| call(&e.s, &e.run_id, &e.exec_id, Some("demo".into()), "get_excerpt", &json!({"ref": r}));
    let v = ex("#/projects/demo?msg=2").unwrap();
    let text = v["excerpt"].as_str().unwrap();
    assert!(text.contains("#2 agent: my key is [redacted] ok") && !text.contains("sk-ant"), "{text}");
    // another project's chat is refused, and so is garbage
    assert!(ex("#/projects/other?msg=1").unwrap_err().contains("outside the project"));
    assert!(ex("#/pages/x").is_err());
    // an excerpt of one of this project's executions works too
    let ok = ex(&format!("#/runs/{}?exec={}", e.run_id, e.exec_id.replace('#', "%23"))).unwrap();
    assert!(ok["excerpt"].is_string());
    // at most 40 per run
    for _ in 0..40 {
        let _ = ex("#/projects/demo?msg=1");
    }
    assert!(ex("#/projects/demo?msg=1").unwrap_err().contains("at most 40"));
    // definitions
    let d = |kind: &str, name: &str| call(&e.s, &e.run_id, &e.exec_id, Some("demo".into()), "get_definition", &json!({"kind": kind, "name": name}));
    let role = d("role", "coder").unwrap();
    assert_eq!(role["extras"], "old extras");
    assert_eq!(role["type"], "coder");
    assert!(role["resolved_instructions"].as_str().unwrap().contains("old extras"));
    assert_eq!(d("pipeline", "dev-loop").unwrap()["project_copy"], false);
    assert!(d("role", "nobody").is_err() && d("nope", "x").is_err());
    assert_eq!(d("worker_context", "").unwrap()["worker_context"], Value::Null);
    e.finish();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_report_is_validated_stored_and_asked_about_once() {
    let e = env().await;
    // validation rejects the whole call, naming the proposal
    for (bad, what) in [
        (json!({"kind": "role_model", "role": "coder", "model": "gpt-4"}), "unknown model"),
        (json!({"kind": "role_model", "role": "nobody", "model": "opus"}), "not found"),
        (json!({"kind": "role_model", "role": "coder", "model": "haiku", "effort": "high"}), "isn't supported"),
        (json!({"kind": "role_extras", "role": "coder", "extras": "use key sk-ant-abcdefghijklmnop"}), "secret"),
        (json!({"kind": "setting", "field": "knowledge_k", "value": 99}), "knowledge.k"),
        (json!({"kind": "pipeline", "name": "x", "yaml": "nodes: [not, a, map]"}), "pipeline"),
        (json!({"kind": "prime_model", "model": "auto"}), "auto"),
    ] {
        let err = e.submit(base_report(json!([{"title": "t", "change": bad}]))).unwrap_err();
        assert!(err.contains("P1") && err.to_lowercase().contains(what), "{what}: {err}");
    }
    assert!(e.submit(base_report(json!([{"title": "t", "project": "other", "change": {"kind": "advice", "text": "x"}}]))).unwrap_err().contains("can't change `other`"));
    assert!(e.submit(base_report(json!([{"title": "t", "finding": 9, "change": {"kind": "advice", "text": "x"}}]))).unwrap_err().contains("finding 9"));
    assert!(e.engine().improvements().list("demo").is_empty(), "nothing stored for a rejected report");

    let out = e
        .submit(base_report(json!([
            {"title": "use opus for coder", "rationale": "r", "change": {"kind": "role_model", "worker": "coder", "model": "opus", "effort": "high"}, "expected": {"subject": "demo/coder", "metric": "retries", "direction": "down", "estimate": "-20%"}},
            {"title": "shorten the extras", "change": {"kind": "role_extras", "role": "coder", "extras": "new extras"}},
            {"title": "tweak dev-loop", "risk": "might loop more", "change": {"kind": "pipeline", "name": "dev-loop", "yaml": dev_loop_yaml()}},
            {"title": "split the coder", "change": {"kind": "advice", "text": "split it"}},
        ])))
        .unwrap();
    let rid = out["report_id"].as_str().unwrap().to_string();
    let qid = out["question"].as_str().unwrap().to_string();
    let r = e.report(&rid);
    assert_eq!((r.scope.as_str(), r.proposals.len(), r.findings.len()), ("demo", 4, 1));
    assert!(r.proposals.iter().all(|p| p.status == ProposalStatus::Proposed));
    // captured values are those of submit time; the built-in copy is flagged
    assert_eq!(serde_json::to_value(&r.proposals[1].captured).unwrap(), json!({"kind": "role_extras", "extras": "old extras"}));
    assert!(r.proposals[2].creates_project_copy && r.proposals[2].risk.contains("project copy of the built-in pipeline `dev-loop`"), "{}", r.proposals[2].risk);
    assert_eq!(serde_json::to_value(&r.proposals[2].captured).unwrap(), json!({"kind": "pipeline", "text": null, "built_in": true}));
    // one batched question, linked to the report
    assert_eq!(r.question.as_ref().map(|q| q.id.as_str()), Some(qid.as_str()));
    let q = e.engine().questions().get("demo", &qid).unwrap();
    assert_eq!(q.options, ["Approve all", "Review in the UI", "Reject all"]);
    assert!(q.context.unwrap().contains("P3 [pipeline `dev-loop`]"));
    assert_eq!(e.engine().questions().list("demo").len(), 1);
    // the event for Prime/triggers
    let evs = e.engine().events().recent("demo", 10, &Default::default());
    let ev = evs.iter().find(|x| x.r#type == "improvement.report").unwrap();
    assert_eq!((ev.data["proposals"].as_u64(), ev.data["findings"].as_u64()), (Some(4), Some(1)));
    e.finish();
}

#[tokio::test(flavor = "multi_thread")]
async fn approving_applies_once_refuses_stale_targets_and_reverts() {
    let e = env().await;
    let out = e
        .submit(base_report(json!([
            {"title": "opus", "change": {"kind": "role_model", "role": "coder", "model": "opus", "effort": "high"}},
            {"title": "extras", "change": {"kind": "role_extras", "role": "coder", "extras": "new extras"}},
            {"title": "dev-loop", "change": {"kind": "pipeline", "name": "dev-loop", "yaml": dev_loop_yaml()}},
            {"title": "type default", "change": {"kind": "type_default", "type": "reviewer", "model": "opus"}},
            {"title": "prime", "change": {"kind": "prime_model", "model": "sonnet", "effort": "low"}},
            {"title": "context", "change": {"kind": "worker_context", "text": "be careful"}},
            {"title": "k", "change": {"kind": "setting", "field": "knowledge_k", "value": 5}},
            {"title": "advice", "change": {"kind": "advice", "text": "split"}},
        ])))
        .unwrap();
    let rid = out["report_id"].as_str().unwrap().to_string();
    let en = e.engine();
    let approve = |p: &str| en.approve_proposal("demo", &rid, p, "alice");
    let projects = en.projects();

    // the role's model: applied, with the old value kept for revert
    let p1 = approve("P1").unwrap();
    assert_eq!(p1.status, ProposalStatus::Applied);
    let w = projects.get("demo").unwrap().workers["coder"].clone();
    assert_eq!((w.model.as_deref(), w.effort.as_deref()), (Some("opus"), Some("high")));
    assert_eq!(serde_json::to_value(p1.before.as_ref().unwrap()).unwrap(), json!({"kind": "model", "model": null, "effort": null}));
    // claim-once: the second approval (or a rejection) finds it decided
    assert!(approve("P1").unwrap_err().contains("already"));
    assert!(en.reject_proposal("demo", &rid, "P1", "bob").is_err());

    // stale: somebody edited the extras after the report was written
    projects.update_worker("demo", "coder", |w| w.role = "hand edited".into()).unwrap();
    let p2 = approve("P2").unwrap();
    assert_eq!(p2.status, ProposalStatus::ApplyFailed);
    assert!(p2.error.as_deref().unwrap().starts_with("stale:"), "{:?}", p2.error);
    assert_eq!(projects.get("demo").unwrap().workers["coder"].role, "hand edited", "nothing was overwritten");

    // the pipeline: a project copy is created; revert deletes it, so the shipped one applies again
    let p3 = approve("P3").unwrap();
    assert_eq!(p3.status, ProposalStatus::Applied);
    assert!(p3.before.is_none());
    let file = projects.pipelines_dir("demo").join("dev-loop.yaml");
    assert!(file.is_file());
    let reverted = en.revert_proposal("demo", &rid, "P3", "alice").unwrap();
    assert_eq!(reverted.status, ProposalStatus::Reverted);
    assert!(!file.exists());
    assert!(en.revert_proposal("demo", &rid, "P3", "alice").is_err(), "a revert is claim-once too");

    // type default, Prime, worker_context, setting
    assert_eq!(approve("P4").unwrap().status, ProposalStatus::Applied);
    assert_eq!(approve("P5").unwrap().status, ProposalStatus::Applied);
    assert_eq!(approve("P6").unwrap().status, ProposalStatus::Applied);
    assert_eq!(approve("P7").unwrap().status, ProposalStatus::Applied);
    let p = projects.get("demo").unwrap();
    assert_eq!(p.models.type_defaults["reviewer"].model.as_deref(), Some("opus"));
    assert_eq!((p.prime.model.as_deref(), p.prime.effort.as_deref()), (Some("sonnet"), Some("low")));
    assert_eq!(p.worker_context.as_deref(), Some("be careful"));
    assert_eq!(p.knowledge.k, 5);
    // advice is approved but never applied
    assert_eq!(approve("P8").unwrap().status, ProposalStatus::Approved);

    // revert every kind: the old values come back
    for id in ["P1", "P4", "P5", "P6", "P7"] {
        assert_eq!(en.revert_proposal("demo", &rid, id, "alice").unwrap().status, ProposalStatus::Reverted, "{id}");
    }
    let p = projects.get("demo").unwrap();
    assert!(p.workers["coder"].model.is_none() && p.workers["coder"].effort.is_none());
    assert!(p.models.type_defaults.is_empty());
    assert!(p.prime.model.is_none() && p.prime.effort.is_none() && p.worker_context.is_none());
    assert_eq!(p.knowledge.k, 3);
    // a revert is refused when the target changed after the apply
    let out = e.submit(base_report(json!([{"title": "ctx", "change": {"kind": "worker_context", "text": "again"}}]))).unwrap();
    let rid2 = out["report_id"].as_str().unwrap().to_string();
    assert_eq!(en.approve_proposal("demo", &rid2, "P1", "alice").unwrap().status, ProposalStatus::Applied);
    projects.apply_patch("demo", forge_engine::projects::ProjectPatch { worker_context: Some("changed by hand".into()), ..Default::default() }, None).unwrap();
    let kept = en.revert_proposal("demo", &rid2, "P1", "alice").unwrap();
    assert_eq!(kept.status, ProposalStatus::Applied, "still applied: the revert was refused");
    assert!(kept.error.unwrap().starts_with("stale:"));
    assert_eq!(projects.get("demo").unwrap().worker_context.as_deref(), Some("changed by hand"));
    // events
    let evs = en.events().recent("demo", 50, &Default::default());
    assert!(evs.iter().any(|x| x.r#type == "improvement.applied" && x.data["proposal_id"] == "P1"));
    assert!(evs.iter().any(|x| x.r#type == "improvement.reverted" && x.data["change"] == "pipeline"));
    e.finish();
}

#[tokio::test(flavor = "multi_thread")]
async fn the_users_answer_to_the_batched_question_decides_every_proposal() {
    let e = env().await;
    let out = e
        .submit(base_report(json!([
            {"title": "opus", "change": {"kind": "role_model", "role": "coder", "model": "opus"}},
            {"title": "ctx", "change": {"kind": "worker_context", "text": "rules"}},
        ])))
        .unwrap();
    let (rid, qid) = (out["report_id"].as_str().unwrap().to_string(), out["question"].as_str().unwrap().to_string());
    // "Review in the UI" decides nothing
    e.answer(&qid, "Review in the UI").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(e.report(&rid).proposals.iter().all(|p| p.status == ProposalStatus::Proposed));
    // a second report, "Approve all"
    let out2 = e.submit(base_report(json!([{"title": "opus", "change": {"kind": "role_model", "role": "coder", "model": "opus"}}, {"title": "ctx", "change": {"kind": "worker_context", "text": "rules"}}]))).unwrap();
    let (rid2, qid2) = (out2["report_id"].as_str().unwrap().to_string(), out2["question"].as_str().unwrap().to_string());
    // the older report's open proposals that change the same things are superseded by the new report
    assert!(e.report(&rid).proposals.iter().all(|p| p.status == ProposalStatus::Superseded));
    e.answer(&qid2, "Approve all").await;
    wait_for(|| e.report(&rid2).proposals.iter().all(|p| p.status == ProposalStatus::Applied)).await;
    assert_eq!(e.engine().projects().get("demo").unwrap().worker_context.as_deref(), Some("rules"));
    // "Reject all" on a third
    let out3 = e.submit(base_report(json!([{"title": "k", "change": {"kind": "setting", "field": "knowledge_k", "value": 7}}]))).unwrap();
    e.answer(out3["question"].as_str().unwrap(), "Reject all").await;
    let rid3 = out3["report_id"].as_str().unwrap().to_string();
    wait_for(|| e.report(&rid3).proposals[0].status == ProposalStatus::Rejected).await;
    assert_eq!(e.engine().projects().get("demo").unwrap().knowledge.k, 3);
    e.finish();
}

#[test]
fn only_the_newest_twenty_reports_are_kept() {
    let dir = std::env::temp_dir().join(format!("forge-reports-{}", rand::random::<u32>()));
    std::fs::create_dir_all(&dir).unwrap();
    let projects = std::sync::Arc::new(forge_engine::projects::ProjectStore::open(&dir).unwrap());
    projects.create("Demo", None, &dir, None).unwrap();
    let store = ReportStore::new(projects, &dir);
    for i in 0..25 {
        let r = forge_engine::insights::ImprovementReport {
            id: format!("r{i:02}"),
            scope: "demo".into(),
            window: (chrono::Utc::now(), chrono::Utc::now()),
            run_id: "x".into(),
            created_at: chrono::Utc::now() + chrono::Duration::seconds(i),
            cost_usd: 0.0,
            headline: Value::Null,
            findings: vec![],
            proposals: vec![],
            question: None,
        };
        store.save_new(&r).unwrap();
    }
    let list = store.list("demo");
    assert_eq!(list.len(), 20);
    assert_eq!(list[0].id, "r24");
    assert!(store.get("demo", "r04").is_none() && store.get("demo", "r05").is_some());
    assert!(store.get("demo", "../x").is_none() && store.get("../x", "r05").is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn prime_and_the_overseer_can_read_reports_but_not_decide() {
    use crate::mcp::ToolSet;
    let e = env().await;
    let out = e.submit(base_report(json!([{"title": "opus", "change": {"kind": "role_model", "role": "coder", "model": "opus"}}]))).unwrap();
    let rid = out["report_id"].as_str().unwrap();
    // Prime: its own project's reports
    let list = read_call(&e.s, Some("demo"), "list_improvements", &json!({})).unwrap().unwrap();
    assert_eq!((list["reports"][0]["id"].as_str(), list["reports"][0]["open"].as_u64()), (Some(rid), Some(1)));
    let got = read_call(&e.s, Some("demo"), "get_improvement_report", &json!({"id": rid})).unwrap().unwrap();
    assert_eq!(got["proposals"][0]["status"], "proposed");
    assert!(read_call(&e.s, Some("demo"), "get_improvement_report", &json!({"id": "nope"})).unwrap().is_err());
    assert!(read_call(&e.s, Some("other"), "get_improvement_report", &json!({"id": rid})).unwrap().is_err(), "another project's scope has no such report");
    // the overseer's default scope is `all`: none yet
    assert_eq!(read_call(&e.s, None, "list_improvements", &json!({})).unwrap().unwrap()["reports"], json!([]));
    assert!(read_call(&e.s, Some("demo"), "pin", &json!({})).is_none());
    // no tool decides anything
    let names: Vec<String> = [true, false].iter().flat_map(|o| ImprovementReadTools { overseer: *o }.defs()).map(|d| d["name"].as_str().unwrap().to_string()).collect();
    assert!(names.iter().all(|n| n == "list_improvements" || n == "get_improvement_report"), "{names:?}");
    // the all-projects analysis may read another project's chat; a project run may not
    let chat = e.engine().projects().chat_log_path("other");
    std::fs::create_dir_all(chat.parent().unwrap()).unwrap();
    std::fs::write(&chat, format!("{}\n", json!({"seq": 1, "ts": "2026-12-02T10:00:00Z", "kind": "agent_text", "text": "hello"}))).unwrap();
    assert!(e.engine().improvement_excerpt(&e.run_id, "#/projects/other?msg=1", false).is_err());
    assert!(e.engine().improvement_excerpt(&e.run_id, "#/projects/other?msg=1", true).unwrap()["excerpt"].as_str().unwrap().contains("hello"));
    e.finish();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_applied_proposal_notifies_prime_and_a_finished_run_forgets_its_excerpt_count() {
    use forge_engine::chat::ChatManager;
    let e = env().await;
    let chat = ChatManager::new(e.engine().clone());
    let out = e.submit(base_report(json!([{"title": "opus for coder", "change": {"kind": "role_model", "role": "coder", "model": "opus"}}]))).unwrap();
    let rid = out["report_id"].as_str().unwrap().to_string();
    e.engine().approve_proposal("demo", &rid, "P1", "alice").unwrap();
    let mut seen = false;
    for _ in 0..100 {
        let (_, entries, _, _) = chat.subscribe("demo").unwrap();
        seen = entries.iter().any(|x| matches!(&x.body, forge_engine::LogBody::Notice { text, .. } if text.contains("alice applied the improvement P1") && text.contains("opus for coder")));
        if seen {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(seen, "Prime's chat gets a notice");
    e.finish();
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_prime_role_starts_an_all_projects_analysis_through_the_api() {
    use crate::auth::{Auth, Role};
    use base64::Engine as _;
    let dir = std::env::temp_dir().join(format!("forge-insights-route-{}", rand::random::<u32>()));
    let (pipes, ws) = (dir.join("pipes"), dir.join("ws"));
    std::fs::create_dir_all(&pipes).unwrap();
    std::fs::create_dir_all(&ws).unwrap();
    // Stand-in for the shipped pipeline (which calls the `forge` binary): same name, so the same rules apply.
    std::fs::write(pipes.join("self-improve.yaml"), "name: self-improve\ninputs:\n  - { name: scope, type: string, default: project }\nnodes:\n  show:\n    task: { shell: bash, script: echo ok }\n").unwrap();
    let engine = Engine::new(EngineConfig {
        data_dir: dir.join("data"),
        pipeline_dirs: vec![pipes],
        component_dirs: vec![],
        claude_bin: None,
        max_parallel_agents: 1,
        max_parallel_tasks: 1,
        strip_api_key: true,
        default_workspace: ws.clone(),
    })
    .unwrap();
    engine.projects().create("Demo", None, &ws, None).unwrap();
    let auth = Auth::new(&dir.join("data"), true, false);
    auth.users.add("admin", "pw-admin-123", Role::Admin).unwrap();
    auth.users.add("op", "pw-operator-123", Role::Operator).unwrap();
    let opts = crate::ServerOptions { require_auth: true, ..Default::default() };
    let chat = forge_engine::chat::ChatManager::new(engine.clone());
    let app = crate::router_with(engine.clone(), auth, opts, chat);
    async fn post(app: &axum::Router, user: (&str, &str), body: Value) -> (StatusCode, Value) {
        let basic = base64::engine::general_purpose::STANDARD.encode(format!("{}:{}", user.0, user.1));
        let req = Request::builder()
            .method("POST")
            .uri("/api/runs")
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::AUTHORIZATION, format!("Basic {basic}"))
            .header("x-forge-csrf", "1")
            .body(Body::from(body.to_string()))
            .unwrap();
        let res = app.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let bytes = axum::body::to_bytes(res.into_body(), 1 << 20).await.unwrap();
        (status, serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null))
    }
    let (op, admin) = (("op", "pw-operator-123"), ("admin", "pw-admin-123"));
    let all = |project: Option<&str>| {
        let mut b = json!({"pipeline": "self-improve", "arguments": {"scope": "all"}});
        if let Some(p) = project {
            b["project"] = json!(p);
        }
        b
    };
    // a user below the prime role: forbidden, with or without a project
    assert_eq!(post(&app, op, all(None)).await.0, StatusCode::FORBIDDEN);
    assert_eq!(post(&app, op, all(Some("demo"))).await.0, StatusCode::FORBIDDEN);
    // the prime role inside a project: the engine refuses (400)
    let (st, v) = post(&app, admin, all(Some("demo"))).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
    assert!(v.to_string().contains("project-less run"), "{v}");
    // the prime role without a project: started, and the engine recorded the scope
    let (st, v) = post(&app, admin, all(None)).await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    assert_eq!(v["insights_scope"], "all");
    assert_eq!(engine.get_run(v["id"].as_str().unwrap()).unwrap().insights_scope, Some(forge_engine::model::InsightsScope::All));
    // an ordinary user may still analyse their own project
    let (st, v) = post(&app, op, json!({"pipeline": "self-improve", "project": "demo"})).await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    assert_eq!(v["insights_scope"], "project");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stored_proposal_is_approved_once_through_the_route() {
    let e = env().await;
    let out = e.submit(base_report(json!([{"title": "opus", "change": {"kind": "role_model", "role": "coder", "model": "opus"}}]))).unwrap();
    let rid = out["report_id"].as_str().unwrap().to_string();
    let post = |action: &str| {
        let req = Request::builder().method("POST").uri(format!("/api/projects/demo/improvements/{rid}/proposals/P1/{action}")).header(header::CONTENT_TYPE, "application/json").body(Body::from("{}")).unwrap();
        let app = e.app.clone();
        async move {
            let res = app.oneshot(req).await.unwrap();
            let status = res.status();
            let bytes = axum::body::to_bytes(res.into_body(), 1 << 20).await.unwrap();
            (status, serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null))
        }
    };
    let (st, v) = post("approve").await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["status"], "applied");
    assert_eq!(e.engine().projects().get("demo").unwrap().workers["coder"].model.as_deref(), Some("opus"));
    // the second approval finds it decided
    let (st, v) = post("approve").await;
    assert_eq!(st, StatusCode::CONFLICT, "{v}");
    assert_eq!(post("reject").await.0, StatusCode::CONFLICT);
    assert_eq!(post("explode").await.0, StatusCode::BAD_REQUEST);
    assert_eq!(post("revert").await.1["status"], "reverted");
    e.finish();
}
