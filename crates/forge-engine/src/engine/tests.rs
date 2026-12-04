//! Tests of the engine facade and of driving runs.

use super::*;
use std::time::Duration;

#[test]
fn node_system_prompt_is_appended_to_the_template_role() {
    use crate::projects::{Project, Worker};
    let p: Project = serde_json::from_value(json!({"id": "demo", "name": "demo", "workspace": "/w", "created_at": "2026-01-01T00:00:00Z"})).unwrap();
    // A worker created lazily from the `coder` type has an empty own role.
    let w = Worker::blank("coder");
    let mut w = w;
    w.worker_type = Some("coder".into());
    let role = crate::worker_types::resolve(&w, &p).role;
    let composed = worker_system_prompt(&role, Some("node text".into()));
    assert!(composed.starts_with("You are a coder") && composed.ends_with("\n\nnode text"), "{composed}");
    assert_eq!(worker_system_prompt("same", Some(" same ".into())), "same");
    assert_eq!(worker_system_prompt("r", None), "r");
}

#[tokio::test]
async fn a_lost_task_is_reported_not_forgotten() {
    let mut set: JoinSet<(String, Outcome)> = JoinSet::new();
    let h = set.spawn(async {
        tokio::time::sleep(Duration::from_secs(30)).await;
        ("n".to_string(), Outcome::ok(Value::Null))
    });
    let id = h.id();
    set.abort_all();
    let err = set.join_next_with_id().await.unwrap().unwrap_err();
    assert_eq!(err.id(), id);
    assert!(lost_activation(&err).contains("aborted"), "{}", lost_activation(&err));
}
