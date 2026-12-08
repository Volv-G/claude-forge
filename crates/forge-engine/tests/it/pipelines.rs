//! End-to-end engine tests with deterministic nodes only (they need `bash`,
//! which on Windows means Git Bash). Graph model v2: see docs/graph-model.md.

use forge_engine::{
    Engine, EngineConfig, EngineError, ExecStatus, Run, RunEvent, RunStatus, StartRunRequest,
};
use serde_json::{json, Map, Value};
use std::path::PathBuf;
use std::time::Duration;

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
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
        Err(EngineError::Invalid {
            message,
            diagnostics,
        }) => panic!("start failed: {message}: {diagnostics:?}"),
        Err(e) => panic!("start failed: {e}"),
    }
}

fn args(pairs: &[(&str, Value)]) -> Map<String, Value> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.clone()))
        .collect()
}

async fn run_yaml(engine: &Engine, yaml: &str, arguments: Map<String, Value>) -> Run {
    let id = start(
        engine,
        StartRunRequest {
            yaml: Some(yaml.into()),
            arguments,
            ..Default::default()
        },
    );
    wait(engine, &id).await
}

fn status(run: &Run, id: &str) -> ExecStatus {
    run.executions
        .get(id)
        .unwrap_or_else(|| {
            panic!(
                "no execution {id}: {:?}",
                run.executions.keys().collect::<Vec<_>>()
            )
        })
        .status
}

fn dump(run: &Run) -> String {
    serde_json::to_string_pretty(&run.executions).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn hello_tasks_converges() {
    let engine = engine("hello");
    let id = start(
        &engine,
        StartRunRequest {
            pipeline: Some("hello-tasks".into()),
            ..Default::default()
        },
    );
    let run = wait(&engine, &id).await;
    assert_eq!(run.status, RunStatus::Succeeded, "{}", dump(&run));
    // The cycle converged on iteration `target` (3).
    assert_eq!(run.outputs["iterations"], json!(3));
    assert!(
        run.outputs["message"]
            .as_str()
            .unwrap()
            .contains("HELLO WORLD"),
        "{}",
        run.outputs
    );
    assert!(
        run.outputs["message"]
            .as_str()
            .unwrap()
            .contains("3 iterations"),
        "{}",
        run.outputs
    );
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
    assert_eq!(
        run.executions["celebrate#3"].inputs["shout"],
        json!("HELLO WORLD")
    );
    // The previous round's value is visible to the next one.
    let log = engine.read_log(&id, "step#2").unwrap();
    assert!(
        log.iter().any(|e| serde_json::to_string(e)
            .unwrap()
            .contains("iteration 1: not yet")),
        "{log:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn any_guard_fails_the_run() {
    let engine = engine("guard");
    let id = start(
        &engine,
        StartRunRequest {
            pipeline: Some("hello-tasks".into()),
            arguments: args(&[("target", json!(99))]),
            ..Default::default()
        },
    );
    let run = wait(&engine, &id).await;
    assert_eq!(run.status, RunStatus::Failed, "{}", dump(&run));
    assert_eq!(status(&run, "work#6"), ExecStatus::Failed);
    assert!(run.executions["work#6"]
        .error
        .as_deref()
        .unwrap()
        .contains("max_activations"));
    assert!(
        run.error.as_deref().unwrap().contains("work#6"),
        "{:?}",
        run.error
    );
    assert!(
        !run.executions
            .values()
            .any(|e| e.node_id == "celebrate" && e.status == ExecStatus::Succeeded),
        "{}",
        dump(&run)
    );
    // The failed activation's outputs are skipped, so nothing downstream runs for it.
    assert!(
        run.executions
            .get("step#6")
            .is_none_or(|e| e.status == ExecStatus::Skipped),
        "{}",
        dump(&run)
    );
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
    assert!(run.executions["no#1"]
        .skip_reason
        .as_deref()
        .unwrap()
        .contains("enabled"));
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
        assert_eq!(
            e.inputs["a"],
            json!(format!("n={k}")),
            "join#{k}: {}",
            dump(&run)
        );
        assert_eq!(
            e.inputs["b"],
            json!(format!("n={k}")),
            "join#{k}: {}",
            dump(&run)
        );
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
        match engine.start_run(StartRunRequest {
            yaml: Some(yaml.into()),
            ..Default::default()
        }) {
            Err(EngineError::Invalid { diagnostics, .. }) if !diagnostics.is_empty() => {
                diagnostics.into_iter().map(|d| d.message).collect()
            }
            Err(EngineError::Invalid { message, .. }) => vec![message],
            other => panic!(
                "expected an invalid pipeline, got {:?}",
                other.map(|r| r.id)
            ),
        }
    };
    let m = msgs("nodes:\n  a: { task: { script: x }, inputs: { v: b.stdout } }\n  b: { task: { script: x }, inputs: { v: a.stdout } }\n");
    assert!(
        m.iter().any(|m| m.contains("cycle without an `any` node")),
        "{m:?}"
    );
    let m = msgs("nodes:\n  a: { task: { script: x } }\n  b: { task: { script: x }, inputs: { v: a.nothing } }\n");
    assert!(
        m.iter()
            .any(|m| m.contains("node `a` has no output `nothing`")),
        "{m:?}"
    );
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
    let id = start(
        &engine,
        StartRunRequest {
            yaml: Some(SLOW.into()),
            ..Default::default()
        },
    );
    // Wait until the task is running.
    for _ in 0..100 {
        if engine
            .get_run(&id)
            .unwrap()
            .executions
            .get("sleepy#1")
            .is_some_and(|e| e.status == ExecStatus::Running)
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    let t0 = std::time::Instant::now();
    engine.cancel_run(&id, "test").unwrap();
    let run = wait(&engine, &id).await;
    assert!(
        t0.elapsed() < Duration::from_secs(15),
        "cancel took {:?}",
        t0.elapsed()
    );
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
    let id = start(
        &engine,
        StartRunRequest {
            yaml: Some(PAUSABLE.into()),
            ..Default::default()
        },
    );
    for _ in 0..200 {
        if engine
            .get_run(&id)
            .unwrap()
            .executions
            .get("a#1")
            .is_some_and(|e| e.status == ExecStatus::Running)
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    engine.set_paused(&id, true, "test").unwrap();
    // `a` (already running) finishes; `b` must not start.
    for _ in 0..200 {
        if engine.get_run(&id).unwrap().executions["a#1"]
            .status
            .is_terminal()
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    let run = engine.get_run(&id).unwrap();
    assert_eq!(status(&run, "a#1"), ExecStatus::Succeeded);
    assert!(
        !run.executions.contains_key("b#1"),
        "b must not start while paused"
    );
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
    assert_eq!(
        run.status,
        RunStatus::Succeeded,
        "{:?}",
        run.executions["flaky#1"]
    );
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
    for file in [
        "crates/forge-engine/src/prime_prompt.md",
        "README.md",
        "docs/graph-model.md",
    ] {
        let text = std::fs::read_to_string(repo().join(file))
            .unwrap()
            .replace("\r\n", "\n");
        for block in text.split("```yaml\n").skip(1) {
            let yaml = block.split("```").next().unwrap();
            // Only whole pipelines/components (the README also shows a node snippet).
            if !(yaml.starts_with("name:")
                && (yaml.contains("\nnodes:") || yaml.contains("\ntask:")))
            {
                continue;
            }
            let r = engine.validate_text(yaml);
            assert!(r.error.is_none(), "{file}: {:?}\n{yaml}", r.error);
            let msgs: Vec<String> = r
                .diagnostics
                .iter()
                .map(|d| format!("{}: {}", d.path, d.message))
                .collect();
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
    assert!(g.wires.iter().any(|w| w.from_node == "retry"
        && w.from_output == "stdout"
        && w.to_node == "work"
        && w.to_input == "again"));
    assert!(g.wires.iter().any(|w| w.from_node == "greet"
        && w.from_output == "info"
        && w.path == ".shout"
        && w.to_node == "celebrate"));
    assert!(g
        .wires
        .iter()
        .any(|w| w.from_node == "pipeline" && w.from_output == "target"));
    // Component nodes get the component's ports.
    let lint = g.nodes.iter().find(|n| n.id == "lint").unwrap();
    assert!(lint.outputs.iter().any(|o| o.name == "passed"));
    assert!(lint
        .inputs
        .iter()
        .any(|i| i.name == "command" && i.literal.is_some()));
    // The run carries the same graph.
    let id = start(
        &engine,
        StartRunRequest {
            pipeline: Some("hello-tasks".into()),
            ..Default::default()
        },
    );
    let run = wait(&engine, &id).await;
    assert_eq!(
        run.graph.as_ref().map(|g| g.wires.len()),
        Some(g.wires.len())
    );
    // And validation results.
    let v = engine.validate_text("nodes:\n  a: { task: { script: x } }\n");
    assert_eq!(v.graph.unwrap().nodes.len(), 1);
}

// ---------------------------------------------------------------------------
// Scheduler: a dev-loop shaped graph with scripted verdicts (agents replaced by
// bash tasks). work(any) -> code -> review/test -> needs_fix/tests_red (if) -> done.
// ---------------------------------------------------------------------------

const DEV_NODES: [(&str, &str); 10] = [
    (
        "work",
        r#"  work:
    any: { max_activations: 4 }
    inputs:
      start: pipeline.task
      review: needs_fix.comments
      build: build_red.report
      tests: tests_red.report
"#,
    ),
    (
        "code",
        r#"  code:
    task: { shell: bash, script: 'echo v{{ inputs.round }}' }
    inputs: { round: work.count, feedback: work.value, source: work.source }
"#,
    ),
    (
        "review",
        r#"  review:
    task:
      shell: bash
      env: { SUMMARY: "{{ inputs.summary }}", VERDICTS: "{{ inputs.verdicts }}" }
      script: |
        n=${SUMMARY#v}; IFS=, read -ra A <<< "$VERDICTS"; v=${A[$((n-1))]:-${A[${#A[@]}-1]}}
        sleep 0.1
        if [ "$v" = pass ]; then echo true > "$FORGE_OUTPUT_APPROVED"; echo fine > "$FORGE_OUTPUT_COMMENTS"
        else echo false > "$FORGE_OUTPUT_APPROVED"; echo "fix review v$n" > "$FORGE_OUTPUT_COMMENTS"; fi
        # Tell this round's build that the review is done (see `build`).
        m="$FORGE_DATA_DIR/runs/$FORGE_RUN_ID/marks"; mkdir -p "$m"; touch "$m/review-$n-$v"
    inputs: { summary: code.stdout, verdicts: pipeline.review_verdicts }
    outputs: [{ name: approved, type: boolean }, { name: comments, type: string }]
"#,
    ),
    (
        "test",
        r#"  test:
    task:
      shell: bash
      env: { SUMMARY: "{{ inputs.summary }}", VERDICTS: "{{ inputs.verdicts }}" }
      script: |
        n=${SUMMARY#v}; IFS=, read -ra A <<< "$VERDICTS"; v=${A[$((n-1))]:-${A[${#A[@]}-1]}}
        sleep 2.5
        if [ "$v" = pass ]; then echo true > "$FORGE_OUTPUT_PASSED"; echo green > "$FORGE_OUTPUT_REPORT"
        else echo false > "$FORGE_OUTPUT_PASSED"; echo "red v$n" > "$FORGE_OUTPUT_REPORT"; fi
    inputs: { summary: code.stdout, verdicts: pipeline.test_verdicts, enabled: build_red.negative }
    outputs: [{ name: passed, type: boolean }, { name: report, type: string }]
"#,
    ),
    (
        "build",
        r#"  build:
    task:
      shell: bash
      env: { SUMMARY: "{{ inputs.summary }}", VERDICTS: "{{ inputs.verdicts }}" }
      script: |
        n=${SUMMARY#v}; IFS=, read -ra A <<< "$VERDICTS"; v=${A[$((n-1))]:-${A[${#A[@]}-1]}}
        # The review of the same round finishes first, and a failed review always supersedes this
        # build (its next round starts) before the build ends, also on a loaded machine: every
        # declaration order must reproduce the same outcome, which depends on that order.
        m="$FORGE_DATA_DIR/runs/$FORGE_RUN_ID/marks/review-$n"
        for i in $(seq 1 600); do [ -f "$m-pass" ] || [ -f "$m-fail" ] && break; sleep 0.1; done
        if [ -f "$m-fail" ]; then sleep 60; fi
        sleep 1.5
        if [ "$v" = pass ]; then echo true > "$FORGE_OUTPUT_PASSED"; echo built > "$FORGE_OUTPUT_REPORT"
        else echo false > "$FORGE_OUTPUT_PASSED"; echo "build error v$n" > "$FORGE_OUTPUT_REPORT"; fi
    inputs: { summary: code.stdout, verdicts: pipeline.build_verdicts }
    outputs: [{ name: passed, type: boolean }, { name: report, type: string }]
"#,
    ),
    (
        "build_red",
        r#"  build_red:
    if:
      shell: bash
      env: { PASSED: "{{ inputs.passed }}", REPORT: "{{ inputs.report }}" }
      script: |
        if [ "$PASSED" = "true" ]; then echo false > "$FORGE_OUTPUT_PRIMARY"; else echo true > "$FORGE_OUTPUT_PRIMARY"; fi
        printf '%s' "$REPORT" > "$FORGE_OUTPUT_REPORT"
    inputs: { passed: build.passed, report: build.report }
    outputs: [{ name: primary, type: boolean }, { name: report, type: string }]
"#,
    ),
    (
        "needs_fix",
        r#"  needs_fix:
    if:
      shell: bash
      env: { APPROVED: "{{ inputs.approved }}", COMMENTS: "{{ inputs.comments }}" }
      script: |
        if [ "$APPROVED" = "true" ]; then echo false > "$FORGE_OUTPUT_PRIMARY"; else echo true > "$FORGE_OUTPUT_PRIMARY"; fi
        printf '%s' "$COMMENTS" > "$FORGE_OUTPUT_COMMENTS"
    inputs: { approved: review.approved, comments: review.comments }
    outputs: [{ name: primary, type: boolean }, { name: comments, type: string }]
"#,
    ),
    (
        "tests_red",
        r#"  tests_red:
    if:
      shell: bash
      env: { PASSED: "{{ inputs.passed }}", REPORT: "{{ inputs.report }}" }
      script: |
        if [ "$PASSED" = "true" ]; then echo false > "$FORGE_OUTPUT_PRIMARY"; else echo true > "$FORGE_OUTPUT_PRIMARY"; fi
        printf '%s' "$REPORT" > "$FORGE_OUTPUT_REPORT"
    inputs: { passed: test.passed, report: test.report }
    outputs: [{ name: primary, type: boolean }, { name: report, type: string }]
"#,
    ),
    (
        "done",
        r#"  done:
    if: { shell: bash, script: 'echo true > "$FORGE_OUTPUT_PRIMARY"' }
    inputs: { approved: needs_fix.negative, green: tests_red.negative }
    outputs: [{ name: primary, type: boolean }]
"#,
    ),
    (
        "sink",
        r#"  sink:
    task: { shell: bash, script: 'echo finished' }
    inputs: { ok: done.primary }
"#,
    ),
];

fn dev_loop(order: &[usize]) -> String {
    let mut y = String::from(
        "name: dev-loop-scripted\ninputs:\n  - { name: task, default: build }\n  - { name: review_verdicts, default: pass }\n  - { name: test_verdicts, default: pass }\n  - { name: build_verdicts, default: pass }\nnodes:\n",
    );
    for &i in order {
        y.push_str(DEV_NODES[i].1);
    }
    y.push_str("output_values:\n  done: done.primary\n  rounds: work.count\n  review: review.comments\n  tests: test.report\n");
    y
}

/// Run one scenario with the nodes declared in several orders; the results
/// (outputs and the status of every activation) must be identical.
async fn dev_scenario(engine: &Engine, review: &str, tests: &str) -> Run {
    dev_scenario_with_build(engine, review, tests, "pass").await
}

async fn dev_scenario_with_build(engine: &Engine, review: &str, tests: &str, build: &str) -> Run {
    let orders: [Vec<usize>; 3] = [
        (0..10).collect(),
        (0..10).rev().collect(),
        vec![3, 8, 0, 5, 2, 9, 4, 7, 6, 1],
    ];
    let mut first: Option<(Run, Vec<(String, ExecStatus)>)> = None;
    for order in orders {
        let run = run_yaml(
            engine,
            &dev_loop(&order),
            args(&[
                ("review_verdicts", json!(review)),
                ("test_verdicts", json!(tests)),
                ("build_verdicts", json!(build)),
            ]),
        )
        .await;
        let mut statuses: Vec<(String, ExecStatus)> = run
            .executions
            .iter()
            .filter(|(k, _)| *k != "root")
            .map(|(k, e)| (k.clone(), e.status))
            .collect();
        statuses.sort_by(|a, b| a.0.cmp(&b.0));
        match &first {
            None => first = Some((run, statuses)),
            Some((r0, s0)) => {
                assert_eq!(
                    &statuses,
                    s0,
                    "declaration order {order:?} changed the outcome for {review}/{tests}\n{}",
                    dump(&run)
                );
                assert_eq!(
                    run.outputs, r0.outputs,
                    "declaration order {order:?} changed the outputs"
                );
                assert_eq!(run.status, r0.status);
            }
        }
    }
    first.unwrap().0
}

fn count(run: &Run, node: &str, st: ExecStatus) -> usize {
    run.executions
        .values()
        .filter(|e| e.node_id == node && e.status == st)
        .count()
}

#[tokio::test(flavor = "multi_thread")]
async fn dev_loop_both_pass_in_round_one() {
    let engine = engine("dev1");
    let run = dev_scenario(&engine, "pass", "pass").await;
    assert_eq!(run.status, RunStatus::Succeeded, "{}", dump(&run));
    assert_eq!(run.outputs["rounds"], json!(1));
    assert_eq!(run.outputs["done"], json!(true));
    assert_eq!(count(&run, "code", ExecStatus::Succeeded), 1);
    assert_eq!(count(&run, "done", ExecStatus::Succeeded), 1);
    assert_eq!(count(&run, "sink", ExecStatus::Succeeded), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn dev_loop_review_fails_then_everything_passes() {
    let engine = engine("dev2");
    let run = dev_scenario(&engine, "fail,pass", "pass").await;
    assert_eq!(run.status, RunStatus::Succeeded, "{}", dump(&run));
    assert_eq!(run.outputs["rounds"], json!(2), "{}", dump(&run));
    assert_eq!(run.outputs["done"], json!(true));
    // The in-flight build of the old version was superseded (its result discarded) and the tests never ran on it.
    assert_eq!(
        status(&run, "build#1"),
        ExecStatus::Superseded,
        "{}",
        dump(&run)
    );
    assert_eq!(
        count(&run, "tests_red", ExecStatus::Succeeded),
        1,
        "only the second round's test result is judged\n{}",
        dump(&run)
    );
    // Both arms checked the coder's second version; the coder ran exactly twice.
    assert_eq!(count(&run, "code", ExecStatus::Succeeded), 2);
    assert_eq!(count(&run, "review", ExecStatus::Succeeded), 2);
    assert_eq!(count(&run, "test", ExecStatus::Succeeded), 1);
    assert_eq!(count(&run, "done", ExecStatus::Succeeded), 1);
    assert_eq!(run.executions["work#2"].outputs["source"], json!("review"));
}

#[tokio::test(flavor = "multi_thread")]
async fn dev_loop_both_fail_in_the_same_round() {
    let engine = engine("dev3");
    let run = dev_scenario(&engine, "fail,pass", "fail,pass").await;
    assert_eq!(run.status, RunStatus::Succeeded, "{}", dump(&run));
    // The review failure starts round 2 (the stale build is superseded and its
    // report does not start a third round); round 2 passes on both arms.
    assert_eq!(run.outputs["rounds"], json!(2), "{}", dump(&run));
    assert_eq!(run.outputs["done"], json!(true));
    assert_eq!(status(&run, "build#1"), ExecStatus::Superseded);
    assert_eq!(count(&run, "code", ExecStatus::Succeeded), 2);
    assert!(!run.executions.contains_key("work#3"), "{}", dump(&run));
}

#[tokio::test(flavor = "multi_thread")]
async fn dev_loop_tests_fail_twice() {
    let engine = engine("dev4");
    let run = dev_scenario(&engine, "pass", "fail,fail,pass").await;
    assert_eq!(run.status, RunStatus::Succeeded, "{}", dump(&run));
    assert_eq!(run.outputs["rounds"], json!(3), "{}", dump(&run));
    assert_eq!(run.outputs["done"], json!(true));
    assert_eq!(count(&run, "code", ExecStatus::Succeeded), 3);
    assert_eq!(count(&run, "tests_red", ExecStatus::Succeeded), 3);
    assert_eq!(run.executions["work#2"].outputs["source"], json!("tests"));
    assert_eq!(count(&run, "done", ExecStatus::Succeeded), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn dev_loop_always_failing_trips_the_guard() {
    let engine = engine("dev5");
    let run = dev_scenario(&engine, "fail", "fail").await;
    assert_eq!(run.status, RunStatus::Failed, "{}", dump(&run));
    assert!(
        run.error.as_deref().unwrap().contains("max_activations"),
        "{:?}",
        run.error
    );
    assert_eq!(run.outputs["done"], Value::Null);
    // Nothing is left running.
    assert!(
        run.executions.values().all(|e| e.status.is_terminal()),
        "{}",
        dump(&run)
    );
    assert_eq!(count(&run, "code", ExecStatus::Succeeded), 4);
}

#[tokio::test(flavor = "multi_thread")]
async fn guard_cancels_in_flight_work_and_fails_promptly() {
    let engine = engine("guard2");
    let yaml = r#"
name: guard
inputs: [{ name: go, default: x }]
nodes:
  work:
    any: { max_activations: 1 }
    inputs: { start: pipeline.go, again: again.stdout }
  again:
    task: { shell: bash, script: "echo again" }
    inputs: { n: work.count }
  slow:
    task: { shell: bash, script: "sleep 30; echo late" }
    inputs: { n: work.count }
"#;
    let t0 = std::time::Instant::now();
    let run = run_yaml(&engine, yaml, Map::new()).await;
    assert!(
        t0.elapsed() < Duration::from_secs(15),
        "took {:?}",
        t0.elapsed()
    );
    assert_eq!(run.status, RunStatus::Failed, "{}", dump(&run));
    assert!(
        run.error.as_deref().unwrap().contains("max_activations"),
        "{:?}",
        run.error
    );
    assert_eq!(
        status(&run, "slow#1"),
        ExecStatus::Cancelled,
        "{}",
        dump(&run)
    );
    assert!(run.executions.values().all(|e| e.status.is_terminal()));
}

#[tokio::test(flavor = "multi_thread")]
async fn skipped_required_input_does_not_wait_for_a_slow_producer() {
    let engine = engine("skipwait");
    let yaml = r#"
name: skipwait
nodes:
  gate:
    if: { shell: bash, script: 'echo false > "$FORGE_OUTPUT_OK"' }
    outputs: [{ name: ok, type: boolean }]
  slow:
    task: { shell: bash, script: "sleep 1; echo slow" }
  join:
    task: { shell: bash, script: "echo joined" }
    inputs: { a: gate.ok, b: slow.stdout }
"#;
    let run = run_yaml(&engine, yaml, Map::new()).await;
    assert_eq!(run.status, RunStatus::Succeeded, "{}", dump(&run));
    let join = &run.executions["join#1"];
    assert_eq!(join.status, ExecStatus::Skipped);
    assert!(
        join.ended_at.unwrap() < run.executions["slow#1"].ended_at.unwrap(),
        "join was skipped while slow was still running"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn any_waits_for_producers_before_it_is_skipped() {
    let engine = engine("anyskip");
    // `m` has two inputs; `a` is skipped at once, `b` arrives after a second.
    let yaml = r#"
name: anyskip
nodes:
  gate:
    if: { shell: bash, script: 'echo false > "$FORGE_OUTPUT_OK"' }
    outputs: [{ name: ok, type: boolean }]
  slow:
    task: { shell: bash, script: "sleep 1; echo late" }
  m:
    any: { max_activations: 2 }
    inputs: { a: gate.ok, b: slow.stdout }
  after:
    task: { shell: bash, script: "echo got={{ inputs.v }}" }
    inputs: { v: m.value }
output_values: { out: after.stdout }
"#;
    let run = run_yaml(&engine, yaml, Map::new()).await;
    assert_eq!(run.status, RunStatus::Succeeded, "{}", dump(&run));
    assert_eq!(
        status(&run, "m#1"),
        ExecStatus::Succeeded,
        "m must wait for the running producer\n{}",
        dump(&run)
    );
    assert_eq!(run.outputs["out"], json!("got=late"));

    // When nothing can arrive any more, it is skipped (and so is everything after it).
    let yaml = r#"
name: anyskip2
nodes:
  gate:
    if: { shell: bash, script: 'echo false > "$FORGE_OUTPUT_OK"' }
    outputs: [{ name: ok, type: boolean }]
  m:
    any: { max_activations: 2 }
    inputs: { a: gate.ok }
  after:
    task: { shell: bash, script: "echo x" }
    inputs: { v: m.value }
"#;
    let run = run_yaml(&engine, yaml, Map::new()).await;
    assert_eq!(run.status, RunStatus::Succeeded, "{}", dump(&run));
    assert_eq!(status(&run, "m#1"), ExecStatus::Skipped, "{}", dump(&run));
    assert_eq!(status(&run, "after#1"), ExecStatus::Skipped);
}

#[tokio::test(flavor = "multi_thread")]
async fn nodes_whose_inputs_never_arrive_are_skipped_at_the_end() {
    let engine = engine("never");
    // A cycle that nothing starts: no input ever arrives anywhere.
    let yaml = r#"
name: never
nodes:
  c:
    any: { max_activations: 2 }
    inputs: { i: d.stdout }
  d:
    task: { shell: bash, script: "echo d" }
    inputs: { v: c.value }
  e:
    task: { shell: bash, script: "echo e" }
    inputs: { v: d.stdout }
  ok:
    task: { shell: bash, script: "echo fine" }
output_values: { o: ok.stdout, e: e.stdout }
"#;
    let run = run_yaml(&engine, yaml, Map::new()).await;
    assert_eq!(run.status, RunStatus::Succeeded, "{}", dump(&run));
    assert_eq!(status(&run, "c#1"), ExecStatus::Skipped, "{}", dump(&run));
    assert!(run.executions["c#1"]
        .skip_reason
        .as_deref()
        .unwrap()
        .contains("never arrived"));
    // Normal skip semantics resolve everything downstream.
    assert_eq!(status(&run, "d#1"), ExecStatus::Skipped);
    assert_eq!(status(&run, "e#1"), ExecStatus::Skipped);
    assert_eq!(status(&run, "ok#1"), ExecStatus::Succeeded);
    // Pipeline outputs of never-produced wires are null.
    assert_eq!(run.outputs["e"], Value::Null);
    assert_eq!(run.outputs["o"], json!("fine"));
    assert!(
        run.executions.values().all(|e| e.status.is_terminal()),
        "{}",
        dump(&run)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn tasks_can_call_back_into_forge() {
    // FORGE_EXE (the running binary) and FORGE_DATA_DIR (the engine's data folder) are set for task nodes.
    let engine = engine("selfenv");
    let run = run_yaml(
        &engine,
        "nodes:\n  env: { task: { shell: bash, script: 'echo \"$FORGE_DATA_DIR\"; test -f \"$FORGE_EXE\" && echo exe-ok' } }\noutput_values:\n  out: env.stdout\n",
        Map::new(),
    )
    .await;
    assert_eq!(run.status, RunStatus::Succeeded, "{}", dump(&run));
    let out = run.outputs["out"].as_str().unwrap().to_string();
    assert!(out.contains("exe-ok"), "{out}");
    let dir = out
        .lines()
        .next()
        .unwrap()
        .replace(char::from(92), "/")
        .to_lowercase();
    assert!(dir.contains("selfenv"), "{out}");
}

#[tokio::test(flavor = "multi_thread")]
async fn dev_loop_build_fails_then_everything_passes() {
    let engine = engine("dev6");
    let run = dev_scenario_with_build(&engine, "pass", "pass", "fail,pass").await;
    assert_eq!(run.status, RunStatus::Succeeded, "{}", dump(&run));
    assert_eq!(run.outputs["rounds"], json!(2), "{}", dump(&run));
    assert_eq!(run.outputs["done"], json!(true));
    // A red build loops back to the coder with its report; the tests never ran on the broken version.
    assert_eq!(
        run.executions["work#2"].outputs["source"],
        json!("build"),
        "{}",
        dump(&run)
    );
    assert_eq!(
        count(&run, "test", ExecStatus::Succeeded),
        1,
        "{}",
        dump(&run)
    );
    assert_eq!(count(&run, "code", ExecStatus::Succeeded), 2);
    assert_eq!(count(&run, "build", ExecStatus::Succeeded), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn dev_loop_build_always_failing_never_runs_tests() {
    let engine = engine("dev7");
    let run = dev_scenario_with_build(&engine, "pass", "pass", "fail").await;
    assert_eq!(run.status, RunStatus::Failed, "{}", dump(&run));
    assert_eq!(
        count(&run, "test", ExecStatus::Succeeded),
        0,
        "{}",
        dump(&run)
    );
    assert_eq!(count(&run, "done", ExecStatus::Succeeded), 0);
}

// ---------------------------------------------------------------------------
// Sub-pipelines (docs/design/subpipelines.md section 4): task-only inner pipelines.
// ---------------------------------------------------------------------------

/// An engine whose library holds the given pipelines (in a folder of its own, removed on drop).
struct SubEngine {
    engine: Engine,
    root: PathBuf,
}

impl Drop for SubEngine {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root); // our own unique folder
    }
}

fn sub_engine(tag: &str, pipelines: &[(&str, &str)], max_tasks: usize) -> SubEngine {
    let root = std::env::temp_dir().join(format!(
        "forge-test-sub-{tag}-{}-{}",
        std::process::id(),
        rand_suffix()
    ));
    let pipes = root.join("pipelines");
    std::fs::create_dir_all(&pipes).unwrap();
    for (name, yaml) in pipelines {
        std::fs::write(pipes.join(format!("{name}.yaml")), yaml).unwrap();
    }
    let engine = Engine::new(EngineConfig {
        data_dir: root.join("data"),
        pipeline_dirs: vec![pipes],
        component_dirs: vec![],
        claude_bin: None,
        max_parallel_agents: 1,
        max_parallel_tasks: max_tasks,
        strip_api_key: true,
        default_workspace: std::env::temp_dir(),
    })
    .expect("engine");
    SubEngine { engine, root }
}

fn rand_suffix() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos()
}

/// Poll until `f` holds (up to ~20 s).
async fn until(what: &str, mut f: impl FnMut() -> bool) {
    for _ in 0..400 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("timed out waiting for {what}");
}

/// The child run id of a sub-pipeline execution, once it has one.
fn subrun_id(engine: &Engine, run: &str, exec: &str) -> Option<String> {
    engine
        .get_run(run)
        .ok()?
        .executions
        .get(exec)?
        .subrun
        .as_ref()
        .map(|s| s.run_id.clone())
}

fn root_log(engine: &Engine, run: &str) -> String {
    engine
        .read_log(run, "root")
        .unwrap()
        .iter()
        .map(|e| serde_json::to_string(&e.body).unwrap())
        .collect::<Vec<_>>()
        .join("\n")
}

const INNER_ECHO: &str = r#"
name: inner
inputs:
  - { name: x, type: string }
nodes:
  t: { task: { shell: bash, env: { X: "{{ inputs.x }}" }, script: 'printf "inner:%s" "$X"' }, inputs: { x: pipeline.x } }
output_values:
  v: t.stdout
"#;

#[tokio::test(flavor = "multi_thread")]
async fn subpipeline_success_passes_outputs_and_links_the_child() {
    let f = sub_engine("ok", &[("inner", INNER_ECHO)], 4);
    let outer = r#"
name: outer
nodes:
  sub: { pipeline: inner, inputs: { x: pipeline.x }, display_name: step }
  after: { task: { shell: bash, env: { V: "{{ inputs.v }}" }, script: 'printf "got:%s" "$V"' }, inputs: { v: sub.v } }
inputs:
  - { name: x, type: string }
output_values:
  v: sub.v
  child: sub.run_id
  status: sub.status
  after: after.stdout
"#;
    let run = run_yaml(&f.engine, outer, args(&[("x", json!("hi"))])).await;
    assert_eq!(run.status, RunStatus::Succeeded, "{}", dump(&run));
    assert_eq!(run.outputs["v"], json!("inner:hi"));
    assert_eq!(run.outputs["after"], json!("got:inner:hi"));
    assert_eq!(run.outputs["status"], json!("succeeded"));
    let exec = &run.executions["sub#1"];
    assert_eq!(exec.kind, forge_engine::model::ExecKind::Subpipeline);
    assert!(
        exec.outputs.get("cost_usd").is_some_and(Value::is_number),
        "{}",
        dump(&run)
    );
    let sub = exec.subrun.as_ref().expect("subrun");
    assert_eq!(
        (sub.pipeline.as_str(), sub.status),
        ("inner", RunStatus::Succeeded)
    );
    assert!(sub.attempts.is_empty());
    assert_eq!(run.outputs["child"], json!(sub.run_id));
    // The child is an ordinary run, linked to its parent.
    let child = f.engine.get_run(&sub.run_id).unwrap();
    assert_eq!(child.status, RunStatus::Succeeded);
    assert_eq!(
        child.origin,
        Some(forge_engine::model::RunOrigin::Subpipeline)
    );
    assert_eq!(child.label.as_deref(), Some("outer › step"));
    let parent = child.parent.as_ref().expect("parent");
    assert_eq!(
        (
            parent.run_id.as_str(),
            parent.exec_id.as_str(),
            parent.depth
        ),
        (run.id.as_str(), "sub#1", 1)
    );
    // An inline pipeline has no canonical id: the chain holds its name.
    assert_eq!(parent.chain, ["outer"]);
    assert_eq!(child.pipeline_source.as_deref(), Some("library/inner"));
    assert_eq!(run.pipeline_source, None);
    assert_eq!(
        f.engine
            .child_runs(&run.id)
            .iter()
            .map(|s| s.id.clone())
            .collect::<Vec<_>>(),
        [sub.run_id.clone()]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn subpipeline_failure_is_retried_with_a_new_child_run() {
    let failing =
        "name: broken\nnodes:\n  t: { task: { shell: bash, script: 'echo boom >&2; exit 3' } }\n";
    let f = sub_engine("fail", &[("broken", failing)], 4);
    let outer = "name: outer\nnodes:\n  sub: { pipeline: broken, retries: 1 }\n";
    let run = run_yaml(&f.engine, outer, Map::new()).await;
    assert_eq!(run.status, RunStatus::Failed, "{}", dump(&run));
    let exec = &run.executions["sub#1"];
    assert_eq!(exec.status, ExecStatus::Failed);
    assert_eq!(exec.attempt, 2);
    let err = exec.error.clone().unwrap_or_default();
    assert!(err.starts_with("sub-pipeline `broken` failed:"), "{err}");
    let sub = exec.subrun.as_ref().expect("subrun");
    assert_eq!(
        sub.attempts.len(),
        1,
        "the first attempt's child is kept: {sub:?}"
    );
    assert_ne!(sub.attempts[0], sub.run_id);
    let first = f.engine.get_run(&sub.attempts[0]).unwrap();
    let second = f.engine.get_run(&sub.run_id).unwrap();
    assert_eq!(
        (first.status, second.status),
        (RunStatus::Failed, RunStatus::Failed)
    );
    assert_eq!(second.label.as_deref(), Some("outer › sub (attempt 2)"));
    assert_eq!(f.engine.child_runs(&run.id).len(), 2);
}

const INNER_SLOW: &str = r#"
name: slow
inputs:
  - { name: secs, type: string, default: "60" }
nodes:
  wait: { task: { shell: bash, env: { S: "{{ inputs.secs }}" }, script: 'sleep "$S"; echo slept' }, inputs: { secs: pipeline.secs } }
output_values:
  out: wait.stdout
"#;

#[tokio::test(flavor = "multi_thread")]
async fn cancelling_the_parent_cancels_the_child() {
    let f = sub_engine("cancel", &[("slow", INNER_SLOW)], 4);
    let id = start(
        &f.engine,
        StartRunRequest {
            yaml: Some("name: outer\nnodes:\n  sub: { pipeline: slow }\n".into()),
            ..Default::default()
        },
    );
    until("the child's task to run", || {
        subrun_id(&f.engine, &id, "sub#1")
            .and_then(|c| f.engine.get_run(&c).ok())
            .is_some_and(|c| {
                c.executions
                    .get("wait#1")
                    .is_some_and(|e| e.status == ExecStatus::Running)
            })
    })
    .await;
    let child = subrun_id(&f.engine, &id, "sub#1").unwrap();
    f.engine.cancel_run(&id, "tester").unwrap();
    let run = wait(&f.engine, &id).await;
    assert_eq!(run.status, RunStatus::Cancelled, "{}", dump(&run));
    assert_eq!(status(&run, "sub#1"), ExecStatus::Cancelled);
    let c = wait(&f.engine, &child).await;
    assert_eq!(c.status, RunStatus::Cancelled);
    let log = root_log(&f.engine, &child);
    assert!(
        log.contains(
            "cancelled: parent `outer` node `sub` was cancelled with its run (cancelled by tester)"
        ),
        "{log}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_outer_any_round_supersedes_the_child() {
    let f = sub_engine("supersede", &[("slow", INNER_SLOW)], 4);
    // Round 1 starts a slow child; `kick` starts round 2 a second later, which supersedes it.
    let outer = r#"
name: outer
inputs:
  - { name: go, type: boolean, default: true }
nodes:
  loop:
    any: { max_activations: 2 }
    inputs: { start: pipeline.go, again: kick.primary }
  secs:
    task: { shell: bash, env: { C: "{{ inputs.c }}" }, script: 'if [ "$C" = 1 ]; then printf 60; else printf 0; fi' }
    inputs: { c: loop.count }
  sub: { pipeline: slow, inputs: { secs: secs.stdout } }
  kick:
    if: { shell: bash, env: { C: "{{ inputs.c }}" }, script: 'sleep 1; if [ "$C" = 1 ]; then echo true; else echo false; fi > "$FORGE_OUTPUT_PRIMARY"' }
    inputs: { c: loop.count }
    outputs: [{ name: primary, type: boolean }]
output_values:
  out: sub.out
"#;
    let run = run_yaml(&f.engine, outer, Map::new()).await;
    assert_eq!(run.status, RunStatus::Succeeded, "{}", dump(&run));
    assert_eq!(
        status(&run, "sub#1"),
        ExecStatus::Superseded,
        "{}",
        dump(&run)
    );
    assert_eq!(status(&run, "sub#2"), ExecStatus::Succeeded);
    let first = run.executions["sub#1"]
        .subrun
        .as_ref()
        .expect("subrun")
        .run_id
        .clone();
    let c = wait(&f.engine, &first).await;
    assert_eq!(c.status, RunStatus::Cancelled);
    let log = root_log(&f.engine, &first);
    assert!(
        log.contains("cancelled: parent `outer` node `sub` was superseded by round 2"),
        "{log}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn pausing_the_parent_pauses_the_child() {
    let inner = "name: steps\nnodes:\n  a: { task: { shell: bash, script: 'sleep 1; echo a' } }\n  b: { task: { shell: bash, script: echo b }, inputs: { x: a.stdout } }\n";
    let f = sub_engine("pause", &[("steps", inner)], 4);
    let id = start(
        &f.engine,
        StartRunRequest {
            yaml: Some("name: outer\nnodes:\n  sub: { pipeline: steps }\n".into()),
            ..Default::default()
        },
    );
    until("the child's first task to run", || {
        subrun_id(&f.engine, &id, "sub#1")
            .and_then(|c| f.engine.get_run(&c).ok())
            .is_some_and(|c| {
                c.executions
                    .get("a#1")
                    .is_some_and(|e| e.status == ExecStatus::Running)
            })
    })
    .await;
    let child = subrun_id(&f.engine, &id, "sub#1").unwrap();
    f.engine.set_paused(&id, true, "tester").unwrap();
    assert!(
        f.engine.get_run(&child).unwrap().paused,
        "the pause reaches the child"
    );
    until("the child's first task to end", || {
        f.engine.get_run(&child).unwrap().executions["a#1"]
            .status
            .is_terminal()
    })
    .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let c = f.engine.get_run(&child).unwrap();
    assert!(
        !c.executions.contains_key("b#1"),
        "the paused child starts nothing new"
    );
    assert_eq!(c.status, RunStatus::Running);
    f.engine.set_paused(&id, false, "tester").unwrap();
    assert!(!f.engine.get_run(&child).unwrap().paused);
    let run = wait(&f.engine, &id).await;
    assert_eq!(run.status, RunStatus::Succeeded, "{}", dump(&run));
    assert_eq!(
        f.engine.get_run(&child).unwrap().status,
        RunStatus::Succeeded
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_subpipeline_holds_no_slot() {
    // One task slot: a sub-pipeline node holding it would starve its own child.
    let f = sub_engine("slots", &[("inner", INNER_ECHO)], 1);
    let outer = r#"
name: outer
nodes:
  first: { pipeline: inner, inputs: { x: { value: "1" } } }
  second: { pipeline: inner, inputs: { x: { value: "2" } } }
  side: { task: { shell: bash, script: printf side } }
output_values:
  a: first.v
  b: second.v
"#;
    let run = tokio::time::timeout(
        Duration::from_secs(60),
        run_yaml(&f.engine, outer, Map::new()),
    )
    .await
    .expect("no deadlock");
    assert_eq!(run.status, RunStatus::Succeeded, "{}", dump(&run));
    assert_eq!(
        (run.outputs["a"].clone(), run.outputs["b"].clone()),
        (json!("inner:1"), json!("inner:2"))
    );
}

const INNER_DEFAULTS: &str = r#"
name: defaults
inputs:
  - { name: a, type: string, default: "A" }
  - { name: b, type: string, default: "B" }
  - { name: c, type: string, default: "C" }
  - { name: d, type: string, default: "D" }
  - { name: e, type: string, default: "E" }
nodes:
  t:
    task: { shell: bash, env: { A: "{{ inputs.a }}", B: "{{ inputs.b }}", C: "{{ inputs.c }}", D: "{{ inputs.d }}", E: "{{ inputs.e }}" }, script: 'printf "%s|%s|%s|%s|%s" "$A" "$B" "$C" "$D" "$E"' }
    inputs: { a: pipeline.a, b: pipeline.b, c: pipeline.c, d: pipeline.d, e: pipeline.e }
output_values:
  v: t.stdout
"#;

#[tokio::test(flavor = "multi_thread")]
async fn unset_inputs_fall_back_to_the_inner_defaults() {
    let f = sub_engine("defaults", &[("defaults", INNER_DEFAULTS)], 4);
    // a: an optional outer input left unset; b: an explicit ""; c: optional, wired to a skipped
    // source; d: a literal null; e: not wired at all.
    let outer = r#"
name: outer
inputs:
  - { name: a, type: string, optional: true }
nodes:
  skipped:
    task: { shell: bash, script: 'printf x > "$FORGE_OUTPUT_OUT"' }
    inputs: { enabled: false }
    outputs: [{ name: out, type: string }]
  sub:
    pipeline: defaults
    inputs:
      a: { from: pipeline.a, required: false }
      b: { value: "" }
      c: { from: skipped.out, required: false }
      d: null
output_values:
  v: sub.v
"#;
    let run = run_yaml(&f.engine, outer, Map::new()).await;
    assert_eq!(run.status, RunStatus::Succeeded, "{}", dump(&run));
    // `d` shows the null was left out: passed on, it would replace the inner default ("").
    assert_eq!(run.outputs["v"], json!("A||C|D|E"), "{}", dump(&run));
    let child = f
        .engine
        .get_run(&run.executions["sub#1"].subrun.as_ref().unwrap().run_id)
        .unwrap();
    assert_eq!(
        child.arguments["b"],
        json!(""),
        "an explicit \"\" is passed on"
    );
    // An explicit outer value wins over the inner default.
    let run = run_yaml(&f.engine, outer, args(&[("a", json!("mine"))])).await;
    assert_eq!(run.outputs["v"], json!("mine||C|D|E"), "{}", dump(&run));
}

const TRICKLE: &str = r#"
name: trickle
nodes:
  slow: { task: { shell: bash, script: "echo first; sleep 4; echo second" } }
"#;

#[tokio::test(flavor = "multi_thread")]
async fn task_output_reaches_the_log_while_the_task_runs() {
    let engine = engine("trickle");
    let id = start(
        &engine,
        StartRunRequest {
            yaml: Some(TRICKLE.into()),
            ..Default::default()
        },
    );
    let mut seen_early = false;
    for _ in 0..60 {
        let running = engine
            .get_run(&id)
            .unwrap()
            .executions
            .get("slow#1")
            .is_some_and(|e| e.status == ExecStatus::Running);
        let text = engine
            .read_log(&id, "slow#1")
            .map(|l| serde_json::to_string(&l).unwrap())
            .unwrap_or_default();
        if text.contains("first") && !text.contains("second") {
            seen_early = running;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        seen_early,
        "the first line was not in the log while the task still ran"
    );
    let run = wait(&engine, &id).await;
    assert_eq!(run.status, RunStatus::Succeeded, "{}", dump(&run));
    assert!(
        serde_json::to_string(&engine.read_log(&id, "slow#1").unwrap())
            .unwrap()
            .contains("second")
    );
}
