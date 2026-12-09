//! The pin tools on the three MCP endpoints (docs/design/pins.md section 7): per-surface refs,
//! dedup that can't rewrite someone else's pin, unpin-own for workers, the overseer's scopes and
//! the per-turn / per-execution limits.



use axum::body::Body;
use axum::http::{header, Request};
use crate::common::*;
use forge_engine::events::{Actor, ActorKind};
use forge_engine::pins::{NewPin, PinTarget, Scope};
use forge_engine::{ExecKind, LogBody, StartRunRequest};
use forge_server::ServerOptions;
use serde_json::{json, Value};
use std::time::Duration;
use tower::ServiceExt;

/// Call a tool; `Err` carries the error text.
async fn tool(c: &Ctx, path: &str, token: &str, name: &str, args: Value) -> Result<Value, String> {
    let body = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": args}});
    let req = Request::builder()
        .method("POST")
        .uri(path)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .body(Body::from(body.to_string()))
        .unwrap();
    let res = c.app.clone().oneshot(req).await.unwrap();
    let bytes = axum::body::to_bytes(res.into_body(), 1 << 20).await.unwrap();
    let v: Value = serde_json::from_slice(&bytes).unwrap();
    let v = if v.is_array() { v[0].clone() } else { v };
    let text = v["result"]["content"][0]["text"].as_str().unwrap_or_else(|| panic!("no result text: {v}")).to_string();
    if v["result"]["isError"] == json!(true) {
        Err(text)
    } else {
        Ok(serde_json::from_str(&text).unwrap_or(Value::String(text)))
    }
}

fn user() -> Actor {
    Actor::new(ActorKind::User, "ann")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prime_pins_refs_dedup_list_and_limit() {
    let c = setup("pins-prime", &[], ServerOptions::default());
    let ws = c.data.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    c.engine.projects().create("Demo", None, &ws, None).unwrap();
    let token = c.chat.token("demo");
    let t = |name: &'static str, args: Value| {
        let (c, token) = (&c, token.clone());
        async move { tool(c, "/mcp/demo", &token, name, args).await }
    };
    let chat = c.chat.chat("demo").unwrap();
    chat.append(LogBody::UserMessage { text: "let's use X".into(), author: Some("ann".into()), images: vec![], files: vec![], context: None, steer: false });
    chat.append(LogBody::AgentText { text: "agreed".into() });

    let p = t("pin", json!({"ref": "https://github.com/o/r/pull/5", "note": "review", "labels": ["pr"]})).await.unwrap();
    assert_eq!((p["created"].clone(), p["title"].as_str().unwrap(), p["href"].as_str().unwrap()), (json!(true), "o/r#5", "https://github.com/o/r/pull/5"));
    assert_eq!(p["pinned_by"], json!({"kind": "agent", "name": "prime"}));
    let again = t("pin", json!({"ref": "https://github.com/o/r/pull/5/files", "note": "updated"})).await.unwrap();
    assert_eq!((again["created"].clone(), again["id"].clone(), again["note"].as_str().unwrap()), (json!(false), p["id"].clone(), "updated"));
    let m = t("pin", json!({"ref": "chat:last-user"})).await.unwrap();
    assert_eq!(m["title"], "ann: let's use X");
    assert_eq!(m["target"]["seq"], 1);
    assert_eq!(t("pin", json!({"ref": "chat:2"})).await.unwrap()["resolved"]["author"], "prime");
    // Refused for Prime: the overseer's chat and the worker short forms.
    assert!(t("pin", json!({"ref": "overseer-chat:1"})).await.is_err());
    assert!(t("pin", json!({"ref": "log:3"})).await.unwrap_err().contains("give the run"));
    assert!(t("pin", json!({"ref": "https://example.com/?token=abc"})).await.unwrap_err().contains("secret"));

    let list = t("list_pins", json!({})).await.unwrap();
    assert_eq!(list["count"], 3);
    assert_eq!(list["pins"][0]["kind"], "chat_message");
    assert_eq!(t("list_pins", json!({"label": "PR"})).await.unwrap()["count"], 1);
    assert_eq!(t("list_pins", json!({"kind": "github"})).await.unwrap()["pins"][0]["title"], "o/r#5");
    let got = t("get_pin", json!({"id": m["id"]})).await.unwrap();
    assert_eq!(got["resolved"]["excerpt"], "let's use X");
    assert_eq!(t("unpin", json!({"id": p["id"]})).await.unwrap(), json!({"unpinned": p["id"]}));
    assert!(t("unpin", json!({"id": p["id"]})).await.is_err());
    assert!(t("get_pin", json!({"id": "pin_nope"})).await.is_err());

    // At most 50 pins per turn.
    let mut made = 2; // the two chat pins above are still there; count what this turn created
    made += 1; // the github pin
    let mut refused = false;
    for i in 0..60 {
        match t("pin", json!({"ref": format!("https://example.com/{i}")})).await {
            Ok(_) => made += 1,
            Err(e) => {
                assert!(e.contains("limit"), "{e}");
                refused = true;
                break;
            }
        }
    }
    assert!(refused);
    assert_eq!(made, 50);
    let _ = std::fs::remove_dir_all(&c.data);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn overseer_pins_its_own_list_or_a_projects() {
    let c = setup("pins-overseer-mcp", &[], ServerOptions::default());
    let ws = c.data.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    c.engine.projects().create("Demo", None, &ws, None).unwrap();
    let token = c.chat.token(forge_engine::chat::OVERSEER_ID);
    let o = c.chat.chat(forge_engine::chat::OVERSEER_ID).unwrap().append(LogBody::AgentText { text: "incident".into() });
    let t = |name: &'static str, args: Value| {
        let (c, token) = (&c, token.clone());
        async move { tool(c, "/mcp/overseer", &token, name, args).await }
    };
    let own = t("pin", json!({"ref": format!("overseer-chat:{}", o.seq)})).await.unwrap();
    assert_eq!(own["pinned_by"], json!({"kind": "agent", "name": "overseer"}));
    let tracker = t("pin", json!({"ref": "https://github.com/o/r/issues/1", "title": "Release"})).await.unwrap();
    // A project's list: chat: needs a link; overseer-chat: is only for its own list.
    assert!(t("pin", json!({"project": "demo", "ref": "chat:1"})).await.is_err());
    assert!(t("pin", json!({"project": "demo", "ref": "overseer-chat:1"})).await.is_err());
    assert!(t("pin", json!({"project": "nope", "ref": "https://example.com/x"})).await.unwrap_err().contains("not found"));
    let theirs = t("pin", json!({"project": "demo", "ref": "https://example.com/x"})).await.unwrap();
    assert_eq!(c.engine.pins().count(&Scope::Overseer), 2);
    assert_eq!(c.engine.pins().count(&Scope::Project("demo".into())), 1);
    assert_eq!(t("list_pins", json!({})).await.unwrap()["count"], 2);
    assert_eq!(t("list_pins", json!({"project": "demo"})).await.unwrap()["count"], 1);
    // Ids are per scope.
    assert!(t("unpin", json!({"id": theirs["id"]})).await.is_err());
    t("unpin", json!({"project": "demo", "id": theirs["id"]})).await.unwrap();
    t("unpin", json!({"id": tracker["id"]})).await.unwrap();
    let _ = std::fs::remove_dir_all(&c.data);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn workers_pin_their_own_things_and_cannot_touch_others() {
    let c = setup("pins-human", &[], ServerOptions::default());
    let ws = c.data.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    c.engine.projects().create("Demo", None, &ws, None).unwrap();
    let yaml = "name: slow\nnodes:\n  wait:\n    task:\n      command: [\"powershell\", \"-NoProfile\", \"-Command\", \"Start-Sleep -Seconds 60\"]\n";
    let run = c.engine.start_run(StartRunRequest { yaml: Some(yaml.into()), project: Some("demo".into()), ..Default::default() }).unwrap();
    let exec_id = loop {
        let r = c.engine.get_run(&run.id).unwrap();
        if let Some(e) = r.executions.values().find(|e| e.kind != ExecKind::Pipeline) {
            break e.id.clone();
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    let token = c.engine.issue_exec_token(&run.id, &exec_id);
    let t = |name: &'static str, args: Value| {
        let (c, token) = (&c, token.clone());
        async move { tool(c, "/mcp-human", &token, name, args).await }
    };
    let scope = Scope::Project("demo".into());
    // The user pinned the run with a note; a worker re-pinning it changes nothing.
    let (users, _) = c.engine.pins().add(&scope, NewPin { target: Some(PinTarget::Run { run_id: run.id.clone() }), note: Some("user note".into()), labels: Some(vec!["u".into()]), ..Default::default() }, user(), None, &|_| true).unwrap();
    let r = t("pin", json!({"ref": format!("run:{}", run.id), "note": "hijack", "labels": ["x"]})).await.unwrap();
    assert_eq!((r["created"].clone(), r["id"].clone(), r["note"].as_str().unwrap()), (json!(false), json!(users.id), "user note"));
    assert_eq!(c.engine.pins().get(&scope, &users.id).unwrap().labels, vec!["u".to_string()]);
    // ...and it can't unpin it.
    assert!(t("unpin", json!({"id": users.id})).await.unwrap_err().contains("only unpin pins you pinned yourself"));
    // No chat for workers.
    assert!(t("pin", json!({"ref": "chat:1"})).await.unwrap_err().contains("workers have no chat"));
    assert!(t("pin", json!({"ref": "overseer-chat:1"})).await.is_err());
    // Its own transcript, by the short forms.
    let me = t("pin", json!({"ref": "exec:", "note": "mine"})).await.unwrap();
    assert_eq!(me["created"], true);
    assert_eq!(me["target"]["exec_id"], exec_id.as_str());
    assert_eq!(me["pinned_by"]["kind"], "agent");
    let again = t("pin", json!({"ref": "exec:", "note": "mine, updated"})).await.unwrap();
    assert_eq!((again["created"].clone(), again["note"].as_str().unwrap()), (json!(false), "mine, updated"));
    // It can list and read everything, and unpin its own.
    assert_eq!(t("list_pins", json!({})).await.unwrap()["count"], 2);
    assert_eq!(t("get_pin", json!({"id": users.id})).await.unwrap()["note"], "user note");
    t("unpin", json!({"id": me["id"]})).await.unwrap();
    // At most 20 pins per execution.
    let mut made = 1; // the exec pin above counted
    let mut refused = false;
    for i in 0..30 {
        match t("pin", json!({"ref": format!("https://example.com/{i}")})).await {
            Ok(_) => made += 1,
            Err(e) => {
                assert!(e.contains("limit"), "{e}");
                refused = true;
                break;
            }
        }
    }
    assert!(refused);
    assert_eq!(made, 20);
    let _ = c.engine.cancel_run(&run.id, "test");
    let _ = std::fs::remove_dir_all(&c.data);
}

/// The path spellings a user or Prime may give for `abs` (an existing file inside the workspace
/// `ws`): absolute with backslashes and with slashes (drive-letter case flipped), `file:` URLs and
/// relative paths. Every one of them must pin the same workspace-relative path `rel`.
pub fn path_spellings(abs: &str, rel: &str) -> Vec<String> {
    let slashes = abs.replace('\\', "/");
    let mut flipped = slashes.clone();
    if cfg!(windows) {
        let first = flipped.remove(0);
        flipped.insert(0, if first.is_ascii_uppercase() { first.to_ascii_lowercase() } else { first.to_ascii_uppercase() });
    }
    let url = if cfg!(windows) { format!("file:///{slashes}") } else { format!("file://{slashes}") };
    vec![abs.to_string(), flipped, format!("file:{abs}"), url, rel.to_string(), rel.replace('/', "\\"), format!("file:{rel}")]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prime_pins_files_of_a_nested_repo_folder_in_every_path_spelling() {
    let c = setup("pins-prime-files", &[], ServerOptions::default());
    // A workspace that is the parent of a nested repository folder (like a private repo inside a GitHub folder).
    let ws = c.data.join("ws");
    let draft = ws.join("private-repo").join("docs").join("draft");
    std::fs::create_dir_all(&draft).unwrap();
    std::fs::create_dir_all(ws.join("private-repo").join(".git")).unwrap();
    std::fs::create_dir_all(c.data.join("elsewhere")).unwrap();
    for n in ["report-draft.html", "report-draft.pdf"] {
        std::fs::write(draft.join(n), "placeholder").unwrap();
    }
    std::fs::write(c.data.join("elsewhere").join("other.pdf"), "placeholder").unwrap();
    c.engine.projects().create("Demo", None, &ws, None).unwrap();
    let token = c.chat.token("demo");

    // The tool's schema and description offer file refs.
    let body = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {}});
    let req = Request::builder()
        .method("POST")
        .uri("/mcp/demo")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .body(Body::from(body.to_string()))
        .unwrap();
    let res = c.app.clone().oneshot(req).await.unwrap();
    let v: Value = serde_json::from_slice(&axum::body::to_bytes(res.into_body(), 1 << 20).await.unwrap()).unwrap();
    let v = if v.is_array() { v[0].clone() } else { v };
    let pin_tool = v["result"]["tools"].as_array().unwrap().iter().find(|t| t["name"] == "pin").unwrap().clone();
    let d = pin_tool["inputSchema"]["properties"]["ref"]["description"].as_str().unwrap();
    assert!(d.contains("file:///") && d.contains("relative to the workspace"), "{d}");

    for name in ["report-draft.html", "report-draft.pdf"] {
        let rel = format!("private-repo/docs/draft/{name}");
        let abs = draft.join(name).display().to_string();
        for spelling in path_spellings(&abs, &rel) {
            let p = tool(&c, "/mcp/demo", &token, "pin", json!({"ref": spelling})).await.unwrap_or_else(|e| panic!("`{spelling}`: {e}"));
            assert_eq!(p["target"]["path"], rel, "`{spelling}`");
        }
    }
    // Outside the workspace (and every other allowed root) is still refused, in every spelling.
    let out = c.data.join("elsewhere").join("other.pdf").display().to_string();
    for spelling in path_spellings(&out, "../elsewhere/other.pdf") {
        assert!(tool(&c, "/mcp/demo", &token, "pin", json!({"ref": spelling})).await.is_err(), "`{spelling}`");
    }
}
