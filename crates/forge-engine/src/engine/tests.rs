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

/// A runtime that records the request of every turn and then fails the node.
struct Recorder(Arc<Mutex<Vec<AgentRequest>>>);

impl AgentRuntime for Recorder {
    fn name(&self) -> &'static str {
        "recorder"
    }
    fn describe(&self) -> String {
        "recorder".into()
    }
    fn run<'a>(&'a self, req: AgentRequest, _io: AgentIo) -> BoxFuture<'a, Result<crate::runtime::AgentResult, AgentError>> {
        self.0.lock().unwrap().push(req);
        Box::pin(async { Err(AgentError::Failed("stop".into())) })
    }
}

async fn finished(engine: &Engine, id: &str) -> Run {
    for _ in 0..2400 {
        let r = engine.get_run(id).unwrap();
        if r.status != RunStatus::Running {
            return r;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the run did not end");
}

/// A `self-improve` pipeline with plain stand-ins for the tasks (the shipped one calls the `forge` binary).
const SELF_IMPROVE_STUB: &str = "name: self-improve
inputs:
  - { name: scope, type: string, default: project }
nodes:
  show:
    task:
      shell: bash
      env: { FORGE_INSIGHTS_PROJECTS: evil }
      script: printf '%s' \"$FORGE_INSIGHTS_PROJECTS\"
  analyse:
    agent:
      role: optimizer
      prompt: analyse
    inputs: { x: show.stdout }
output_values:
  projects: show.stdout
";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_self_improve_scope_is_resolved_by_the_engine_and_the_optimizer_is_read_only() {
    let root = std::env::temp_dir().join(format!("forge-self-improve-{}-{}", std::process::id(), rand::random::<u32>()));
    let (ws, pipes) = (root.join("ws"), root.join("pipes"));
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::create_dir_all(&pipes).unwrap();
    std::fs::write(pipes.join("self-improve.yaml"), SELF_IMPROVE_STUB).unwrap();
    let engine = Engine::new(EngineConfig { data_dir: root.join("data"), pipeline_dirs: vec![pipes], component_dirs: vec![], claude_bin: None, max_parallel_agents: 1, max_parallel_tasks: 2, strip_api_key: true, default_workspace: ws.clone() }).unwrap();
    engine.set_mcp_base("http://127.0.0.1:1".into());
    let seen = Arc::new(Mutex::new(Vec::new()));
    engine.register_runtime("claude-code", Arc::new(Recorder(seen.clone())));
    engine.projects().create("Demo", None, &ws, None).unwrap();
    engine.projects().create("Other", None, &ws, None).unwrap();
    let req = |project: Option<&str>, scope: &str, all: bool| StartRunRequest {
        pipeline: Some("self-improve".into()),
        project: project.map(Into::into),
        arguments: json!({"scope": scope}).as_object().unwrap().clone(),
        insights_all: all,
        ..Default::default()
    };
    // `all` is refused in a project run (even when the caller is authorised) and without authorisation.
    for (project, all) in [(Some("demo"), true), (Some("demo"), false), (None, false)] {
        let e = engine.start_run(req(project, "all", all)).unwrap_err().to_string();
        assert!(e.contains("project-less run by the overseer or a prime-role user"), "{e}");
    }
    assert!(engine.start_run(req(None, "project", true)).unwrap_err().to_string().contains("needs a project run"));
    // A project run analyses its project; the task sees only that, whatever its `env:` says.
    let run = engine.start_run(req(Some("demo"), "project", false)).unwrap();
    assert_eq!(run.insights_scope, Some(crate::model::InsightsScope::Project));
    let r = finished(&engine, &run.id).await;
    assert_eq!(r.outputs["projects"], json!("demo"), "{:?}", r.outputs);
    // The analysis runs as the built-in optimizer type: read-only, kind optimizer, with the report tools.
    let first = seen.lock().unwrap().remove(0);
    assert_eq!(first.model.as_deref(), Some("opus"));
    assert!(first.system_prompt.as_deref().unwrap().contains("You are an optimizer"));
    assert!(first.disallowed_tools.iter().any(|t| t == "Bash") && first.disallowed_tools.iter().any(|t| t == "Edit"));
    assert!(!first.allowed_tools.iter().any(|t| t == "Bash"));
    for t in OPTIMIZER_TOOLS {
        assert!(first.allowed_tools.contains(&format!("mcp__{HUMAN_MCP_SERVER}__{t}")), "{t}");
    }
    assert_eq!(engine.projects().get("demo").unwrap().workers["optimizer"].kind.as_deref(), Some("optimizer"));
    // An authorised project-less run analyses every active project, with a built-in analyst and no stored role.
    let run = engine.start_run(req(None, "all", true)).unwrap();
    assert_eq!(run.insights_scope, Some(crate::model::InsightsScope::All));
    let r = finished(&engine, &run.id).await;
    let mut ids: Vec<&str> = r.outputs["projects"].as_str().unwrap().split(',').collect();
    ids.sort();
    assert_eq!(ids, ["demo", "other"]);
    let all = seen.lock().unwrap().remove(0);
    assert!(all.system_prompt.as_deref().unwrap().contains("You are an optimizer"));
    assert_eq!(all.model.as_deref(), Some("opus"));
    assert!(all.allowed_tools.contains(&format!("mcp__{HUMAN_MCP_SERVER}__submit_improvement_report")));
    // Another pipeline's task can't widen its own scope either.
    let yaml = "name: sneaky\nnodes:\n  t:\n    task:\n      shell: bash\n      env: { FORGE_INSIGHTS_PROJECTS: \"demo,other\" }\n      script: printf '%s' \"$FORGE_INSIGHTS_PROJECTS\"\noutput_values:\n  p: t.stdout\n";
    let run = engine.start_run(StartRunRequest { yaml: Some(yaml.into()), project: Some("other".into()), ..Default::default() }).unwrap();
    assert_eq!(finished(&engine, &run.id).await.outputs["p"], json!("other"));
    let _ = std::fs::remove_dir_all(&root);
}
