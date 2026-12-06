//! The built-in `dev-loop` (and `feature` through it) read the project's toolchain settings
//! when their command inputs are empty (docs/design/pipeline-library.md section 3.5). Runs the
//! real built-ins with a fake agent runtime (needs `bash`, which on Windows means Git Bash).

use forge_engine::projects::ProjectPatch;
use forge_engine::runtime::{AgentError, AgentIo, AgentRequest, AgentResult, AgentRuntime};
use forge_engine::{Engine, EngineConfig, EngineError, ExecStatus, Run, StartRunRequest};
use futures::future::BoxFuture;
use serde_json::{json, Map, Value};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// A unique folder of this test's own, removed on drop.
struct Root(PathBuf);

impl Drop for Root {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0); // our own unique folder
    }
}

/// Plays every agent: reviewers approve, the test-command picker answers `exit 0` (and is
/// counted), everyone else replies with text. Prompts are recorded.
#[derive(Default)]
struct FakeAgents {
    prompts: Mutex<Vec<String>>,
}

const PICKER: &str = "decide the single bash command";

impl AgentRuntime for FakeAgents {
    fn name(&self) -> &'static str {
        "fake-agents"
    }
    fn describe(&self) -> String {
        "fake-agents".into()
    }
    fn run<'a>(&'a self, req: AgentRequest, _io: AgentIo) -> BoxFuture<'a, Result<AgentResult, AgentError>> {
        Box::pin(async move {
            self.prompts.lock().unwrap().push(req.prompt.clone());
            let structured = if req.prompt.contains("Review the current uncommitted changes") || req.prompt.contains("Review the designer's latest design") {
                Some(json!({ "approved": true, "comments": "fine" }))
            } else if req.prompt.contains(PICKER) {
                Some(json!({ "command": "exit 0" }))
            } else {
                None
            };
            Ok(AgentResult { session_id: Some("s".into()), subtype: "success".into(), result: Some("done".into()), structured_output: structured, num_turns: 1, ..Default::default() })
        })
    }
}

struct Fx {
    engine: Engine,
    fake: Arc<FakeAgents>,
    ws: PathBuf,
    _root: Root,
}

fn fixture(tag: &str, toolchain: Value) -> Fx {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let root = Root(std::env::temp_dir().join(format!("forge-test-devtc-{tag}-{}-{nanos}", std::process::id())));
    let ws = root.0.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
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
    engine.set_mcp_base("http://127.0.0.1:1".into());
    let fake = Arc::new(FakeAgents::default());
    engine.register_runtime("claude-code", fake.clone());
    engine.projects().create("Demo", None, &ws, None).unwrap();
    engine.patch_project("demo", ProjectPatch { toolchain: Some(toolchain), ..Default::default() }, false).unwrap();
    Fx { engine, fake, ws, _root: root }
}

async fn run(fx: &Fx, pipeline: &str, arguments: Value) -> Run {
    let req = StartRunRequest { pipeline: Some(pipeline.into()), project: Some("demo".into()), arguments: arguments.as_object().cloned().unwrap_or_default(), ..Default::default() };
    let id = match fx.engine.start_run(req) {
        Ok(r) => r.id,
        Err(EngineError::Invalid { message, diagnostics }) => panic!("start failed: {message}: {diagnostics:?}"),
        Err(e) => panic!("start failed: {e}"),
    };
    for _ in 0..1200 {
        let run = fx.engine.get_run(&id).unwrap();
        if run.status.is_terminal() {
            return run;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("run timed out: {}", serde_json::to_string_pretty(&fx.engine.get_run(&id).unwrap().executions).unwrap());
}

fn dump(run: &Run) -> String {
    serde_json::to_string_pretty(&run.executions).unwrap()
}

fn statuses(run: &Run, node: &str) -> Vec<ExecStatus> {
    run.executions.values().filter(|e| e.node_id == node).map(|e| e.status).collect()
}

fn coder_prompts(fx: &Fx) -> Vec<String> {
    fx.fake.prompts.lock().unwrap().iter().filter(|p| p.starts_with("Task:")).cloned().collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_test_command_comes_from_settings_without_the_picker() {
    let fx = fixture("settings", json!({"commands": {"test": "exit 0", "typecheck": "make quick", "format": "make fmt"}}));
    let r = run(&fx, "dev-loop", json!({"task": "fix it"})).await;
    assert_eq!(r.outputs["done"], json!(true), "{}", dump(&r));
    assert_eq!(r.outputs["rounds"], json!(1));
    // The picker never ran; no build or lint: the build step is skipped.
    assert!(statuses(&r, "find_cmd").iter().all(|s| *s == ExecStatus::Skipped), "{}", dump(&r));
    assert!(!fx.fake.prompts.lock().unwrap().iter().any(|p| p.contains(PICKER)));
    assert!(r.outputs["build"].as_str().unwrap().starts_with("no build or lint command; skipped"), "{}", dump(&r));
    // The coder is told the test command, the fast check and the formatter.
    let p = coder_prompts(&fx).remove(0);
    assert!(p.contains("tests are run with: exit 0") && p.contains("need one (`make quick`)") && p.contains("run the formatter: `make fmt`"), "{p}");
    // An explicit input still wins over the settings.
    let r = run(&fx, "dev-loop", json!({"task": "fix it", "test_command": "true"})).await;
    assert_eq!(r.outputs["done"], json!(true), "{}", dump(&r));
    assert!(coder_prompts(&fx).last().unwrap().contains("tests are run with: true"));
}

#[tokio::test(flavor = "multi_thread")]
async fn without_any_command_the_picker_runs_as_before() {
    let fx = fixture("picker", json!({}));
    let r = run(&fx, "dev-loop", json!({"task": "fix it"})).await;
    assert_eq!(r.outputs["done"], json!(true), "{}", dump(&r));
    assert!(statuses(&r, "find_cmd").contains(&ExecStatus::Succeeded), "{}", dump(&r));
    // Nothing detected in an empty workspace: today's fallback wording.
    assert!(coder_prompts(&fx)[0].contains("for example `cargo check -p <crate>`"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failing_lint_without_a_build_loops_back_as_a_build_failure() {
    // Lint fails the first time and passes afterwards; no build command at all.
    let fx = fixture("lint", json!({"commands": {"test": "exit 0", "build": "", "lint": "if [ -f lint-ok ]; then exit 0; fi; touch lint-ok; echo bad style; exit 3"}}));
    let r = run(&fx, "dev-loop", json!({"task": "fix it"})).await;
    assert_eq!(r.outputs["done"], json!(true), "{}", dump(&r));
    assert_eq!(r.outputs["rounds"], json!(2), "{}", dump(&r));
    assert_eq!(r.executions["work#2"].outputs["source"], json!("build"), "{}", dump(&r));
    let second = coder_prompts(&fx).remove(1);
    assert!(second.contains("lint exit code 3") && second.contains("bad style"), "{second}");
    assert!(r.outputs["build"].as_str().unwrap().starts_with("lint passed"), "{}", dump(&r));
    assert!(fx.ws.join("lint-ok").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn build_then_lint_and_the_detected_build() {
    // A cargo workspace: the build is detected and wrapped; the wrapper `true` stands in for building.
    let fx = fixture("detect", json!({"commands": {"test": "exit 0", "lint": "echo linted"}, "test_wrapper": "true {{ command }}"}));
    std::fs::write(fx.ws.join("Cargo.toml"), "[workspace]\n").unwrap();
    let r = run(&fx, "dev-loop", json!({"task": "fix it"})).await;
    assert_eq!(r.outputs["done"], json!(true), "{}", dump(&r));
    assert!(r.outputs["build"].as_str().unwrap().starts_with("build and lint passed"), "{}", dump(&r));
    let log: Vec<String> = fx.engine.read_log(&r.id, "root").unwrap().into_iter().filter_map(|e| serde_json::to_value(&e.body).ok()?["text"].as_str().map(String::from)).collect();
    assert!(log.iter().any(|l| l.contains("build = `true 'cargo build --workspace --tests'` (detected: cargo, wrapped)")), "{log:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn feature_passes_the_toolchain_to_its_dev_loop_child() {
    let fx = fixture("feature", json!({"commands": {"test": "exit 0"}}));
    let mut a = Map::new();
    a.insert("request".into(), json!("Add a dark mode"));
    a.insert("doc_path".into(), json!("docs/dark-mode.md"));
    let r = run(&fx, "feature", Value::Object(a)).await;
    assert_eq!(r.outputs["done"], json!(true), "{}", dump(&r));
    let dev = r.executions.values().find(|e| e.node_id == "dev").and_then(|e| e.subrun.clone()).expect("dev sub-run");
    let child = fx.engine.get_run(&dev.run_id).unwrap();
    assert_eq!(child.pipeline_source.as_deref(), Some("builtin/dev-loop"));
    assert!(statuses(&child, "find_cmd").iter().all(|s| *s == ExecStatus::Skipped), "{}", dump(&child));
    assert!(coder_prompts(&fx).iter().any(|p| p.contains("tests are run with: exit 0")));
    let log: Vec<String> = fx.engine.read_log(&child.id, "root").unwrap().into_iter().filter_map(|e| serde_json::to_value(&e.body).ok()?["text"].as_str().map(String::from)).collect();
    assert!(log.iter().any(|l| l.starts_with("toolchain: ") && l.contains("test = `exit 0` (setting)")), "{log:?}");
}
