//! Tests of the engine facade and of driving runs.

use super::*;
use std::time::Duration;

#[test]
fn node_system_prompt_is_appended_to_the_template_role() {
    use crate::projects::{Project, Worker};
    let p: Project = serde_json::from_value(json!({"id": "demo", "name": "demo", "workspace": "/w", "created_at": "2026-01-01T00:00:00Z"})).unwrap();
    // A worker created lazily from the `coder` type has an empty own role.
    let w = Worker::blank("coder");
    let mut w = w;
    w.worker_type = Some("coder".into());
    let role = crate::worker_types::resolve(&w, &p).role;
    let composed = worker_system_prompt(&role, Some("node text".into()));
    assert!(composed.starts_with("You are a coder") && composed.ends_with("\n\nnode text"), "{composed}");
    assert_eq!(worker_system_prompt("same", Some(" same ".into())), "same");
    assert_eq!(worker_system_prompt("r", None), "r");
}

#[tokio::test]
async fn a_lost_task_is_reported_not_forgotten() {
    let mut set: JoinSet<(String, Outcome)> = JoinSet::new();
    let h = set.spawn(async {
        tokio::time::sleep(Duration::from_secs(30)).await;
        ("n".to_string(), Outcome::ok(Value::Null))
    });
    let id = h.id();
    set.abort_all();
    let err = set.join_next_with_id().await.unwrap().unwrap_err();
    assert_eq!(err.id(), id);
    assert!(lost_activation(&err).contains("aborted"), "{}", lost_activation(&err));
}

/// A runtime that panics in the middle of a session.
struct PanickingRuntime;

impl AgentRuntime for PanickingRuntime {
    fn name(&self) -> &'static str {
        "boom"
    }
    fn describe(&self) -> String {
        "boom".into()
    }
    fn run<'a>(&'a self, _req: AgentRequest, _io: AgentIo) -> BoxFuture<'a, Result<crate::runtime::AgentResult, AgentError>> {
        Box::pin(async { panic!("the runtime blew up") })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_panicking_runtime_leaves_the_worker_free_and_the_token_revoked() {
    let root = std::env::temp_dir().join(format!("forge-agent-session-{}-{}", std::process::id(), rand::random::<u32>()));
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
    engine.set_mcp_base("http://127.0.0.1:1".into());
    engine.register_runtime("claude-code", Arc::new(PanickingRuntime));
    engine.projects().create("Demo", None, &ws, None).unwrap();
    let yaml = "name: boom
nodes:
  a:
    agent:
      prompt: hi
      worker: coder
";
    let run = engine.start_run(StartRunRequest { yaml: Some(yaml.into()), project: Some("demo".into()), ..Default::default() }).unwrap();
    let mut finished = false;
    for _ in 0..2400 {
        if engine.get_run(&run.id).unwrap().status != RunStatus::Running {
            finished = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(finished, "the run must end even though the runtime panicked");
    assert!(!engine.projects().is_worker_busy("demo", "coder"), "the worker must be free again");
    assert_eq!(engine.inner.sessions.token_count(), 0, "the execution's token must be revoked");
    let _ = std::fs::remove_dir_all(&root);
}
