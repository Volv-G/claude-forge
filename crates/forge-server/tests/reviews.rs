//! The human review routes (docs/design/human-review.md section 9.1) against a real review: a run
//! of a project pipeline whose task changes a git workspace and whose review step then waits.

mod common;

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use common::*;
use forge_server::auth::Role;
use forge_server::ServerOptions;
use serde_json::{json, Value};
use std::path::Path;
use std::time::Duration;
use tower::ServiceExt;

const REVIEWED: &str = r#"
name: reviewed
nodes:
  change:
    task:
      shell: bash
      script: 'printf "changed\n" > readme.txt; printf "new\nfile\n" > new.txt; printf "\000\001" > bin.dat'
  human:
    human_review: { title: "Check the change" }
    inputs: { policy: { value: always }, after: change.exit_code }
output_values: { decision: human.decision }
"#;

/// `vscode://` links in review questions name the extension by its `package.json`.
#[test]
fn the_vscode_link_names_the_extension() {
    let text = std::fs::read_to_string(repo().join("extensions").join("vscode").join("package.json")).unwrap();
    let pkg: Value = serde_json::from_str(&text).unwrap();
    let id = format!("{}.{}", pkg["publisher"].as_str().unwrap(), pkg["name"].as_str().unwrap());
    assert_eq!(id, forge_engine::engine::VSCODE_EXTENSION_ID);
}

fn git(dir: &Path, args: &[&str]) {
    let o = std::process::Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
    assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
}

/// A request answered as text (status, body).
async fn get_text(c: &Ctx, path: &str, auth: &str) -> (StatusCode, String) {
    let req = Request::builder().method("GET").uri(path).header(header::AUTHORIZATION, auth).body(Body::empty()).unwrap();
    let res = c.app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let bytes = axum::body::to_bytes(res.into_body(), 1 << 22).await.unwrap();
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

#[tokio::test(flavor = "multi_thread")]
async fn review_routes_read_comment_and_decide() {
    let c = setup("reviews", &[("alice", Role::Admin), ("opie", Role::Operator)], ServerOptions::default());
    let ws = c.data.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    git(&ws, &["init", "-q", "-b", "main"]);
    git(&ws, &["config", "user.email", "t@example.com"]);
    git(&ws, &["config", "user.name", "T"]);
    git(&ws, &["config", "core.autocrlf", "false"]);
    std::fs::write(ws.join("readme.txt"), "hello\n").unwrap();
    std::fs::write(ws.join("bin.dat"), b"\x00\x09").unwrap();
    git(&ws, &["add", "-A"]);
    git(&ws, &["commit", "-q", "-m", "base"]);
    c.engine.projects().create("Demo", None, &ws, None).unwrap();
    c.engine.projects().save_pipeline("demo", "reviewed", REVIEWED).unwrap();
    let run = c.engine.start_run(forge_engine::StartRunRequest { pipeline: Some("reviewed".into()), project: Some("demo".into()), ..Default::default() }).unwrap();
    let alice = basic("alice", "alice-password");
    let opie = basic("opie", "opie-password");
    let call_as = |method: &'static str, path: String, auth: String, body: Option<Value>| {
        let app = c.app.clone();
        async move {
            let headers = [("authorization", auth.as_str())];
            call(&app, method, &path, &headers, body).await
        }
    };

    // The review opens.
    let mut rid = String::new();
    for _ in 0..600 {
        let r = call_as("GET", "/api/reviews?status=open".into(), alice.clone(), None).await;
        if let Some(id) = r.body["reviews"].as_array().and_then(|l| l.first()).filter(|r| r["question"].is_string()).and_then(|r| r["id"].as_str()) {
            rid = id.to_string();
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(!rid.is_empty(), "no review opened");
    // Reviews need the prime role.
    assert_eq!(call_as("GET", "/api/reviews?status=open".into(), opie.clone(), None).await.status, StatusCode::FORBIDDEN);
    assert_eq!(call_as("GET", "/api/reviews?status=bogus".into(), alice.clone(), None).await.status, StatusCode::BAD_REQUEST);

    let base = format!("/api/projects/demo/reviews/{rid}");
    let detail = call_as("GET", base.clone(), alice.clone(), None).await;
    assert_eq!(detail.status, StatusCode::OK, "{:?}", detail.body);
    let d = &detail.body;
    assert_eq!(d["forge_instance"], json!(c.engine.instance_id()));
    assert_eq!(d["options"], json!(["Approve", "Request changes"]));
    assert_eq!(d["rounds"].as_array().unwrap().len(), 1);
    let files: Vec<(String, String, bool)> =
        d["files"].as_array().unwrap().iter().map(|f| (f["path"].as_str().unwrap().to_string(), f["status"].as_str().unwrap().to_string(), f["binary"].as_bool().unwrap())).collect();
    assert_eq!(files, [("bin.dat".into(), "M".into(), true), ("new.txt".into(), "A".into(), false), ("readme.txt".into(), "M".into(), false)]);
    assert!(Path::new(d["local_path"].as_str().unwrap()).join("readme.txt").is_file());

    // Contents: both sides, binaries refused, only changed files.
    assert_eq!(get_text(&c, &format!("{base}/file?path=readme.txt&side=base"), &alice).await, (StatusCode::OK, "hello\n".to_string()));
    assert_eq!(get_text(&c, &format!("{base}/file?path=readme.txt"), &alice).await, (StatusCode::OK, "changed\n".to_string()));
    assert_eq!(get_text(&c, &format!("{base}/file?path=new.txt&side=base"), &alice).await, (StatusCode::OK, String::new()));
    assert_eq!(get_text(&c, &format!("{base}/file?path=bin.dat"), &alice).await.0, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert_eq!(get_text(&c, &format!("{base}/file?path=.git/config"), &alice).await.0, StatusCode::NOT_FOUND);
    assert_eq!(get_text(&c, &format!("{base}/file?path=readme.txt&side=middle"), &alice).await.0, StatusCode::BAD_REQUEST);
    let (st, patch) = get_text(&c, &format!("{base}/diff"), &alice).await;
    assert_eq!(st, StatusCode::OK);
    assert!(patch.contains("+changed") && patch.contains("+++ b/new.txt"), "{patch}");
    assert_eq!(get_text(&c, &format!("{base}/document"), &alice).await.0, StatusCode::NOT_FOUND, "a change has no document");

    // Comments: on changed files only; the author edits and deletes them.
    let r = call_as("POST", format!("{base}/comments"), alice.clone(), Some(json!({"path": "readme.txt", "line": 1, "body": "why?"}))).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    let cid = r.body["comment"]["id"].as_str().unwrap().to_string();
    assert_eq!(call_as("POST", format!("{base}/comments"), alice.clone(), Some(json!({"path": "src/other.rs", "line": 1, "body": "x"}))).await.status, StatusCode::BAD_REQUEST);
    assert_eq!(call_as("PATCH", format!("{base}/comments/{cid}"), alice.clone(), Some(json!({"body": "why this?"}))).await.body["comment"]["body"], "why this?");
    let extra = call_as("POST", format!("{base}/comments"), alice.clone(), Some(json!({"path": "new.txt", "line": 2, "body": "drop"}))).await;
    let extra_id = extra.body["comment"]["id"].as_str().unwrap().to_string();
    assert_eq!(call_as("DELETE", format!("{base}/comments/{extra_id}"), alice.clone(), None).await.status, StatusCode::OK);

    // Decisions that aren't offered are refused with a code.
    let r = call_as("POST", format!("{base}/decision"), alice.clone(), Some(json!({"decision": "give_up"}))).await;
    assert_eq!((r.status, r.body["code"].clone()), (StatusCode::CONFLICT, json!("not_offered")));
    let r = call_as("POST", format!("{base}/decision"), alice.clone(), Some(json!({"decision": "approve_forward"}))).await;
    assert_eq!((r.status, r.body["code"].clone()), (StatusCode::CONFLICT, json!("not_offered")));
    assert_eq!(call_as("POST", format!("{base}/decision"), alice.clone(), Some(json!({"decision": "approve", "via": "fax"}))).await.status, StatusCode::BAD_REQUEST);
    let r = call_as("POST", format!("{base}/decision"), alice.clone(), Some(json!({"decision": "approve", "message": "ok", "via": "vscode"}))).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!((r.body["review"]["status"].clone(), r.body["review"]["decided_via"].clone()), (json!("approved"), json!("vscode")));
    let r = call_as("POST", format!("{base}/decision"), alice.clone(), Some(json!({"decision": "approve"}))).await;
    assert_eq!((r.status, r.body["code"].clone()), (StatusCode::CONFLICT, json!("not_open")));
    assert_eq!(call_as("POST", format!("{base}/comments"), alice.clone(), Some(json!({"path": "readme.txt", "line": 1, "body": "late"}))).await.status, StatusCode::CONFLICT);
    for _ in 0..600 {
        if c.engine.get_run(&run.id).unwrap().status.is_terminal() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(c.engine.get_run(&run.id).unwrap().outputs["decision"], json!("approved"));

    // The run view's policy, and setting the run family's policy.
    let r = call_as("GET", format!("/api/runs/{}", run.id), alice.clone(), None).await;
    assert_eq!((r.body["has_review_step"].clone(), r.body["review_policy"]["policy"].clone()), (json!(true), json!("never")));
    let r = call_as("PUT", format!("/api/runs/{}/review-policy", run.id), opie.clone(), Some(json!({"policy": "until_waived"}))).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(r.body["review_policy"], json!({"policy": "until_waived", "source": {"kind": "run"}}));
    assert_eq!(call_as("PUT", format!("/api/runs/{}/review-policy", run.id), opie.clone(), Some(json!({"policy": "sometimes"}))).await.status, StatusCode::BAD_REQUEST);
    let r = call_as("PUT", format!("/api/runs/{}/review-policy", run.id), opie, Some(json!({"policy": null}))).await;
    assert_eq!(r.body["review_policy"]["source"], json!({"kind": "default"}));
    let _ = std::fs::remove_dir_all(&c.data);
}
