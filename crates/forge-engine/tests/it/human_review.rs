//! The `human_review` step end to end (docs/design/human-review.md sections 5 and 7): policies,
//! deciding through the engine and through the linked question, request-changes loops, the
//! "waiting for you" flag, cancelling, the tree check and the feedback budget. Uses `bash` tasks
//! (Git Bash on Windows) and a local git repository as the project's workspace.

use forge_engine::questions::{Answer, AskerKind, QuestionStatus, Reply};
use forge_engine::reviews::{Decision, NewComment, Review, ReviewError, ReviewStatus, Side};
use forge_engine::types::review::{PolicySource, ReviewPolicy};
use forge_engine::{Engine, EngineConfig, ExecStatus, Run, RunStatus, StartRunRequest};
use serde_json::{json, Map};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// A unique folder of this test's own, removed on drop.
struct Root(PathBuf);

impl Root {
    fn new(tag: &str) -> Self {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let root = std::env::temp_dir().join(format!("forge-test-review-{tag}-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        Root(root)
    }
}

impl Drop for Root {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0); // our own unique folder
    }
}

/// A loop like dev-loop's, with a task as the coder: it appends to `change.txt` each round and
/// echoes what it got.
const LOOP: &str = r#"
name: review-loop
inputs:
  - { name: task, type: string, default: "fix it" }
  - { name: human_review, type: string, default: "" }
nodes:
  work:
    any: { max_activations: 3, exempt: [human], max_exempt: 1 }
    inputs: { start: pipeline.task, human: human.feedback }
  code:
    task:
      shell: bash
      env: { V: "{{ inputs.v }}", N: "{{ inputs.n }}" }
      script: 'echo "round $N" >> change.txt; printf "%s" "$V" > "$FORGE_OUTPUT_GOT"'
    inputs: { v: work.value, n: work.count }
    outputs: [{ name: got, type: string }]
  human:
    display_name: "human review"
    human_review: { title: "Review: {{ inputs.task }}", summary: "Coder said: {{ inputs.got }}" }
    inputs:
      policy: { from: pipeline.human_review, required: false, default: "" }
      task: pipeline.task
      got: code.got
output_values:
  decision: human.decision
  approved: human.approved
  given_up: human.given_up
  got: code.got
  rounds: work.count
"#;

struct Fx {
    engine: Engine,
    ws: PathBuf,
    _root: Root,
}

fn git(dir: &Path, args: &[&str]) {
    let o = std::process::Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
    assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
}

fn fixture(tag: &str) -> Fx {
    let root = Root::new(tag);
    let ws = root.0.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    git(&ws, &["init", "-q", "-b", "main"]);
    git(&ws, &["config", "user.email", "t@example.com"]);
    git(&ws, &["config", "user.name", "T"]);
    git(&ws, &["config", "core.autocrlf", "false"]);
    std::fs::write(ws.join("readme.txt"), "hello\n").unwrap();
    git(&ws, &["add", "-A"]);
    git(&ws, &["commit", "-q", "-m", "base"]);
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
    engine.projects().create("Demo", None, &ws, None).unwrap();
    let dir = engine.projects().pipelines_dir("demo");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("review-loop.yaml"), LOOP).unwrap();
    Fx { engine, ws, _root: root }
}

fn start(fx: &Fx, policy: &str) -> String {
    let mut arguments = Map::new();
    arguments.insert("human_review".into(), json!(policy));
    let req = StartRunRequest { pipeline: Some("review-loop".into()), project: Some("demo".into()), arguments, ..Default::default() };
    fx.engine.start_run(req).unwrap_or_else(|e| panic!("start: {e}")).id
}

async fn until<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    for _ in 0..600 {
        if let Some(v) = f() {
            return v;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("timed out waiting for {what}");
}

async fn finished(fx: &Fx, id: &str) -> Run {
    until("the run to end", || fx.engine.get_run(id).ok().filter(|r| r.status.is_terminal())).await
}

/// The open review of a round.
async fn open_review(fx: &Fx, round: u32) -> Review {
    until(&format!("review round {round}"), || fx.engine.reviews().list("demo").into_iter().find(|r| r.status == ReviewStatus::Open && r.round == round && r.question.is_some())).await
}

fn human_exec(run: &Run) -> &forge_engine::Execution {
    run.executions.values().filter(|e| e.node_id == "human").last().expect("a human execution")
}

fn dump(run: &Run) -> String {
    serde_json::to_string_pretty(&run.executions).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn policy_never_skips_the_step() {
    let fx = fixture("never");
    let run = finished(&fx, &start(&fx, "")).await;
    assert_eq!(run.status, RunStatus::Succeeded, "{}", dump(&run));
    assert_eq!(run.outputs["decision"], json!("skipped"));
    assert_eq!(run.outputs["approved"], json!(true));
    assert!(fx.engine.reviews().list("demo").is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn approving_releases_approved_and_closes_the_question() {
    let fx = fixture("approve");
    let id = start(&fx, "always");
    let r = open_review(&fx, 1).await;
    assert_eq!((r.title.as_str(), r.feedback_open, r.merges), ("Review: fix it", true, false));
    assert_eq!(r.policy.source, PolicySource::Input);
    assert!(r.summary.contains("Coder said: fix it"), "{}", r.summary);
    let run = fx.engine.get_run(&id).unwrap();
    let exec = human_exec(&run);
    assert!(exec.awaiting_human && exec.review.as_deref() == Some(r.id.as_str()), "{}", dump(&run));
    // The question: direct, not blocking, with the options the policy allows.
    let q = fx.engine.questions().get("demo", r.question.as_deref().unwrap()).unwrap();
    assert_eq!(q.asker.kind, AskerKind::Review);
    assert!(q.direct && !q.wait);
    assert_eq!(q.options, ["Approve", "Request changes"]);
    assert!(q.context.as_deref().unwrap().contains("change.txt"), "{:?}", q.context);
    // Going forward isn't offered under `always`.
    assert!(matches!(fx.engine.decide_review("demo", &r.id, Decision::ApproveForward, None, "alice", "web"), Err(ReviewError::Conflict { code: "not_offered", .. })));
    let decided = fx.engine.decide_review("demo", &r.id, Decision::Approve, Some("ship it".into()), "alice", "web").unwrap();
    assert_eq!(decided.status, ReviewStatus::Approved);
    let run = finished(&fx, &id).await;
    assert_eq!(run.status, RunStatus::Succeeded, "{}", dump(&run));
    assert_eq!(run.outputs["decision"], json!("approved"));
    assert_eq!(run.outputs["approved"], json!(true));
    assert!(run.outputs["given_up"].is_null());
    assert!(!human_exec(&run).awaiting_human);
    assert_eq!(fx.engine.questions().get("demo", &q.id).unwrap().status, QuestionStatus::Cancelled);
    // A decided review stays decided.
    assert!(matches!(fx.engine.decide_review("demo", &r.id, Decision::Approve, None, "alice", "web"), Err(ReviewError::Conflict { code: "not_open", .. })));
}

#[tokio::test(flavor = "multi_thread")]
async fn requesting_changes_loops_with_the_feedback_and_opens_round_two() {
    let fx = fixture("changes");
    let id = start(&fx, "always");
    let r1 = open_review(&fx, 1).await;
    fx.engine.reviews().add_comment("demo", &r1.id, NewComment { path: "change.txt".into(), line: 1, side: Side::Head, body: "say why".into() }, "alice").unwrap();
    fx.engine.decide_review("demo", &r1.id, Decision::RequestChanges, Some("Rename it".into()), "alice", "vscode").unwrap();
    let r2 = open_review(&fx, 2).await;
    assert_ne!(r1.id, r2.id);
    // The coder got the formatted feedback, with the commented line.
    let run = fx.engine.get_run(&id).unwrap();
    let got = run.executions.values().filter(|e| e.node_id == "code").last().unwrap().outputs["got"].as_str().unwrap().to_string();
    assert!(got.starts_with(&format!("Human review {} (round 1) requested changes", r1.id)), "{got}");
    assert!(got.contains("Message: Rename it") && got.contains("- change.txt:1: say why") && got.contains("  > round 1"), "{got}");
    fx.engine.decide_review("demo", &r2.id, Decision::Approve, None, "alice", "web").unwrap();
    let run = finished(&fx, &id).await;
    assert_eq!(run.status, RunStatus::Succeeded, "{}", dump(&run));
    assert_eq!(run.outputs["rounds"], json!(2));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_question_decides_and_dismissing_it_does_not() {
    let fx = fixture("question");
    let id = start(&fx, "always");
    let r = open_review(&fx, 1).await;
    let qid = r.question.clone().unwrap();
    // Dismissing hides the question; the review stays open and the step keeps waiting.
    fx.engine.questions().resolve("demo", &qid, Reply::Dismiss("later".into()), "alice").unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let r = fx.engine.reviews().get("demo", &r.id).unwrap();
    assert_eq!(r.status, ReviewStatus::Open);
    assert!(r.comments.iter().any(|c| c.body.contains("later")), "{:?}", r.comments);
    let run = fx.engine.get_run(&id).unwrap();
    assert!(human_exec(&run).awaiting_human, "dismissing keeps the flag: {}", dump(&run));
    fx.engine.cancel_run(&id, "test").unwrap();
    let run = finished(&fx, &id).await;
    assert_eq!(run.status, RunStatus::Cancelled);
    // Cancelling the run cancelled the review.
    assert_eq!(fx.engine.reviews().get("demo", &r.id).unwrap().status, ReviewStatus::Cancelled);

    // Answering the question decides the review.
    let id = start(&fx, "always");
    let r = until("a second review", || fx.engine.reviews().list("demo").into_iter().find(|x| x.status == ReviewStatus::Open && x.question.is_some())).await;
    let qid = r.question.clone().unwrap();
    let answer = Answer { choices: vec!["Approve".into()], text: Some("fine".into()), images: vec![], files: vec![], details: None };
    fx.engine.questions().resolve("demo", &qid, Reply::Answer(answer), "bob").unwrap();
    let run = finished(&fx, &id).await;
    assert_eq!(run.status, RunStatus::Succeeded, "{}", dump(&run));
    let r = fx.engine.reviews().get("demo", &r.id).unwrap();
    assert_eq!((r.status, r.decided_by.as_deref(), r.decided_via.as_deref(), r.message.as_deref()), (ReviewStatus::Approved, Some("bob"), Some("question"), Some("fine")));
}

#[tokio::test(flavor = "multi_thread")]
async fn edits_during_the_review_turn_an_approval_into_changes() {
    let fx = fixture("tree");
    let id = start(&fx, "always");
    let r = open_review(&fx, 1).await;
    std::fs::write(fx.ws.join("readme.txt"), "edited by the reviewer\n").unwrap();
    let decided = fx.engine.decide_review("demo", &r.id, Decision::Approve, None, "alice", "vscode").unwrap();
    assert_eq!((decided.status, decided.converted.as_deref()), (ReviewStatus::ChangesRequested, Some("tree_changed")));
    assert!(decided.message.as_deref().unwrap().contains("Files changed during the review"));
    // Round 2 has used up the budget (max_exempt 1): approve or give up only.
    let r2 = open_review(&fx, 2).await;
    assert!(!r2.feedback_open);
    let q = fx.engine.questions().get("demo", r2.question.as_deref().unwrap()).unwrap();
    assert_eq!(q.options, ["Approve", "Give up"]);
    assert!(matches!(fx.engine.decide_review("demo", &r2.id, Decision::RequestChanges, None, "alice", "web"), Err(ReviewError::Conflict { code: "not_offered", .. })));
    // An edit now can't be sent back: the approval is refused.
    std::fs::write(fx.ws.join("readme.txt"), "edited again\n").unwrap();
    assert!(matches!(fx.engine.decide_review("demo", &r2.id, Decision::Approve, None, "alice", "web"), Err(ReviewError::Conflict { code: "tree_changed_no_budget", .. })));
    fx.engine.decide_review("demo", &r2.id, Decision::GiveUp, None, "alice", "web").unwrap();
    let run = finished(&fx, &id).await;
    assert_eq!(run.outputs["decision"], json!("given_up"), "{}", dump(&run));
    assert_eq!(run.outputs["given_up"], json!(true));
    assert!(run.outputs["approved"].is_null(), "{}", dump(&run));
}

#[tokio::test(flavor = "multi_thread")]
async fn policies_resolve_by_level_and_waivers_follow_the_source() {
    let fx = fixture("policy");
    // Project level.
    fx.engine.projects().apply_patch("demo", forge_engine::projects::ProjectPatch { human_review: Some("until_waived".into()), ..Default::default() }, None).unwrap();
    let id = start(&fx, "");
    let r = open_review(&fx, 1).await;
    assert_eq!((r.policy.policy, &r.policy.source), (ReviewPolicy::UntilWaived, &PolicySource::Project));
    let q = fx.engine.questions().get("demo", r.question.as_deref().unwrap()).unwrap();
    assert_eq!(q.options, ["Approve", "Approve — no more reviews for project `Demo`", "Request changes"]);
    // The run family's own setting wins over everything (resolved when the step activates).
    assert_eq!(fx.engine.review_policy(&id).unwrap().source, PolicySource::Project);
    fx.engine.set_run_review_policy(&id, Some(ReviewPolicy::Always), "alice").unwrap();
    assert_eq!(fx.engine.review_policy(&id).unwrap().source, PolicySource::Run);
    fx.engine.set_run_review_policy(&id, None, "alice").unwrap();
    // Approving going forward waives the project.
    fx.engine.decide_review("demo", &r.id, Decision::ApproveForward, None, "alice", "web").unwrap();
    let run = finished(&fx, &id).await;
    assert_eq!(run.outputs["decision"], json!("approved_forward"), "{}", dump(&run));
    assert_eq!(fx.engine.projects().get("demo").unwrap().human_review, Some(ReviewPolicy::Never));
    let run = finished(&fx, &start(&fx, "")).await;
    assert_eq!(run.outputs["decision"], json!("skipped"));
    // The input beats the project; a waiver from the input sets the run family.
    let id = start(&fx, "until_waived");
    let r = open_review(&fx, 1).await;
    assert_eq!(r.policy.source, PolicySource::Input);
    fx.engine.decide_review("demo", &r.id, Decision::ApproveForward, None, "alice", "web").unwrap();
    let run = finished(&fx, &id).await;
    assert_eq!(run.review_policy, Some(ReviewPolicy::Never));
    assert_eq!(human_exec(&run).status, ExecStatus::Succeeded);
}
