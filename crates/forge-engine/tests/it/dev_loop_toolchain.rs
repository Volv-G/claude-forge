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

#[tokio::test(flavor = "multi_thread")]
async fn the_full_suite_runs_once_at_the_end_and_a_failure_loops_back_to_the_coder() {
    // `test` runs every round; `test_full` fails the first time, then passes.
    let fx = fixture(
        "full",
        json!({"commands": {"test": "touch -- round-test; exit 0", "test_full": "if [ -f full-ok ]; then exit 0; fi; touch full-ok; echo full suite broke; exit 4"}}),
    );
    let r = run(&fx, "dev-loop", json!({"task": "fix it"})).await;
    assert_eq!(r.outputs["done"], json!(true), "{}", dump(&r));
    assert_eq!(r.outputs["rounds"], json!(2), "{}", dump(&r));
    assert_eq!(
        r.executions["work#2"].outputs["source"],
        json!("full"),
        "{}",
        dump(&r)
    );
    let second = coder_prompts(&fx).remove(1);
    assert!(
        second.contains("full test suite exit code 4") && second.contains("full suite broke"),
        "{second}"
    );
    // Once per approved, green round: the changed-only tests ran again in between.
    assert_eq!(statuses(&r, "full_tests").len(), 2, "{}", dump(&r));
    assert_eq!(statuses(&r, "tests").len(), 2, "{}", dump(&r));
    assert_eq!(
        r.outputs["full_tests"]
            .as_str()
            .map(|s| s.starts_with("full test suite exit code 0")),
        Some(true),
        "{}",
        dump(&r)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_full_step_is_skipped_when_it_is_the_command_the_round_ran() {
    let fx = fixture("fullskip", json!({"commands": {"test": "exit 0"}}));
    let r = run(&fx, "dev-loop", json!({"task": "fix it"})).await;
    assert_eq!(r.outputs["done"], json!(true), "{}", dump(&r));
    assert!(
        r.outputs["full_tests"]
            .as_str()
            .unwrap()
            .contains("skipped"),
        "{}",
        dump(&r)
    );
    // The same command spelled in test_full is skipped too.
    let fx = fixture(
        "fullskip2",
        json!({"commands": {"test": "exit 0", "test_full": " exit 0 "}}),
    );
    let r = run(&fx, "dev-loop", json!({"task": "fix it"})).await;
    assert!(
        r.outputs["full_tests"]
            .as_str()
            .unwrap()
            .contains("skipped"),
        "{}",
        dump(&r)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_full_test_command_input_wins_over_the_setting() {
    let fx = fixture(
        "fullinput",
        json!({"commands": {"test": "exit 0", "test_full": "exit 9"}}),
    );
    let r = run(
        &fx,
        "dev-loop",
        json!({"task": "fix it", "full_test_command": "touch -- full-by-input; exit 0"}),
    )
    .await;
    assert_eq!(r.outputs["done"], json!(true), "{}", dump(&r));
    assert_eq!(r.outputs["rounds"], json!(1), "{}", dump(&r));
    assert!(fx.ws.join("full-by-input").exists(), "{}", dump(&r));
}

fn tests_exec(r: &Run) -> forge_engine::Execution {
    let mut all: Vec<_> = r.executions.values().filter(|e| e.node_id == "tests" && e.status != ExecStatus::Skipped).cloned().collect();
    all.sort_by_key(|e| e.activation);
    all.remove(0)
}

#[tokio::test(flavor = "multi_thread")]
async fn the_tests_step_streams_its_output_and_reports_the_tail_with_tee() {
    let fx = fixture("tee-pass", json!({"commands": {"test": "echo first-line; echo to-stderr >&2; echo last-line"}}));
    let r = run(&fx, "dev-loop", json!({"task": "fix it"})).await;
    assert_eq!(r.outputs["done"], json!(true), "{}", dump(&r));
    let t = tests_exec(&r);
    assert_eq!(t.outputs["passed"], json!(true));
    let report = t.outputs["report"].as_str().unwrap();
    assert!(report.starts_with("exit code 0; last lines of output:"), "{report}");
    assert!(report.contains("first-line") && report.contains("to-stderr") && report.contains("last-line"), "{report}");
    // The output is in the step's own log (live), once.
    let log: String = fx.engine.read_log(&r.id, &t.id).unwrap().iter().map(|e| serde_json::to_string(e).unwrap()).collect();
    assert_eq!(log.matches("first-line").count(), 1, "{log}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failing_tests_command_keeps_its_exit_code_through_tee() {
    let fx = fixture("tee-fail", json!({"commands": {"test": "echo before; echo boom >&2; exit 3"}}));
    let r = run(&fx, "dev-loop", json!({"task": "fix it"})).await;
    assert_ne!(r.outputs.get("done"), Some(&json!(true)), "{}", dump(&r));
    let t = tests_exec(&r);
    assert_eq!(t.outputs["passed"], json!(false), "{}", dump(&r));
    assert_eq!(t.outputs["exit_code"], json!(3));
    let report = t.outputs["report"].as_str().unwrap();
    assert!(report.starts_with("exit code 3; last lines of output:") && report.contains("before") && report.contains("boom"), "{report}");
}

// ---- the final `commit` step ----

fn git(dir: &std::path::Path, args: &[&str]) -> String {
    let o = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .expect("git");
    assert!(
        o.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

/// A fixture whose workspace is a git repo (branch main, one commit) with worktree `coder/feat`.
fn git_fixture(tag: &str) -> (Fx, PathBuf) {
    let fx = fixture(tag, json!({"commands": {"test": "exit 0"}}));
    git(&fx.ws, &["init", "-q", "-b", "main"]);
    git(&fx.ws, &["config", "user.name", "Repo Person"]);
    git(&fx.ws, &["config", "user.email", "repo@example.com"]);
    git(&fx.ws, &["config", "core.autocrlf", "false"]);
    std::fs::write(fx.ws.join("a.txt"), "one\n").unwrap();
    git(&fx.ws, &["add", "-A"]);
    git(&fx.ws, &["commit", "-q", "-m", "first"]);
    for w in ["coder", "reviewer"] {
        fx.engine
            .projects()
            .define_worker(
                "demo",
                forge_engine::projects::WorkerDefaults {
                    role: "r".into(),
                    ..Default::default()
                },
                w,
            )
            .unwrap();
    }
    let wt = fx
        .engine
        .create_worktree("demo", "coder", "feat", None)
        .unwrap();
    (fx, PathBuf::from(wt.path))
}

async fn run_in_worktree(fx: &Fx, arguments: Value) -> Run {
    let req = StartRunRequest {
        pipeline: Some("dev-loop".into()),
        project: Some("demo".into()),
        worktree: Some("coder/feat".into()),
        arguments: arguments.as_object().cloned().unwrap_or_default(),
        ..Default::default()
    };
    let id = fx.engine.start_run(req).unwrap().id;
    for _ in 0..1200 {
        let run = fx.engine.get_run(&id).unwrap();
        if run.status.is_terminal() {
            return run;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("run timed out");
}

#[tokio::test(flavor = "multi_thread")]
async fn commit_step_commits_a_dirty_worktree() {
    let (fx, wt) = git_fixture("commit-dirty");
    std::fs::write(wt.join("new.txt"), "hello\n").unwrap();
    let r = run_in_worktree(&fx, json!({"task": "Add the greeting\nsecond line"})).await;
    assert_eq!(r.outputs["done"], json!(true), "{}", dump(&r));
    let hash = r.outputs["commit"].as_str().unwrap().to_string();
    assert_eq!(hash, git(&wt, &["rev-parse", "HEAD"]), "{}", dump(&r));
    assert_eq!(git(&wt, &["status", "--porcelain"]), "");
    // The fake coder's summary is "done": it is the subject when no commit_message is given.
    assert_eq!(git(&wt, &["log", "-1", "--format=%s"]), "done");
    let body = git(&wt, &["log", "-1", "--format=%B"]);
    assert!(body.contains(&format!("Run: {}", r.id)), "{body}");
    assert_eq!(
        git(&wt, &["log", "-1", "--format=%an <%ae>"]),
        "Repo Person <repo@example.com>"
    );
    assert_eq!(
        git(&wt, &["show", "--name-only", "--format=", "HEAD"]),
        "new.txt"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn commit_step_prefers_the_explicit_message_and_clips_it() {
    let (fx, wt) = git_fixture("commit-msg");
    std::fs::write(wt.join("new.txt"), "hello\n").unwrap();
    let r = run_in_worktree(
        &fx,
        json!({"task": "Backlog \"X\" — brief:\nbrief text\n---\n\nreal task", "commit_message": "Temporary permission requests (access grants)", "commit_ref": "backlog item b/x"}),
    )
    .await;
    assert_eq!(r.outputs["done"], json!(true), "{}", dump(&r));
    assert_eq!(git(&wt, &["log", "-1", "--format=%s"]), "Temporary permission requests (access grants)");
    let body = git(&wt, &["log", "-1", "--format=%B"]);
    assert!(body.contains("backlog item b/x") && body.contains(&format!("Run: {}", r.id)), "{body}");

    std::fs::write(wt.join("more.txt"), "x\n").unwrap();
    let long = "word ".repeat(30);
    let r = run_in_worktree(&fx, json!({"task": "t", "commit_message": long})).await;
    assert_eq!(r.outputs["done"], json!(true), "{}", dump(&r));
    let subject = git(&wt, &["log", "-1", "--format=%s"]);
    assert!(subject.chars().count() <= 72 && subject.ends_with("..."), "{subject}");
}

/// The task-line fallback of the commit step, run as shell (it only applies when there is no
/// explicit message and no summary, which the fake agent never produces).
fn task_line(task: &str) -> String {
    let yaml = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/pipelines/dev-loop.yaml")).unwrap().replace("\r\n", "\n");
    let start = yaml.find("task_line() {").unwrap();
    let end = yaml[start..].find("        sentence()").unwrap() + start;
    let func: String = yaml[start..end].lines().map(|l| l.strip_prefix("        ").unwrap_or(l)).collect::<Vec<_>>().join("\n");
    // Git Bash on Windows (`bash` on the PATH may be WSL), `bash` elsewhere.
    let mut bash = "bash".to_string();
    if cfg!(windows) {
        if let Some(c) = [r"C:\Program Files\Git\bin\bash.exe", r"C:\Program Files (x86)\Git\bin\bash.exe"].into_iter().find(|c| std::path::Path::new(c).is_file()) {
            bash = c.to_string();
        }
    }
    let o = std::process::Command::new(bash).arg("-c").arg(format!("{func}\ntask_line \"$T\"")).env("T", task).output().expect("bash");
    assert!(o.status.success(), "status {:?}\nstdout: {}\nstderr: {}", o.status, String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

#[test]
fn commit_subject_skips_backlog_brief_headers() {
    assert_eq!(task_line("\n  Fix the bug  \nmore"), "Fix the bug");
    let brief = "Backlog \"Queued\" — brief:\nClaude Forge repo. Read AGENTS.md.\n\nDone so far:\n#a b\n\n---\n\nThe request line\nsecond";
    assert_eq!(task_line(brief), "The request line");
    // No separator: the first brief line after the header.
    assert_eq!(task_line("Backlog \"Q\" — brief:\nthe brief\nrest"), "the brief");
}

#[tokio::test(flavor = "multi_thread")]
async fn commit_step_leaves_a_clean_worktree_alone() {
    let (fx, wt) = git_fixture("commit-clean");
    let before = git(&wt, &["rev-parse", "HEAD"]);
    let r = run_in_worktree(&fx, json!({"task": "nothing to do"})).await;
    assert_eq!(r.outputs["done"], json!(true), "{}", dump(&r));
    assert_eq!(git(&wt, &["rev-parse", "HEAD"]), before);
    assert_eq!(r.outputs["commit"].as_str().unwrap(), before);
    assert!(
        r.outputs["commit_report"]
            .as_str()
            .unwrap()
            .contains("clean"),
        "{}",
        dump(&r)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn commit_step_skips_the_main_workspace_unless_asked() {
    let (fx, _wt) = git_fixture("commit-main");
    std::fs::write(fx.ws.join("edit.txt"), "x\n").unwrap();
    let before = git(&fx.ws, &["rev-parse", "HEAD"]);
    let r = run(&fx, "dev-loop", json!({"task": "edit in place"})).await;
    assert_eq!(r.outputs["done"], json!(true), "{}", dump(&r));
    assert_eq!(git(&fx.ws, &["rev-parse", "HEAD"]), before);
    assert!(git(&fx.ws, &["status", "--porcelain"]).contains("edit.txt"));
    assert!(
        r.outputs["commit_report"]
            .as_str()
            .unwrap()
            .contains("main workspace"),
        "{}",
        dump(&r)
    );
    // With the input it commits there too.
    let r = run(
        &fx,
        "dev-loop",
        json!({"task": "edit in place", "commit_in_workspace": "true"}),
    )
    .await;
    assert_eq!(r.outputs["done"], json!(true), "{}", dump(&r));
    assert_ne!(git(&fx.ws, &["rev-parse", "HEAD"]), before);
    assert_eq!(git(&fx.ws, &["status", "--porcelain"]), "");
}

#[tokio::test(flavor = "multi_thread")]
async fn commit_step_refuses_build_artefacts_and_loops_back() {
    let (fx, wt) = git_fixture("commit-refuse");
    std::fs::create_dir_all(wt.join("target")).unwrap();
    std::fs::write(wt.join("target").join("junk.bin"), "x").unwrap();
    // The fake coder cannot remove it, so the run ends without being done; the coder is told why.
    let r = run_in_worktree(&fx, json!({"task": "bad change"})).await;
    assert_ne!(r.outputs.get("done"), Some(&json!(true)), "{}", dump(&r));
    assert!(
        coder_prompts(&fx)
            .iter()
            .any(|p| p.contains("commit refused") && p.contains("target/junk.bin")),
        "{:?}",
        coder_prompts(&fx)
    );
    assert_eq!(
        git(&wt, &["log", "--oneline"]).lines().count(),
        1,
        "nothing was committed"
    );
    assert!(
        git(&wt, &["diff", "--cached", "--name-only"]).is_empty(),
        "the index was reset"
    );
}
