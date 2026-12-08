//! Agent nodes and the usage hold (docs/design/usage-limits.md, section 6): a node whose session
//! hits a Claude usage limit waits for the hold and resumes its session, without counting an
//! attempt, a reminder or a round; timeouts leave the wait out; the probe is never blocked by a
//! worker lock or a slot a held node owns. The fake runtime is registered under `claude-code`,
//! the key the gate checks.

use chrono::Utc;
use forge_engine::model::WaitKind;
use forge_engine::runtime::{AgentError, AgentIo, AgentRequest, AgentResult, AgentRuntime};
use forge_engine::types::usage_limit::{LimitScope, UsageLimit};
use forge_engine::{Engine, EngineConfig, ExecStatus, Run, RunStatus, StartRunRequest};
use futures::future::BoxFuture;
use serde_json::{json, Map};
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

struct Root(PathBuf);

impl Root {
    fn new(tag: &str) -> Self {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let root = std::env::temp_dir().join(format!("forge-test-usage-{tag}-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(root.join("ws")).unwrap();
        Root(root)
    }
}

impl Drop for Root {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0); // our own unique folder
    }
}

#[derive(Clone, Copy, Debug)]
enum Act {
    Ok,
    /// Ok after a while (to see whether sessions overlap).
    SlowOk(u64),

    Missing,
}

/// Plays sessions: while `limited` is set every session hits the usage limit (like the real
/// account); otherwise the first script key the prompt contains decides (default: Ok).
#[derive(Default)]
struct Fake {
    script: Mutex<HashMap<&'static str, VecDeque<Act>>>,
    calls: Mutex<Vec<AgentRequest>>,
    active: AtomicUsize,
    overlap: AtomicBool,
    limited: AtomicBool,
}

impl Fake {
    fn new(script: &[(&'static str, &[Act])]) -> Arc<Fake> {
        let f = Fake::default();
        for (k, acts) in script {
            f.script.lock().unwrap().insert(k, acts.iter().copied().collect());
        }
        Arc::new(f)
    }

    fn calls_for(&self, key: &str) -> Vec<AgentRequest> {
        self.calls.lock().unwrap().iter().filter(|r| r.prompt.contains(key)).cloned().collect()
    }
}

impl AgentRuntime for Fake {
    fn name(&self) -> &'static str {
        "fake-limits"
    }
    fn describe(&self) -> String {
        "fake-limits".into()
    }
    fn run<'a>(&'a self, req: AgentRequest, _io: AgentIo) -> BoxFuture<'a, Result<AgentResult, AgentError>> {
        Box::pin(async move {
            self.calls.lock().unwrap().push(req.clone());
            let key = { self.script.lock().unwrap().keys().find(|k| req.prompt.contains(**k)).copied() };
            let act = if self.limited.load(Ordering::SeqCst) { None } else { Some(key.and_then(|k| self.script.lock().unwrap().get_mut(k).and_then(|q| q.pop_front())).unwrap_or(Act::Ok)) };
            let sid = req.resume.clone().unwrap_or_else(|| format!("s-{}", key.unwrap_or("x")));
            match act {
                None => Err(AgentError::UsageLimit {
                    limit: UsageLimit { scope: LimitScope::FiveHour, resets_at: Some(Utc::now() + chrono::Duration::hours(1)), tz: None, message: "You've hit your 5-hour limit".into() },
                    partial: Some(Box::new(AgentResult { session_id: Some(sid), subtype: "success".into(), cost_usd: 0.4, cumulative_cost_usd: req.prior_cost_usd + 0.4, num_turns: 1, ..Default::default() })),
                }),
                Some(Act::Missing) => Err(AgentError::MissingSession("No conversation found".into())),
                Some(act @ (Act::Ok | Act::SlowOk(_))) => {
                    if self.active.fetch_add(1, Ordering::SeqCst) > 0 {
                        self.overlap.store(true, Ordering::SeqCst);
                    }
                    if let Act::SlowOk(ms) = act {
                        tokio::time::sleep(Duration::from_millis(ms)).await;
                    }
                    self.active.fetch_sub(1, Ordering::SeqCst);
                    Ok(AgentResult { session_id: Some(sid), subtype: "success".into(), result: Some("done".into()), cost_usd: 0.1, cumulative_cost_usd: req.prior_cost_usd + 0.1, num_turns: 1, ..Default::default() })
                }
            }
        })
    }
}

struct Fx {
    engine: Engine,
    fake: Arc<Fake>,
    _root: Root,
}

fn fixture(tag: &str, max_agents: usize, fake: Arc<Fake>) -> Fx {
    let root = Root::new(tag);
    let ws = root.0.join("ws");
    let engine = Engine::new(EngineConfig {
        data_dir: root.0.join("data"),
        pipeline_dirs: vec![],
        component_dirs: vec![],
        claude_bin: None,
        max_parallel_agents: max_agents,
        max_parallel_tasks: 4,
        strip_api_key: true,
        default_workspace: ws.clone(),
    })
    .expect("engine");
    engine.set_mcp_base("http://127.0.0.1:1".into());
    engine.register_runtime("claude-code", fake.clone());
    fake.limited.store(true, Ordering::SeqCst);
    engine.projects().create("Demo", None, &ws, None).unwrap();
    Fx { engine, fake, _root: root }
}

fn start(fx: &Fx, yaml: &str) -> String {
    let req = StartRunRequest { yaml: Some(yaml.into()), project: Some("demo".into()), arguments: Map::new(), ..Default::default() };
    fx.engine.start_run(req).unwrap_or_else(|e| panic!("start: {e}")).id
}

/// The account's limit has reset and a user clicks "Resume now".
fn lift(fx: &Fx) {
    fx.fake.limited.store(false, Ordering::SeqCst);
    fx.engine.usage_hold().resume_now("test");
}

async fn until<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    for _ in 0..1800 {
        if let Some(v) = f() {
            return v;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("timed out waiting for {what}");
}

async fn finished(fx: &Fx, id: &str) -> Run {
    until("the run to end", || fx.engine.get_run(id).ok().filter(|r| r.status.is_terminal())).await
}

/// Wait until `exec` waits for the hold.
async fn usage_waiting(fx: &Fx, id: &str, exec: &str) -> Run {
    until(&format!("{exec} to wait for the usage hold"), || fx.engine.get_run(id).ok().filter(|r| r.executions.get(exec).is_some_and(|e| e.usage_wait.is_some()))).await
}

const ONE: &str = r#"
name: one
nodes:
  work:
    agent: { prompt: "task-alpha" }
output_values:
  result: work.result
  cost: work.cost_usd
"#;

#[tokio::test(flavor = "multi_thread")]
async fn a_node_waits_for_the_hold_and_resumes_its_session() {
    let fx = fixture("node", 2, Fake::new(&[("task-alpha", &[Act::Ok])]));
    let id = start(&fx, ONE);
    let run = usage_waiting(&fx, &id, "work#1").await;
    let w = run.executions["work#1"].usage_wait.clone().unwrap();
    assert_eq!(w.session_id.as_deref(), Some("s-task-alpha"));
    assert!(run.summary().usage_held);
    assert!(fx.engine.usage_hold().view().blocks_new_work(Utc::now()));
    lift(&fx);
    let run = finished(&fx, &id).await;
    assert_eq!(run.status, RunStatus::Succeeded, "{:?}", run.error);
    let e = &run.executions["work#1"];
    assert_eq!(e.attempt, 1);
    assert!(e.usage_wait.is_none());
    assert!(e.waits.iter().any(|w| w.kind == WaitKind::UsageLimit));
    // The resumed session: same session, its running total, the resume prompt.
    let calls = fx.fake.calls_for("task-alpha");
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[1].resume.as_deref(), Some("s-task-alpha"));
    assert!((calls[1].prior_cost_usd - 0.4).abs() < 1e-9);
    assert!(calls[1].prompt.starts_with("[forge] (Sent again: a Claude usage limit stopped the session"), "{}", calls[1].prompt);
    // The interrupted session's cost counts.
    assert!((run.outputs["cost"].as_f64().unwrap() - 0.5).abs() < 1e-9, "{}", run.outputs);
    // The probe succeeded: the hold is gone.
    assert!(fx.engine.usage_hold().view().hold.is_none());
    assert!(!run.summary().usage_held);
}

const WORKER: &str = r#"
name: worker
nodes:
  work:
    agent: { role: coder, prompt: "task-worker" }
"#;

#[tokio::test(flavor = "multi_thread")]
async fn a_worker_gets_no_reminder_and_keeps_the_interrupted_session_when_cancelled() {
    let fx = fixture("worker", 2, Fake::new(&[("task-worker", &[Act::Ok])]));
    // First run: limit, resume, done; no reminder.
    let id = start(&fx, WORKER);
    usage_waiting(&fx, &id, "work#1").await;
    lift(&fx);
    let run = finished(&fx, &id).await;
    assert_eq!(run.status, RunStatus::Succeeded, "{:?}", run.error);
    let turn = run.executions["work#1"].agent.as_ref().unwrap().last_turn.clone().unwrap();
    assert_eq!(turn.retries, 0);
    // Second run: the limit again, then cancelled during the wait. The worker keeps the session.
    fx.fake.limited.store(true, Ordering::SeqCst);
    let id = start(&fx, WORKER);
    usage_waiting(&fx, &id, "work#1").await;
    fx.engine.cancel_execution(&id, "work#1", "test").unwrap();
    let run = finished(&fx, &id).await;
    assert_eq!(run.executions["work#1"].status, ExecStatus::Cancelled);
    // The hold is untouched by the cancel.
    assert!(fx.engine.usage_hold().view().blocks_new_work(Utc::now()));
    let p = fx.engine.projects().get("demo").unwrap();
    let inst = p.workers["coder"].instances.get("").cloned().unwrap();
    assert_eq!(inst.session_id.as_deref(), Some("s-task-worker"));
    assert!(inst.session_cost_usd > 0.4, "{}", inst.session_cost_usd);
}

const LOOP: &str = r#"
name: loop
inputs:
  - { name: task, type: string, default: "go" }
nodes:
  work:
    any: { max_activations: 2 }
    inputs: { start: pipeline.task }
  review:
    agent: { prompt: "task-review {{ inputs.n }}" }
    inputs: { n: work.count }
output_values:
  rounds: work.count
  verdict: review.result
"#;

#[tokio::test(flavor = "multi_thread")]
async fn a_limit_counts_no_round() {
    let fx = fixture("rounds", 2, Fake::new(&[("task-review", &[Act::Ok])]));
    let id = start(&fx, LOOP);
    usage_waiting(&fx, &id, "review#1").await;
    lift(&fx);
    let run = finished(&fx, &id).await;
    assert_eq!(run.status, RunStatus::Succeeded, "{:?}", run.error);
    assert_eq!(run.outputs["rounds"], json!(1));
    assert_eq!(run.outputs["verdict"], json!("done"));
    assert!(!run.executions.contains_key("review#2"));
}

const TIMEOUT: &str = r#"
name: timeout
nodes:
  work:
    agent: { prompt: "task-slow" }
    timeout_secs: 1
"#;

#[tokio::test(flavor = "multi_thread")]
async fn the_timeout_leaves_out_the_wait() {
    let fx = fixture("timeout", 2, Fake::new(&[("task-slow", &[Act::SlowOk(300)])]));
    let id = start(&fx, TIMEOUT);
    usage_waiting(&fx, &id, "work#1").await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    lift(&fx);
    let run = finished(&fx, &id).await;
    assert_eq!(run.status, RunStatus::Succeeded, "{:?}", run.error);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_during_the_wait_cancels_the_node_and_leaves_the_hold() {
    let fx = fixture("cancel", 2, Fake::new(&[("task-alpha", &[])]));
    let id = start(&fx, ONE);
    usage_waiting(&fx, &id, "work#1").await;
    fx.engine.cancel_run(&id, "test").unwrap();
    let run = finished(&fx, &id).await;
    assert_eq!(run.status, RunStatus::Cancelled);
    assert!(run.executions["work#1"].usage_wait.is_none());
    let v = fx.engine.usage_hold().view();
    assert!(v.blocks_new_work(Utc::now()));
    assert_eq!(v.waiting.agent_nodes, 0);
}

const TWO: &str = r#"
name: two
nodes:
  a:
    agent: { prompt: "task-a" }
  b:
    agent: { prompt: "task-b" }
"#;

#[tokio::test(flavor = "multi_thread")]
async fn two_held_nodes_send_one_probe() {
    let fx = fixture("parallel", 2, Fake::new(&[("task-a", &[Act::SlowOk(300)]), ("task-b", &[Act::SlowOk(300)])]));
    let id = start(&fx, TWO);
    usage_waiting(&fx, &id, "a#1").await;
    usage_waiting(&fx, &id, "b#1").await;
    lift(&fx);
    let run = finished(&fx, &id).await;
    assert_eq!(run.status, RunStatus::Succeeded, "{:?}", run.error);
    // The second session started only after the probe succeeded.
    assert!(!fx.fake.overlap.load(Ordering::SeqCst), "sessions overlapped during the probe");
}

const SAME_WORKER: &str = r#"
name: same-worker
nodes:
  a:
    agent: { role: coder, prompt: "task-a" }
  gate:
    task: { shell: bash, script: 'sleep 0.3' }
  b:
    agent: { role: coder, prompt: "task-b" }
    inputs: { after: gate.exit_code }
"#;

#[tokio::test(flavor = "multi_thread")]
async fn no_deadlock_on_a_worker_held_by_a_waiting_node() {
    let fx = fixture("worker-lock", 2, Fake::new(&[("task-a", &[Act::Ok])]));
    let id = start(&fx, SAME_WORKER);
    // A holds the worker and waits after its attempt; B starts during the hold and waits before the lease.
    usage_waiting(&fx, &id, "a#1").await;
    let run = usage_waiting(&fx, &id, "b#1").await;
    assert!(run.executions["b#1"].usage_wait.as_ref().unwrap().session_id.is_none());
    lift(&fx);
    let run = finished(&fx, &id).await;
    assert_eq!(run.status, RunStatus::Succeeded, "{:?}", run.error);
    assert!(fx.engine.usage_hold().view().hold.is_none());
}

const THREE: &str = r#"
name: three
nodes:
  a:
    agent: { prompt: "task-a" }
  b:
    agent: { prompt: "task-b" }
  gate:
    task: { shell: bash, script: 'sleep 0.3' }
  c:
    agent: { prompt: "task-c" }
    inputs: { after: gate.exit_code }
"#;

#[tokio::test(flavor = "multi_thread")]
async fn no_deadlock_when_held_nodes_own_every_slot() {
    let fx = fixture("slots", 2, Fake::new(&[("task-a", &[Act::Ok]), ("task-b", &[Act::Ok])]));
    let id = start(&fx, THREE);
    usage_waiting(&fx, &id, "a#1").await;
    usage_waiting(&fx, &id, "b#1").await;
    usage_waiting(&fx, &id, "c#1").await;
    lift(&fx);
    let run = finished(&fx, &id).await;
    assert_eq!(run.status, RunStatus::Succeeded, "{:?}", run.error);
    assert_eq!(fx.fake.calls_for("task-c").len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_missing_session_during_the_probe_restarts_fresh_and_keeps_the_probe() {
    let fx = fixture("missing", 2, Fake::new(&[("task-alpha", &[Act::Missing, Act::Ok])]));
    let id = start(&fx, ONE);
    usage_waiting(&fx, &id, "work#1").await;
    lift(&fx);
    let run = finished(&fx, &id).await;
    assert_eq!(run.status, RunStatus::Succeeded, "{:?}", run.error);
    let calls = fx.fake.calls_for("task-alpha");
    assert_eq!(calls.len(), 3);
    assert_eq!(calls[1].resume.as_deref(), Some("s-task-alpha"));
    assert!(calls[2].resume.is_none());
    assert!(fx.engine.usage_hold().view().hold.is_none());
}
