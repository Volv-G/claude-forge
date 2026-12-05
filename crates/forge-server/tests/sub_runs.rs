//! Sub-runs over REST: `GET /api/runs` hides them unless `top_level=false`, and
//! `GET /api/runs/{id}` lists a run's direct sub-runs as `children`.

mod common;

use axum::http::StatusCode;
use common::*;
use forge_server::ServerOptions;
use serde_json::{json, Value};

/// `top_level` defaults to true; `children` holds the direct sub-runs, and a child carries its `parent`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rest_runs_show_sub_runs() {
    let c = setup("rest-subruns", &[], ServerOptions::default());
    let ws = c.data.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    c.engine.projects().create("Demo", None, &ws, None).unwrap();
    let (parent, child) = finished_parent_with_sub_run(&c).await;

    let ids = |v: &Value| v.as_array().unwrap().iter().map(|r| r["id"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    let r = call(&c.app, "GET", "/api/runs", &[], None).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(ids(&r.body), [parent.clone()]);
    let r = call(&c.app, "GET", "/api/runs?project=demo&top_level=true", &[], None).await;
    assert_eq!(ids(&r.body), [parent.clone()]);
    let r = call(&c.app, "GET", "/api/runs?top_level=false", &[], None).await;
    let mut all = ids(&r.body);
    all.sort();
    let mut want = vec![parent.clone(), child.clone()];
    want.sort();
    assert_eq!(all, want);
    let r = call(&c.app, "GET", "/api/runs?top_level=maybe", &[], None).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);

    let r = call(&c.app, "GET", &format!("/api/runs/{parent}"), &[], None).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(ids(&r.body["children"]), [child.clone()]);
    assert_eq!(r.body["children"][0]["parent"]["run_id"], json!(parent));
    let r = call(&c.app, "GET", &format!("/api/runs/{child}"), &[], None).await;
    assert_eq!(r.body["children"], json!([]));
    assert_eq!(r.body["parent"]["exec_id"], json!("sub#1"));
    let _ = std::fs::remove_dir_all(&c.data);
}
