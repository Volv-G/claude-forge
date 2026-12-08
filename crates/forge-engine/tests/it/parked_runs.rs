//! Parked runs survive a restart (docs/design/human-review.md section 6): a run whose only live
//! work is a human review is checkpointed, kept `running` when Forge starts again, and resumed;
//! a decision made before the resume is picked up; a parent re-attaches to its parked child; a
//! run with other work in flight is still failed by a restart. A "restart" drops the Tokio
//! runtime (which ends every task of the old engine) and builds a new engine on the same data.

use forge_engine::reviews::{Decision, ReviewStatus};
use forge_engine::runtime::{AgentError, AgentIo, AgentRequest, AgentResult, AgentRuntime};
use forge_engine::types::usage_limit::{LimitScope, UsageLimit};
use forge_engine::{Engine, EngineConfig, Run, RunStatus, StartRunRequest};
use futures::future::BoxFuture;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use serde_json::{json, Map};
use std::path::{Path, PathBuf};
use std::time::Duration;

struct Root(PathBuf);

impl Root {
    fn new(tag: &str) -> Self {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let root = std::env::temp_dir().join(format!("forge-test-parked-{tag}-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        Root(root)
    }
}

impl Drop for Root {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0); // our own unique folder
    }
}

const LOOP: &str = r#"
name: review-loop
inputs:
  - { name: task, type: string, default: "fix it" }
  - { name: human_review, type: string, default: "" }
nodes:
  work:
    any: { max_activations: 3, exempt: [human], max_exempt: 2 }
    inputs: { start: pipeline.task, human: human.feedback }
  code:
    task: { shell: bash, env: { N: "{{ inputs.n }}" }, script: 'echo "round $N" >> change.txt' }
    inputs: { n: work.count }
  human:
    human_review: { title: "Review: {{ inputs.task }}" }
    inputs:
      after: code.exit_code
      policy: { from: pipeline.human_review, required: false, default: "" }
      task: pipeline.task
output_values:
  decision: human.decision
  rounds: work.count
"#;

const OUTER: &str = r#"
name: outer
inputs:
  - { name: human_review, type: string, default: "always" }
nodes:
  inner:
    pipeline: review-loop
    inputs: { human_review: pipeline.human_review }
  after:
    task: { shell: bash, script: 'echo after' }
    inputs: { d: inner.decision }
output_values:
  decision: inner.decision
  after: after.stdout
"#;

const BUSY: &str = r#"
name: busy
nodes:
  slow: { task: { shell: bash, script: 'for i in $(seq 1 600); do [ -f stop.flag ] && exit 0; sleep 0.1; done' } }
  human:
    human_review: { title: "busy" }
    inputs: { policy: { value: always } }
"#;

fn git(dir: &Path, args: &[&str]) {
    let o = std::process::Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
    assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
}

fn workspace(root: &Root) -> PathBuf {
    let ws = root.0.join("ws");
    if !ws.exists() {
        std::fs::create_dir_all(&ws).unwrap();
        git(&ws, &["init", "-q", "-b", "main"]);
        git(&ws, &["config", "user.email", "t@example.com"]);
        git(&ws, &["config", "user.name", "T"]);
        std::fs::write(ws.join("readme.txt"), "hello\n").unwrap();
        git(&ws, &["add", "-A"]);
        git(&ws, &["commit", "-q", "-m", "base"]);
    }
    ws
}

/// An engine on the root's data folder (the project and its pipelines are created once).
fn engine(root: &Root) -> Engine {
    let ws = workspace(root);
    let engine = Engine::new(EngineConfig {
        data_dir: root.0.join("data"),
        pipeline_dirs: vec![],
        component_dirs: vec![],
        claude_bin: None,
        max_parallel_agents: 2,
        max_parallel_tasks: 4,
        strip_api_key: true,
        default_workspace: ws.clone(),
    })
    .expect("engine");
    if engine.projects().get("demo").is_none() {
        engine.projects().create("Demo", None, &ws, None).unwrap();
        let dir = engine.projects().pipelines_dir("demo");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("review-loop.yaml"), LOOP).unwrap();
        std::fs::write(dir.join("outer.yaml"), OUTER).unwrap();
        std::fs::write(dir.join("busy.yaml"), BUSY).unwrap();
        std::fs::write(dir.join("usage.yaml"), USAGE).unwrap();
    }
    engine
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap()
}

fn start(engine: &Engine, pipeline: &str, policy: Option<&str>) -> String {
    let mut arguments = Map::new();
    if let Some(p) = policy {
        arguments.insert("human_review".into(), json!(p));
    }
    let req = StartRunRequest { pipeline: Some(pipeline.into()), project: Some("demo".into()), arguments, ..Default::default() };
    engine.start_run(req).unwrap_or_else(|e| panic!("start: {e}")).id
}

async fn until<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    for _ in 0..600 {
        if let Some(v) = f() {
            return v;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("timed out waiting for {what}");
}

/// The run's checkpoint has reached the disk.
fn parked_on_disk(root: &Root, run_id: &str) -> bool {
    let text = std::fs::read_to_string(root.0.join("data").join("runs").join(run_id).join("run.json")).unwrap_or_default();
    serde_json::from_str::<serde_json::Value>(&text).is_ok_and(|v| v.get("parked").is_some_and(|p| !p.is_null()))
}

async fn finished(engine: &Engine, id: &str) -> Run {
    until("the run to end", || engine.get_run(id).ok().filter(|r| r.status.is_terminal())).await
}

fn dump(run: &Run) -> String {
    serde_json::to_string_pretty(&run.executions).unwrap()
}

#[test]
fn a_parked_run_survives_a_restart_and_takes_a_decision_made_before_the_resume() {
    let root = Root::new("restart");
    let rt = runtime();
    let (id, rid) = rt.block_on(async {
        let engine = engine(&root);
        let id = start(&engine, "review-loop", Some("always"));
        let r = until("the review", || engine.reviews().list("demo").into_iter().find(|r| r.status == ReviewStatus::Open && r.question.is_some())).await;
        let run = until("the run to park", || engine.get_run(&id).ok().filter(|r| r.parked.is_some())).await;
        assert!(run.summary().parked);
        let cp = run.parked.unwrap();
        assert!(cp.nodes["human"].running && cp.nodes["work"].firings == 1, "{cp:?}");
        until("the checkpoint on disk", || parked_on_disk(&root, &id).then_some(())).await;
        (id, r.id)
    });
    drop(rt); // Forge stops.

    let rt = runtime();
    rt.block_on(async {
        let engine = engine(&root);
        let run = engine.get_run(&id).unwrap();
        assert_eq!(run.status, RunStatus::Running, "a parked run isn't failed by a restart");
        assert!(run.parked.is_some());
        // Loading didn't cancel its review; it is decided before the run resumes.
        assert_eq!(engine.reviews().get("demo", &rid).unwrap().status, ReviewStatus::Open);
        engine.decide_review("demo", &rid, Decision::Approve, None, "alice", "web").unwrap();
        assert_eq!(engine.resume_parked_runs(), 1);
        let run = finished(&engine, &id).await;
        assert_eq!(run.status, RunStatus::Succeeded, "{}", dump(&run));
        assert_eq!(run.outputs["decision"], json!("approved"));
        assert!(run.parked.is_none());
        assert_eq!(engine.reviews().list("demo").len(), 1, "no new round was opened");
    });
}

#[test]
fn a_resumed_run_waits_again_and_loops_on_a_request_for_changes() {
    let root = Root::new("resume-wait");
    let rt = runtime();
    let id = rt.block_on(async {
        let engine = engine(&root);
        let id = start(&engine, "review-loop", Some("always"));
        until("the run to park", || engine.get_run(&id).ok().filter(|r| r.parked.is_some())).await;
        until("the checkpoint on disk", || parked_on_disk(&root, &id).then_some(())).await;
        id
    });
    drop(rt);

    let rt = runtime();
    rt.block_on(async {
        let engine = engine(&root);
        assert_eq!(engine.resume_parked_runs(), 1);
        let r1 = until("the review", || engine.reviews().list("demo").into_iter().find(|r| r.round == 1)).await;
        // The resumed step waits (and parks) again; changes loop into the coder with the exempt budget.
        until("the run to park again", || engine.get_run(&id).ok().filter(|r| r.parked.is_some())).await;
        engine.decide_review("demo", &r1.id, Decision::RequestChanges, Some("again".into()), "alice", "web").unwrap();
        let r2 = until("round 2", || engine.reviews().list("demo").into_iter().find(|r| r.round == 2 && r.status == ReviewStatus::Open)).await;
        engine.decide_review("demo", &r2.id, Decision::Approve, None, "alice", "web").unwrap();
        let run = finished(&engine, &id).await;
        assert_eq!(run.status, RunStatus::Succeeded, "{}", dump(&run));
        assert_eq!(run.outputs["rounds"], json!(2));
    });
}

#[test]
fn a_parent_re_attaches_to_its_parked_child() {
    let root = Root::new("subrun");
    let rt = runtime();
    let (id, child) = rt.block_on(async {
        let engine = engine(&root);
        let id = start(&engine, "outer", None);
        let run = until("the parent to park", || engine.get_run(&id).ok().filter(|r| r.parked.is_some())).await;
        let child = run.executions.values().find(|e| e.node_id == "inner").and_then(|e| e.subrun.clone()).expect("the child");
        assert!(child.parked, "the parent mirrors its child's state");
        until("both checkpoints on disk", || (parked_on_disk(&root, &id) && parked_on_disk(&root, &child.run_id)).then_some(())).await;
        (id, child.run_id)
    });
    drop(rt);

    let rt = runtime();
    rt.block_on(async {
        let engine = engine(&root);
        assert_eq!(engine.resume_parked_runs(), 2, "the parent and its child");
        let r = until("the review", || engine.reviews().list("demo").into_iter().find(|r| r.status == ReviewStatus::Open)).await;
        assert_eq!((r.run_id.as_str(), r.root_run.as_str()), (child.as_str(), id.as_str()));
        engine.decide_review("demo", &r.id, Decision::Approve, None, "alice", "web").unwrap();
        let run = finished(&engine, &id).await;
        assert_eq!(run.status, RunStatus::Succeeded, "{}", dump(&run));
        assert_eq!(run.outputs["decision"], json!("approved"));
        assert_eq!(engine.child_runs(&id).len(), 1, "no second child was started");
        assert_eq!(engine.get_run(&child).unwrap().status, RunStatus::Succeeded);
    });
}

#[test]
fn a_run_with_other_work_in_flight_does_not_park_and_fails_on_restart() {
    let root = Root::new("busy");
    let rt = runtime();
    let (id, rid) = rt.block_on(async {
        let engine = engine(&root);
        let id = start(&engine, "busy", None);
        let r = until("the review", || engine.reviews().list("demo").into_iter().find(|r| r.status == ReviewStatus::Open && r.question.is_some())).await;
        tokio::time::sleep(Duration::from_millis(500)).await;
        let run = engine.get_run(&id).unwrap();
        let slow = run.executions.values().find(|e| e.node_id == "slow").expect("slow runs");
        assert_eq!(slow.status, forge_engine::ExecStatus::Running);
        assert!(run.parked.is_none(), "a task is still running: {}", dump(&run));
        (id, r.id)
    });
    drop(rt);

    let rt = runtime();
    rt.block_on(async {
        let engine = engine(&root);
        let run = engine.get_run(&id).unwrap();
        assert_eq!(run.status, RunStatus::Failed);
        assert!(run.error.as_deref().unwrap_or_default().contains("interrupted"));
        assert_eq!(engine.resume_parked_runs(), 0);
        // Its review was cancelled at load ("run interrupted").
        assert_eq!(engine.reviews().get("demo", &rid).unwrap().status, ReviewStatus::Cancelled);
    });
    // End the old run's task before the folder is removed.
    std::fs::write(workspace(&root).join("stop.flag"), "").unwrap();
    std::thread::sleep(Duration::from_secs(1));
}

// -- usage limits (docs/design/usage-limits.md section 6.4) ---------------------------------

const USAGE: &str = r#"
name: usage
nodes:
  work:
    agent: { prompt: "task-park" }
output_values:
  result: work.result
"#;

/// Agent sessions under one Claude account: while `limited`, every session hits the usage limit.
#[derive(Default)]
struct Account {
    limited: AtomicBool,
    calls: Mutex<Vec<AgentRequest>>,
}

impl AgentRuntime for Account {
    fn name(&self) -> &'static str {
        "fake-account"
    }
    fn describe(&self) -> String {
        "fake-account".into()
    }
    fn run<'a>(&'a self, req: AgentRequest, _io: AgentIo) -> BoxFuture<'a, Result<AgentResult, AgentError>> {
        Box::pin(async move {
            self.calls.lock().unwrap().push(req.clone());
            let sid = req.resume.clone().unwrap_or_else(|| "s1".into());
            if self.limited.load(Ordering::SeqCst) {
                let limit = UsageLimit { scope: LimitScope::FiveHour, resets_at: Some(chrono::Utc::now() + chrono::Duration::hours(1)), tz: None, message: "You've hit your 5-hour limit".into() };
                let partial = AgentResult { session_id: Some(sid), subtype: "success".into(), cost_usd: 0.4, cumulative_cost_usd: 0.4, ..Default::default() };
                return Err(AgentError::UsageLimit { limit, partial: Some(Box::new(partial)) });
            }
            Ok(AgentResult { session_id: Some(sid), subtype: "success".into(), result: Some("done".into()), cost_usd: 0.1, cumulative_cost_usd: req.prior_cost_usd + 0.1, ..Default::default() })
        })
    }
}

fn account(engine: &Engine, limited: bool) -> Arc<Account> {
    let a = Arc::new(Account::default());
    a.limited.store(limited, Ordering::SeqCst);
    engine.register_runtime("claude-code", a.clone());
    a
}

#[test]
fn a_node_waiting_after_its_limited_attempt_resumes_that_session_after_a_restart() {
    let root = Root::new("usage-after");
    let rt = runtime();
    let id = rt.block_on(async {
        let engine = engine(&root);
        account(&engine, true);
        let id = start(&engine, "usage", None);
        let run = until("the run to park", || engine.get_run(&id).ok().filter(|r| r.parked.is_some())).await;
        assert!(run.summary().parked, "the deploy guard doesn't count it");
        assert_eq!(run.executions["work#1"].usage_wait.as_ref().unwrap().session_id.as_deref(), Some("s1"));
        until("the checkpoint on disk", || parked_on_disk(&root, &id).then_some(())).await;
        id
    });
    drop(rt);

    let rt = runtime();
    rt.block_on(async {
        let engine = engine(&root);
        let acct = account(&engine, false);
        assert!(engine.usage_hold().blocks_new_work(), "the hold survives the restart");
        let run = engine.get_run(&id).unwrap();
        assert_eq!(run.status, RunStatus::Running);
        assert_eq!(run.executions["work#1"].agent.as_ref().unwrap().pid, None);
        assert_eq!(engine.resume_parked_runs(), 1);
        // Still held: the node waits again (and keeps its session).
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(acct.calls.lock().unwrap().is_empty());
        engine.usage_hold().resume_now("alice");
        let run = finished(&engine, &id).await;
        assert_eq!(run.status, RunStatus::Succeeded, "{}", dump(&run));
        let calls = acct.calls.lock().unwrap().clone();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].resume.as_deref(), Some("s1"));
        assert!((calls[0].prior_cost_usd - 0.4).abs() < 1e-9);
        assert!(calls[0].prompt.starts_with("[forge] A Claude usage limit paused this session"), "{}", calls[0].prompt);
        assert!(engine.usage_hold().view().hold.is_none());
    });
}

#[test]
fn a_node_waiting_before_its_lease_re_runs_from_its_inputs_after_a_restart() {
    let root = Root::new("usage-before");
    let rt = runtime();
    let id = rt.block_on(async {
        let engine = engine(&root);
        account(&engine, false);
        engine.usage_hold().hold_until(chrono::Utc::now() + chrono::Duration::hours(1), Some("maintenance".into()), "alice").unwrap();
        let id = start(&engine, "usage", None);
        let run = until("the run to park", || engine.get_run(&id).ok().filter(|r| r.parked.is_some())).await;
        assert!(run.summary().parked && run.summary().usage_held);
        assert!(run.executions["work#1"].usage_wait.as_ref().unwrap().session_id.is_none());
        until("the checkpoint on disk", || parked_on_disk(&root, &id).then_some(())).await;
        id
    });
    drop(rt);

    let rt = runtime();
    rt.block_on(async {
        let engine = engine(&root);
        let acct = account(&engine, false);
        assert_eq!(engine.resume_parked_runs(), 1);
        engine.usage_hold().resume_now("alice");
        let run = finished(&engine, &id).await;
        assert_eq!(run.status, RunStatus::Succeeded, "{}", dump(&run));
        let calls = acct.calls.lock().unwrap().clone();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].prompt, "task-park");
        assert!(calls[0].resume.is_none());
    });
}
