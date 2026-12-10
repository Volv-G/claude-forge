//! Driver tests with task-node pipelines (no agents). They drive a [`Driver`] step by step so
//! that lost events, planning failures and duplicates can be simulated exactly.

use super::driver::Driver;
use super::*;
use crate::{Engine, EngineConfig};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

struct Fx {
    engine: Engine,
    mgr: BacklogManager,
    root: PathBuf,
}

impl Drop for Fx {
    fn drop(&mut self) {
        self.mgr.shutdown();
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

const PIPELINES: &[(&str, &str)] = &[
    ("ok", "name: ok\noutputs:\n  - {name: summary, type: string}\nnodes:\n  t:\n    task: {shell: bash, script: 'printf done > \"$FORGE_OUTPUT_SUMMARY\"'}\n    outputs: [{name: summary, type: string}]\noutput_values: {summary: t.summary}\n"),
    ("slow", "name: slow\nnodes:\n  t:\n    task: {shell: bash, script: 'sleep 1; echo ok'}\n"),
    ("commit", "name: commit
inputs:
  - {name: file, type: string, default: work.txt}
nodes:
  t:
    task: {shell: bash, script: 'echo hi > \"{{ inputs.file }}\"; git add -A; git -c user.name=T -c user.email=t@e.com commit -qm \"add {{ inputs.file }}\"'}
    inputs: {file: pipeline.file}
"),
    ("needs-a", "name: needs-a
nodes:
  t:
    task: {shell: bash, script: 'test -f a.txt'}
"),
    ("echo", "name: echo\ninputs:\n  - {name: task, type: string}\nnodes:\n  t:\n    task: {shell: bash, script: 'echo ok'}\n"),
    ("bad-msg", "name: bad-msg\ninputs:\n  - {name: msg, type: string, default: \"\"}\nnodes:\n  t:\n    task: {shell: bash, script: 'exit 3'}\n"),
    ("bad", "name: bad\nnodes:\n  t:\n    task: {shell: bash, script: 'exit 3'}\n"),
    ("exhausted", "name: exhausted\nnodes:\n  t:\n    task: {shell: bash, script: 'printf false > \"$FORGE_OUTPUT_DONE\"'}\n    outputs: [{name: done, type: boolean}]\noutput_values: {done: t.done}\n"),
    ("reviewed", "name: reviewed
inputs:
  - {name: file, type: string, default: r.txt}
nodes:
  t:
    task: {shell: bash, script: 'echo hi > \"{{ inputs.file }}\"; git add -A; git -c user.name=T -c user.email=t@e.com commit -qm \"add {{ inputs.file }}\"'}
    inputs: {file: pipeline.file}
  human:
    human_review: {title: 'review {{ inputs.file }}'}
    inputs: {file: pipeline.file, after: t.exit_code}
output_values: {decision: human.decision}
"),
];

fn fixture(tag: &str) -> Fx {
    fixture_in(tag, false)
}

fn git(dir: &Path, args: &[&str]) -> String {
    let o = std::process::Command::new("git").arg("-C").arg(dir).args(args).output().expect("git");
    assert!(o.status.success(), "git {args:?} failed: {}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

/// With `git`: the workspace is a git repo (branch `main`, one commit) and the project has worker `coder`.
fn fixture_in(tag: &str, with_git: bool) -> Fx {
    let root = std::env::temp_dir().join(format!("forge-backlog-{tag}-{}-{}", std::process::id(), rand::random::<u16>()));
    let pipelines = root.join("pipelines");
    std::fs::create_dir_all(&pipelines).unwrap();
    for (name, yaml) in PIPELINES {
        std::fs::write(pipelines.join(format!("{name}.yaml")), yaml).unwrap();
    }
    let ws = root.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let engine = Engine::new(EngineConfig {
        data_dir: root.join("data"),
        pipeline_dirs: vec![pipelines],
        component_dirs: vec![],
        claude_bin: None,
        max_parallel_agents: 1,
        max_parallel_tasks: 4,
        strip_api_key: true,
        default_workspace: ws.clone(),
    })
    .unwrap();
    if with_git {
        git(&ws, &["init", "-q", "-b", "main"]);
        git(&ws, &["config", "user.name", "Test"]);
        git(&ws, &["config", "user.email", "test@example.com"]);
        git(&ws, &["config", "core.autocrlf", "false"]);
        std::fs::write(ws.join("base.txt"), "base
").unwrap();
        git(&ws, &["add", "-A"]);
        git(&ws, &["commit", "-q", "-m", "first"]);
    }
    engine.projects().create("Demo", None, &ws, None).unwrap();
    if with_git {
        engine.projects().define_worker("demo", crate::projects::WorkerDefaults { role: "r".into(), ..Default::default() }, "coder").unwrap();
    }
    let mgr = BacklogManager::new(engine.clone());
    Fx { engine, mgr, root }
}

fn pipeline_item(id: &str, pipeline: &str, deps: &[&str]) -> ItemInput {
    ItemInput { id: Some(id.into()), title: id.into(), pipeline: Some(pipeline.into()), deps: deps.iter().map(|d| Dep::wait(d)).collect(), ..Default::default() }
}

fn driver(fx: &Fx, id: &str, items: Vec<ItemInput>) -> Driver {
    let mut d = Driver::new(fx.mgr.shared.clone(), Backlog::new("demo", id, id, "test"));
    d.b.settings.max_concurrency = 4;
    // The default policy asks the user; most tests want a plain failure.
    d.b.settings.on_failure = FailurePolicy::Skip;
    d.add_items(items, None, "test").unwrap();
    d
}

fn status(d: &Driver, id: &str) -> ItemStatus {
    d.b.items[id].status
}

/// Wait until the run of an item is over in the registry (without telling the driver).
async fn run_over(fx: &Fx, d: &Driver, id: &str) {
    let run = d.b.items[id].last_attempt().and_then(|a| a.run_id.clone()).expect("a run");
    for _ in 0..600 {
        if fx.engine.run_status(&run).is_some_and(|s| s.is_terminal()) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("run {run} did not finish");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_chain_runs_in_order_and_feeds_the_ledger() {
    let fx = fixture("chain");
    let mut d = driver(&fx, "main", vec![pipeline_item("a", "ok", &[]), pipeline_item("b", "ok", &["a"])]);
    d.settle();
    assert_eq!((status(&d, "a"), status(&d, "b")), (ItemStatus::Running, ItemStatus::Blocked));
    assert_eq!(d.b.items["b"].blocked_by.as_deref(), Some("waiting for #a"));
    run_over(&fx, &d, "a").await;
    d.reconcile();
    d.settle();
    assert_eq!(status(&d, "a"), ItemStatus::Succeeded);
    assert_eq!(d.b.items["a"].summary.as_deref(), Some("done"));
    assert_eq!(d.b.items["a"].outputs["summary"], "done");
    assert_eq!(status(&d, "b"), ItemStatus::Running, "the dependent starts in the same settle");
    run_over(&fx, &d, "b").await;
    d.reconcile();
    d.settle();
    assert_eq!(status(&d, "b"), ItemStatus::Succeeded);
    assert_eq!(d.b.derived_state(), DerivedState::Idle);
    assert_eq!(d.b.ledger.iter().map(|l| (l.item.as_str(), l.summary.as_str())).collect::<Vec<_>>(), vec![("a", "done"), ("b", "done")]);
    // The inner run is an ordinary run with the backlog origin and label.
    let run = fx.engine.get_run(d.b.items["a"].attempts[0].run_id.as_deref().unwrap()).unwrap();
    assert_eq!((run.origin, run.label.as_deref()), (Some(crate::model::RunOrigin::Backlog), Some("main/a")));
    assert_eq!(run.created_by.as_deref(), Some("backlog:main (test)"));
    // Persisted: snapshot and audit log.
    assert_eq!(fx.mgr.shared.store.load("demo", "main").unwrap().items["b"].status, ItemStatus::Succeeded);
    assert!(fx.mgr.shared.store.read_log("demo", "main", 100).iter().any(|l| l.op == "item.succeeded" && l.item.as_deref() == Some("b")));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_end_lost_while_lagging_is_found_by_reconciliation() {
    let fx = fixture("lag");
    let mut d = driver(&fx, "main", vec![pipeline_item("a", "ok", &[]), pipeline_item("b", "ok", &["a"])]);
    d.settle();
    run_over(&fx, &d, "a").await;
    // The terminal event never reached the driver: the item still looks running.
    assert_eq!(status(&d, "a"), ItemStatus::Running);
    assert_eq!(status(&d, "b"), ItemStatus::Blocked);
    d.reconcile();
    d.settle();
    assert_eq!(status(&d, "a"), ItemStatus::Succeeded);
    assert_eq!(status(&d, "b"), ItemStatus::Running);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_planning_failure_fails_the_attempt_without_an_event() {
    let fx = fixture("plan");
    let mut worker = pipeline_item("w", "ok", &[]);
    (worker.pipeline, worker.role, worker.prompt) = (None, Some("nobody".into()), Some("hi".into()));
    let mut d = driver(&fx, "main", vec![pipeline_item("a", "no-such-pipeline", &[]), pipeline_item("b", "ok", &["a"]), worker]);
    d.settle();
    assert_eq!(status(&d, "a"), ItemStatus::Failed);
    let a = &d.b.items["a"];
    assert_eq!((a.attempts.len(), a.attempts[0].status, a.attempts[0].run_id.clone()), (1, AttemptStatus::Failed, None));
    assert!(a.attempts[0].error.as_deref().unwrap().contains("no-such-pipeline"), "{:?}", a.attempts[0].error);
    assert_eq!(status(&d, "b"), ItemStatus::Blocked, "a dependent waits for the failed item");
    assert_eq!(d.b.items["b"].blocked_by.as_deref(), Some("waiting for #a failed"));
    assert_eq!(status(&d, "w"), ItemStatus::Failed);
    assert!(d.b.items["w"].attempts[0].error.as_deref().unwrap().contains("nobody"));
    assert!(d.b.ledger.iter().any(|l| l.item == "a" && l.status == Some(ItemStatus::Failed)));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_duplicate_terminal_event_changes_nothing() {
    let fx = fixture("dup");
    let mut d = driver(&fx, "main", vec![pipeline_item("a", "ok", &[])]);
    d.settle();
    run_over(&fx, &d, "a").await;
    let run = d.b.items["a"].attempts[0].run_id.clone().unwrap();
    d.on_run(&run);
    d.settle();
    let (rev, ledger, attempts) = (d.b.rev, d.b.ledger.len(), d.b.items["a"].attempts.clone());
    d.on_run(&run);
    d.reconcile();
    d.settle();
    assert_eq!((d.b.rev, d.b.ledger.len(), d.b.items["a"].attempts.clone()), (rev, ledger, attempts));
    assert_eq!(status(&d, "a"), ItemStatus::Succeeded);
}

#[tokio::test(flavor = "multi_thread")]
async fn success_when_defaults_to_outputs_done_and_an_exhausted_loop_fails() {
    let fx = fixture("done");
    let mut explicit = pipeline_item("c", "exhausted", &[]);
    explicit.success_when = Some("true".into());
    let mut d = driver(&fx, "main", vec![pipeline_item("a", "exhausted", &[]), pipeline_item("b", "ok", &[]), explicit]);
    assert_eq!(d.b.items["a"].success_when.as_deref(), Some("outputs.done"), "resolved when added, so it is visible");
    assert_eq!(d.b.items["b"].success_when, None);
    assert_eq!(d.b.items["c"].success_when.as_deref(), Some("true"));
    d.settle();
    for id in ["a", "b", "c"] {
        d.settle();
        run_over(&fx, &d, id).await;
        d.reconcile();
    }
    d.settle();
    assert_eq!(status(&d, "a"), ItemStatus::Failed);
    assert!(d.b.items["a"].attempts[0].error.as_deref().unwrap().contains("success_when: outputs.done"));
    assert_eq!((status(&d, "b"), status(&d, "c")), (ItemStatus::Succeeded, ItemStatus::Succeeded));
}

#[tokio::test(flavor = "multi_thread")]
async fn failures_retry_up_to_max_attempts() {
    let fx = fixture("retry");
    let mut item = pipeline_item("a", "bad", &[]);
    item.max_attempts = Some(2);
    let mut d = driver(&fx, "main", vec![item]);
    for attempt in 1..=2 {
        d.settle();
        assert_eq!(status(&d, "a"), ItemStatus::Running, "attempt {attempt}");
        run_over(&fx, &d, "a").await;
        d.reconcile();
        d.settle();
    }
    let a = &d.b.items["a"];
    assert_eq!((a.status, a.attempts.len()), (ItemStatus::Failed, 2));
    assert_ne!(a.attempts[0].run_id, a.attempts[1].run_id, "a retry is a new run");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_interrupted_attempt_is_requeued_once_without_counting() {
    let fx = fixture("interrupted");
    let mut d = driver(&fx, "main", vec![pipeline_item("a", "ok", &[])]);
    let interrupted = || super::driver::test_ended(AttemptStatus::Interrupted, "interrupted: the server stopped");
    d.settle();
    d.end_attempt_for_test("a", interrupted());
    assert_eq!(status(&d, "a"), ItemStatus::Queued, "re-queued although max_attempts is 1");
    assert_eq!(d.b.items["a"].counted_attempts(), 0);
    d.settle();
    assert_eq!(status(&d, "a"), ItemStatus::Running);
    d.end_attempt_for_test("a", interrupted());
    assert_eq!(status(&d, "a"), ItemStatus::Failed, "a second interruption counts as a failure");
}

#[tokio::test(flavor = "multi_thread")]
async fn one_running_item_per_checkout_across_backlogs() {
    let fx = fixture("checkout");
    let mut one = driver(&fx, "one", vec![pipeline_item("x", "slow", &[])]);
    let mut two = driver(&fx, "two", vec![pipeline_item("y", "ok", &[])]);
    one.settle();
    two.settle();
    assert_eq!(status(&one, "x"), ItemStatus::Running);
    assert_eq!(status(&two, "y"), ItemStatus::Blocked);
    assert_eq!(two.b.items["y"].blocked_by.as_deref(), Some("checkout busy (#x in backlog one)"));
    run_over(&fx, &one, "x").await;
    one.reconcile();
    one.settle();
    two.settle();
    assert_eq!(status(&two, "y"), ItemStatus::Running);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_manager_drives_a_backlog_through_events_and_survives_a_reload() {
    let fx = fixture("manager");
    let b = fx.mgr.create("demo", None, "Main", None, Some("goal".into()), "me").unwrap();
    assert_eq!((b.id.as_str(), b.settings.merge), ("main", MergePolicy::Ask));
    assert!(matches!(fx.mgr.create("demo", None, "Again", None, None, "me"), Err(BacklogError::Conflict(_))));
    let out = fx.mgr.add_items("demo", "main", vec![pipeline_item("a", "ok", &[]), pipeline_item("b", "ok", &["a"])], None, "me").await.unwrap();
    assert_eq!(out.items, vec!["a", "b"]);
    let stale = fx.mgr.add_items("demo", "main", vec![pipeline_item("c", "ok", &[])], Some(0), "me").await;
    assert!(matches!(stale, Err(BacklogError::Conflict(_))), "{stale:?}");
    for _ in 0..600 {
        if fx.mgr.get("demo", "main").unwrap().items.values().all(|i| i.status == ItemStatus::Succeeded) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let b = fx.mgr.get("demo", "main").unwrap();
    assert!(b.items.values().all(|i| i.status == ItemStatus::Succeeded), "{:?}", b.items.values().map(|i| (&i.id, i.status)).collect::<Vec<_>>());
    let list = fx.mgr.list("demo");
    assert_eq!((list.len(), list[0].state, list[0].counts["succeeded"]), (1, DerivedState::Idle, 2));
    // The row says when the backlog was made and last changed (the UI orders by it).
    assert_eq!(list[0].created_at, b.created_at);
    assert!(list[0].updated_at >= b.updated_at && list[0].updated_at > b.created_at, "{:?}", list[0]);
    let row = serde_json::to_value(&list[0]).unwrap();
    assert!(row["updated_at"].is_string() && row["created_at"].is_string(), "{row}");
    assert!(fx.mgr.log("demo", "main", 50).iter().any(|l| l.op == "add" && l.actor == "me"));

    // A second manager over the same data directory loads the backlog as it was.
    fx.mgr.shutdown();
    let again = BacklogManager::new(fx.engine.clone());
    again.load();
    assert_eq!(again.get("demo", "main").unwrap(), fx.mgr.get("demo", "main").unwrap());
    again.shutdown();
    let _: &Path = &fx.root;
}

#[tokio::test(flavor = "multi_thread")]
async fn adding_validates_the_batch() {
    let fx = fixture("validate");
    let mut d = driver(&fx, "main", vec![pipeline_item("a", "ok", &[])]);
    let err = |d: &mut Driver, items: Vec<ItemInput>| d.add_items(items, None, "t").unwrap_err().to_string();
    assert!(err(&mut d, vec![pipeline_item("a", "ok", &[])]).contains("already exists"));
    assert!(err(&mut d, vec![pipeline_item("n", "ok", &["zz"])]).contains("unknown item `zz`"));
    assert!(err(&mut d, vec![pipeline_item("p", "ok", &["q"]), pipeline_item("q", "ok", &["p"])]).contains("cycle"));
    assert!(err(&mut d, vec![ItemInput { title: "t".into(), ..Default::default() }]).contains("pipeline"));
    assert!(err(&mut d, vec![ItemInput { title: "t".into(), role: Some("coder".into()), ..Default::default() }]).contains("prompt"));
    let mut bad = pipeline_item("s", "ok", &[]);
    bad.success_when = Some("outputs.".into());
    assert!(err(&mut d, vec![bad]).contains("success_when"));
    assert!(err(&mut d, vec![]).contains("no items"));
    assert_eq!(d.b.items.len(), 1, "a refused batch adds nothing");
    // Ids are derived from titles and made unique.
    let mut t1 = pipeline_item("x", "ok", &[]);
    (t1.id, t1.title) = (None, "Fix the API".into());
    let ids = d.add_items(vec![t1.clone(), t1], None, "t").unwrap();
    assert_eq!(ids, vec!["fix-the-api", "fix-the-api-2"]);
}

// -- step 3: mutations ---------------------------------------------------------------------

fn patch() -> ItemPatch {
    ItemPatch::default()
}

fn edit(d: &mut Driver, item: &str, p: ItemPatch) -> Result<Vec<String>, BacklogError> {
    d.mutate(Op::Edit { item: item.into(), patch: p }, None, "u").map(|a| a.items)
}

fn conflict(r: Result<impl std::fmt::Debug, BacklogError>) -> String {
    match r {
        Err(BacklogError::Conflict(m)) => m,
        other => panic!("expected a conflict, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn editing_while_running_changes_only_what_the_rules_allow() {
    let fx = fixture("edit-running");
    let mut d = driver(&fx, "main", vec![pipeline_item("a", "slow", &[]), pipeline_item("b", "ok", &[])]);
    d.settle();
    assert_eq!(status(&d, "a"), ItemStatus::Running);
    // Policy-like fields apply to future starts; the running item keeps its run.
    let run = d.b.items["a"].attempts[0].run_id.clone();
    let p = ItemPatch { priority: Some(5), lane: Some("x".into()), max_attempts: Some(3), title: Some("A!".into()), ..patch() };
    assert_eq!(edit(&mut d, "a", p).unwrap(), vec!["a"]);
    assert_eq!((status(&d, "a"), d.b.items["a"].attempts[0].run_id.clone(), d.b.items["a"].max_attempts), (ItemStatus::Running, run, 3));
    // Work and place need a cancel first.
    let m = conflict(edit(&mut d, "a", ItemPatch { work: Some(Work::Pipeline { name: "ok".into(), arguments: Default::default(), context_input: None }), ..patch() }));
    assert!(m.contains("cancel it first"), "{m}");
    conflict(edit(&mut d, "a", ItemPatch { place: Some(Place::Main), ..patch() }));
    // A new dependency of a running item doesn't stop it.
    edit(&mut d, "a", ItemPatch { deps: Some(crate::backlog::DepsPatch { add: vec![Dep::wait("b")], ..Default::default() }), ..patch() }).unwrap();
    assert_eq!(status(&d, "a"), ItemStatus::Running);
    // An unchanged edit touches nothing.
    d.settle();
    let rev = d.b.rev;
    assert!(edit(&mut d, "b", ItemPatch { priority: Some(0), ..patch() }).unwrap().is_empty());
    d.settle();
    assert_eq!(d.b.rev, rev);
    // A queued item's work can change; the default success_when follows the pipeline.
    d.mutate(Op::Cancel("a".into()), None, "u").unwrap();
    run_over(&fx, &d, "a").await;
    d.reconcile();
    edit(&mut d, "a", ItemPatch { work: Some(Work::Pipeline { name: "exhausted".into(), arguments: Default::default(), context_input: None }), ..patch() }).unwrap();
    assert_eq!(d.b.items["a"].success_when.as_deref(), Some("outputs.done"));
    let err = edit(&mut d, "zz", patch()).unwrap_err();
    assert!(matches!(err, BacklogError::NotFound(_)));
    let bad = edit(&mut d, "b", ItemPatch { success_when: Some("1 +".into()), ..patch() }).unwrap_err();
    assert!(matches!(bad, BacklogError::Invalid(_)));
}

#[tokio::test(flavor = "multi_thread")]
async fn dependency_edits_refuse_cycles_and_replan() {
    let fx = fixture("deps");
    let mut d = driver(&fx, "main", vec![pipeline_item("a", "slow", &[]), pipeline_item("b", "ok", &[]), pipeline_item("c", "ok", &["b"])]);
    let deps = |p: crate::backlog::DepsPatch| ItemPatch { deps: Some(p), ..patch() };
    let add = |items: &[&str]| crate::backlog::DepsPatch { add: items.iter().map(|i| Dep::wait(i)).collect(), ..Default::default() };
    let e = edit(&mut d, "b", deps(add(&["c"]))).unwrap_err().to_string();
    assert!(e.contains("cycle"), "{e}");
    let e = edit(&mut d, "b", deps(add(&["nope"]))).unwrap_err().to_string();
    assert!(e.contains("unknown item `nope`"), "{e}");
    assert!(edit(&mut d, "b", deps(add(&["b"]))).unwrap_err().to_string().contains("itself"));
    assert!(d.b.items["b"].deps.is_empty(), "a refused edit changes nothing");
    // A queued item becomes blocked at once; removing the dependency frees it.
    edit(&mut d, "b", deps(add(&["a"]))).unwrap();
    d.settle();
    assert_eq!((status(&d, "a"), status(&d, "b")), (ItemStatus::Running, ItemStatus::Blocked));
    edit(&mut d, "b", deps(crate::backlog::DepsPatch { remove: vec!["a".into()], ..Default::default() })).unwrap();
    d.settle();
    assert_eq!(d.b.items["b"].status, ItemStatus::Blocked, "b waits for the checkout, not for a");
    assert_eq!(d.b.items["b"].blocked_by.as_deref(), Some("checkout busy (#a in backlog main)"));
    edit(&mut d, "c", deps(crate::backlog::DepsPatch { set: Some(vec![]), ..Default::default() })).unwrap();
    assert!(d.b.items["c"].deps.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn reorder_moves_only_queued_items() {
    let fx = fixture("reorder");
    let mut d = driver(&fx, "main", vec![pipeline_item("a", "slow", &[]), pipeline_item("b", "ok", &[]), pipeline_item("c", "ok", &[]), pipeline_item("d", "ok", &[])]);
    d.settle();
    let order = |d: &Driver| sched::start_order(&d.b).iter().map(|i| i.id.clone()).collect::<Vec<_>>();
    assert_eq!(order(&d), ["a", "b", "c", "d"]);
    d.mutate(Op::Reorder(vec!["d".into(), "b".into()]), None, "u").unwrap();
    assert_eq!(order(&d), ["a", "d", "c", "b"], "the listed items swap the slots they hold");
    conflict(d.mutate(Op::Reorder(vec!["a".into()]), None, "u"));
    assert!(d.mutate(Op::Reorder(vec!["b".into(), "b".into()]), None, "u").is_err());
    assert!(matches!(d.mutate(Op::Reorder(vec!["zz".into()]), None, "u"), Err(BacklogError::NotFound(_))));
}

#[tokio::test(flavor = "multi_thread")]
async fn cancel_retry_skip_and_remove_follow_the_status_rules() {
    let fx = fixture("actions");
    let mut d = driver(&fx, "main", vec![pipeline_item("a", "slow", &[]), pipeline_item("b", "ok", &["a"]), pipeline_item("c", "ok", &["a"])]);
    d.b.items["c"].deps[0].on_fail = DepFail::Skip;
    d.settle();
    // Cancel a running item: its run is cancelled; the item follows when the run ends.
    d.mutate(Op::Cancel("a".into()), None, "u").unwrap();
    run_over(&fx, &d, "a").await;
    d.reconcile();
    d.settle();
    assert_eq!(status(&d, "a"), ItemStatus::Cancelled);
    assert_eq!(d.b.items["a"].attempts[0].status, AttemptStatus::Cancelled);
    // Dependents follow their DepFail.
    assert_eq!((status(&d, "b"), status(&d, "c")), (ItemStatus::Blocked, ItemStatus::Skipped));
    assert_eq!(d.b.items["b"].blocked_by.as_deref(), Some("waiting for #a cancelled"));
    conflict(d.mutate(Op::Cancel("a".into()), None, "u"));
    conflict(d.mutate(Op::Retry("b".into()), None, "u"));
    conflict(d.mutate(Op::Skip("c".into()), None, "u"));
    // Retry: a new attempt; the earlier ones stay.
    d.mutate(Op::Retry("a".into()), None, "u").unwrap();
    d.settle();
    assert_eq!((status(&d, "a"), d.b.items["a"].attempts.len()), (ItemStatus::Running, 2));
    // A running or depended-on item can't be removed without care.
    assert!(conflict(d.mutate(Op::Remove { item: "a".into(), force: true }, None, "u")).contains("cancel it first"));
    d.mutate(Op::Cancel("a".into()), None, "u").unwrap();
    run_over(&fx, &d, "a").await;
    d.reconcile();
    d.settle();
    d.mutate(Op::Skip("a".into()), None, "u").unwrap();
    assert_eq!(status(&d, "a"), ItemStatus::Skipped);
    assert!(d.b.ledger.iter().any(|l| l.item == "a" && l.summary == "skipped by the user"));
    // Cancel a queued/blocked item directly.
    d.mutate(Op::Cancel("b".into()), None, "u").unwrap();
    assert_eq!(status(&d, "b"), ItemStatus::Cancelled);
    // Remove with dependents needs force, which drops the edges.
    let m = conflict(d.mutate(Op::Remove { item: "a".into(), force: false }, None, "u"));
    assert!(m.contains("b, c"), "{m}");
    let out = d.mutate(Op::Remove { item: "a".into(), force: true }, None, "u").unwrap();
    assert_eq!(out.items, ["a", "b", "c"]);
    assert!(!d.b.items.contains_key("a") && d.b.items["b"].deps.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn pause_resume_settings_and_revisions() {
    let fx = fixture("control");
    let mut d = driver(&fx, "main", vec![pipeline_item("a", "ok", &[])]);
    d.mutate(Op::Pause, None, "u").unwrap();
    d.settle();
    assert_eq!((d.b.state, status(&d, "a")), (BacklogState::Paused, ItemStatus::Queued), "paused: nothing starts");
    d.mutate(Op::Resume, None, "u").unwrap();
    d.settle();
    assert_eq!(status(&d, "a"), ItemStatus::Running);
    // Settings merge; unknown keys and bad values are refused.
    let up = |d: &mut Driver, p: BacklogPatch| d.mutate(Op::Update(p), None, "u");
    up(&mut d, BacklogPatch { title: Some("T".into()), brief: Some("goal".into()), settings: Some(serde_json::json!({"max_concurrency": 3, "lanes": {"x": 2}})) }).unwrap();
    assert_eq!((d.b.title.as_str(), d.b.brief.as_str(), d.b.settings.max_concurrency, d.b.settings.lanes["x"]), ("T", "goal", 3, 2));
    assert_eq!(d.b.settings.merge, MergePolicy::Ask, "the other settings stay");
    for bad in [serde_json::json!({"nope": 1}), serde_json::json!({"max_concurrency": 0}), serde_json::json!({"budget_usd": -1}), serde_json::json!({"merge": "sometimes"})] {
        assert!(matches!(up(&mut d, BacklogPatch { settings: Some(bad), ..Default::default() }), Err(BacklogError::Invalid(_))));
    }
    assert!(up(&mut d, BacklogPatch { brief: Some("x".repeat(MAX_BRIEF_BYTES + 1)), ..Default::default() }).is_err());
    // A stale revision is a conflict for every mutation.
    d.settle();
    let stale = d.b.rev - 1;
    for op in [Op::Pause, Op::Cancel("a".into()), Op::Reorder(vec![]), Op::Update(BacklogPatch::default())] {
        conflict(d.mutate(op, Some(stale), "u"));
    }
    d.mutate(Op::Pause, Some(d.b.rev), "u").unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn stopping_cancels_running_items_and_resuming_starts_a_new_driver() {
    let fx = fixture("stop");
    fx.mgr.create("demo", None, "Main", None, None, "me").unwrap();
    let wait_for = |what: &'static str, f: Box<dyn Fn(&Backlog) -> bool>| {
        let mgr = fx.mgr.clone();
        async move {
            for _ in 0..600 {
                if mgr.get("demo", "main").is_some_and(|b| f(&b)) {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            panic!("timed out waiting for {what}");
        }
    };
    fx.mgr.add_items("demo", "main", vec![pipeline_item("a", "slow", &[]), pipeline_item("b", "ok", &["a"])], None, "me").await.unwrap();
    wait_for("a to run", Box::new(|b| b.items["a"].status == ItemStatus::Running)).await;
    let out = fx.mgr.mutate("demo", "main", Op::Stop, None, "me").await.unwrap();
    assert_eq!(out.items, ["a"]);
    let b = fx.mgr.get("demo", "main").unwrap();
    assert_eq!((b.state, b.items["a"].status, b.items["b"].status), (BacklogState::Stopped, ItemStatus::Cancelled, ItemStatus::Blocked));
    assert_eq!(b.derived_state(), DerivedState::Stopped);
    assert_eq!(fx.mgr.list("demo")[0].state, DerivedState::Stopped);
    // No driver any more; everything but resume is refused, and a reload doesn't start one either.
    assert!(conflict(fx.mgr.add_items("demo", "main", vec![pipeline_item("c", "ok", &[])], None, "me").await).contains("resume"));
    conflict(fx.mgr.mutate("demo", "main", Op::Pause, None, "me").await);
    let again = BacklogManager::new(fx.engine.clone());
    again.load();
    assert!(again.subscribe("demo", "main").is_none());
    // Resume: a driver again. Retrying the cancelled item lets the chain finish.
    assert!(matches!(fx.mgr.mutate("demo", "main", Op::Resume, Some(0), "me").await, Err(BacklogError::Conflict(_))), "a stale rev is refused");
    fx.mgr.mutate("demo", "main", Op::Resume, None, "me").await.unwrap();
    assert_eq!(fx.mgr.get("demo", "main").unwrap().state, BacklogState::Active);
    fx.mgr.mutate("demo", "main", Op::Retry("a".into()), None, "me").await.unwrap();
    wait_for("the chain to finish", Box::new(|b| b.items.values().all(|i| i.status == ItemStatus::Succeeded))).await;
    // Delete: refused while unfinished work is there, fine when drained.
    fx.mgr.add_items("demo", "main", vec![pipeline_item("c", "ok", &[])], None, "me").await.unwrap();
    fx.mgr.mutate("demo", "main", Op::Pause, None, "me").await.unwrap();
    wait_for("c to be queued", Box::new(|b| b.items["c"].status != ItemStatus::Running)).await;
    if fx.mgr.get("demo", "main").unwrap().items["c"].status == ItemStatus::Queued {
        conflict(fx.mgr.mutate("demo", "main", Op::Delete, None, "me").await);
    }
    fx.mgr.mutate("demo", "main", Op::Stop, None, "me").await.unwrap();
    fx.mgr.mutate("demo", "main", Op::Delete, None, "me").await.unwrap();
    assert!(fx.mgr.get("demo", "main").is_none() && fx.mgr.list("demo").is_empty());
}

// -- step 4: worktrees and merge -----------------------------------------------------------

fn wt_item(id: &str, pipeline: &str, file: &str, deps: &[&str], merge: MergePolicy) -> ItemInput {
    let mut i = pipeline_item(id, pipeline, deps);
    if !file.is_empty() {
        i.arguments.insert("file".into(), file.into());
    }
    i.place = Place::NewWorktree { worker: "coder".into(), name: None };
    i.merge = Some(merge);
    i
}

/// Run the driver until `done` holds, finishing the runs it started along the way.
async fn drive(fx: &Fx, d: &mut Driver, done: impl Fn(&Driver) -> bool) {
    for _ in 0..200 {
        d.reconcile();
        d.settle();
        if done(d) {
            return;
        }
        for i in d.b.items.values() {
            if i.status == ItemStatus::Running {
                if let Some(r) = i.last_attempt().and_then(|a| a.run_id.clone()) {
                    for _ in 0..900 {
                        if fx.engine.run_status(&r).is_some_and(|s| s.is_terminal()) {
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(50)).await;
                    }
                }
            }
        }
    }
    panic!("not done: {:?}", d.b.items.values().map(|i| (&i.id, i.status, &i.blocked_by)).collect::<Vec<_>>());
}

fn worktree_ids(fx: &Fx) -> Vec<String> {
    fx.engine.list_worktrees("demo", None).unwrap().into_iter().map(|w| w.id).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn on_success_merges_and_dependents_branch_from_the_merged_base() {
    let fx = fixture_in("merge", true);
    let mut d = driver(&fx, "main", vec![wt_item("a", "commit", "a.txt", &[], MergePolicy::OnSuccess), wt_item("b", "needs-a", "", &["a"], MergePolicy::Never)]);
    d.settle();
    // The worktree is created with the default name and the backlog's label.
    let wt = fx.engine.list_worktrees("demo", None).unwrap();
    assert_eq!(wt.iter().map(|w| (w.id.as_str(), w.labels.clone())).collect::<Vec<_>>(), vec![("coder/main-a", vec!["backlog/main".to_string()])]);
    assert_eq!(d.b.items["a"].worktree.as_deref(), Some("coder/main-a"));
    drive(&fx, &mut d, |d| d.b.items["b"].status == ItemStatus::Succeeded).await;
    // a was merged into main (and its worktree removed) before b started, so b saw a.txt.
    assert_eq!(status(&d, "a"), ItemStatus::Succeeded);
    assert!(Path::new(&fx.engine.get_run(d.b.items["b"].attempts[0].run_id.as_deref().unwrap()).unwrap().workspace).join("a.txt").is_file());
    assert_eq!(git(&fx.root.join("ws"), &["log", "--format=%s", "-3"]), "add a.txt\nfirst");
    assert_eq!(worktree_ids(&fx), vec!["coder/main-b"], "a's worktree is gone, b's stays (merge: never)");
    assert!(d.b.ledger.iter().any(|l| l.item == "a" && l.status == Some(ItemStatus::Succeeded)));
}

#[tokio::test(flavor = "multi_thread")]
async fn ask_waits_for_the_decision_and_dependents_wait_with_it() {
    let fx = fixture_in("ask", true);
    // The default merge policy is Ask.
    let mut a = wt_item("a", "commit", "a.txt", &[], MergePolicy::Ask);
    a.merge = None;
    let mut d = driver(&fx, "main", vec![a, wt_item("b", "needs-a", "", &["a"], MergePolicy::Never), wt_item("c", "commit", "c.txt", &[], MergePolicy::Ask)]);
    drive(&fx, &mut d, |d| d.b.items["a"].status == ItemStatus::WaitingForHuman && d.b.items["c"].status == ItemStatus::WaitingForHuman).await;
    assert_eq!(status(&d, "b"), ItemStatus::Blocked, "a dependent waits for the merge");
    assert!(d.b.ledger.is_empty(), "nothing is final yet");
    // Merge: a lands in main and b can run.
    d.mutate(Op::Merge("a".into()), None, "u").unwrap();
    assert_eq!(status(&d, "a"), ItemStatus::Succeeded);
    drive(&fx, &mut d, |d| d.b.items["b"].status == ItemStatus::Succeeded).await;
    // Keep: accepted without merging, the worktree stays.
    d.mutate(Op::Keep("c".into()), None, "u").unwrap();
    assert_eq!(status(&d, "c"), ItemStatus::Succeeded);
    assert!(worktree_ids(&fx).contains(&"coder/main-c".to_string()));
    assert!(!fx.root.join("ws").join("c.txt").exists());
    // Only waiting items with a worktree can be merged or kept.
    conflict(d.mutate(Op::Merge("a".into()), None, "u"));
    conflict(d.mutate(Op::Keep("b".into()), None, "u"));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_item_waiting_for_review_frees_its_slot_and_an_approval_merges_it() {
    use crate::reviews::{Decision, ReviewStatus};
    let fx = fixture_in("review", true);
    let mut d = driver(&fx, "main", vec![wt_item("a", "reviewed", "a.txt", &[], MergePolicy::Ask), pipeline_item("b", "ok", &[])]);
    d.b.settings.max_concurrency = 1;
    d.b.settings.human_review = Some(crate::types::review::ReviewPolicy::UntilWaived);
    d.settle();
    assert_eq!((status(&d, "a"), status(&d, "b")), (ItemStatus::Running, ItemStatus::Queued));
    let run_id = d.b.items["a"].last_attempt().and_then(|a| a.run_id.clone()).unwrap();
    assert_eq!(fx.engine.get_run(&run_id).unwrap().backlog_item.as_deref(), Some("main/a"));
    // The review opens (the backlog's policy) and the run parks.
    let mut review = None;
    for _ in 0..600 {
        review = fx.engine.reviews().list("demo").into_iter().find(|r| r.status == ReviewStatus::Open && r.question.is_some());
        if review.is_some() && fx.engine.get_run(&run_id).unwrap().parked.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let r = review.expect("a review");
    assert_eq!(r.policy.source, crate::types::review::PolicySource::Backlog("main".into()));
    assert_eq!((r.backlog_item.as_deref(), r.merges), (Some("main/a"), true));
    let q = fx.engine.questions().get("demo", r.question.as_deref().unwrap()).unwrap();
    assert_eq!(q.options, ["Approve (merges)", "Approve — no more reviews for backlog `main`", "Request changes"]);
    // Waiting for the review: `a` keeps its checkout but frees the concurrency slot for `b`.
    d.reconcile();
    d.settle();
    assert_eq!(d.b.items["a"].awaiting_review.as_deref(), Some(r.id.as_str()));
    assert_eq!((status(&d, "a"), status(&d, "b")), (ItemStatus::Running, ItemStatus::Running));
    // Approving going forward waives the backlog (through the hooks) and merges without asking.
    let rev = fx.mgr.shared.store.load("demo", "main").unwrap().rev;
    fx.engine.decide_review("demo", &r.id, Decision::ApproveForward, None, "alice", "web").unwrap();
    let stored = fx.mgr.shared.store.load("demo", "main").unwrap();
    assert_eq!((stored.settings.human_review, stored.rev > rev), (Some(crate::types::review::ReviewPolicy::Never), true));
    d.b.settings.human_review = stored.settings.human_review;
    drive(&fx, &mut d, |d| d.b.items["a"].status == ItemStatus::Succeeded && d.b.items["b"].status == ItemStatus::Succeeded).await;
    assert_eq!(d.b.items["a"].question, None, "no merge question after an approved review");
    assert!(fx.root.join("ws").join("a.txt").is_file(), "merged into main");
    assert_eq!(d.b.items["a"].awaiting_review, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_merge_is_a_merge_conflict_that_can_be_retried() {
    let fx = fixture_in("conflict", true);
    let ws = fx.root.join("ws");
    let mut d = driver(&fx, "main", vec![wt_item("a", "commit", "base.txt", &[], MergePolicy::OnSuccess)]);
    // The base is checked out with a change to a tracked file: the merge refuses.
    std::fs::write(ws.join("base.txt"), "dirty\n").unwrap();
    drive(&fx, &mut d, |d| d.b.items["a"].status == ItemStatus::MergeConflict).await;
    let why = d.b.items["a"].blocked_by.clone().unwrap();
    assert!(!why.is_empty());
    assert!(worktree_ids(&fx).contains(&"coder/main-a".to_string()), "the worktree is kept");
    git(&ws, &["checkout", "--", "base.txt"]);
    d.mutate(Op::Merge("a".into()), None, "u").unwrap();
    assert_eq!((status(&d, "a"), d.b.items["a"].blocked_by.clone()), (ItemStatus::Succeeded, None));
    assert_eq!(std::fs::read_to_string(ws.join("base.txt")).unwrap().trim(), "hi");
}

#[tokio::test(flavor = "multi_thread")]
async fn only_worktrees_with_the_backlog_label_are_adopted() {
    let fx = fixture_in("adopt", true);
    // Someone else's worktree with the name the item would get.
    fx.engine.create_worktree("demo", "coder", "main-a", None).unwrap();
    let mut d = driver(&fx, "main", vec![wt_item("a", "commit", "a.txt", &[], MergePolicy::Never)]);
    d.settle();
    assert_eq!(status(&d, "a"), ItemStatus::Failed);
    let err = d.b.items["a"].attempts[0].error.clone().unwrap();
    assert!(err.contains("coder/main-a") && err.contains("isn't this backlog's") && err.contains("worktree:"), "{err}");
    // Naming it explicitly is fine.
    let mut other = pipeline_item("b", "commit", &[]);
    other.place = Place::Worktree { id: "coder/main-a".into() };
    other.merge = Some(MergePolicy::Never);
    d.add_items(vec![other], None, "t").unwrap();
    drive(&fx, &mut d, |d| d.b.items["b"].status == ItemStatus::Succeeded).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_retry_adopts_its_own_worktree() {
    let fx = fixture_in("retry-wt", true);
    let mut item = wt_item("a", "bad", "", &[], MergePolicy::Never);
    item.max_attempts = Some(2);
    let mut d = driver(&fx, "main", vec![item]);
    drive(&fx, &mut d, |d| d.b.items["a"].status == ItemStatus::Failed).await;
    let a = &d.b.items["a"];
    assert_eq!(a.attempts.len(), 2);
    assert!(a.attempts.iter().all(|t| t.run_id.is_some()), "the second attempt adopted the worktree: {:?}", a.attempts);
    assert_eq!(worktree_ids(&fx), vec!["coder/main-a"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn max_worktrees_holds_back_new_ones_until_room() {
    let fx = fixture_in("limit", true);
    let mut d = driver(&fx, "main", vec![wt_item("a", "commit", "a.txt", &[], MergePolicy::Never), wt_item("b", "commit", "b.txt", &[], MergePolicy::Never)]);
    d.b.settings.max_worktrees = 1;
    drive(&fx, &mut d, |d| d.b.items["a"].status == ItemStatus::Succeeded).await;
    d.settle();
    assert_eq!((status(&d, "b"), d.b.items["b"].blocked_by.as_deref()), (ItemStatus::Blocked, Some("worktree limit")));
    // Removing the worktree makes room.
    fx.engine.remove_worktree("demo", "coder/main-a", true, true).unwrap();
    drive(&fx, &mut d, |d| d.b.items["b"].status == ItemStatus::Succeeded).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_merging_item_is_rechecked_after_a_restart() {
    let fx = fixture_in("remerge", true);
    let mut d = driver(&fx, "main", vec![wt_item("a", "commit", "a.txt", &[], MergePolicy::Never), wt_item("b", "commit", "b.txt", &[], MergePolicy::Never)]);
    d.b.settings.max_concurrency = 1;
    drive(&fx, &mut d, |d| d.b.items["a"].status == ItemStatus::Succeeded && d.b.items["b"].status == ItemStatus::Succeeded).await;
    // Crash in the middle of the merge of `a`: the merge happened, the item still says Merging.
    fx.engine.merge_worktree("demo", "coder/main-a", false).unwrap();
    d.b.items["a"].status = ItemStatus::Merging;
    // ... and `b`: the merge didn't happen yet.
    d.b.items["b"].status = ItemStatus::Merging;
    d.reconcile();
    assert_eq!((status(&d, "a"), status(&d, "b")), (ItemStatus::Succeeded, ItemStatus::Succeeded));
    assert!(worktree_ids(&fx).is_empty());
    assert!(fx.root.join("ws").join("a.txt").is_file() && fx.root.join("ws").join("b.txt").is_file());
}

// -- step 5: failure policies and questions -------------------------------------------------

fn answer(fx: &Fx, qid: &str, choice: &str) {
    let a = crate::questions::Answer { choices: vec![choice.into()], text: None, images: vec![], files: vec![], details: None };
    fx.engine.questions().resolve("demo", qid, crate::questions::Reply::Answer(a), "user").unwrap();
}

fn open_question(fx: &Fx) -> crate::questions::Question {
    let qs = fx.engine.questions().open_all();
    assert_eq!(qs.len(), 1, "{qs:?}");
    qs.into_iter().next().unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn retry_then_skip_and_stop_policies() {
    let fx = fixture("policies");
    let mut retry = pipeline_item("a", "bad", &[]);
    retry.on_failure = Some(FailurePolicy::Retry { max: 3, then: Box::new(FailurePolicy::Skip) });
    let mut d = driver(&fx, "one", vec![retry]);
    drive(&fx, &mut d, |d| d.b.items["a"].status == ItemStatus::Failed).await;
    assert_eq!(d.b.items["a"].attempts.len(), 3, "retried up to max, then handed over");
    assert_eq!(d.b.state, BacklogState::Active);
    // Stop: the item fails and the backlog pauses.
    let mut stop = pipeline_item("b", "bad", &[]);
    stop.on_failure = Some(FailurePolicy::Stop);
    let mut d = driver(&fx, "two", vec![stop, pipeline_item("c", "ok", &[])]);
    d.b.settings.max_concurrency = 1;
    drive(&fx, &mut d, |d| d.b.items["b"].status == ItemStatus::Failed).await;
    assert_eq!((d.b.state, status(&d, "c")), (BacklogState::Paused, ItemStatus::Queued));
    // The backlog default applies to items without their own policy; Retry then Stop.
    let mut d = driver(&fx, "three", vec![pipeline_item("d", "bad", &[])]);
    d.b.settings.on_failure = FailurePolicy::Retry { max: 2, then: Box::new(FailurePolicy::Stop) };
    drive(&fx, &mut d, |d| d.b.items["d"].status == ItemStatus::Failed).await;
    assert_eq!((d.b.items["d"].attempts.len(), d.b.state), (2, BacklogState::Paused));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_ask_policy_asks_and_the_answer_decides() {
    let fx = fixture("ask-failure");
    fx.mgr.create("demo", None, "Main", Some(BacklogSettings { on_failure: FailurePolicy::Ask, ..Default::default() }), None, "me").unwrap();
    let wait = |f: Box<dyn Fn(&Backlog) -> bool>| {
        let mgr = fx.mgr.clone();
        async move {
            for _ in 0..900 {
                if mgr.get("demo", "main").is_some_and(|b| f(&b)) {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            panic!("timed out");
        }
    };
    fx.mgr.add_items("demo", "main", vec![pipeline_item("a", "bad", &[]), pipeline_item("b", "ok", &["a"])], None, "me").await.unwrap();
    wait(Box::new(|b| b.items["a"].status == ItemStatus::WaitingForHuman)).await;
    let q = open_question(&fx);
    assert_eq!((q.asker.label().as_str(), q.options.clone(), q.wait, q.direct), ("backlog:main/a", vec!["retry".to_string(), "skip".into(), "stop".into()], false, true));
    assert!(q.context.as_deref().unwrap().contains("Run: "), "{:?}", q.context);
    assert_eq!(fx.mgr.get("demo", "main").unwrap().items["a"].question.as_deref(), Some(q.id.as_str()));
    // retry: a new attempt (which fails and asks again).
    answer(&fx, &q.id, "retry");
    wait(Box::new(|b| b.items["a"].attempts.len() == 2 && b.items["a"].status == ItemStatus::WaitingForHuman && b.items["a"].question.is_some())).await;
    let q2 = open_question(&fx);
    assert_ne!(q2.id, q.id);
    // stop: failed and the backlog pauses.
    answer(&fx, &q2.id, "stop");
    wait(Box::new(|b| b.items["a"].status == ItemStatus::Failed)).await;
    let b = fx.mgr.get("demo", "main").unwrap();
    assert_eq!((b.state, b.items["a"].question.clone()), (BacklogState::Paused, None));
    // Retry through the operation, ask again, then skip: the dependent stays blocked on `skipped`.
    fx.mgr.mutate("demo", "main", Op::Resume, None, "me").await.unwrap();
    fx.mgr.mutate("demo", "main", Op::Retry("a".into()), None, "me").await.unwrap();
    wait(Box::new(|b| b.items["a"].question.is_some())).await;
    let q3 = open_question(&fx);
    answer(&fx, &q3.id, "skip");
    wait(Box::new(|b| b.items["a"].status == ItemStatus::Skipped)).await;
    assert!(fx.mgr.get("demo", "main").unwrap().ledger.iter().any(|l| l.item == "a" && l.status == Some(ItemStatus::Skipped)));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_settled_item_withdraws_its_question_and_dismissing_leaves_it_waiting() {
    let fx = fixture("ask-withdraw");
    let mut d = driver(&fx, "main", vec![pipeline_item("a", "bad", &[]), pipeline_item("b", "bad", &[])]);
    d.b.settings.on_failure = FailurePolicy::Ask;
    d.b.settings.max_concurrency = 1;
    drive(&fx, &mut d, |d| d.b.items["a"].status == ItemStatus::WaitingForHuman).await;
    let q = open_question(&fx);
    // Cancelling the waiting item closes the question and says what it was waiting for.
    d.mutate(Op::Cancel("a".into()), None, "u").unwrap();
    assert_eq!(fx.engine.questions().get("demo", &q.id).unwrap().status, crate::questions::QuestionStatus::Cancelled);
    assert_eq!((status(&d, "a"), d.b.items["a"].question.clone()), (ItemStatus::Cancelled, None));
    assert!(d.b.ledger.iter().any(|l| l.item == "a" && l.summary == "cancelled while waiting for a decision about its failure"), "{:?}", d.b.ledger);
    // The next failure asks too; a dismissed question leaves the item waiting, and Retry still works.
    drive(&fx, &mut d, |d| d.b.items["b"].status == ItemStatus::WaitingForHuman).await;
    let q = open_question(&fx);
    let dismissed = fx.engine.questions().resolve("demo", &q.id, crate::questions::Reply::Dismiss("later".into()), "user").unwrap();
    d.on_question(&dismissed);
    assert_eq!((status(&d, "b"), d.b.items["b"].question.clone()), (ItemStatus::WaitingForHuman, None));
    d.mutate(Op::Retry("b".into()), None, "u").unwrap();
    assert_eq!(status(&d, "b"), ItemStatus::Queued);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_answer_given_while_nobody_listened_is_applied_on_reconcile() {
    let fx = fixture("ask-restart");
    let mut d = driver(&fx, "main", vec![pipeline_item("a", "bad", &[])]);
    d.b.settings.on_failure = FailurePolicy::Ask;
    drive(&fx, &mut d, |d| d.b.items["a"].status == ItemStatus::WaitingForHuman).await;
    let q = open_question(&fx);
    // This driver isn't registered with the manager, so it never hears the answer.
    answer(&fx, &q.id, "skip");
    assert_eq!(status(&d, "a"), ItemStatus::WaitingForHuman);
    d.reconcile();
    assert_eq!(status(&d, "a"), ItemStatus::Skipped);
    // A question that is gone is forgotten.
    let mut d = driver(&fx, "other", vec![pipeline_item("a", "bad", &[])]);
    d.b.settings.on_failure = FailurePolicy::Ask;
    drive(&fx, &mut d, |d| d.b.items["a"].status == ItemStatus::WaitingForHuman).await;
    d.b.items["a"].question = Some("Q99".into());
    d.reconcile();
    assert_eq!((status(&d, "a"), d.b.items["a"].question.clone()), (ItemStatus::WaitingForHuman, None));
}

#[tokio::test(flavor = "multi_thread")]
async fn merge_questions_map_answers_to_the_operations() {
    let fx = fixture_in("ask-merge", true);
    let mut d = driver(&fx, "main", vec![wt_item("a", "commit", "a.txt", &[], MergePolicy::Ask), wt_item("b", "commit", "b.txt", &[], MergePolicy::Ask), wt_item("c", "commit", "c.txt", &[], MergePolicy::Ask)]);
    d.b.settings.max_concurrency = 3;
    let waiting = |d: &Driver| ["a", "b", "c"].iter().all(|i| d.b.items[*i].status == ItemStatus::WaitingForHuman && d.b.items[*i].question.is_some());
    drive(&fx, &mut d, waiting).await;
    let mut qs = fx.engine.questions().open_all();
    qs.sort_by(|x, y| x.asker.backlog.cmp(&y.asker.backlog));
    assert_eq!(qs.len(), 3);
    assert_eq!(qs[0].options, ["merge", "keep", "abandon"]);
    assert!(qs[0].question.contains("coder/main-a") && qs[0].question.contains("commit(s)"), "{}", qs[0].question);
    for (q, choice) in qs.iter().zip(["merge", "keep", "abandon"]) {
        answer(&fx, &q.id, choice);
        let closed = fx.engine.questions().get("demo", &q.id).unwrap();
        d.on_question(&closed);
    }
    assert_eq!((status(&d, "a"), status(&d, "b"), status(&d, "c")), (ItemStatus::Succeeded, ItemStatus::Succeeded, ItemStatus::Skipped));
    assert!(fx.root.join("ws").join("a.txt").is_file() && !fx.root.join("ws").join("b.txt").exists());
    assert!(worktree_ids(&fx).contains(&"coder/main-b".to_string()) && worktree_ids(&fx).contains(&"coder/main-c".to_string()), "keep and abandon leave the worktrees");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_merge_conflict_asks_and_retry_merge_runs_the_merge_again() {
    let fx = fixture_in("ask-conflict", true);
    let ws = fx.root.join("ws");
    let mut d = driver(&fx, "main", vec![wt_item("a", "commit", "base.txt", &[], MergePolicy::OnSuccess)]);
    std::fs::write(ws.join("base.txt"), "dirty\n").unwrap();
    drive(&fx, &mut d, |d| d.b.items["a"].status == ItemStatus::MergeConflict && d.b.items["a"].question.is_some()).await;
    let q = open_question(&fx);
    assert_eq!(q.options, ["retry merge", "leave for manual", "skip"]);
    // "leave for manual": the item stays a merge conflict, without a question.
    answer(&fx, &q.id, "leave for manual");
    d.on_question(&fx.engine.questions().get("demo", &q.id).unwrap());
    assert_eq!((status(&d, "a"), d.b.items["a"].question.clone()), (ItemStatus::MergeConflict, None));
    // Fix the base; the merge operation merges (not a new attempt).
    git(&ws, &["checkout", "--", "base.txt"]);
    d.mutate(Op::Merge("a".into()), None, "u").unwrap();
    assert_eq!((status(&d, "a"), d.b.items["a"].attempts.len()), (ItemStatus::Succeeded, 1));
}

// -- step 6: context -----------------------------------------------------------------------

fn arg(fx: &Fx, d: &Driver, item: &str, attempt: usize, key: &str) -> String {
    let run = d.b.items[item].attempts[attempt].run_id.clone().expect("a run");
    fx.engine.get_run(&run).unwrap().arguments[key].as_str().unwrap_or_default().to_string()
}

fn echo_item(id: &str, task: &str, deps: &[&str]) -> ItemInput {
    let mut i = pipeline_item(id, "echo", deps);
    i.arguments.insert("task".into(), task.into());
    i
}

async fn finish_all(fx: &Fx, d: &mut Driver) {
    drive(fx, d, |d| d.b.items.values().all(|i| i.status.is_terminal())).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn templates_wire_outputs_and_imply_dependencies() {
    let fx = fixture("templates");
    let mut api = echo_item("api", "build on {{ items.design.outputs.summary }} ({{ items.design.status }}) as {{ item.id }}/{{ item.attempt }}: {{ item.title }}", &[]);
    api.context_input = Some(String::new());
    let mut d = driver(&fx, "main", vec![pipeline_item("design", "ok", &[]), api]);
    assert_eq!(d.b.items["api"].deps, vec![Dep::wait("design")], "the reference is an implicit dependency");
    finish_all(&fx, &mut d).await;
    assert_eq!(arg(&fx, &d, "api", 0, "task"), "build on done (succeeded) as api/1: api");
    // An explicit dependency is not doubled; unknown ids, template errors and cycles are refused.
    let err = |d: &mut Driver, items: Vec<ItemInput>| d.add_items(items, None, "t").unwrap_err().to_string();
    let both = d.add_items(vec![echo_item("x", "{{ items.design.status }}", &["design"])], None, "t").unwrap();
    assert_eq!((both, d.b.items["x"].deps.len()), (vec!["x".to_string()], 1));
    assert!(err(&mut d, vec![echo_item("y", "{{ items.nope.summary }}", &[])]).contains("unknown item `nope`"));
    assert!(err(&mut d, vec![echo_item("y", "{{ items.design. }}", &[])]).contains("template error"));
    assert!(err(&mut d, vec![echo_item("y", "unclosed {{ item.id", &[])]).contains("template error"));
    assert!(err(&mut d, vec![echo_item("p", "{{ items.q.status }}", &[]), echo_item("q", "{{ items.p.status }}", &[])]).contains("cycle"));
    // `{{{{` is a literal.
    d.add_items(vec![echo_item("lit", "a {{{{ b", &[])], None, "t").unwrap();
    // Editing the work adds the new implicit dependencies.
    let patch = ItemPatch { work: Some(Work::Pipeline { name: "echo".into(), arguments: [("task".to_string(), "{{ items.api.status }}".into())].into_iter().collect(), context_input: None }), ..ItemPatch::default() };
    edit(&mut d, "lit", patch).unwrap();
    assert!(d.b.items["lit"].deps.contains(&Dep::wait("api")));
}

#[tokio::test(flavor = "multi_thread")]
async fn items_get_the_brief_the_ledger_and_their_dependencies() {
    let fx = fixture("context");
    let a = pipeline_item("a", "ok", &[]);
    let mut c = echo_item("c", "do c", &["a"]);
    c.context_input = Some(String::new());
    let mut w = pipeline_item("w", "ok", &["a"]);
    (w.pipeline, w.role, w.prompt) = (None, Some("coder".into()), Some("work on {{ items.a.summary }}".into()));
    let mut d = driver(&fx, "main", vec![a, echo_item("b", "do b", &["a"]), c, w]);
    d.b.title = "Main".into();
    d.b.brief = "Goal: ship it".into();
    d.b.settings.max_concurrency = 1;
    drive(&fx, &mut d, |d| d.b.items.values().all(|i| i.status.is_terminal())).await;
    // The first item has nothing behind it besides the brief: it still gets the brief.
    let b = arg(&fx, &d, "b", 0, "task");
    assert!(b.starts_with("Backlog \"Main\" — brief:\nGoal: ship it\n"), "{b}");
    assert!(b.contains("Done so far (newest first, max 10):\n#a a (succeeded): done"), "{b}");
    assert!(b.contains("From your dependencies:\n#a: done, outputs: {\"summary\":\"done\"}"), "{b}");
    assert!(b.ends_with("---\n\ndo b"), "{b}");
    // `context_input: ""` turns it off.
    assert_eq!(arg(&fx, &d, "c", 0, "task"), "do c");
    // Worker items get it in front of the (rendered) prompt.
    let m = arg(&fx, &d, "w", 0, "message");
    assert!(m.starts_with("Backlog \"Main\" — brief:") && m.ends_with("---\n\nwork on done"), "{m}");
    // Nothing to say, nothing injected.
    let mut empty = driver(&fx, "empty", vec![echo_item("solo", "just this", &[])]);
    drive(&fx, &mut empty, |d| d.b.items["solo"].status.is_terminal()).await;
    assert_eq!(arg(&fx, &empty, "solo", 0, "task"), "just this");
}

#[test]
fn the_context_block_is_capped() {
    let mut b = Backlog::new("p", "main", "Main", "t");
    b.brief = "b".repeat(MAX_BRIEF_BYTES);
    for n in 0..30 {
        b.push_ledger(LedgerEntry { item: format!("i{n}"), title: "t".into(), status: Some(ItemStatus::Succeeded), summary: "s".repeat(900), at: chrono::Utc::now(), note: false });
    }
    let item = serde_json::from_value::<Item>(serde_json::json!({"id": "x", "title": "x", "work": {"worker": {"worker": "coder", "prompt": "p"}}, "status": "queued", "created_by": "t", "created_at": "2026-01-01T00:00:00Z"})).unwrap();
    let block = context::context_block(&b, &item).unwrap();
    assert!(block.len() <= context::MAX_CONTEXT_BYTES, "{}", block.len());
    assert_eq!(block.matches("\n#i").count().min(10), block.matches("\n#i").count(), "at most 10 ledger lines");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_last_error_and_attempt_reach_the_next_attempt() {
    let fx = fixture("last-error");
    let mut item = pipeline_item("a", "bad-msg", &[]);
    item.arguments.insert("msg".into(), "{{ item.attempt }}|{{ item.last_error }}".into());
    item.max_attempts = Some(2);
    item.context_input = Some(String::new());
    let mut d = driver(&fx, "main", vec![item]);
    drive(&fx, &mut d, |d| d.b.items["a"].status == ItemStatus::Failed).await;
    assert_eq!(arg(&fx, &d, "a", 0, "msg"), "1|");
    let second = arg(&fx, &d, "a", 1, "msg");
    assert!(second.starts_with("2|") && second.len() > 2, "{second}");
}

#[tokio::test(flavor = "multi_thread")]
async fn worker_notes_join_the_ledger_and_secrets_are_refused() {
    let fx = fixture("notes");
    let mut d = driver(&fx, "main", vec![pipeline_item("a", "ok", &[]), echo_item("b", "do b", &["a"])]);
    d.mutate(Op::Note { item: "a".into(), text: "  the config loader moved to src/cfg  ".into() }, None, "worker coder").unwrap();
    assert_eq!(d.b.ledger.len(), 1);
    assert_eq!((d.b.ledger[0].note, d.b.ledger[0].summary.as_str(), d.b.ledger[0].status), (true, "the config loader moved to src/cfg", None));
    assert!(matches!(d.mutate(Op::Note { item: "zz".into(), text: "x".into() }, None, "w"), Err(BacklogError::NotFound(_))));
    assert!(matches!(d.mutate(Op::Note { item: "a".into(), text: " ".into() }, None, "w"), Err(BacklogError::Invalid(_))));
    let secret = d.mutate(Op::Note { item: "a".into(), text: "use sk-ant-abcdefgh12345678 for it".into() }, None, "w").unwrap_err().to_string();
    assert!(secret.contains("secret"), "{secret}");
    // Secrets don't get into the brief or a prompt either.
    let up = d.mutate(Op::Update(BacklogPatch { brief: Some("token: ghp_abcdefghijklmnopqrstuv".into()), ..Default::default() }), None, "u");
    assert!(matches!(up, Err(BacklogError::Invalid(_))));
    let mut w = pipeline_item("w", "ok", &[]);
    (w.pipeline, w.role, w.prompt) = (None, Some("coder".into()), Some("password=hunter2hunter2".into()));
    assert!(d.add_items(vec![w], None, "t").unwrap_err().to_string().contains("secret"));
    assert!(matches!(fx.mgr.create("demo", None, "M", None, Some("-----BEGIN RSA PRIVATE KEY-----".into()), "me"), Err(BacklogError::Invalid(_))));
    // Notes are part of what the next item hears.
    drive(&fx, &mut d, |d| d.b.items["b"].status.is_terminal()).await;
    let b = arg(&fx, &d, "b", 0, "task");
    assert!(b.contains("#a a (note): the config loader moved to src/cfg"), "{b}");
}

// -- step 7: events and a stopped backlog -------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn the_event_bus_hears_item_and_backlog_transitions() {
    let fx = fixture("bus");
    let mut d = driver(&fx, "main", vec![pipeline_item("a", "ok", &[]), pipeline_item("b", "bad", &["a"])]);
    drive(&fx, &mut d, |d| d.b.items["b"].status == ItemStatus::Failed).await;
    d.mutate(Op::Pause, None, "ann").unwrap();
    d.settle();
    d.mutate(Op::Resume, None, "ann").unwrap();
    d.settle();
    let evs = fx.engine.events().recent("demo", 100, &Default::default());
    let kinds: Vec<(String, Option<String>)> = evs.iter().filter(|e| e.r#type.starts_with("backlog.")).map(|e| (e.r#type.clone(), e.data["item"].as_str().map(String::from))).collect();
    let has = |t: &str, i: Option<&str>| kinds.iter().any(|(k, n)| k == t && n.as_deref() == i);
    assert!(has("backlog.item.started", Some("a")) && has("backlog.item.succeeded", Some("a")), "{kinds:?}");
    assert!(has("backlog.item.started", Some("b")) && has("backlog.item.failed", Some("b")), "{kinds:?}");
    assert!(has("backlog.paused", None) && has("backlog.resumed", None), "{kinds:?}");
    assert_eq!(kinds.iter().filter(|(k, _)| k == "backlog.item.succeeded").count(), 1, "nothing is reported twice: {kinds:?}");
    let ev = evs.iter().find(|e| e.r#type == "backlog.item.failed").unwrap();
    assert_eq!((ev.source.kind, ev.source.id.as_deref()), (crate::events::EventSourceKind::Backlog, Some("main")));
    assert!(ev.data["error"].is_string() && ev.data["attempt"] == 1 && ev.data["backlog"] == "main", "{}", ev.data);
    let paused = evs.iter().find(|e| e.r#type == "backlog.paused").unwrap();
    assert_eq!((paused.actor.as_ref().unwrap().name.as_str(), paused.data["counts"]["failed"].as_u64()), ("ann", Some(1)));
    // Idle is reported when the work runs out.
    assert!(kinds.iter().any(|(k, _)| k == "backlog.idle"), "{kinds:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_answer_given_while_the_backlog_was_stopped_is_applied_on_resume() {
    let fx = fixture("answer-stopped");
    fx.mgr.create("demo", None, "Main", Some(BacklogSettings { on_failure: FailurePolicy::Ask, ..Default::default() }), None, "me").unwrap();
    fx.mgr.add_items("demo", "main", vec![pipeline_item("a", "bad", &[])], None, "me").await.unwrap();
    for _ in 0..900 {
        if fx.mgr.get("demo", "main").is_some_and(|b| b.items["a"].question.is_some()) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let q = open_question(&fx);
    // The driver is gone while the user answers.
    fx.mgr.mutate("demo", "main", Op::Stop, None, "me").await.unwrap();
    answer(&fx, &q.id, "skip");
    assert_eq!(fx.mgr.get("demo", "main").unwrap().items["a"].status, ItemStatus::WaitingForHuman);
    fx.mgr.mutate("demo", "main", Op::Resume, None, "me").await.unwrap();
    for _ in 0..900 {
        if fx.mgr.get("demo", "main").unwrap().items["a"].status == ItemStatus::Skipped {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the answer was not applied: {:?}", fx.mgr.get("demo", "main").unwrap().items["a"]);
}

// -- step 8: notices for Prime, the prompt line, positions ----------------------------------

fn collect_notices(fx: &Fx, window_ms: u64) -> Arc<Mutex<Vec<(String, String)>>> {
    let seen: Arc<Mutex<Vec<(String, String)>>> = Arc::default();
    let sink = seen.clone();
    fx.mgr.set_notifier(Arc::new(move |project, text| sink.lock().unwrap().push((project.to_string(), text))));
    fx.mgr.set_notify_window(Duration::from_millis(window_ms));
    seen
}

async fn wait_notices(seen: &Arc<Mutex<Vec<(String, String)>>>, n: usize) {
    for _ in 0..900 {
        if seen.lock().unwrap().len() >= n {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn notices_are_coalesced_per_backlog_and_follow_the_level() {
    let fx = fixture("notices");
    // A window wide enough for both items on a loaded machine (each runs a bash task).
    let seen = collect_notices(&fx, 5000);
    let settings = BacklogSettings { on_failure: FailurePolicy::Skip, max_concurrency: 1, ..Default::default() };
    fx.mgr.create("demo", None, "Main", Some(settings), None, "me").unwrap();
    fx.mgr.add_items("demo", "main", vec![pipeline_item("a", "ok", &[]), pipeline_item("b", "bad", &[])], None, "me").await.unwrap();
    wait_notices(&seen, 1).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let all = seen.lock().unwrap().clone();
    assert_eq!(all.len(), 1, "one message for the whole window: {all:?}");
    let (project, text) = &all[0];
    assert_eq!(project, "demo");
    assert!(text.starts_with("backlog main: #a succeeded (summary: done); #b failed: "), "{text}");
    assert!(text.contains("(attempt 1/1)") && text.contains("$0.00 spent"), "{text}");

    // `failures`: progress is left out, failures and pauses are in; `none`: silence.
    seen.lock().unwrap().clear();
    fx.mgr.set_notify_window(Duration::from_millis(700));
    fx.mgr.create("demo", Some("quiet"), "Quiet", Some(BacklogSettings { notify: NotifyLevel::Failures, on_failure: FailurePolicy::Skip, ..Default::default() }), None, "me").unwrap();
    fx.mgr.create("demo", Some("mute"), "Mute", Some(BacklogSettings { notify: NotifyLevel::None, on_failure: FailurePolicy::Skip, ..Default::default() }), None, "me").unwrap();
    fx.mgr.add_items("demo", "quiet", vec![pipeline_item("a", "ok", &[])], None, "me").await.unwrap();
    for _ in 0..600 {
        if fx.mgr.get("demo", "quiet").unwrap().items["a"].status == ItemStatus::Succeeded {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // (the one checkout is busy only with its own backlog's items, so `mute` can run too)
    fx.mgr.add_items("demo", "mute", vec![pipeline_item("b", "bad", &[])], None, "me").await.unwrap();
    for _ in 0..600 {
        if seen.lock().unwrap().iter().any(|(_, t)| t.starts_with("backlog quiet: idle")) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    let later = seen.lock().unwrap().clone();
    assert!(later.iter().all(|(_, t)| !t.contains("quiet") || t.contains("idle")), "no progress at `failures`: {later:?}");
    assert!(later.iter().all(|(_, t)| !t.starts_with("backlog mute")), "{later:?}");
    assert!(later.iter().any(|(_, t)| t.starts_with("backlog quiet: idle")), "idle is always reported: {later:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn prime_gets_a_line_per_open_backlog() {
    let fx = fixture("prime-lines");
    assert!(fx.mgr.prime_lines("demo").is_empty());
    fx.mgr.create("demo", None, "Main", Some(BacklogSettings { budget_usd: Some(20.0), ..Default::default() }), None, "me").unwrap();
    fx.mgr.mutate("demo", "main", Op::Pause, None, "me").await.unwrap();
    fx.mgr.add_items("demo", "main", vec![pipeline_item("a", "ok", &[]), pipeline_item("b", "ok", &["a"])], None, "me").await.unwrap();
    let lines = fx.mgr.prime_lines("demo");
    assert_eq!(lines, vec!["- backlog `main`: paused, 2 queued, $0.00 of $20".to_string()]);
}

#[tokio::test(flavor = "multi_thread")]
async fn items_can_be_added_at_the_top_or_after_an_item() {
    let fx = fixture("positions");
    let mut d = driver(&fx, "main", vec![pipeline_item("a", "ok", &[]), pipeline_item("b", "ok", &[]), pipeline_item("c", "ok", &[])]);
    let order = |d: &Driver| sched::start_order(&d.b).iter().map(|i| i.id.clone()).collect::<Vec<_>>();
    d.mutate(Op::AddAt(vec![pipeline_item("t", "ok", &[])], AddAt::Top), None, "u").unwrap();
    d.mutate(Op::AddAt(vec![pipeline_item("x", "ok", &[]), pipeline_item("y", "ok", &[])], AddAt::After("a".into())), None, "u").unwrap();
    d.mutate(Op::AddAt(vec![pipeline_item("z", "ok", &[])], AddAt::End), None, "u").unwrap();
    assert_eq!(order(&d), ["t", "a", "x", "y", "b", "c", "z"]);
    assert!(matches!(d.mutate(Op::AddAt(vec![pipeline_item("q", "ok", &[])], AddAt::After("zz".into())), None, "u"), Err(BacklogError::NotFound(_))));
    assert!(!d.b.items.contains_key("q"), "nothing was added");
    assert_eq!(AddAt::parse("after:b").unwrap(), AddAt::After("b".into()));
    assert!(AddAt::parse("middle").is_err());
}

#[test]
fn a_role_is_called_role_on_the_wire_and_worker_is_still_read() {
    let work = Work::Worker { worker: "coder".into(), prompt: "p".into(), outputs: vec![] };
    let place = Place::NewWorktree { worker: "coder".into(), name: Some("x".into()) };
    assert_eq!(serde_json::to_value(&work).unwrap(), serde_json::json!({"role": {"role": "coder", "prompt": "p", "outputs": []}}));
    assert_eq!(serde_json::to_value(&place).unwrap(), serde_json::json!({"new_worktree": {"role": "coder", "name": "x"}}));
    // Snapshots written before, and the old name in requests, still read.
    let old_work: Work = serde_json::from_value(serde_json::json!({"worker": {"worker": "coder", "prompt": "p"}})).unwrap();
    let old_place: Place = serde_json::from_value(serde_json::json!({"new_worktree": {"worker": "coder"}})).unwrap();
    assert_eq!((old_work, old_place), (Work::Worker { worker: "coder".into(), prompt: "p".into(), outputs: vec![] }, Place::NewWorktree { worker: "coder".into(), name: None }));
    let input: ItemInput = serde_json::from_value(serde_json::json!({"title": "t", "worker": "coder", "prompt": "p"})).unwrap();
    assert_eq!(input.role.as_deref(), Some("coder"));
}

// -- step 11: limits -------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn the_budget_sees_money_as_it_is_spent_and_pauses_while_items_run() {
    let fx = fixture("budget");
    let mut d = driver(&fx, "main", vec![pipeline_item("a", "slow", &[]), pipeline_item("b", "ok", &["a"])]);
    d.b.settings.budget_usd = Some(1.0);
    d.settle();
    assert_eq!((status(&d, "a"), d.b.state), (ItemStatus::Running, BacklogState::Active));
    let run = d.b.items["a"].attempts[0].run_id.clone().unwrap();
    // Costs of other runs don't count; costs of ours do, but only the sum crossing the budget matters.
    assert!(!d.note_exec_cost("not-ours", "x#1", 50.0));
    assert!(d.note_exec_cost(&run, "x#1", 0.6));
    d.settle();
    assert_eq!(d.b.state, BacklogState::Active, "0.60 of 1.00");
    assert!(d.note_exec_cost(&run, "y#1", 0.5));
    d.settle();
    assert_eq!(d.b.state, BacklogState::Paused, "1.10 of 1.00: paused");
    assert_eq!(status(&d, "a"), ItemStatus::Running, "running items finish");
    assert!(fx.mgr.shared.store.read_log("demo", "main", 50).iter().any(|l| l.op == "paused" && l.detail == "budget"));
    // The item ends: its cost moves into the attempt (counted once) and nothing new starts while paused.
    run_over(&fx, &d, "a").await;
    d.reconcile();
    d.settle();
    assert_eq!(status(&d, "a"), ItemStatus::Succeeded);
    assert_eq!(d.live_spent(), 0.0);
    assert!(d.b.spent() < 0.01, "the run itself cost nothing: the live figures were estimates of the run");
    assert_ne!(status(&d, "b"), ItemStatus::Running);
    // Raising the budget and resuming lets it go on.
    d.mutate(Op::Update(BacklogPatch { settings: Some(serde_json::json!({"budget_usd": 50})), ..Default::default() }), None, "u").unwrap();
    d.mutate(Op::Resume, None, "u").unwrap();
    d.settle();
    assert_eq!(status(&d, "b"), ItemStatus::Running);
}

#[tokio::test(flavor = "multi_thread")]
async fn without_a_budget_costs_need_no_replanning() {
    let fx = fixture("no-budget");
    let mut d = driver(&fx, "main", vec![pipeline_item("a", "slow", &[])]);
    d.settle();
    let run = d.b.items["a"].attempts[0].run_id.clone().unwrap();
    assert!(!d.note_exec_cost(&run, "x#1", 3.0));
    run_over(&fx, &d, "a").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_engine_reports_its_free_agent_slots() {
    let fx = fixture("slots");
    assert_eq!(fx.engine.free_agent_slots(), 1, "max_parallel_agents is 1 and nothing runs");
}

// -- automatic resolution of merge conflicts ---------------------------------------------------

/// What the fake agent does when asked to resolve a merge conflict.
#[derive(Clone, Copy, PartialEq)]
enum Resolver {
    /// Rebase onto `main`, keep both sides of `base.txt`, finish the rebase.
    Resolve,
    /// Reply without touching anything (the conflict stays).
    Shrug,
    /// The turn fails.
    Fail,
    /// Wait until cancelled.
    Hang,
}

/// An agent runtime that plays [`Resolver`] in the request's working directory, at a cost of 0.25.
struct FakeResolver {
    how: Resolver,
    seen: Mutex<Vec<(PathBuf, String)>>,
}

impl crate::runtime::AgentRuntime for FakeResolver {
    fn name(&self) -> &'static str {
        "fake-resolver"
    }
    fn describe(&self) -> String {
        "fake-resolver".into()
    }
    fn run<'a>(&'a self, req: crate::runtime::AgentRequest, io: crate::runtime::AgentIo) -> futures::future::BoxFuture<'a, Result<crate::runtime::AgentResult, crate::runtime::AgentError>> {
        Box::pin(async move {
            self.seen.lock().unwrap().push((req.cwd.clone(), req.prompt.clone()));
            match self.how {
                Resolver::Fail => return Err(crate::runtime::AgentError::Failed("no luck".into())),
                Resolver::Shrug => {}
                Resolver::Hang => {
                    io.cancel.cancelled().await;
                    return Err(crate::runtime::AgentError::Cancelled);
                }
                Resolver::Resolve => {
                    let run = |args: &[&str]| std::process::Command::new("git").arg("-C").arg(&req.cwd).args(args).env("GIT_EDITOR", "true").output().expect("git");
                    assert!(!run(&["rebase", "main"]).status.success(), "the rebase conflicts");
                    std::fs::write(req.cwd.join("base.txt"), "hi\nmain\n").unwrap();
                    assert!(run(&["add", "base.txt"]).status.success());
                    let o = run(&["-c", "core.editor=true", "rebase", "--continue"]);
                    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
                }
            }
            // Runtimes report the cost on the execution as they go.
            io.sink.update_agent(|a| a.cost_usd += 0.25);
            let text = "done".to_string();
            io.sink.log(crate::model::LogBody::AgentResult { subtype: "success".into(), is_error: false, num_turns: 1, cost_usd: 0.25, cumulative_cost_usd: Some(0.25), result: Some(text.clone()), structured_output: None, turn: None, usage: None });
            Ok(crate::runtime::AgentResult { session_id: Some("s".into()), subtype: "success".into(), result: Some(text), cost_usd: 0.25, cumulative_cost_usd: 0.25, num_turns: 1, ..Default::default() })
        })
    }
}

/// A backlog with one worktree item (`commit` of `base.txt`, merged on success) whose merge will
/// conflict: `main` changes `base.txt` while the item runs. Returns the driver after the item started.
fn conflicting(fx: &Fx, how: Resolver) -> (Driver, Arc<FakeResolver>) {
    fx.engine.set_mcp_base("http://127.0.0.1:1".into());
    let fake = Arc::new(FakeResolver { how, seen: Mutex::new(Vec::new()) });
    fx.engine.register_runtime("claude-code", fake.clone());
    let mut d = driver(fx, "main", vec![wt_item("a", "commit", "base.txt", &[], MergePolicy::OnSuccess)]);
    d.settle();
    assert_eq!(status(&d, "a"), ItemStatus::Running);
    let ws = fx.root.join("ws");
    std::fs::write(ws.join("base.txt"), "main\n").unwrap();
    git(&ws, &["commit", "-qam", "main changes base.txt"]);
    (d, fake)
}

/// Reconcile and settle until `done` holds (runs end on their own; the driver isn't told).
async fn until(d: &mut Driver, done: impl Fn(&Driver) -> bool) {
    for _ in 0..900 {
        d.reconcile();
        d.settle();
        if done(d) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("not done: {:?}", d.b.items.values().map(|i| (&i.id, i.status, &i.blocked_by, &i.resolutions)).collect::<Vec<_>>());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rebase_conflict_is_resolved_by_the_role_and_merged() {
    let fx = fixture_in("resolve", true);
    let (mut d, fake) = conflicting(&fx, Resolver::Resolve);
    d.b.settings.budget_usd = Some(10.0);
    until(&mut d, |d| d.b.items["a"].running_resolution().is_some() || d.b.items["a"].status.is_terminal()).await;
    // While the role resolves, the item is merging (its checkout stays taken) and says why.
    assert_eq!(status(&d, "a"), ItemStatus::Merging);
    assert!(d.b.items["a"].blocked_by.as_deref().unwrap().contains("resolving merge conflicts"));
    until(&mut d, |d| d.b.items["a"].status.is_terminal()).await;
    let a = &d.b.items["a"];
    assert_eq!((a.status, a.attempts.len(), a.resolutions.len()), (ItemStatus::Succeeded, 1, 1));
    let r = &a.resolutions[0];
    assert_eq!((r.n, r.status), (1, AttemptStatus::Succeeded));
    let run = fx.engine.get_run(r.run_id.as_deref().unwrap()).unwrap();
    assert_eq!((run.origin, run.label.as_deref()), (Some(crate::model::RunOrigin::Backlog), Some("main/a")));
    // Both sides landed in main; the worktree is gone.
    let ws = fx.root.join("ws");
    assert_eq!(std::fs::read_to_string(ws.join("base.txt")).unwrap().replace("\r\n", "\n"), "hi\nmain\n");
    assert!(worktree_ids(&fx).is_empty());
    // The role worked in the worktree, told what to do.
    let seen = fake.seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 1);
    assert!(seen[0].0.ends_with("main-a"), "{:?}", seen[0].0);
    assert!(seen[0].1.contains("git rebase main") && seen[0].1.contains("#a") && seen[0].1.contains("both sides"), "{}", seen[0].1);
    // The ledger and the budget know about it; nobody was asked.
    assert!(d.b.ledger.iter().any(|l| l.item == "a" && l.status.is_none() && l.summary.contains("resolved automatically")), "{:?}", d.b.ledger);
    assert!(d.b.ledger.iter().any(|l| l.item == "a" && l.status == Some(ItemStatus::Succeeded)));
    assert!((r.cost_usd - 0.25).abs() < 1e-9 && (d.b.spent() - 0.25).abs() < 1e-9, "{} {}", r.cost_usd, d.b.spent());
    assert!(fx.engine.questions().open_all().is_empty());
    let log = fx.mgr.shared.store.read_log("demo", "main", 100);
    assert!(log.iter().any(|l| l.op == "item.resolving") && log.iter().any(|l| l.op == "item.resolved"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_conflict_that_stays_asks_after_one_automatic_attempt() {
    for (tag, how) in [("resolve-shrug", Resolver::Shrug), ("resolve-fail", Resolver::Fail)] {
        let fx = fixture_in(tag, true);
        let (mut d, fake) = conflicting(&fx, how);
        until(&mut d, |d| d.b.items["a"].status == ItemStatus::MergeConflict).await;
        let a = &d.b.items["a"];
        assert_eq!(a.resolutions.len(), 1, "one automatic attempt per merge");
        let expect = if how == Resolver::Shrug { AttemptStatus::Succeeded } else { AttemptStatus::Failed };
        assert_eq!(a.resolutions[0].status, expect);
        assert!(a.question.is_some());
        let q = open_question(&fx);
        assert_eq!(q.options, ["retry merge", "leave for manual", "skip"]);
        assert!(d.b.ledger.iter().any(|l| l.item == "a" && l.status.is_none()), "{:?}", d.b.ledger);
        assert_eq!(fake.seen.lock().unwrap().len(), 1);
        assert!(worktree_ids(&fx).contains(&"coder/main-a".to_string()), "the worktree is kept");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn without_auto_resolve_a_conflict_asks_at_once() {
    let fx = fixture_in("resolve-off", true);
    let (mut d, fake) = conflicting(&fx, Resolver::Resolve);
    d.mutate(Op::Update(BacklogPatch { settings: Some(serde_json::json!({"auto_resolve_conflicts": false})), ..Default::default() }), None, "u").unwrap();
    until(&mut d, |d| d.b.items["a"].status == ItemStatus::MergeConflict).await;
    assert!(d.b.items["a"].resolutions.is_empty());
    assert!(fake.seen.lock().unwrap().is_empty());
    assert!(d.b.items["a"].question.is_some());
}

#[tokio::test(flavor = "multi_thread")]
async fn cancelling_or_stopping_ends_the_automatic_resolution() {
    assert!(BacklogSettings::default().auto_resolve_conflicts, "on by default");
    // Cancel: the run is cancelled and so is the item.
    let fx = fixture_in("resolve-cancel", true);
    let (mut d, _fake) = conflicting(&fx, Resolver::Hang);
    until(&mut d, |d| d.b.items["a"].running_resolution().is_some()).await;
    let run = d.b.items["a"].resolutions[0].run_id.clone().unwrap();
    d.mutate(Op::Cancel("a".into()), None, "u").unwrap();
    let a = &d.b.items["a"];
    assert_eq!((a.status, a.resolutions[0].status), (ItemStatus::Cancelled, AttemptStatus::Cancelled));
    assert!(d.b.ledger.iter().any(|l| l.item == "a" && l.status == Some(ItemStatus::Cancelled)));
    for _ in 0..900 {
        if fx.engine.run_status(&run).is_some_and(|s| s.is_terminal()) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(fx.engine.run_status(&run), Some(crate::model::RunStatus::Cancelled));
    // Stop: the merge waits for the user.
    let fx = fixture_in("resolve-stop", true);
    let (mut d, _fake) = conflicting(&fx, Resolver::Hang);
    until(&mut d, |d| d.b.items["a"].running_resolution().is_some()).await;
    d.mutate(Op::Stop, None, "u").unwrap();
    let a = &d.b.items["a"];
    assert_eq!((a.status, a.resolutions[0].status), (ItemStatus::MergeConflict, AttemptStatus::Cancelled));
    assert!(a.question.is_some());
}

// -- usage holds (docs/design/usage-limits.md section 6.6) ----------------------------------

async fn all_succeed(fx: &Fx, backlog: &str, within: Duration) -> bool {
    let end = std::time::Instant::now() + within;
    while std::time::Instant::now() < end {
        if fx.mgr.get("demo", backlog).unwrap().items.values().all(|i| i.status == ItemStatus::Succeeded) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    false
}

fn all_queued(fx: &Fx, backlog: &str) -> bool {
    fx.mgr.get("demo", backlog).unwrap().items.values().all(|i| i.status == ItemStatus::Queued)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_usage_hold_keeps_items_queued_and_resume_now_starts_them_at_once() {
    let fx = fixture("hold-resume");
    fx.engine.usage_hold().hold_until(chrono::Utc::now() + chrono::Duration::hours(1), None, "me").unwrap();
    fx.mgr.create("demo", None, "Main", None, None, "me").unwrap();
    fx.mgr.add_items("demo", "main", vec![pipeline_item("a", "ok", &[]), pipeline_item("b", "ok", &[])], None, "me").await.unwrap();
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(all_queued(&fx, "main"), "nothing starts during the hold");
    assert_eq!(fx.mgr.get("demo", "main").unwrap().state, BacklogState::Active, "the backlog is not paused");
    fx.engine.usage_hold().resume_now("me");
    // Long before the 60 s reconcile tick.
    assert!(all_succeed(&fx, "main", Duration::from_secs(60)).await);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hold_that_lapses_with_nobody_waiting_wakes_the_backlog() {
    let fx = fixture("hold-lapse");
    let until = chrono::Utc::now() + chrono::Duration::milliseconds(2000);
    fx.engine.usage_hold().hold_until(until, None, "me").unwrap();
    fx.mgr.create("demo", None, "Main", None, None, "me").unwrap();
    fx.mgr.add_items("demo", "main", vec![pipeline_item("a", "ok", &[])], None, "me").await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    // Read the state before the clock: on a loaded machine the setup can outlast the hold, and then the
    // item has rightly started already, so "still queued" is only checked while the hold was in force.
    let queued = all_queued(&fx, "main");
    if chrono::Utc::now() < until {
        assert!(queued, "nothing starts during the hold");
    }
    assert!(all_succeed(&fx, "main", Duration::from_secs(60)).await, "the driver woke at `until`");
    // And whatever the load: the item's first attempt started only once the hold had lapsed.
    let item = fx.mgr.get("demo", "main").unwrap().items["a"].clone();
    assert!(item.attempts[0].started_at >= until, "started at {} during the hold (until {until})", item.attempts[0].started_at);
}
