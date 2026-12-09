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
    // Every agent session gets the whole per-execution Forge server allowed, and nothing else beyond the role's own tools.
    assert!(first.allowed_tools.iter().any(|t| t == HUMAN_ALLOW_ALL));
    let own = crate::worker_types::worker_type("optimizer").unwrap().allowed_tools;
    for t in &first.allowed_tools {
        assert!(own.contains(&t.as_str()) || t.starts_with(&format!("mcp__{HUMAN_MCP_SERVER}__")), "unexpected allowed tool {t}");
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

/// An advisor that always answers with one model, after `delay`, counting its calls.
struct Fixed {
    model: &'static str,
    delay: Duration,
    calls: Arc<std::sync::atomic::AtomicU32>,
}

impl crate::advisor::ModelAdvisor for Fixed {
    fn name(&self) -> &str {
        "fixed"
    }
    fn advise(&self, _: &crate::advisor::AdviceRequest) -> anyhow::Result<crate::advisor::Advice> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        std::thread::sleep(self.delay);
        Ok(crate::advisor::Advice { difficulty: 3, model: self.model.into(), effort: None, confidence: 0.8, reason: "test".into(), cost_usd: 0.0 })
    }
}

/// An advisor that blocks until `release` is set (bounded by 60 s, only so a hang ends), then answers `opus`.
/// `done` counts the finished calls. No wall-clock assumptions: a test proves "the turn didn't wait" by
/// finishing the turn while the gate is still closed.
struct Gated {
    release: Arc<std::sync::atomic::AtomicBool>,
    done: Arc<std::sync::atomic::AtomicU32>,
}

impl crate::advisor::ModelAdvisor for Gated {
    fn name(&self) -> &str {
        "gated"
    }
    fn advise(&self, _: &crate::advisor::AdviceRequest) -> anyhow::Result<crate::advisor::Advice> {
        let start = std::time::Instant::now();
        while !self.release.load(Ordering::SeqCst) && start.elapsed() < Duration::from_secs(60) {
            std::thread::sleep(Duration::from_millis(5));
        }
        self.done.fetch_add(1, Ordering::SeqCst);
        Ok(crate::advisor::Advice { difficulty: 3, model: "opus".into(), effort: None, confidence: 0.8, reason: "test".into(), cost_usd: 0.0 })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auto_models_ask_the_advisor_pinned_ones_never_and_shadow_mode_never_waits() {
    use crate::types::models::SelectionMode;
    let root = std::env::temp_dir().join(format!("forge-advisor-engine-{}-{}", std::process::id(), rand::random::<u32>()));
    let ws = root.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let engine = Engine::new(EngineConfig { data_dir: root.join("data"), pipeline_dirs: vec![], component_dirs: vec![], claude_bin: None, max_parallel_agents: 1, max_parallel_tasks: 2, strip_api_key: true, default_workspace: ws.clone() }).unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    engine.register_runtime("claude-code", Arc::new(Recorder(seen.clone())));
    engine.projects().create("Demo", None, &ws, None).unwrap();
    let calls = Arc::new(std::sync::atomic::AtomicU32::new(0));
    engine.set_advisor(Arc::new(Fixed { model: "opus", delay: Duration::ZERO, calls: calls.clone() }), None);
    let mode = |m: SelectionMode| {
        engine.projects().update("demo", |p| p.models.selection = m).unwrap();
    };
    let worker = |model: &str| {
        engine.projects().define_worker("demo", crate::projects::WorkerDefaults { worker_type: Some("coder".into()), model: Some(model.into()), ..Default::default() }, "coder").unwrap();
    };
    let go = |yaml: &str| engine.start_run(StartRunRequest { yaml: Some(yaml.into()), project: Some("demo".into()), ..Default::default() }).unwrap();
    let worker_yaml = "name: w\nnodes:\n  a: { agent: { prompt: hi, role: coder } }\n";
    let node_yaml = "name: n\nnodes:\n  a: { agent: { prompt: hi, model: auto } }\n";
    let model_of_run = |seen: &Arc<Mutex<Vec<AgentRequest>>>| seen.lock().unwrap().remove(0).model;

    // `off` (the default): auto is the middle allowed model and the advisor isn't asked.
    worker("auto");
    let r = finished(&engine, &go(worker_yaml).id).await;
    assert_eq!(model_of_run(&seen).as_deref(), Some("sonnet"));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert!(r.executions["a#1"].agent.as_ref().unwrap().advice_id.is_none());

    // `auto`: the advice is applied, linked to the execution, recorded in the log.
    mode(SelectionMode::Auto);
    let r = finished(&engine, &go(worker_yaml).id).await;
    assert_eq!(model_of_run(&seen).as_deref(), Some("opus"));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let info = r.executions["a#1"].agent.clone().unwrap();
    assert_eq!((info.model_source, info.advice_id.is_some()), (Some(crate::types::models::ModelSource::Advisor), true));
    let logged = std::fs::read_to_string(root.join("data/projects/demo/model_decisions.jsonl")).unwrap();
    assert!(logged.contains(info.advice_id.as_deref().unwrap()) && logged.contains("\"mode\":\"auto\""), "{logged}");
    // the pipeline node with `model: auto` and no role asks too
    finished(&engine, &go(node_yaml).id).await;
    assert_eq!(model_of_run(&seen).as_deref(), Some("opus"));
    assert_eq!(calls.load(Ordering::SeqCst), 2);

    // a pinned model is never changed and never asked about
    worker("sonnet");
    finished(&engine, &go(worker_yaml).id).await;
    assert_eq!(model_of_run(&seen).as_deref(), Some("sonnet"));
    worker("haiku");
    finished(&engine, &go(worker_yaml).id).await;
    assert_eq!(model_of_run(&seen).as_deref(), Some("haiku"));
    assert_eq!(calls.load(Ordering::SeqCst), 2, "pinned models don't ask");

    // the floor of the type: never below it
    engine.set_advisor(Arc::new(Fixed { model: "haiku", delay: Duration::ZERO, calls: calls.clone() }), None);
    engine.projects().apply_patch("demo", crate::projects::ProjectPatch { models: Some(json!({"type_defaults": {"coder": {"min": "sonnet"}}})), ..Default::default() }, None).unwrap();
    worker("auto");
    finished(&engine, &go(worker_yaml).id).await;
    assert_eq!(model_of_run(&seen).as_deref(), Some("sonnet"));

    // a slow advisor in `auto` mode times out: the `off` model, and the turn still runs while the advisor
    // is still blocked (the gate stays closed until the turn is over)
    let release = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let done = Arc::new(std::sync::atomic::AtomicU32::new(0));
    engine.set_advisor(Arc::new(Gated { release: release.clone(), done: done.clone() }), Some(Duration::from_millis(100)));
    finished(&engine, &go(worker_yaml).id).await;
    assert_eq!(model_of_run(&seen).as_deref(), Some("sonnet"));
    assert_eq!(done.load(Ordering::SeqCst), 0, "the turn waited for the slow advisor");
    release.store(true, Ordering::SeqCst);

    // shadow mode: the same kind of slow advisor, the turn starts at once with the `off` model; the decision arrives later
    mode(SelectionMode::Advise);
    let release = Arc::new(std::sync::atomic::AtomicBool::new(false));
    // (a fresh counter: the first advisor's thread may still be finishing and would count here)
    let done = Arc::new(std::sync::atomic::AtomicU32::new(0));
    engine.set_advisor(Arc::new(Gated { release: release.clone(), done: done.clone() }), None);
    let run = go(worker_yaml);
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    while seen.lock().unwrap().is_empty() && std::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(model_of_run(&seen).as_deref(), Some("sonnet"));
    assert_eq!(done.load(Ordering::SeqCst), 0, "shadow mode delayed the turn");
    finished(&engine, &run.id).await;
    // Let the late shadow decision land before the folder goes.
    release.store(true, Ordering::SeqCst);
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    while done.load(Ordering::SeqCst) == 0 && std::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_configured_effort_is_checked_against_the_model_the_advisor_picks_and_auto_is_refused_for_fixed_roles() {
    use crate::types::models::SelectionMode;
    let root = std::env::temp_dir().join(format!("forge-advisor-effort-{}-{}", std::process::id(), rand::random::<u32>()));
    let ws = root.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let engine = Engine::new(EngineConfig { data_dir: root.join("data"), pipeline_dirs: vec![], component_dirs: vec![], claude_bin: None, max_parallel_agents: 1, max_parallel_tasks: 2, strip_api_key: true, default_workspace: ws.clone() }).unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    engine.register_runtime("claude-code", Arc::new(Recorder(seen.clone())));
    let projects = engine.projects().clone();
    projects.create("Demo", None, &ws, None).unwrap();
    // `haiku` is in the middle of the allowed list and supports no effort; opus does.
    projects.apply_patch("demo", crate::projects::ProjectPatch { models: Some(json!({"allowed": ["opus", "haiku", "sonnet"]})), ..Default::default() }, None).unwrap();
    projects.define_worker("demo", crate::projects::WorkerDefaults { worker_type: Some("coder".into()), model: Some("auto".into()), effort: Some("high".into()), ..Default::default() }, "coder").unwrap();
    let go = || engine.start_run(StartRunRequest { yaml: Some("name: w\nnodes:\n  a: { agent: { prompt: hi, role: coder } }\n".into()), project: Some("demo".into()), ..Default::default() }).unwrap();
    // off: the middle model haiku can't take the effort: dropped, and said so
    let r = finished(&engine, &go().id).await;
    let req = seen.lock().unwrap().remove(0);
    assert_eq!((req.model.as_deref(), req.effort.as_deref()), (Some("haiku"), None));
    assert!(r.executions["a#1"].agent.as_ref().unwrap().effort_dropped);
    // auto: the advisor picks opus, which supports it: the configured effort is applied again
    projects.update("demo", |p| p.models.selection = SelectionMode::Auto).unwrap();
    engine.set_advisor(Arc::new(Fixed { model: "opus", delay: Duration::ZERO, calls: Arc::new(std::sync::atomic::AtomicU32::new(0)) }), None);
    let r = finished(&engine, &go().id).await;
    let req = seen.lock().unwrap().remove(0);
    assert_eq!((req.model.as_deref(), req.effort.as_deref()), (Some("opus"), Some("high")));
    let info = r.executions["a#1"].agent.clone().unwrap();
    assert_eq!((info.effort.as_deref(), info.effort_dropped), (Some("high"), false));
    // a pick that can't take it drops it again
    engine.set_advisor(Arc::new(Fixed { model: "haiku", delay: Duration::ZERO, calls: Arc::new(std::sync::atomic::AtomicU32::new(0)) }), None);
    let r = finished(&engine, &go().id).await;
    assert_eq!(seen.lock().unwrap().remove(0).effort, None);
    assert!(r.executions["a#1"].agent.as_ref().unwrap().effort_dropped);

    // `auto` is refused where knowledge writing and self-analysis must stay on fixed models
    for ty in ["investigator", "optimizer"] {
        let e = projects.define_worker("demo", crate::projects::WorkerDefaults { worker_type: Some(ty.into()), model: Some("auto".into()), ..Default::default() }, ty).unwrap_err().to_string();
        assert!(e.contains("not allowed for an investigator or an optimizer"), "{ty}: {e}");
        let e = crate::projects::apply_models_patch(&projects.get("demo").unwrap().models, &json!({"type_defaults": {ty: {"model": "auto"}}})).unwrap_err();
        assert!(e.contains("not allowed"), "{ty}: {e}");
    }
    let e = projects.define_worker("demo", crate::projects::WorkerDefaults { role: "r".into(), kind: Some("optimizer".into()), model: Some("auto".into()), ..Default::default() }, "scout").unwrap_err().to_string();
    assert!(e.contains("not allowed"), "{e}");
    assert!(projects.define_worker("demo", crate::projects::WorkerDefaults { worker_type: Some("reviewer".into()), model: Some("auto".into()), ..Default::default() }, "reviewer").is_ok());
    let _ = std::fs::remove_dir_all(&root);
}

/// An engine with one project `demo` whose own pipelines live in the returned folder.
fn subrun_engine(tag: &str) -> (Engine, std::path::PathBuf, std::path::PathBuf) {
    let root = std::env::temp_dir().join(format!("forge-subrun-{tag}-{}-{}", std::process::id(), rand::random::<u32>()));
    let ws = root.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let engine = Engine::new(EngineConfig { data_dir: root.join("data"), pipeline_dirs: vec![], component_dirs: vec![], claude_bin: None, max_parallel_agents: 1, max_parallel_tasks: 2, strip_api_key: true, default_workspace: ws.clone() }).unwrap();
    engine.projects().create("Demo", None, &ws, None).unwrap();
    let pipes = engine.projects().pipelines_dir("demo");
    std::fs::create_dir_all(&pipes).unwrap();
    (engine, root, pipes)
}

fn child_request(engine: &Engine, name: &str, chain: &[&str], arguments: Value) -> StartRunRequest {
    StartRunRequest {
        pipeline: Some(name.into()),
        project: Some("demo".into()),
        arguments: arguments.as_object().cloned().unwrap_or_default(),
        resolved: engine.project_library("demo").pipeline(name).and_then(|d| d.spec),
        parent: Some(RunParent { run_id: "parent-run".into(), exec_id: "n#1".into(), depth: chain.len() as u8, chain: chain.iter().map(|s| s.to_string()).collect() }),
        ..Default::default()
    }
}

#[test]
fn preconditions_apply_to_sub_runs_by_name() {
    let (engine, root, pipes) = subrun_engine("pre");
    // `investigate` needs an investigator role: the snapshot doesn't bypass the check by name.
    let req = child_request(&engine, "investigate", &["outer"], json!({"question": "why?", "worker": "nobody"}));
    assert!(req.resolved.is_some());
    let e = engine.plan_run(&req).err().expect("refused").to_string();
    assert!(e.contains("no investigator role `nobody`"), "{e}");
    // `self-improve` with `scope: all` is never a sub-run, even for an authorised caller without a project.
    std::fs::write(pipes.join("self-improve.yaml"), SELF_IMPROVE_STUB).unwrap();
    let mut req = child_request(&engine, "self-improve", &["outer"], json!({"scope": "all"}));
    (req.project, req.insights_all) = (None, true);
    req.resolved = engine.project_library("demo").pipeline("self-improve").and_then(|d| d.spec);
    let e = engine.plan_run(&req).err().expect("refused").to_string();
    assert!(e.contains("project-less run by the overseer or a prime-role user"), "{e}");
    // A sub-run names its pipeline: inline YAML isn't one.
    let req = StartRunRequest { yaml: Some("name: x\nnodes:\n  a: { task: { command: [echo, hi] } }\n".into()), parent: child_request(&engine, "x", &["outer"], json!({})).parent, project: Some("demo".into()), ..Default::default() };
    assert!(engine.plan_run(&req).err().expect("refused").to_string().contains("by name"));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_pipeline_cycle_created_after_validation_is_refused_at_start() {
    let (engine, root, pipes) = subrun_engine("cycle");
    std::fs::write(pipes.join("a.yaml"), "name: a\nnodes:\n  n: { pipeline: b }\n").unwrap();
    std::fs::write(pipes.join("b.yaml"), "name: b\nnodes:\n  t: { task: { command: [echo, hi] } }\n").unwrap();
    // `a` is valid, and its snapshot of `b` starts as a sub-run.
    let snapshot_a = engine.project_library("demo").pipeline("a").and_then(|d| d.spec).unwrap();
    assert!(engine.plan_run(&child_request(&engine, "b", &["a"], json!({}))).is_ok());
    // Now `b` is changed to reference `a`, after `a`'s run started: `b`'s run would start `a` again.
    std::fs::write(pipes.join("b.yaml"), "name: b\nnodes:\n  n: { pipeline: a }\n").unwrap();
    let mut req = child_request(&engine, "a", &["project/a", "project/b"], json!({}));
    req.resolved = Some(snapshot_a);
    let e = engine.plan_run(&req).err().expect("refused").to_string();
    assert!(e.contains("pipeline cycle: project/a → project/b → project/a"), "{e}");
    // The depth guard: a sub-run nesting deeper than the limit.
    let mut req = child_request(&engine, "b", &["p1", "p2", "p3", "p4", "p5"], json!({}));
    req.resolved = Some(parse_component("name: b\nnodes:\n  t: { task: { command: [echo, hi] } }\n").unwrap());
    let e = engine.plan_run(&req).err().expect("refused").to_string();
    assert!(e.contains("nest deeper than 4 levels: p1 → p2 → p3 → p4 → p5 → project/b"), "{e}");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn the_runtime_cycle_check_compares_canonical_ids_not_spellings() {
    let (engine, root, pipes) = subrun_engine("spelling");
    std::fs::write(pipes.join("x.yaml"), "name: x\nnodes:\n  t: { task: { command: [echo, hi] } }\n").unwrap();
    // The parent ran `project/x`; a child asked for as plain `x` (or `project/x`) is the same pipeline.
    for spelling in ["x", "project/x"] {
        let mut req = child_request(&engine, spelling, &["project/x"], json!({}));
        req.resolved_source = None; // looked up again: the canonical id of what `x` resolves to
        let e = engine.plan_run(&req).err().unwrap_or_else(|| panic!("{spelling}: refused")).to_string();
        assert!(e.contains("pipeline cycle: project/x → project/x"), "{spelling}: {e}");
    }
    // The snapshot's id handed over by the parent wins over the requested spelling.
    let mut req = child_request(&engine, "x", &["project/x"], json!({}));
    req.resolved_source = Some("builtin/x".into());
    assert!(engine.plan_run(&req).is_ok());
    // Chains written before canonical ids hold bare names: matched by base name.
    let e = engine.plan_run(&child_request(&engine, "project/x", &["x"], json!({}))).err().expect("refused").to_string();
    assert!(e.contains("pipeline cycle: x → project/x"), "{e}");
    // A child records the id it got, a top-level run the one it resolved (and the base name).
    let mut req = child_request(&engine, "x", &["project/outer"], json!({}));
    req.resolved_source = Some("project/x".into());
    let plan = engine.plan_run(&req).unwrap();
    assert_eq!((plan.pipeline_name.as_str(), plan.pipeline_source.as_deref()), ("x", Some("project/x")));
    let top = StartRunRequest { pipeline: Some("builtin/x".into()), project: Some("demo".into()), ..Default::default() };
    assert!(engine.plan_run(&top).err().expect("no built-in x").to_string().contains("not found"));
    std::fs::write(pipes.join("wrap.yaml"), "name: wrap\nnodes:\n  n: { pipeline: project/x }\n").unwrap();
    let plan = engine.plan_run(&StartRunRequest { pipeline: Some("project/wrap".into()), project: Some("demo".into()), ..Default::default() }).unwrap();
    assert_eq!((plan.pipeline_name.as_str(), plan.pipeline_source.as_deref()), ("wrap", Some("project/wrap")));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn by_name_checks_see_through_scoped_refs() {
    // `investigate` needs an investigator, also as `builtin/investigate`.
    let e = crate::knowledge::check_run_preconditions("builtin/investigate", false, &Map::new(), None).unwrap_err();
    assert!(e.contains("investigator"), "{e}");
    // `self-improve` is recognised as `builtin/self-improve` and `self-improve@1`.
    let all = json!({"scope": "all"}).as_object().cloned().unwrap();
    for r in ["builtin/self-improve", "self-improve@1"] {
        assert_eq!(crate::insights::scope::resolve_scope(r, false, &all, None, true), Ok(Some(InsightsScope::All)), "{r}");
    }
}

#[test]
fn uses_workers_resolves_scoped_component_refs() {
    let (engine, root, _pipes) = subrun_engine("roles");
    let shared = engine.shared_library();
    let comp = "name: ask\ninputs: [{ name: q }]\nagent: { role: coder, prompt: \"{{ inputs.q }}\" }\n";
    let req = crate::shared_library::PublishRequest { kind: None, name: "ask".into(), text: comp.into(), notes: String::new(), actor: crate::shared_library::LibraryActor::Overseer, shadow: false, owner: None };
    shared.publish(req, None, |_, _| vec![]).unwrap();
    let spec = parse_component("nodes:\n  a: { component: shared/ask, arguments: { q: { value: hi } } }\n").unwrap();
    assert!(uses_workers(&spec, &engine.library()));
    let e = engine.plan_run(&StartRunRequest { yaml: Some("nodes:\n  a: { component: shared/ask, arguments: { q: { value: hi } } }\n".into()), ..Default::default() }).err().expect("refused").to_string();
    assert!(e.contains("only work in a project run"), "{e}");
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sub_run_uses_its_parents_snapshot_and_records_its_parent() {
    let (engine, root, pipes) = subrun_engine("snapshot");
    std::fs::write(pipes.join("inner.yaml"), "name: inner\nnodes:\n  t: { task: { shell: bash, script: printf now } }\noutput_values:\n  v: t.stdout\n").unwrap();
    let mut req = child_request(&engine, "inner", &["outer"], json!({}));
    req.resolved = Some(parse_component("name: inner\nnodes:\n  t: { task: { shell: bash, script: printf snap } }\noutput_values:\n  v: t.stdout\n").unwrap());
    let run = engine.start_run(req).unwrap();
    assert_eq!(run.pipeline_name, "inner");
    assert_eq!(run.origin, Some(RunOrigin::Subpipeline));
    assert_eq!(run.parent.as_ref().map(|p| (p.run_id.as_str(), p.exec_id.as_str(), p.depth)), Some(("parent-run", "n#1", 1)));
    let r = finished(&engine, &run.id).await;
    assert_eq!(r.outputs["v"], json!("snap"), "the parent's snapshot runs, not the current copy");
    let children = engine.child_runs("parent-run");
    assert_eq!(children.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), [run.id.as_str()]);
    assert_eq!(children[0].parent, run.parent);
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sub_runs_emit_no_run_events_on_the_bus() {
    let (engine, root, pipes) = subrun_engine("bus");
    std::fs::write(pipes.join("inner.yaml"), "name: inner\nnodes:\n  t: { task: { shell: bash, script: printf hi } }\noutput_values:\n  v: t.stdout\n").unwrap();
    let req = StartRunRequest { yaml: Some("name: outer\nnodes:\n  sub: { pipeline: inner }\noutput_values:\n  v: sub.v\n".into()), project: Some("demo".into()), ..Default::default() };
    let run = engine.start_run(req).unwrap();
    let r = finished(&engine, &run.id).await;
    assert_eq!(r.status, RunStatus::Succeeded, "{:?}", r.executions);
    assert_eq!(r.outputs["v"], json!("hi"));
    let child = r.executions["sub#1"].subrun.as_ref().unwrap().run_id.clone();
    assert_eq!(engine.get_run(&child).unwrap().status, RunStatus::Succeeded);
    let filter = crate::events::EventFilter { type_prefix: Some("run.".into()), source: None };
    // The status becomes visible a moment before the event is published: wait for the parent's event. A
    // child ends before its parent, so by then any event of the child would be there too.
    let mut runs: Vec<String> = Vec::new();
    for _ in 0..1800 {
        runs = engine.events().recent("demo", 50, &filter).iter().filter_map(|e| e.source.id.clone()).collect();
        if !runs.is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert_eq!(runs, [run.id.clone()], "only the parent reports its end");
    let _ = std::fs::remove_dir_all(&root);
}

/// A [`ChildRuns`] whose child has already ended; it never emits an event for it.
struct EndedChild;

impl ChildRuns for EndedChild {
    fn subscribe(&self) -> broadcast::Receiver<GlobalEvent> {
        unreachable!()
    }
    fn start(&self, _: StartRunRequest) -> Result<Run, EngineError> {
        unreachable!()
    }
    fn status(&self, _: &str) -> Option<ChildState> {
        Some(ChildState { status: RunStatus::Succeeded, active: vec![], awaiting_human: false, parked: false, usage_held: false, cost_usd: 0.25, outputs: json!({"v": 1}), error: None })
    }
    fn cancel(&self, _: &str, _: &str) {}
    fn set_paused(&self, _: &str, _: bool) {}
}

#[tokio::test]
async fn a_lagged_receiver_reconciles_with_the_registry() {
    // The receiver lagged past the child's terminal event: the state read finds the end at
    // once instead of waiting for the next periodic reconciliation.
    let (tx, mut rx) = broadcast::channel(1);
    for i in 0..3 {
        let _ = tx.send(GlobalEvent::Execution { run_id: format!("other-{i}"), project_id: None, origin: None, execution: Box::new(Execution::new("x#1".into(), None, "x".into(), "x".into(), ExecKind::Task)) });
    }
    let t0 = std::time::Instant::now();
    let followed = tokio::time::timeout(Duration::from_secs(60), follow(&EndedChild, "child", &mut rx, &CancellationToken::new(), &|_| {})).await.expect("follow returned");
    assert!(t0.elapsed() < Duration::from_secs(30), "{:?}", t0.elapsed());
    match followed {
        Followed::Ended(s) => assert_eq!((s.status, s.outputs), (RunStatus::Succeeded, json!({"v": 1}))),
        Followed::Cancelled => panic!("not cancelled"),
    }
    // A fired parent token returns at once.
    let (_tx, mut rx) = broadcast::channel::<GlobalEvent>(4);
    let token = CancellationToken::new();
    token.cancel();
    assert!(matches!(follow(&EndedChild, "child", &mut rx, &token, &|_| {}).await, Followed::Cancelled));
}

/// A task that prints the toolchain env it got, one `NAME=value` per line.
const PRINT_ENV: &str = "name: show\nnodes:\n  t: { task: { shell: bash, script: 'printf \"T=%s\nB=%s\nK=%s\nV=%s\nW=%s\n\" \"$FORGE_CMD_TEST\" \"$FORGE_CMD_BUILD\" \"$FORGE_TOOLCHAIN\" \"$TC_VAR\" \"$SHARED_VAR\"' } }\noutput_values:\n  out: t.stdout\n";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn runs_get_the_toolchain_of_their_final_placement() {
    let (engine, root, pipes) = subrun_engine("toolchain");
    std::fs::write(pipes.join("show.yaml"), PRINT_ENV).unwrap();
    // The main workspace is a cargo repo; the worktree a go repo.
    let ws = PathBuf::from(&engine.projects().get("demo").unwrap().workspace);
    std::fs::write(ws.join("Cargo.toml"), "[workspace]\n").unwrap();
    let wt_dir = root.join("wt");
    std::fs::create_dir_all(&wt_dir).unwrap();
    std::fs::write(wt_dir.join("go.mod"), "module x\n").unwrap();
    engine
        .projects()
        .update("demo", |p| {
            let wt = crate::projects::Worktree { worker: "coder".into(), name: "x".into(), branch: "coder/x".into(), base: "main".into(), path: wt_dir.display().to_string(), created_at: chrono::Utc::now() };
            p.worktrees.insert(wt.id(), wt);
            p.worktree_env.insert("SHARED_VAR".into(), "from-worktree-{{ worktree.slug }}".into());
        })
        .unwrap();
    let patch = ProjectPatch {
        toolchain: Some(json!({"commands": {"test": "make check"}, "env": {"TC_VAR": "tc-{{ worktree.name }}", "SHARED_VAR": "from-toolchain"}, "test_wrapper": "slot {{ command }}"})),
        ..Default::default()
    };
    engine.patch_project("demo", patch, false).unwrap();
    let req = |worktree: Option<&str>| StartRunRequest { pipeline: Some("show".into()), project: Some("demo".into()), worktree: worktree.map(String::from), ..Default::default() };
    // plan_run alone detects nothing.
    assert!(engine.plan_run(&req(None)).unwrap().toolchain.is_none());

    // In the worktree: detection sees go, worktree_env overrides toolchain.env.
    let run = finished(&engine, &engine.start_run(req(Some("coder/x"))).unwrap().id).await;
    assert_eq!(run.status, RunStatus::Succeeded, "{:?}", run.error);
    let out = run.outputs["out"].as_str().unwrap().to_string();
    assert!(out.contains("T=slot 'make check'"), "{out}");
    assert!(out.contains("B=slot 'go build ./...'"), "{out}");
    assert!(out.contains("K=go") && out.contains("V=tc-x") && out.contains("W=from-worktree-coder-x"), "{out}");
    // The log line is written once, on the root execution.
    let lines: Vec<String> = engine.read_log(&run.id, "root").unwrap().into_iter().filter_map(|e| serde_json::to_value(&e.body).ok()).filter_map(|v| v["text"].as_str().map(String::from)).filter(|t| t.starts_with("toolchain:")).collect();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].contains("test = `slot 'make check'` (setting, wrapped)") && lines[0].contains("(detected: go, wrapped)"), "{}", lines[0]);

    // In the main workspace: cargo, and toolchain.env applies too.
    let run = finished(&engine, &engine.start_run(req(None)).unwrap().id).await;
    let out = run.outputs["out"].as_str().unwrap().to_string();
    assert!(out.contains("B=slot 'cargo build --workspace --tests'") && out.contains("K=cargo") && out.contains("W=from-toolchain"), "{out}");

    // toolchain_info: settings, detection and the effective commands of the main workspace.
    let info = engine.toolchain_info("demo").unwrap();
    assert_eq!(info.detected.ecosystem, Some("cargo"));
    assert_eq!(info.effective.command("test"), Some("slot 'make check'"));
    assert_eq!(info.settings.commands.get("test").map(String::as_str), Some("make check"));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn toolchain_patches_are_validated() {
    let (engine, root, _pipes) = subrun_engine("toolchain-bad");
    let e = engine.patch_project("demo", ProjectPatch { toolchain: Some(json!({"commands": {"deploy": "x"}})), ..Default::default() }, false).unwrap_err();
    assert!(e.message().contains("unknown key `deploy`"), "{e}");
    let e = engine.patch_project("demo", ProjectPatch { toolchain: Some(json!({"test_wrapper": "slot"})), ..Default::default() }, false).unwrap_err();
    assert!(e.message().contains("{{ command }}"), "{e}");
    assert!(engine.projects().get("demo").unwrap().toolchain.is_default());
    let _ = std::fs::remove_dir_all(&root);
}
