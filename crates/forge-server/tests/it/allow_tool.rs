//! `POST /api/projects/{id}/roles/{name}/allow-tool`: the fix for a denied tool call (docs/turns.md, "Denied tool calls").

use crate::common::*;
use axum::http::StatusCode;
use forge_engine::projects::WorkerDefaults;
use forge_server::auth::Role;
use forge_server::ServerOptions;
use serde_json::json;

#[tokio::test(flavor = "multi_thread")]
async fn allow_tool_permissions_validation_and_merge() {
    let c = setup(
        "allow-tool",
        &[("op", Role::Operator), ("view", Role::Viewer)],
        ServerOptions {
            require_auth: true,
            ..Default::default()
        },
    );
    let ws = c.data.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let id = c
        .engine
        .projects()
        .create("Demo", None, &ws, None)
        .unwrap()
        .id;
    c.engine
        .projects()
        .define_worker(
            &id,
            WorkerDefaults {
                role: "r".into(),
                allowed_tools: vec!["Read".into()],
                ..Default::default()
            },
            "scout",
        )
        .unwrap();
    let (op, view) = (basic("op", "op-password"), basic("view", "view-password"));
    let path = format!("/api/projects/{id}/roles/scout/allow-tool");
    let post = |auth: &str, p: &str, body: serde_json::Value| {
        let (app, auth, p) = (c.app.clone(), auth.to_string(), p.to_string());
        async move {
            call(
                &app,
                "POST",
                &p,
                &[("authorization", auth.as_str())],
                Some(body),
            )
            .await
        }
    };

    // Viewers may not; anonymous is refused.
    assert_eq!(
        post(&view, &path, json!({"rule": "Write"})).await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        call(&c.app, "POST", &path, &[], Some(json!({"rule": "Write"})))
            .await
            .status,
        StatusCode::UNAUTHORIZED
    );

    // An operator adds a rule; merged and deduplicated.
    let r = post(&op, &path, json!({"rule": "Bash(mkdir:*)"})).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(
        (r.body["changed"].clone(), r.body["allowed_tools"].clone()),
        (json!(true), json!(["Read", "Bash(mkdir:*)"]))
    );
    let r = post(&op, &path, json!({"rule": "Bash(mkdir:*)"})).await;
    assert_eq!(
        (r.status, r.body["changed"].clone()),
        (StatusCode::OK, json!(false))
    );
    assert_eq!(
        c.engine.projects().get(&id).unwrap().workers["scout"].allowed_tools,
        ["Read", "Bash(mkdir:*)"]
    );

    // Broad rules are refused and change nothing.
    for bad in ["Bash", "Bash(*)", "bypassPermissions", ""] {
        let r = post(&op, &path, json!({"rule": bad})).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad}: {:?}", r.body);
    }
    assert_eq!(
        c.engine.projects().get(&id).unwrap().workers["scout"]
            .allowed_tools
            .len(),
        2
    );

    // Unknown role, project and run.
    assert_eq!(
        post(
            &op,
            &format!("/api/projects/{id}/roles/nope/allow-tool"),
            json!({"rule": "Write"})
        )
        .await
        .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        post(
            &op,
            "/api/projects/nope/roles/scout/allow-tool",
            json!({"rule": "Write"})
        )
        .await
        .status,
        StatusCode::NOT_FOUND
    );
    let r = post(
        &op,
        &path,
        json!({"rule": "Write", "retry_run": "no-such-run"}),
    )
    .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{:?}", r.body);
    // The failed retry changed nothing.
    assert_eq!(
        c.engine.projects().get(&id).unwrap().workers["scout"]
            .allowed_tools
            .len(),
        2
    );
    let _ = std::fs::remove_dir_all(&c.data);
}
