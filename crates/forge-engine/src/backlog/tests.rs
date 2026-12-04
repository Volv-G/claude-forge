//! Driver tests with task-node pipelines (no agents). They drive a [`Driver`] step by step so
//! that lost events, planning failures and duplicates can be simulated exactly.

use super::driver::Driver;
use super::*;
use crate::{Engine, EngineConfig};
use std::path::{Path, PathBuf};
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
    ("bad", "name: bad\nnodes:\n  t:\n    task: {shell: bash, script: 'exit 3'}\n"),
    ("exhausted", "name: exhausted\nnodes:\n  t:\n    task: {shell: bash, script: 'printf false > \"$FORGE_OUTPUT_DONE\"'}\n    outputs: [{name: done, type: boolean}]\noutput_values: {done: t.done}\n"),
];

fn fixture(tag: &str) -> Fx {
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
    engine.projects().create("Demo", None, &ws, None).unwrap();
    let mgr = BacklogManager::new(engine.clone());
    Fx { engine, mgr, root }
}

fn pipeline_item(id: &str, pipeline: &str, deps: &[&str]) -> ItemInput {
    ItemInput { id: Some(id.into()), title: id.into(), pipeline: Some(pipeline.into()), deps: deps.iter().map(|d| Dep::wait(d)).collect(), ..Default::default() }
}

fn driver(fx: &Fx, id: &str, items: Vec<ItemInput>) -> Driver {
    let mut d = Driver::new(fx.mgr.shared.clone(), Backlog::new("demo", id, id, "test"));
    d.b.settings.max_concurrency = 4;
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
    (worker.pipeline, worker.worker, worker.prompt) = (None, Some("nobody".into()), Some("hi".into()));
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
    assert!(err(&mut d, vec![ItemInput { title: "t".into(), worker: Some("coder".into()), ..Default::default() }]).contains("prompt"));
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
