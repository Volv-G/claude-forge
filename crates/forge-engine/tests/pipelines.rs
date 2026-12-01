//! End-to-end engine tests with deterministic nodes only (they need `bash`,
//! which on Windows means Git Bash).

use forge_engine::{Engine, EngineConfig, ExecStatus, Run, RunEvent, RunStatus, StartRunRequest};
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

fn status(run: &Run, id: &str) -> ExecStatus {
    run.executions.get(id).unwrap_or_else(|| panic!("no execution {id}")).status
}

#[tokio::test(flavor = "multi_thread")]
async fn hello_tasks_converges() {
    let engine = engine("hello");
    let id = start(&engine, StartRunRequest { pipeline: Some("hello-tasks".into()), ..Default::default() });
    let run = wait(&engine, &id).await;
    let dump = || serde_json::to_string_pretty(&run.executions).unwrap();
    assert_eq!(run.status, RunStatus::Succeeded, "{}", dump());
    assert_eq!(run.outputs["iterations"], json!(3));
    assert!(run.outputs["message"].as_str().unwrap().contains("HELLO WORLD"), "{}", run.outputs);
    assert_eq!(status(&run, "never"), ExecStatus::Skipped);
    assert_eq!(status(&run, "converge/1/check"), ExecStatus::Succeeded);
    assert_eq!(run.executions["converge/1/check"].outputs["exit_code"], json!(1));
    assert_eq!(run.executions["converge/3/check"].outputs["exit_code"], json!(0));
    assert!(!run.executions.contains_key("converge/4"));
    assert_eq!(run.executions["lint"].outputs["passed"], json!(true));
    assert_eq!(run.executions["greet"].outputs["info"]["words"], json!(2));
    // The previous iteration's output is visible to the next one.
    let log = engine.read_log(&id, "converge/2/work").unwrap();
    assert!(log.iter().any(|e| serde_json::to_string(e).unwrap().contains("not yet")));
}

#[tokio::test(flavor = "multi_thread")]
async fn loop_exhaustion_fails_and_skips_downstream() {
    let engine = engine("exhaust");
    let mut args = Map::new();
    args.insert("target".into(), json!(99));
    let id = start(&engine, StartRunRequest { pipeline: Some("hello-tasks".into()), arguments: args, ..Default::default() });
    let run = wait(&engine, &id).await;
    assert_eq!(run.status, RunStatus::Failed);
    assert_eq!(status(&run, "converge"), ExecStatus::Failed);
    assert!(run.executions["converge"].error.as_deref().unwrap().contains("did not converge"));
    assert_eq!(status(&run, "celebrate"), ExecStatus::Skipped);
    assert_eq!(run.executions["converge"].outputs["iterations"], json!(5));
}

const SLOW: &str = r#"
name: slow
nodes:
  sleepy:
    task:
      shell: bash
      script: echo start; sleep 30; echo never
  after:
    depends_on: [sleepy]
    task: { shell: bash, script: echo after }
"#;

#[tokio::test(flavor = "multi_thread")]
async fn cancel_kills_running_task() {
    let engine = engine("cancel");
    let id = start(&engine, StartRunRequest { yaml: Some(SLOW.into()), ..Default::default() });
    // Wait until the task is running.
    for _ in 0..100 {
        if engine.get_run(&id).unwrap().executions.get("sleepy").is_some_and(|e| e.status == ExecStatus::Running) {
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
    assert_eq!(status(&run, "sleepy"), ExecStatus::Cancelled);
    assert_eq!(status(&run, "after"), ExecStatus::Cancelled);
}

const PAUSABLE: &str = r#"
name: pausable
nodes:
  a: { task: { shell: bash, script: "sleep 1; echo a" } }
  b: { depends_on: [a], task: { shell: bash, script: echo b } }
"#;

#[tokio::test(flavor = "multi_thread")]
async fn pause_holds_new_nodes() {
    let engine = engine("pause");
    let id = start(&engine, StartRunRequest { yaml: Some(PAUSABLE.into()), ..Default::default() });
    for _ in 0..200 {
        if engine.get_run(&id).unwrap().executions.get("a").is_some_and(|e| e.status == ExecStatus::Running) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    engine.set_paused(&id, true, "test").unwrap();
    // `a` (already running) finishes; `b` must stay pending.
    for _ in 0..200 {
        if engine.get_run(&id).unwrap().executions["a"].status.is_terminal() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    let run = engine.get_run(&id).unwrap();
    assert_eq!(status(&run, "a"), ExecStatus::Succeeded);
    assert_eq!(status(&run, "b"), ExecStatus::Pending, "b must not start while paused");
    engine.set_paused(&id, false, "test").unwrap();
    let run = wait(&engine, &id).await;
    assert_eq!(run.status, RunStatus::Succeeded);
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
  out: "{{ nodes.flaky.outputs.stdout }}"
"#;

#[tokio::test(flavor = "multi_thread")]
async fn retries_until_success() {
    let engine = engine("retry");
    let id = start(&engine, StartRunRequest { yaml: Some(RETRY.into()), ..Default::default() });
    let run = wait(&engine, &id).await;
    assert_eq!(run.status, RunStatus::Succeeded, "{:?}", run.executions["flaky"]);
    assert_eq!(run.executions["flaky"].attempt, 3);
    assert_eq!(run.outputs["out"], Value::String("ok".into()));
}

#[tokio::test(flavor = "multi_thread")]
async fn invalid_pipeline_is_rejected() {
    let engine = engine("invalid");
    let err = engine
        .start_run(StartRunRequest { yaml: Some("nodes:\n  a: { task: { command: [x] }, depends_on: [nope] }\n".into()), ..Default::default() })
        .unwrap_err();
    assert!(err.to_string().contains("invalid"), "{err}");
}
