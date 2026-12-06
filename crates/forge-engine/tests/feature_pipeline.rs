//! The built-in `feature` pipeline (docs/design/subpipelines.md section 6): validation against
//! the built-in dev-loop and against project copies, and its paths end to end (the design and code
//! human reviews included) with a fake agent
//! runtime (needs `bash`, which on Windows means Git Bash).

use forge_engine::engine::BUILTIN_PIPELINES;
use forge_engine::library::FileLibrary;
use forge_engine::runtime::{AgentError, AgentIo, AgentRequest, AgentResult, AgentRuntime};
use forge_engine::reviews::{Decision, Review, ReviewStatus};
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
// The paths, end to end: the real built-in design-loop with a fake runtime, and either the
// minimal project copy of dev-loop above or (with a git workspace) the real built-in one.
// The design is approved by the human review step (no agent sits in the gate).
// ---------------------------------------------------------------------------

/// Plays the agents: the design reviewer answers `design_ok`, the code reviewer approves; every
/// other agent replies with plain text.
struct FakeAgents {
    design_ok: bool,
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
            } else if req.prompt.contains("Review the current uncommitted changes") {
                Some(json!({ "approved": true, "comments": "lgtm" }))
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

fn git(dir: &std::path::Path, args: &[&str]) {
    let o = std::process::Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
    assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
}

/// `real_dev_loop`: no project copy of dev-loop, and a git repository as the workspace (the
/// built-in dev-loop reviews the change).
fn fixture(tag: &str, design_ok: bool, real_dev_loop: bool) -> Fx {
    let root = Root::new(tag);
    let ws = root.0.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    if real_dev_loop {
        git(&ws, &["init", "-q", "-b", "main"]);
        git(&ws, &["config", "user.email", "t@example.com"]);
        git(&ws, &["config", "user.name", "T"]);
        std::fs::write(ws.join("readme.txt"), "hello\n").unwrap();
        git(&ws, &["add", "-A"]);
        git(&ws, &["commit", "-q", "-m", "base"]);
    }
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
    let fake = Arc::new(FakeAgents { design_ok, prompts: Mutex::new(Vec::new()) });
    engine.register_runtime("claude-code", fake.clone());
    let project = engine.projects().create("Demo", None, &ws, None).unwrap();
    if !real_dev_loop {
        let dir = engine.projects().pipelines_dir(&project.id);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("dev-loop.yaml"), MINIMAL_DEV_LOOP).unwrap();
    }
    Fx { engine, fake, _root: root }
}

fn start_feature(fx: &Fx, arguments: Map<String, Value>) -> String {
    let req = StartRunRequest { pipeline: Some("feature".into()), project: Some("demo".into()), arguments, ..Default::default() };
    match fx.engine.start_run(req) {
        Ok(r) => r.id,
        Err(EngineError::Invalid { message, diagnostics }) => panic!("start failed: {message}: {diagnostics:?}"),
        Err(e) => panic!("start failed: {e}"),
    }
}

async fn finished(fx: &Fx, id: &str) -> Run {
    for _ in 0..1200 {
        let run = fx.engine.get_run(id).unwrap();
        if run.status.is_terminal() {
            return run;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("feature run timed out: {}", serde_json::to_string_pretty(&fx.engine.get_run(id).unwrap().executions).unwrap());
}

async fn run_feature(fx: &Fx, arguments: Map<String, Value>) -> Run {
    let id = start_feature(fx, arguments);
    finished(fx, &id).await
}

/// The open review of a round, once its question is asked.
async fn open_review(fx: &Fx, round: u32) -> Review {
    for _ in 0..1200 {
        if let Some(r) = fx.engine.reviews().list("demo").into_iter().find(|r| r.status == ReviewStatus::Open && r.round == round && r.question.is_some()) {
            return r;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("no open review of round {round}");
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

/// The child run of a feature run's node.
fn child(fx: &Fx, run: &Run, node: &str) -> Run {
    let exec = run.executions.values().find(|e| e.node_id == node).unwrap_or_else(|| panic!("no {node} execution: {}", dump(run)));
    fx.engine.get_run(&exec.subrun.as_ref().expect("a sub-run").run_id).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_design_that_is_not_approved_builds_nothing() {
    let fx = fixture("rejected-design", false, false);
    let run = run_feature(&fx, args(None)).await;
    // design-loop ends its rounds with `approved: false` (its `exhausted` is wired), so the feature
    // run ends normally and nothing downstream runs.
    assert_eq!(run.status, RunStatus::Succeeded, "{}", dump(&run));
    assert_eq!(run.outputs["design_approved"], json!(false), "{}", dump(&run));
    assert_eq!(run.outputs["design_rounds"], json!(6));
    assert!(run.outputs.get("done").is_none_or(Value::is_null), "{}", dump(&run));
    for node in ["compose", "dev"] {
        assert!(matches!(status(&run, node), None | Some(ExecStatus::Skipped)), "{node}: {}", dump(&run));
    }
    // In the last round the rejection was still acknowledged, which ended the loop.
    let design = child(&fx, &run, "design");
    assert_eq!(design.outputs["approved"], json!(false));
    assert!(design.executions.values().any(|e| e.node_id == "verdict" && e.outputs["source"] == json!("exhausted")), "{}", dump(&design));
    assert!(fx.engine.reviews().list("demo").is_empty());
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
    // The policy defaults to never: the design review step was skipped, nobody was asked.
    assert_eq!(run.outputs["human_approved"], json!("skipped"), "{}", dump(&run));
    assert!(fx.engine.reviews().list("demo").is_empty());
    assert!(fx.engine.questions().list("demo").is_empty());
    // The designer was told where to write the doc.
    assert!(fx.fake.prompts.lock().unwrap().iter().any(|p| p.contains("Write the design document to docs/dark-mode.md")));
    // dev-loop got the composed task, and with no test_command given its own default applied.
    let dev = child(&fx, &run, "dev");
    assert_eq!(dev.status, RunStatus::Succeeded);
    let task = dev.outputs["task"].as_str().unwrap();
    assert!(task.contains("Implement the approved design in `docs/dark-mode.md`") && task.contains("Add a dark mode"), "{task}");
    assert_eq!(dev.outputs["test_command"], json!("echo project-default"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_human_approval_builds_with_the_comments() {
    let fx = fixture("human-approve", true, false);
    let mut a = args(Some(true));
    a.insert("test_command".into(), json!("make test"));
    let id = start_feature(&fx, a);
    // approve_design: the design review step asks (until_waived, from the run's input).
    let r = open_review(&fx, 1).await;
    assert!(r.title.starts_with("Design: Add a dark mode"), "{}", r.title);
    assert!(!r.subject.is_change());
    // The doc wasn't written by the fake designer: the review shows the design text.
    assert_eq!(fx.engine.reviews().read_snapshot("demo", &r.id).unwrap(), "a design");
    fx.engine.decide_review("demo", &r.id, Decision::Approve, Some("Ship it.".into()), "alice", "web").unwrap();
    let run = finished(&fx, &id).await;
    assert_eq!(run.status, RunStatus::Succeeded, "{}", dump(&run));
    assert_eq!(run.outputs["human_approved"], json!("approved"));
    assert_eq!(run.outputs["done"], json!(true));
    let dev = child(&fx, &run, "dev");
    assert!(dev.outputs["task"].as_str().unwrap().contains("Ship it."), "{:?}", dev.outputs);
    // An explicit test_command wins over dev-loop's default.
    assert_eq!(dev.outputs["test_command"], json!("make test"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_for_changes_goes_back_to_the_designer_never_to_a_rejection() {
    let fx = fixture("human-changes", true, false);
    let id = start_feature(&fx, args(Some(true)));
    let r1 = open_review(&fx, 1).await;
    fx.engine.decide_review("demo", &r1.id, Decision::RequestChanges, Some("Use CSS variables".into()), "alice", "vscode").unwrap();
    // The designer revises (round 2, from the human), the design reviewer approves again, and a
    // second review opens.
    let r2 = open_review(&fx, 2).await;
    {
        let prompts = fx.fake.prompts.lock().unwrap();
        let revise = prompts.iter().find(|p| p.contains("A person reviewed your design")).expect("the designer got the request");
        assert!(revise.contains("Use CSS variables") && revise.contains("Round 2."), "{revise}");
    }
    // An unanswered review keeps waiting: nothing ends while nobody decides.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(fx.engine.get_run(&id).unwrap().status, RunStatus::Running);
    fx.engine.decide_review("demo", &r2.id, Decision::Approve, None, "alice", "web").unwrap();
    let run = finished(&fx, &id).await;
    assert_eq!(run.status, RunStatus::Succeeded, "{}", dump(&run));
    assert_eq!((run.outputs["design_approved"].clone(), run.outputs["design_rounds"].clone()), (json!(true), json!(2)));
    assert_eq!(run.outputs["done"], json!(true));
}

#[tokio::test(flavor = "multi_thread")]
async fn approving_the_design_going_forward_skips_the_code_review() {
    let fx = fixture("forward", true, true);
    let mut a = args(None);
    a.insert("human_review".into(), json!("until_waived"));
    a.insert("test_command".into(), json!("true"));
    let id = start_feature(&fx, a);
    let r = open_review(&fx, 1).await;
    fx.engine.decide_review("demo", &r.id, Decision::ApproveForward, None, "alice", "web").unwrap();
    let run = finished(&fx, &id).await;
    assert_eq!(run.status, RunStatus::Succeeded, "{}", dump(&run));
    assert_eq!(run.review_policy, Some(forge_engine::types::review::ReviewPolicy::Never), "the run family is waived");
    assert_eq!(run.outputs["human_approved"], json!("approved_forward"));
    assert_eq!(run.outputs["done"], json!(true), "{}", dump(&run));
    // The built-in dev-loop's review step resolved to never (the run family) and was skipped.
    let dev = child(&fx, &run, "dev");
    assert_eq!(dev.outputs["human_review"], json!("skipped"), "{}", dump(&dev));
    assert_eq!(fx.engine.reviews().list("demo").len(), 1, "only the design was reviewed");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_built_in_dev_loop_asks_for_a_code_review_and_loops_on_changes() {
    let fx = fixture("code-review", true, true);
    let mut a = args(None);
    a.insert("human_review".into(), json!("always"));
    a.insert("test_command".into(), json!("true"));
    let id = start_feature(&fx, a);
    // The design review (inherited `always`), then the code review.
    let design = open_review(&fx, 1).await;
    fx.engine.decide_review("demo", &design.id, Decision::Approve, None, "alice", "web").unwrap();
    let code = loop {
        let r = fx.engine.reviews().list("demo").into_iter().find(|r| r.status == ReviewStatus::Open && r.subject.is_change() && r.question.is_some());
        if let Some(r) = r {
            break r;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert!(code.summary.contains("Reviewer agent: lgtm"), "{}", code.summary);
    // Changes go to the coder as `human` feedback.
    fx.engine.decide_review("demo", &code.id, Decision::RequestChanges, Some("Add a test".into()), "alice", "vscode").unwrap();
    let again = loop {
        let r = fx.engine.reviews().list("demo").into_iter().find(|r| r.status == ReviewStatus::Open && r.subject.is_change() && r.round == 2 && r.question.is_some());
        if let Some(r) = r {
            break r;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    {
        let prompts = fx.fake.prompts.lock().unwrap();
        assert!(prompts.iter().any(|p| p.contains("Input from `human`") && p.contains("Add a test")), "the coder got the request");
    }
    fx.engine.decide_review("demo", &again.id, Decision::Approve, None, "alice", "web").unwrap();
    let run = finished(&fx, &id).await;
    assert_eq!(run.status, RunStatus::Succeeded, "{}", dump(&run));
    assert_eq!(run.outputs["done"], json!(true));
    assert_eq!(child(&fx, &run, "dev").outputs["human_review"], json!("approved"));
}
