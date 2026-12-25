//! Route policy: the HTTP status of every `/api` route per role.
//!
//! This documents the CURRENT behaviour, inconsistencies included; it is a
//! safety net for restructuring `lib.rs`, not a statement of what is right.
//! Requests carry placeholder ids and an empty JSON object as body, so most
//! rows that pass the role check end in 404 or 4xx validation errors: the
//! point is which layer answers (401 / 403 from the guard, or the handler).



use axum::body::Body;
use axum::http::{header, Request};
use crate::common::*;
use forge_server::auth::Role;
use forge_server::ServerOptions;
use std::time::Duration;
use tower::ServiceExt;

/// (method, path, status for [anonymous, viewer, operator, admin]).
type Row = (&'static str, &'static str, [u16; 4]);

const ROUTES: &[Row] = &[
    ("GET", "/health", [200, 200, 200, 200]),
    ("GET", "/auth/me", [200, 200, 200, 200]),
    ("POST", "/auth/login", [422, 422, 422, 422]),
    ("POST", "/auth/logout", [200, 200, 200, 200]),
    ("POST", "/auth/password", [401, 422, 422, 422]),
    ("GET", "/auth/tokens", [401, 200, 200, 200]),
    ("POST", "/auth/tokens", [401, 422, 422, 422]),
    ("DELETE", "/auth/tokens/{id}", [401, 404, 404, 404]),
    ("GET", "/users", [401, 403, 403, 200]),
    ("POST", "/users", [401, 403, 403, 422]),
    ("PATCH", "/users/{name}", [401, 403, 403, 400]),
    ("DELETE", "/users/{name}", [401, 403, 403, 400]),
    ("GET", "/pipelines", [401, 200, 200, 200]),
    ("GET", "/pipelines/{name}", [401, 404, 404, 404]),
    ("POST", "/validate", [401, 403, 422, 422]),
    ("GET", "/library", [401, 200, 200, 200]),
    ("GET", "/library/shared/{name}", [401, 404, 404, 404]),
    ("POST", "/library/shared/{name}", [401, 403, 403, 422]),
    ("DELETE", "/library/shared/{name}", [401, 403, 403, 404]),
    ("GET", "/library/shared/{name}/{v}", [401, 404, 404, 404]),
    ("DELETE", "/library/shared/{name}/{v}", [401, 403, 403, 404]),
    ("GET", "/runs", [401, 200, 200, 200]),
    ("GET", "/runs?top_level=false", [401, 200, 200, 200]),
    ("GET", "/runs?top_level=maybe", [401, 400, 400, 400]),
    ("POST", "/runs", [401, 403, 400, 400]),
    ("GET", "/runs/{id}", [401, 404, 404, 404]),
    ("GET", "/runs/{id}/events", [401, 404, 404, 404]),
    ("POST", "/runs/{id}/cancel", [401, 403, 404, 404]),
    ("POST", "/runs/{id}/pause", [401, 403, 404, 404]),
    ("POST", "/runs/{id}/resume", [401, 403, 404, 404]),
    ("POST", "/runs/{id}/executions/cancel", [401, 403, 422, 422]),
    ("POST", "/runs/{id}/executions/message", [401, 403, 422, 422]),
    ("GET", "/runs/{id}/logs", [401, 400, 400, 400]),
    ("GET", "/runs/{id}/questions", [401, 403, 403, 404]),
    ("POST", "/runs/{id}/questions/{qid}/answer", [401, 403, 404, 404]),
    ("POST", "/runs/{id}/questions/{qid}/dismiss", [401, 403, 404, 404]),
    ("GET", "/activity", [401, 200, 200, 200]),
    ("GET", "/sessions", [401, 403, 403, 200]),
    ("GET", "/projects", [401, 200, 200, 200]),
    ("POST", "/projects", [401, 403, 422, 422]),
    ("GET", "/projects/{id}", [401, 404, 404, 404]),
    ("PATCH", "/projects/{id}", [401, 403, 403, 404]),
    ("DELETE", "/projects/{id}", [401, 403, 403, 404]),
    ("PUT", "/projects/{id}/workspace", [401, 403, 403, 404]),
    ("GET", "/projects/{id}/toolchain", [401, 404, 404, 404]),
    ("GET", "/projects/{id}/pipelines/{name}", [401, 404, 404, 404]),
    ("PUT", "/projects/{id}/pipelines/{name}", [401, 403, 403, 422]),
    ("DELETE", "/projects/{id}/pipelines/{name}", [401, 403, 403, 404]),
    ("GET", "/worker-types", [401, 200, 200, 200]),
    ("GET", "/models", [401, 200, 200, 200]),
    ("POST", "/projects/{id}/roles", [401, 403, 422, 422]),
    ("PATCH", "/projects/{id}/roles/{name}", [401, 403, 403, 404]),
    ("DELETE", "/projects/{id}/roles/{name}", [401, 403, 403, 409]),
    ("POST", "/projects/{id}/roles/{name}/reset", [401, 403, 403, 404]),
    ("POST", "/projects/{id}/roles/{name}/allow-tool", [401, 403, 422, 422]),
    ("GET", "/projects/{id}/roles/{name}/activity", [401, 404, 404, 404]),
    ("POST", "/projects/{id}/workers", [401, 403, 422, 422]),
    ("PATCH", "/projects/{id}/workers/{name}", [401, 403, 403, 404]),
    ("DELETE", "/projects/{id}/workers/{name}", [401, 403, 403, 409]),
    ("POST", "/projects/{id}/workers/{name}/reset", [401, 403, 403, 404]),
    ("POST", "/projects/{id}/workers/{name}/allow-tool", [401, 403, 422, 422]),
    ("GET", "/projects/{id}/workers/{name}/activity", [401, 404, 404, 404]),
    ("GET", "/projects/{id}/prime/activity", [401, 404, 404, 404]),
    ("GET", "/projects/{id}/worktrees", [401, 404, 404, 404]),
    ("POST", "/projects/{id}/worktrees", [401, 403, 422, 422]),
    ("DELETE", "/projects/{id}/worktrees/{worker}/{name}", [401, 403, 403, 404]),
    ("POST", "/projects/{id}/worktrees/{worker}/{name}/merge", [401, 403, 403, 404]),
    ("GET", "/projects/{id}/chat", [401, 404, 404, 404]),
    ("POST", "/projects/{id}/chat", [401, 403, 403, 404]),
    ("GET", "/projects/{id}/chat/events", [401, 404, 404, 404]),
    ("POST", "/projects/{id}/pause", [401, 403, 403, 404]),
    ("POST", "/projects/{id}/resume", [401, 403, 403, 404]),
    ("GET", "/overseer", [401, 403, 403, 200]),
    ("PATCH", "/overseer", [401, 403, 403, 400]),
    ("GET", "/overseer/events", [401, 403, 403, 200]),
    ("POST", "/overseer/chat", [401, 403, 403, 409]),
    ("POST", "/overseer/chat/stop", [401, 403, 403, 200]),
    ("POST", "/overseer/chat/reset", [401, 403, 403, 200]),
    ("POST", "/overseer/chat/compact", [401, 403, 403, 409]),
    ("POST", "/overseer/chat/images", [401, 403, 403, 400]),
    ("GET", "/overseer/chat/images/{file}", [401, 403, 403, 404]),
    ("GET", "/overseer/attachments", [401, 403, 403, 200]),
    ("POST", "/overseer/attachments", [401, 403, 403, 400]),
    ("GET", "/overseer/attachments/{att}", [401, 403, 403, 404]),
    ("DELETE", "/overseer/attachments/{att}", [401, 403, 403, 404]),
    ("POST", "/overseer/questions/{qid}/answer", [401, 403, 403, 404]),
    ("POST", "/overseer/questions/{qid}/dismiss", [401, 403, 403, 404]),
    ("GET", "/projects/{id}/events", [401, 404, 404, 404]),
    ("GET", "/projects/{id}/pages", [401, 404, 404, 404]),
    ("POST", "/projects/{id}/pages", [401, 403, 422, 422]),
    ("GET", "/projects/{id}/pages/{page}", [401, 404, 404, 404]),
    ("PATCH", "/projects/{id}/pages/{page}", [401, 403, 422, 422]),
    ("DELETE", "/projects/{id}/pages/{page}", [401, 403, 404, 404]),
    ("PUT", "/projects/{id}/pages/{page}/source", [401, 403, 422, 422]),
    ("GET", "/projects/{id}/pages/{page}/versions/{v}", [401, 404, 404, 404]),
    ("POST", "/projects/{id}/pages/{page}/rollback", [401, 403, 422, 422]),
    ("POST", "/projects/{id}/pages/{page}/share/regenerate", [401, 403, 404, 404]),
    ("PATCH", "/projects/{id}/pages/{page}/state", [401, 403, 404, 404]),
    ("GET", "/projects/{id}/pages/{page}/events", [401, 404, 404, 404]),
    ("GET", "/projects/{id}/pages/{page}/stream", [401, 404, 404, 404]),
    ("POST", "/projects/{id}/pages/{page}/attachments", [401, 403, 404, 404]),
    ("DELETE", "/projects/{id}/pages/{page}/attachments/{att}", [401, 403, 404, 404]),
    ("GET", "/knowledge/status", [401, 200, 200, 200]),
    ("GET", "/knowledge/global", [401, 200, 200, 200]),
    ("GET", "/knowledge/global/notes/{nid}", [401, 404, 404, 404]),
    ("PATCH", "/knowledge/global/notes/{nid}", [401, 403, 403, 404]),
    ("DELETE", "/knowledge/global/notes/{nid}", [401, 403, 403, 404]),
    ("GET", "/projects/{id}/knowledge", [401, 404, 404, 404]),
    ("GET", "/projects/{id}/knowledge/notes/{nid}", [401, 400, 400, 400]),
    ("PATCH", "/projects/{id}/knowledge/notes/{nid}", [401, 403, 403, 400]),
    ("DELETE", "/projects/{id}/knowledge/notes/{nid}", [401, 403, 403, 400]),
    ("POST", "/projects/{id}/knowledge/notes/{nid}/promote", [401, 403, 403, 400]),
    ("GET", "/projects/{id}/pins", [401, 404, 404, 404]),
    ("POST", "/projects/{id}/pins", [401, 403, 404, 404]),
    ("POST", "/projects/{id}/pins/{pin}/refresh", [401, 403, 404, 404]),
    ("GET", "/projects/{id}/pins/{pin}", [401, 404, 404, 404]),
    ("GET", "/projects/{id}/pins/{pin}/file", [401, 404, 404, 404]),
    ("PATCH", "/projects/{id}/pins/{pin}", [401, 403, 404, 404]),
    ("DELETE", "/projects/{id}/pins/{pin}", [401, 403, 404, 404]),
    ("GET", "/projects/{id}/improvements", [401, 404, 404, 404]),
    ("GET", "/projects/{id}/improvements/{report}", [401, 404, 404, 404]),
    ("POST", "/projects/{id}/improvements/{report}/proposals/{proposal}/{action}", [401, 403, 403, 404]),
    ("GET", "/overseer/improvements", [401, 403, 403, 200]),
    ("GET", "/overseer/improvements/{report}", [401, 403, 403, 404]),
    ("POST", "/overseer/improvements/{report}/proposals/{proposal}/{action}", [401, 403, 403, 404]),
    ("GET", "/overseer/pins", [401, 403, 403, 200]),
    ("POST", "/overseer/pins", [401, 403, 403, 400]),
    ("POST", "/overseer/pins/{pin}/refresh", [401, 403, 403, 404]),
    ("GET", "/overseer/pins/{pin}", [401, 403, 403, 404]),
    ("PATCH", "/overseer/pins/{pin}", [401, 403, 403, 404]),
    ("DELETE", "/overseer/pins/{pin}", [401, 403, 403, 404]),
    ("GET", "/projects/{id}/triggers", [401, 404, 404, 404]),
    ("POST", "/projects/{id}/triggers", [401, 403, 403, 404]),
    ("GET", "/projects/{id}/triggers/{tid}", [401, 404, 404, 404]),
    ("PATCH", "/projects/{id}/triggers/{tid}", [401, 403, 403, 404]),
    ("DELETE", "/projects/{id}/triggers/{tid}", [401, 403, 403, 404]),
    ("POST", "/projects/{id}/triggers/{tid}/fire", [401, 403, 403, 404]),
    ("POST", "/projects/{id}/triggers/{tid}/secret", [401, 403, 403, 404]),
    ("GET", "/projects/{id}/triggers/{tid}/history", [401, 404, 404, 404]),
    ("POST", "/projects/{id}/chat/images", [401, 403, 403, 404]),
    ("GET", "/projects/{id}/attachments", [401, 403, 403, 404]),
    ("POST", "/projects/{id}/attachments", [401, 403, 403, 404]),
    ("GET", "/projects/{id}/attachments/{att}", [401, 403, 403, 404]),
    ("DELETE", "/projects/{id}/attachments/{att}", [401, 403, 403, 404]),
    ("GET", "/projects/{id}/chat/images/{file}", [401, 404, 404, 404]),
    ("POST", "/projects/{id}/chat/stop", [401, 403, 403, 404]),
    ("GET", "/projects/{id}/questions", [401, 403, 403, 404]),
    ("POST", "/projects/{id}/questions/{qid}/answer", [401, 403, 403, 404]),
    ("POST", "/projects/{id}/questions/{qid}/dismiss", [401, 403, 403, 404]),
    ("GET", "/reviews", [401, 403, 403, 200]),
    ("GET", "/projects/{id}/reviews", [401, 403, 403, 404]),
    ("GET", "/projects/{id}/reviews/{rid}", [401, 403, 403, 404]),
    ("GET", "/projects/{id}/reviews/{rid}/file", [401, 400, 400, 400]),
    ("GET", "/projects/{id}/reviews/{rid}/diff", [401, 403, 403, 404]),
    ("GET", "/projects/{id}/reviews/{rid}/document", [401, 403, 403, 404]),
    ("POST", "/projects/{id}/reviews/{rid}/comments", [401, 403, 422, 422]),
    ("PATCH", "/projects/{id}/reviews/{rid}/comments/{cid}", [401, 403, 422, 422]),
    ("DELETE", "/projects/{id}/reviews/{rid}/comments/{cid}", [401, 403, 403, 404]),
    ("POST", "/projects/{id}/reviews/{rid}/decision", [401, 403, 422, 422]),
    ("PUT", "/runs/{id}/review-policy", [401, 403, 404, 404]),
    ("POST", "/projects/{id}/chat/reset", [401, 403, 403, 400]),
    ("POST", "/projects/{id}/chat/compact", [401, 403, 403, 404]),
    ("POST", "/projects/{id}/prime/session", [401, 403, 403, 404]),
    ("GET", "/projects/{id}/backlogs", [401, 404, 404, 404]),
    ("POST", "/projects/{id}/backlogs", [401, 403, 404, 404]),
    ("GET", "/projects/{id}/backlogs/{b}", [401, 404, 404, 404]),
    ("PATCH", "/projects/{id}/backlogs/{b}", [401, 403, 404, 404]),
    ("DELETE", "/projects/{id}/backlogs/{b}", [401, 403, 404, 404]),
    ("POST", "/projects/{id}/backlogs/{b}/items", [401, 403, 404, 404]),
    ("PATCH", "/projects/{id}/backlogs/{b}/items/{item}", [401, 403, 404, 404]),
    ("DELETE", "/projects/{id}/backlogs/{b}/items/{item}", [401, 403, 404, 404]),
    ("POST", "/projects/{id}/backlogs/{b}/items/{item}/{action}", [401, 403, 404, 404]),
    ("POST", "/projects/{id}/backlogs/{b}/reorder", [401, 403, 404, 404]),
    ("GET", "/projects/{id}/backlogs/{b}/events", [401, 404, 404, 404]),
    ("GET", "/projects/{id}/backlogs/{b}/log", [401, 404, 404, 404]),
    ("GET", "/workspaces/resolve", [401, 200, 200, 200]),
    ("GET", "/vscode", [401, 200, 200, 200]),
    ("GET", "/vscode/forge-vscode.vsix", [401, 404, 404, 404]),
    ("GET", "/grants", [401, 403, 200, 200]),
    ("GET", "/grants/audit", [401, 403, 200, 200]),
    ("POST", "/grants/denylist/clear", [401, 403, 403, 200]),
    ("POST", "/grants/{id}/deny", [401, 403, 403, 404]),
    ("POST", "/grants/{id}/revoke", [401, 403, 404, 404]),
    ("POST", "/projects/{id}/grants", [401, 403, 403, 404]),
    ("GET", "/grant-helper", [401, 403, 200, 200]),
    ("GET", "/grant-helper/release", [401, 200, 200, 200]),
    // Pairing needs an admin's browser session (or the open-mode admin): Basic is refused.
    ("POST", "/grant-helper/pairing", [401, 403, 403, 403]),
    ("DELETE", "/grant-helper/pairing", [401, 403, 403, 200]),
    // The pairing-code flow: the helper's calls need no login (an empty body is a bad request); confirming is the
    // admin's browser session (Basic is refused).
    ("POST", "/grant-helper/pair/start", [400, 400, 400, 400]),
    ("POST", "/grant-helper/pair/poll", [400, 400, 400, 400]),
    ("POST", "/grant-helper/pair/confirm", [401, 403, 403, 403]),
    // The helper's endpoints authenticate with the pairing key (MAC), never with users.
    ("GET", "/grant-helper/pending", [401, 401, 401, 401]),
    ("POST", "/grant-helper/report", [401, 401, 401, 401]),
    // Local speech (docs/design/page-speech-local.md): settings and models are admin-only; transcribe needs audio/wav (415 for the {} body).
    ("GET", "/speech", [401, 200, 200, 200]),
    ("POST", "/speech/transcribe", [401, 403, 415, 415]),
    ("GET", "/speech/settings", [401, 403, 403, 200]),
    ("PUT", "/speech/settings", [401, 403, 403, 200]),
    ("POST", "/speech/models/{name}/download", [401, 403, 403, 404]),
    ("DELETE", "/speech/models/{name}", [401, 403, 403, 404]),
    ("GET", "/usage-hold", [401, 200, 200, 200]),
    ("POST", "/usage-hold/resume", [401, 403, 403, 200]),
    ("PUT", "/usage-hold", [401, 403, 403, 422]),
    ("GET", "/projects/{id}/screenshots", [401, 404, 404, 404]),
    ("POST", "/projects/{id}/screenshots", [401, 403, 404, 404]),
    ("GET", "/projects/{id}/screenshots/{shot}", [401, 404, 404, 404]),
    ("GET", "/runs/{id}/screenshots", [401, 404, 404, 404]),
    ("GET", "/runs/{id}/screenshots/{shot}", [401, 404, 404, 404]),
    ("GET", "/overseer/screenshots/{shot}", [401, 403, 403, 404]),
    ("GET", "/projects/{id}/app/instances", [401, 404, 404, 404]),
    ("POST", "/projects/{id}/app/instances", [401, 403, 404, 404]),
    ("GET", "/projects/{id}/app/instances/{iid}", [401, 404, 404, 404]),
    ("GET", "/projects/{id}/app/instances/{iid}/log", [401, 404, 404, 404]),
    ("POST", "/projects/{id}/app/instances/{iid}/stop", [401, 403, 404, 404]),
];

/// Status only: some routes answer with a never-ending SSE stream.
async fn status_of(c: &Ctx, method: &str, path: &str, auth: Option<String>) -> u16 {
    let mut req = Request::builder().method(method).uri(path);
    if let Some(a) = auth {
        req = req.header(header::AUTHORIZATION, a);
    }
    let req = if method == "GET" {
        req.body(Body::empty())
    } else {
        req.header(header::CONTENT_TYPE, "application/json").body(Body::from("{}"))
    }
    .unwrap();
    let res = tokio::time::timeout(Duration::from_secs(20), c.app.clone().oneshot(req))
        .await
        .unwrap_or_else(|_| panic!("{method} {path} did not answer"))
        .unwrap();
    res.status().as_u16()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_api_route_answers_per_role() {
    // /grant-helper/release would ask the GitHub API: answer with the stable-name fallback instead.
    std::env::set_var("FORGE_GRANT_HELPER_OFFLINE", "1");
    let c = setup(
        "routepolicy",
        &[("vera", Role::Viewer), ("opie", Role::Operator), ("alice", Role::Admin)],
        ServerOptions::default(),
    );
    let auths: [Option<String>; 4] = [
        None,
        Some(basic("vera", "vera-password")),
        Some(basic("opie", "opie-password")),
        Some(basic("alice", "alice-password")),
    ];
    let mut mismatches = Vec::new();
    for (method, path, expected) in ROUTES {
        let mut actual = [0u16; 4];
        for (i, auth) in auths.iter().enumerate() {
            actual[i] = status_of(&c, method, &format!("/api{}", fill(path)), auth.clone()).await;
        }
        if actual != *expected {
            mismatches.push(format!("    (\"{method}\", \"{path}\", {actual:?}),  // expected {expected:?}"));
        }
    }
    let _ = std::fs::remove_dir_all(&c.data);
    assert!(mismatches.is_empty(), "route policy changed:\n{}", mismatches.join("\n"));
}

/// Every `/api` route (the `.route(` paths of `lib.rs` and of the `routes()` of each
/// `*_api.rs`) is in the table, so a new route needs a row.
#[test]
fn table_covers_every_api_route() {
    let src_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let lib = std::fs::read_to_string(src_dir.join("lib.rs")).unwrap();
    let mut sources = vec![lib.split("let api = Router::new()").nth(1).unwrap().split(".layer(").next().unwrap().to_string()];
    for entry in std::fs::read_dir(&src_dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "rs") {
            let text = std::fs::read_to_string(&path).unwrap();
            if let Some(body) = text.split("pub(crate) fn routes() -> Router<AppState> {").nth(1) {
                sources.push(body.split("\n}\n").next().unwrap().to_string());
            }
        }
    }
    let mut paths = Vec::new();
    for api in &sources {
        let mut rest = api.as_str();
        while let Some(i) = rest.find(".route(") {
            rest = &rest[i + ".route(".len()..];
            let q = rest.find('"').unwrap();
            let end = rest[q + 1..].find('"').unwrap();
            let path = rest[q + 1..q + 1 + end].to_string();
            // The public page (`/p/...`) and webhook (`/hooks/...`) routes live outside `/api` and have their own tests.
            if !path.starts_with("/p/") && !path.starts_with("/hooks/") {
                paths.push(path);
            }
        }
    }
    assert_eq!(paths.len(), 163, "number of /api routes changed: update route_policy.rs");
    for p in &paths {
        assert!(ROUTES.iter().any(|(_, rp, _)| rp == p), "route {p} has no row in ROUTES");
    }
}

/// Fill the `{placeholders}` of a route template: ids that exist nowhere.
fn fill(template: &str) -> String {
    let mut out = String::new();
    let mut rest = template;
    while let Some(i) = rest.find('{') {
        let end = rest.find('}').unwrap();
        out.push_str(&rest[..i]);
        out.push_str(if &rest[i..=end] == "{v}" { "1" } else { "nope" });
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    out
}
