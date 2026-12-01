//! End-to-end engine tests with deterministic nodes only (they need `bash`,
//! which on Windows means Git Bash). Graph model v2: see docs/graph-model.md.

use forge_engine::{Engine, EngineConfig, EngineError, ExecStatus, Run, RunEvent, RunStatus, StartRunRequest};
use serde_json::{json, Map, Value};
use std::path::PathBuf;
use std::time::Duration;

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn engine(tag: &str) -> Engine {
    let data = std::env::temp_dir().join(format!("forge-test-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&data);
    Engine::new(EngineConfig {
        data_dir: data,
        pipeline_dirs: vec![repo().join("examples").join("pipelines")],
        component_dirs: vec![repo().join("examples").join("components")],
        claude_bin: None,
        max_parallel_agents: 1,
        max_parallel_tasks: 4,
        strip_api_key: true,
        default_workspace: std::env::temp_dir(),
    })
    .expect("engine")
}

async fn wait(engine: &Engine, id: &str) -> Run {
    let (_, _, mut rx) = engine.subscribe(id).unwrap();
    if engine.get_run(id).unwrap().status.is_terminal() {
        return engine.get_run(id).unwrap();
    }
    tokio::time::timeout(Duration::from_secs(120), async {
        loop {
            match rx.recv().await {
                Ok(env) => {
                    if let RunEvent::Run { run } = env.event {
                        if run.status.is_terminal() {
                            break;
                        }
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                Err(_) => break,
            }
        }
    })
    .await
    .expect("run timed out");
    engine.get_run(id).unwrap()
}

fn start(engine: &Engine, req: StartRunRequest) -> String {
    match engine.start_run(req) {
        Ok(r) => r.id,
        Err(e) => panic!("start failed: {e}"),
    }
}

fn args(pairs: &[(&str, Value)]) -> Map<String, Value> {
    pairs.iter().map(|(k, v)| (k.to_string(), v.clone())).collect()
}

async fn run_yaml(engine: &Engine, yaml: &str, arguments: Map<String, Value>) -> Run {
    let id = start(engine, StartRunRequest { yaml: Some(yaml.into()), arguments, ..Default::default() });
    wait(engine, &id).await
}

fn status(run: &Run, id: &str) -> ExecStatus {
    run.executions.get(id).unwrap_or_else(|| panic!("no execution {id}: {:?}", run.executions.keys().collect::<Vec<_>>())).status
}

fn dump(run: &Run) -> String {
    serde_json::to_string_pretty(&run.executions).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn hello_tasks_converges() {
    let engine = engine("hello");
    let id = start(&engine, StartRunRequest { pipeline: Some("hello-tasks".into()), ..Default::default() });
    let run = wait(&engine, &id).await;
    assert_eq!(run.status, RunStatus::Succeeded, "{}", dump(&run));
    // The cycle converged on iteration `target` (3).
    assert_eq!(run.outputs["iterations"], json!(3));
    assert!(run.outputs["message"].as_str().unwrap().contains("HELLO WORLD"), "{}", run.outputs);
    assert!(run.outputs["message"].as_str().unwrap().contains("3 iterations"), "{}", run.outputs);
    assert_eq!(status(&run, "work#3"), ExecStatus::Succeeded);
    assert!(!run.executions.contains_key("work#4"), "{}", dump(&run));
    // if: false -> negative carries true (retry runs), true -> negative skipped (retry skipped).
    assert_eq!(run.executions["check#1"].outputs["negative"], json!(true));
    assert_eq!(status(&run, "retry#1"), ExecStatus::Succeeded);
    assert_eq!(status(&run, "retry#2"), ExecStatus::Succeeded);
    assert_eq!(status(&run, "retry#3"), ExecStatus::Skipped);
    assert!(run.executions["check#3"].outputs.get("negative").is_none());
    // Skipped nodes: the `if` primary was falsy, or a required input was skipped.
    assert_eq!(status(&run, "never#1"), ExecStatus::Skipped);
    assert_eq!(status(&run, "celebrate#1"), ExecStatus::Skipped);
    assert_eq!(status(&run, "celebrate#2"), ExecStatus::Skipped);
    assert_eq!(status(&run, "celebrate#3"), ExecStatus::Succeeded);
    // any outputs: value, source, count.
    assert_eq!(run.executions["work#1"].outputs["source"], json!("start"));
    assert_eq!(run.executions["work#2"].outputs["source"], json!("again"));
    assert_eq!(run.executions["work#3"].outputs["count"], json!(3));
    // Component, JSON path wiring, ordering edge.
    assert_eq!(run.executions["lint#1"].outputs["passed"], json!(true));
    assert_eq!(run.executions["greet#1"].outputs["info"]["words"], json!(2));
    assert_eq!(run.executions["celebrate#3"].inputs["shout"], json!("HELLO WORLD"));
    // The previous round's value is visible to the next one.
    let log = engine.read_log(&id, "step#2").unwrap();
    assert!(log.iter().any(|e| serde_json::to_string(e).unwrap().contains("iteration 1: not yet")), "{log:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn any_guard_fails_the_run() {
    let engine = engine("guard");
    let id = start(
        &engine,
        StartRunRequest { pipeline: Some("hello-tasks".into()), arguments: args(&[("target", json!(99))]), ..Default::default() },
    );
    let run = wait(&engine, &id).await;
    assert_eq!(run.status, RunStatus::Failed, "{}", dump(&run));
    assert_eq!(status(&run, "work#6"), ExecStatus::Failed);
    assert!(run.executions["work#6"].error.as_deref().unwrap().contains("max_activations"));
    assert!(run.error.as_deref().unwrap().contains("work#6"), "{:?}", run.error);
    assert!(!run.executions.values().any(|e| e.node_id == "celebrate" && e.status == ExecStatus::Succeeded), "{}", dump(&run));
    // The failed activation's outputs are skipped, so nothing downstream runs for it.
    assert!(run.executions.get("step#6").is_none_or(|e| e.status == ExecStatus::Skipped), "{}", dump(&run));
}

const EXHAUSTED: &str = r#"
name: exhausted
inputs:
  - { name: go, default: x }
nodes:
  work:
    any: { max_activations: 2 }
    inputs: { start: pipeline.go, again: again.stdout }
  again:
    task: { shell: bash, script: "echo again" }
    inputs: { n: work.count }
  gave_up:
    task: { shell: bash, script: "echo gave-up" }
    inputs: { x: work.exhausted }
output_values:
  n: work.count
  msg: gave_up.stdout
"#;

#[tokio::test(flavor = "multi_thread")]
async fn any_exhausted_output_continues_the_run() {
    let engine = engine("exhausted");
    let run = run_yaml(&engine, EXHAUSTED, Map::new()).await;
    assert_eq!(run.status, RunStatus::Succeeded, "{}", dump(&run));
    assert_eq!(run.outputs["n"], json!(2));
    assert_eq!(run.outputs["msg"], json!("gave-up"));
    assert_eq!(run.executions["work#3"].outputs["exhausted"], json!(true));
    assert_eq!(status(&run, "again#2"), ExecStatus::Succeeded);
    assert!(!run.executions.contains_key("again#3"));
}

const IF_PIPE: &str = r#"
name: iffy
inputs:
  - { name: flag, default: "true" }
nodes:
  c:
    if: { shell: bash, script: "echo {{ inputs.flag }} > \"$FORGE_OUTPUT_OK\"" }
    inputs: { flag: pipeline.flag }
    outputs: [{ name: ok, type: boolean }]
  yes:
    task: { shell: bash, script: "echo yes" }
    inputs: { enabled: c.ok }
  no:
    task: { shell: bash, script: "echo no" }
    inputs: { enabled: c.negative }
  after_no:
    task: { shell: bash, script: "echo after {{ inputs.x }}" }
    inputs: { x: no.stdout }
  tolerant:
    task: { shell: bash, script: "echo got={{ inputs.x }}" }
    inputs: { x: { from: no.stdout, required: false, default: fallback } }
output_values:
  ok: c.ok
  yes: yes.stdout
  after: after_no.stdout
  tolerant: tolerant.stdout
"#;

#[tokio::test(flavor = "multi_thread")]
async fn if_primary_negative_skip_propagation_and_defaults() {
    let engine = engine("if");
    // Truthy primary: declared outputs carry values, `negative` is skipped.
    let run = run_yaml(&engine, IF_PIPE, args(&[("flag", json!("true"))])).await;
    assert_eq!(run.status, RunStatus::Succeeded, "{}", dump(&run));
    assert_eq!(status(&run, "yes#1"), ExecStatus::Succeeded);
    assert_eq!(status(&run, "no#1"), ExecStatus::Skipped);
    assert!(run.executions["no#1"].skip_reason.as_deref().unwrap().contains("enabled"));
    assert_eq!(run.executions["no#1"].outputs, json!({"enabled": false}));
    // Required input wired to a skipped output: skipped (propagation).
    assert_eq!(status(&run, "after_no#1"), ExecStatus::Skipped);
    // Optional input wired to a skipped output: gets its default.
    assert_eq!(status(&run, "tolerant#1"), ExecStatus::Succeeded);
    assert_eq!(run.executions["tolerant#1"].inputs["x"], json!("fallback"));
    assert_eq!(run.outputs["ok"], json!(true));
    assert_eq!(run.outputs["yes"], json!("yes"));
    assert_eq!(run.outputs["after"], Value::Null);
    assert_eq!(run.outputs["tolerant"], json!("got=fallback"));

    // Falsy primary: declared outputs skipped, `negative` carries true.
    let run = run_yaml(&engine, IF_PIPE, args(&[("flag", json!("false"))])).await;
    assert_eq!(run.status, RunStatus::Succeeded, "{}", dump(&run));
    assert_eq!(run.executions["c#1"].outputs["negative"], json!(true));
    assert_eq!(status(&run, "yes#1"), ExecStatus::Skipped);
    assert_eq!(status(&run, "no#1"), ExecStatus::Succeeded);
    assert_eq!(status(&run, "after_no#1"), ExecStatus::Succeeded);
    assert_eq!(run.executions["tolerant#1"].inputs["x"], json!("no"));
    assert_eq!(run.outputs["ok"], Value::Null);
    assert_eq!(run.outputs["after"], json!("after no"));
}

const JOIN: &str = r#"
name: join
inputs:
  - { name: go, default: x }
nodes:
  work:
    any: { max_activations: 4 }
    inputs: { start: pipeline.go, again: next.stdout }
  fast:
    task: { shell: bash, script: "echo n={{ inputs.n }}" }
    inputs: { n: work.count }
  slow:
    task: { shell: bash, script: "sleep 1; echo n={{ inputs.n }}" }
    inputs: { n: work.count }
  join:
    task: { shell: bash, script: "echo joined" }
    inputs: { a: fast.stdout, b: slow.stdout }
  stop:
    if: { shell: bash, script: "if [ {{ inputs.n }} -ge 3 ]; then echo true; else echo false; fi > \"$FORGE_OUTPUT_DONE\"" }
    inputs: { enabled: join.enabled, n: work.count }
    outputs: [{ name: done, type: boolean }]
  next:
    task: { shell: bash, script: "echo again" }
    inputs: { enabled: stop.negative }
output_values:
  rounds: work.count
"#;

#[tokio::test(flavor = "multi_thread")]
async fn join_never_mixes_iterations() {
    let engine = engine("join");
    let run = run_yaml(&engine, JOIN, Map::new()).await;
    assert_eq!(run.status, RunStatus::Succeeded, "{}", dump(&run));
    assert_eq!(run.outputs["rounds"], json!(3));
    for k in 1..=3 {
        let e = &run.executions[&format!("join#{k}")];
        assert_eq!(e.inputs["a"], json!(format!("n={k}")), "join#{k}: {}", dump(&run));
        assert_eq!(e.inputs["b"], json!(format!("n={k}")), "join#{k}: {}", dump(&run));
    }
    assert!(!run.executions.contains_key("join#4"), "{}", dump(&run));
}

const PATHS: &str = r#"
name: paths
nodes:
  p:
    task:
      shell: bash
      script: "echo '{\"items\": [{\"name\": \"a\"}, {\"name\": \"b b\"}], \"k k\": 7}' > \"$FORGE_OUTPUT_OBJ\""
    outputs: [{ name: obj, type: object }]
  use:
    task: { shell: bash, script: "echo \"{{ inputs.item }}|{{ inputs.kk }}|{{ inputs.whole.items[0].name }}\"" }
    inputs:
      item: p.obj.items[1].name
      kk: 'p.obj["k k"]'
      whole: p.obj
output_values:
  second: p.obj.items[1].name
  missing: p.obj.nope.deeper
  text: use.stdout
"#;

#[tokio::test(flavor = "multi_thread")]
async fn json_paths_in_wires_and_templates() {
    let engine = engine("paths");
    let run = run_yaml(&engine, PATHS, Map::new()).await;
    assert_eq!(run.status, RunStatus::Succeeded, "{}", dump(&run));
    assert_eq!(run.outputs["second"], json!("b b"));
    assert_eq!(run.outputs["missing"], Value::Null);
    assert_eq!(run.outputs["text"], json!("b b|7|a"));
}

#[tokio::test(flavor = "multi_thread")]
async fn examples_validate() {
    let engine = engine("examples");
    for p in engine.library().list_pipelines() {
        assert!(p.diagnostics.is_empty(), "{}: {:?}", p.name, p.diagnostics);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn validation_errors_are_precise() {
    let engine = engine("invalid");
    let msgs = |yaml: &str| -> Vec<String> {
        match engine.start_run(StartRunRequest { yaml: Some(yaml.into()), ..Default::default() }) {
            Err(EngineError::Invalid { diagnostics, .. }) if !diagnostics.is_empty() => diagnostics.into_iter().map(|d| d.message).collect(),
            Err(EngineError::Invalid { message, .. }) => vec![message],
            other => panic!("expected an invalid pipeline, got {:?}", other.map(|r| r.id)),
        }
    };
    let m = msgs("nodes:\n  a: { task: { script: x }, inputs: { v: b.stdout } }\n  b: { task: { script: x }, inputs: { v: a.stdout } }\n");
    assert!(m.iter().any(|m| m.contains("cycle without an `any` node")), "{m:?}");
    let m = msgs("nodes:\n  a: { task: { script: x } }\n  b: { task: { script: x }, inputs: { v: a.nothing } }\n");
    assert!(m.iter().any(|m| m.contains("node `a` has no output `nothing`")), "{m:?}");
    let m = msgs("nodes:\n  a: { task: { script: x } }\n  b: { task: { script: \"echo {{ nodes.a.outputs.stdout }}\" } }\n");
    assert!(m.iter().any(|m| m.contains("`nodes.*` is gone")), "{m:?}");
    let m = msgs("nodes:\n  a: { task: { script: x }, inputs: { v: zzz.out } }\n");
    assert!(m.iter().any(|m| m.contains("unknown node `zzz`")), "{m:?}");
    // The old model is gone.
    let m = msgs("nodes:\n  a: { task: { command: [x] }, depends_on: [nope] }\n");
    assert!(m.iter().any(|m| m.contains("depends_on")), "{m:?}");
    let m = msgs("nodes:\n  a: { task: { command: [x] }, when: foo }\n");
    assert!(m.iter().any(|m| m.contains("when")), "{m:?}");
}

const SLOW: &str = r#"
name: slow
nodes:
  sleepy:
    task:
      shell: bash
      script: echo start; sleep 30; echo never
  after:
    task: { shell: bash, script: echo after }
    inputs: { x: sleepy.stdout }
"#;

#[tokio::test(flavor = "multi_thread")]
async fn cancel_kills_running_task() {
    let engine = engine("cancel");
    let id = start(&engine, StartRunRequest { yaml: Some(SLOW.into()), ..Default::default() });
    // Wait until the task is running.
    for _ in 0..100 {
        if engine.get_run(&id).unwrap().executions.get("sleepy#1").is_some_and(|e| e.status == ExecStatus::Running) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    let t0 = std::time::Instant::now();
    engine.cancel_run(&id, "test").unwrap();
    let run = wait(&engine, &id).await;
    assert!(t0.elapsed() < Duration::from_secs(15), "cancel took {:?}", t0.elapsed());
    assert_eq!(run.status, RunStatus::Cancelled);
    assert_eq!(status(&run, "sleepy#1"), ExecStatus::Cancelled);
    assert!(!run.executions.contains_key("after#1"), "{}", dump(&run));
}

const PAUSABLE: &str = r#"
name: pausable
nodes:
  a: { task: { shell: bash, script: "sleep 1; echo a" } }
  b: { task: { shell: bash, script: echo b }, inputs: { x: a.stdout } }
"#;

#[tokio::test(flavor = "multi_thread")]
async fn pause_holds_new_nodes() {
    let engine = engine("pause");
    let id = start(&engine, StartRunRequest { yaml: Some(PAUSABLE.into()), ..Default::default() });
    for _ in 0..200 {
        if engine.get_run(&id).unwrap().executions.get("a#1").is_some_and(|e| e.status == ExecStatus::Running) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    engine.set_paused(&id, true, "test").unwrap();
    // `a` (already running) finishes; `b` must not start.
    for _ in 0..200 {
        if engine.get_run(&id).unwrap().executions["a#1"].status.is_terminal() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    let run = engine.get_run(&id).unwrap();
    assert_eq!(status(&run, "a#1"), ExecStatus::Succeeded);
    assert!(!run.executions.contains_key("b#1"), "b must not start while paused");
    assert_eq!(run.status, RunStatus::Running);
    engine.set_paused(&id, false, "test").unwrap();
    let run = wait(&engine, &id).await;
    assert_eq!(run.status, RunStatus::Succeeded);
    assert_eq!(status(&run, "b#1"), ExecStatus::Succeeded);
}

const RETRY: &str = r#"
name: retry
nodes:
  flaky:
    retries: 2
    task:
      shell: bash
      script: |
        f="$FORGE_WORKDIR/count"; n=$(cat "$f" 2>/dev/null || echo 0); n=$((n+1)); echo $n > "$f"
        [ $n -ge 3 ] && echo ok || exit 1
output_values:
  out: flaky.stdout
"#;

#[tokio::test(flavor = "multi_thread")]
async fn retries_until_success() {
    let engine = engine("retry");
    let run = run_yaml(&engine, RETRY, Map::new()).await;
    assert_eq!(run.status, RunStatus::Succeeded, "{:?}", run.executions["flaky#1"]);
    assert_eq!(run.executions["flaky#1"].attempt, 3);
    assert_eq!(run.outputs["out"], Value::String("ok".into()));
}

#[tokio::test(flavor = "multi_thread")]
async fn failed_node_skips_downstream_and_fails_the_run() {
    let engine = engine("failed");
    let run = run_yaml(
        &engine,
        "nodes:\n  bad: { task: { shell: bash, script: exit 3 } }\n  next: { task: { shell: bash, script: echo hi }, inputs: { x: bad.stdout } }\n  other: { task: { shell: bash, script: echo ok } }\n",
        Map::new(),
    )
    .await;
    assert_eq!(run.status, RunStatus::Failed);
    assert_eq!(status(&run, "bad#1"), ExecStatus::Failed);
    assert_eq!(status(&run, "next#1"), ExecStatus::Skipped);
    assert_eq!(status(&run, "other#1"), ExecStatus::Succeeded);
    assert!(run.error.as_deref().unwrap().contains("bad#1"));
}

/// The YAML examples in Prime's prompt, the README and the spec doc are real
/// pipelines: they must validate.
#[tokio::test(flavor = "multi_thread")]
async fn documented_examples_validate() {
    let engine = engine("docs");
    let mut checked = 0;
    for file in ["crates/forge-engine/src/prime_prompt.md", "README.md", "docs/graph-model.md"] {
        let text = std::fs::read_to_string(repo().join(file)).unwrap().replace("\r\n", "\n");
        for block in text.split("```yaml\n").skip(1) {
            let yaml = block.split("```").next().unwrap();
            // Only whole pipelines/components (the README also shows a node snippet).
            if !(yaml.starts_with("name:") && (yaml.contains("\nnodes:") || yaml.contains("\ntask:"))) {
                continue;
            }
            let r = engine.validate_text(yaml);
            assert!(r.error.is_none(), "{file}: {:?}\n{yaml}", r.error);
            let msgs: Vec<String> = r.diagnostics.iter().map(|d| format!("{}: {}", d.path, d.message)).collect();
            // `component: run-command`-style references resolve through the example library.
            assert!(msgs.is_empty(), "{file}: {msgs:?}\n{yaml}");
            checked += 1;
        }
    }
    assert!(checked >= 4, "only {checked} documented pipelines found");
}

/// The UI renders from the resolved graph (ports + wires) served with runs,
/// pipeline details and validation results.
#[tokio::test(flavor = "multi_thread")]
async fn graph_view_is_served() {
    let engine = engine("graphview");
    let detail = engine.library().pipeline("hello-tasks").unwrap();
    let g = detail.graph.expect("pipeline detail has a graph");
    let work = g.nodes.iter().find(|n| n.id == "work").unwrap();
    assert_eq!(work.max_activations, Some(5));
    assert!(g.wires.iter().any(|w| w.from_node == "retry" && w.from_output == "stdout" && w.to_node == "work" && w.to_input == "again"));
    assert!(g.wires.iter().any(|w| w.from_node == "greet" && w.from_output == "info" && w.path == ".shout" && w.to_node == "celebrate"));
    assert!(g.wires.iter().any(|w| w.from_node == "pipeline" && w.from_output == "target"));
    // Component nodes get the component's ports.
    let lint = g.nodes.iter().find(|n| n.id == "lint").unwrap();
    assert!(lint.outputs.iter().any(|o| o.name == "passed"));
    assert!(lint.inputs.iter().any(|i| i.name == "command" && i.literal.is_some()));
    // The run carries the same graph.
    let id = start(&engine, StartRunRequest { pipeline: Some("hello-tasks".into()), ..Default::default() });
    let run = wait(&engine, &id).await;
    assert_eq!(run.graph.as_ref().map(|g| g.wires.len()), Some(g.wires.len()));
    // And validation results.
    let v = engine.validate_text("nodes:\n  a: { task: { script: x } }\n");
    assert_eq!(v.graph.unwrap().nodes.len(), 1);
}
