//! The built-in `feature` pipeline (docs/design/subpipelines.md section 6): validation against
//! the built-in dev-loop and against project copies, and its paths end to end with a fake agent
//! runtime (needs `bash`, which on Windows means Git Bash).

use forge_engine::engine::BUILTIN_PIPELINES;
use forge_engine::library::FileLibrary;
use forge_engine::runtime::{AgentError, AgentIo, AgentRequest, AgentResult, AgentRuntime};
use forge_engine::{Engine, EngineConfig, EngineError, ExecStatus, Run, RunStatus, StartRunRequest};
use futures::future::BoxFuture;
use serde_json::{json, Map, Value};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// A unique folder of this test's own, removed on drop.
struct Root(PathBuf);

impl Root {
    fn new(tag: &str) -> Self {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let root = std::env::temp_dir().join(format!("forge-test-feature-{tag}-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        Root(root)
    }
}

impl Drop for Root {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0); // our own unique folder
    }
}

/// A project copy of dev-loop as old as this project's: only `task` and `test_command`.
const MINIMAL_DEV_LOOP: &str = r#"
name: dev-loop
inputs:
  - { name: task, type: string }
  - { name: test_command, type: string, default: "echo project-default" }
nodes:
  t:
    task:
      shell: bash
      stdin: "{{ inputs.task }}"
      env: { CMD: "{{ inputs.cmd }}" }
      script: |
        cat > "$FORGE_OUTPUT_TASK"
        printf '%s' "$CMD" > "$FORGE_OUTPUT_CMD"
        echo true > "$FORGE_OUTPUT_DONE"
        echo 1 > "$FORGE_OUTPUT_ROUNDS"
        printf 'looks good' > "$FORGE_OUTPUT_REVIEW"
    inputs: { task: pipeline.task, cmd: pipeline.test_command }
    outputs:
      - { name: task, type: string }
      - { name: cmd, type: string }
      - { name: done, type: boolean }
      - { name: rounds, type: integer }
      - { name: review, type: string }
output_values:
  done: t.done
  rounds: t.rounds
  review: t.review
  task: t.task
  test_command: t.cmd
"#;

fn blocking(lib: &FileLibrary) -> Vec<String> {
    let d = lib.pipeline("feature").expect("feature is a built-in");
    assert!(d.spec.is_some(), "{:?}", d.diagnostics);
    d.diagnostics.iter().filter(|d| forge_pipeline::validate::is_blocking(d)).map(|d| format!("{}: {}", d.path, d.message)).collect()
}

#[test]
fn feature_validates_against_the_builtin_dev_loop_and_a_minimal_project_copy() {
    // The built-ins only.
    assert_eq!(blocking(&FileLibrary::new(vec![], vec![], BUILTIN_PIPELINES)), Vec::<String>::new());

    // A project copy with only `task` and `test_command`, like this project's.
    let root = Root::new("validate");
    let project = root.0.join("project");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("dev-loop.yaml"), MINIMAL_DEV_LOOP).unwrap();
    let lib = FileLibrary::new(vec![project.clone()], vec![], BUILTIN_PIPELINES).with_project_dirs(1);
    assert_eq!(blocking(&lib), Vec::<String>::new());

    // A copy that breaks the contract is reported on the node, naming the copy.
    std::fs::write(project.join("dev-loop.yaml"), "name: dev-loop\ninputs:\n  - { name: task, type: string }\nnodes:\n  t: { task: { shell: bash, script: 'true' } }\noutput_values:\n  done: t.exit_code\n").unwrap();
    let lib = FileLibrary::new(vec![project], vec![], BUILTIN_PIPELINES).with_project_dirs(1);
    let errors = blocking(&lib);
    assert!(errors.iter().any(|e| e.contains("nodes/dev") && e.contains("pipeline `dev-loop` (project copy) has no input `test_command`")), "{errors:?}");
}

// ---------------------------------------------------------------------------
// The paths, end to end: the real built-in design-loop with a fake runtime, and the
// minimal project copy of dev-loop above.
// ---------------------------------------------------------------------------

/// Plays the agents: the design reviewer answers `design_ok`, the human approval answers
/// `human` (approve or reject); every other agent replies with plain text.
struct FakeAgents {
    design_ok: bool,
    human: bool,
    prompts: Mutex<Vec<String>>,
}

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
            let structured = if req.prompt.contains("Review the designer's latest design") {
                Some(json!({ "approved": self.design_ok, "comments": if self.design_ok { "fine" } else { "needs work" } }))
            } else if req.prompt.contains("ask_human") {
                Some(json!({ "approved": self.human, "comments": if self.human { "Ship it." } else { "Not like this." } }))
            } else {
                None
            };
            Ok(AgentResult { session_id: Some("s".into()), subtype: "success".into(), result: Some("a design".into()), structured_output: structured, num_turns: 1, ..Default::default() })
        })
    }
}

struct Fx {
    engine: Engine,
    fake: Arc<FakeAgents>,
    _root: Root,
}

fn fixture(tag: &str, design_ok: bool, human: bool) -> Fx {
    let root = Root::new(tag);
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
    let fake = Arc::new(FakeAgents { design_ok, human, prompts: Mutex::new(Vec::new()) });
    engine.register_runtime("claude-code", fake.clone());
    let project = engine.projects().create("Demo", None, &ws, None).unwrap();
    let dir = engine.projects().pipelines_dir(&project.id);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("dev-loop.yaml"), MINIMAL_DEV_LOOP).unwrap();
    Fx { engine, fake, _root: root }
}

async fn run_feature(fx: &Fx, arguments: Map<String, Value>) -> Run {
    let req = StartRunRequest { pipeline: Some("feature".into()), project: Some("demo".into()), arguments, ..Default::default() };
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
    panic!("feature run timed out: {}", serde_json::to_string_pretty(&fx.engine.get_run(&id).unwrap().executions).unwrap());
}

fn args(approve: Option<bool>) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("request".into(), json!("Add a dark mode"));
    m.insert("doc_path".into(), json!("docs/dark-mode.md"));
    if let Some(a) = approve {
        m.insert("approve_design".into(), json!(a));
    }
    m
}

fn status(run: &Run, node: &str) -> Option<ExecStatus> {
    run.executions.values().filter(|e| e.node_id == node).map(|e| e.status).last()
}

fn dump(run: &Run) -> String {
    serde_json::to_string_pretty(&run.executions).unwrap()
}

/// The dev-loop child run of a feature run.
fn dev_child(fx: &Fx, run: &Run) -> Run {
    let exec = run.executions.values().find(|e| e.node_id == "dev").unwrap_or_else(|| panic!("no dev execution: {}", dump(run)));
    fx.engine.get_run(&exec.subrun.as_ref().expect("dev has a sub-run").run_id).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_design_that_is_not_approved_builds_nothing() {
    let fx = fixture("rejected-design", false, true);
    let run = run_feature(&fx, args(None)).await;
    // The built-in design-loop gives up after its rounds by failing (its `round` guard), so the
    // `design` node fails, the run fails and nothing downstream runs.
    assert_eq!(run.status, RunStatus::Failed, "{}", dump(&run));
    assert_eq!(status(&run, "design"), Some(ExecStatus::Failed), "{}", dump(&run));
    assert!(run.outputs.get("done").is_none_or(Value::is_null), "{}", dump(&run));
    for node in ["design_ok", "need_human", "approve", "go", "compose", "dev"] {
        assert!(matches!(status(&run, node), None | Some(ExecStatus::Skipped)), "{node}: {}", dump(&run));
    }
    assert!(!fx.fake.prompts.lock().unwrap().iter().any(|p| p.contains("ask_human")));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_approved_design_is_built_without_asking_by_default() {
    let fx = fixture("auto", true, false);
    let run = run_feature(&fx, args(None)).await;
    assert_eq!(run.status, RunStatus::Succeeded, "{}", dump(&run));
    assert_eq!(run.outputs["done"], json!(true), "{}", dump(&run));
    assert_eq!(run.outputs["design_approved"], json!(true));
    assert_eq!(run.outputs["doc_path"], json!("docs/dark-mode.md"));
    assert_eq!(run.outputs["design_rounds"], json!(1));
    assert_eq!(run.outputs["dev_rounds"], json!(1));
    assert_eq!(run.outputs["review"], json!("looks good"));
    assert!(run.outputs.get("human_approved").is_none_or(Value::is_null), "{}", dump(&run));
    assert!(matches!(status(&run, "approve"), None | Some(ExecStatus::Skipped)), "{}", dump(&run));
    assert!(!fx.fake.prompts.lock().unwrap().iter().any(|p| p.contains("ask_human")), "approve_design defaults to false");
    // The designer was told where to write the doc.
    assert!(fx.fake.prompts.lock().unwrap().iter().any(|p| p.contains("Write the design document to docs/dark-mode.md")));
    // dev-loop got the composed task, and with no test_command given its own default applied.
    let child = dev_child(&fx, &run);
    assert_eq!(child.status, RunStatus::Succeeded);
    let task = child.outputs["task"].as_str().unwrap();
    assert!(task.contains("Implement the approved design in `docs/dark-mode.md`") && task.contains("Add a dark mode"), "{task}");
    assert_eq!(child.outputs["test_command"], json!("echo project-default"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_human_approval_builds_with_the_comments() {
    let fx = fixture("human-approve", true, true);
    let mut a = args(Some(true));
    a.insert("test_command".into(), json!("make test"));
    let run = run_feature(&fx, a).await;
    assert_eq!(run.status, RunStatus::Succeeded, "{}", dump(&run));
    assert_eq!(run.outputs["human_approved"], json!(true));
    assert_eq!(run.outputs["done"], json!(true));
    let child = dev_child(&fx, &run);
    assert!(child.outputs["task"].as_str().unwrap().contains("Ship it."), "{:?}", child.outputs);
    // An explicit test_command wins over dev-loop's default.
    assert_eq!(child.outputs["test_command"], json!("make test"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_human_rejection_builds_nothing() {
    let fx = fixture("human-reject", true, false);
    let run = run_feature(&fx, args(Some(true))).await;
    assert_eq!(run.outputs["design_approved"], json!(true), "{}", dump(&run));
    assert_eq!(run.outputs["human_approved"], json!(false), "{}", dump(&run));
    assert!(run.outputs.get("done").is_none_or(Value::is_null), "{}", dump(&run));
    for node in ["compose", "dev"] {
        assert!(matches!(status(&run, node), None | Some(ExecStatus::Skipped)), "{node}: {}", dump(&run));
    }
    let approve = run.executions.values().find(|e| e.node_id == "approve").expect("approve ran");
    assert_eq!(approve.outputs["comments"], json!("Not like this."));
}
