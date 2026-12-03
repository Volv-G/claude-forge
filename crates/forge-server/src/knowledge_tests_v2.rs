// Feedback and consolidation over MCP. Included into `knowledge_tests.rs`.

#[tokio::test(flavor = "multi_thread")]
async fn rate_note_counts_for_agents_and_prime_and_wrong_posts_a_chat_notice() {
    let e = env().await;
    let n = e.seed(Scope::Project, "How merge_worktree works", "It rebases the branch.");
    let who = || Who::Exec { run_id: &e.run_id, exec_id: &e.exec_id };
    // A plain (non-investigator) agent and Prime may rate.
    let r = mcp_call(&e.s, Some("demo"), who(), "rate_note", &json!({"id": &n.id[..8], "verdict": "used"})).await.unwrap().unwrap();
    assert_eq!((r["used"].as_u64(), r["irrelevant"].as_u64(), r["wrong"].as_u64()), (Some(1), Some(0), Some(0)));
    mcp_call(&e.s, Some("demo"), Who::Prime, "rate_note", &json!({"id": n.id, "verdict": "irrelevant", "comment": "other task"})).await.unwrap().unwrap();
    let note = e.s.engine.knowledge().find_note("demo", &n.id).unwrap().unwrap().note;
    assert_eq!((note.used, note.irrelevant, note.wrong), (1, 1, 0));
    // Bad input.
    assert!(mcp_call(&e.s, Some("demo"), who(), "rate_note", &json!({"id": n.id, "verdict": "meh"})).await.unwrap().is_err());
    assert!(mcp_call(&e.s, Some("demo"), who(), "rate_note", &json!({"id": "nope-nope", "verdict": "used"})).await.unwrap().is_err());
    // `wrong` tells the chat to have the investigator re-verify the note.
    let log = e.s.engine.projects().chat_log_path("demo");
    let before = std::fs::read_to_string(&log).unwrap_or_default();
    assert!(!before.contains("as wrong"));
    mcp_call(&e.s, Some("demo"), who(), "rate_note", &json!({"id": n.id, "verdict": "wrong", "comment": "it merges, not rebases"})).await.unwrap().unwrap();
    let after = std::fs::read_to_string(&log).unwrap();
    assert!(after.contains("as wrong") && after.contains("it merges, not rebases") && after.contains("re-verify"), "{after}");
    // The tool is on every agent's endpoint, writers' tools only on the investigator's.
    let names = |writer: bool| crate::knowledge_api::tool_defs(writer).iter().filter_map(|t| t["name"].as_str().map(String::from)).collect::<Vec<_>>();
    assert!(names(false).contains(&"rate_note".to_string()) && !names(false).contains(&"merge_notes".to_string()));
    assert!(["consolidation_candidates", "merge_notes", "archive_note", "confirm_note", "write_wiki_page", "submit_global_changes"].iter().all(|t| names(true).contains(&t.to_string())));
    assert!(forge_engine::engine::KNOWLEDGE_TOOLS.contains(&"rate_note"));
    assert!(forge_engine::engine::INVESTIGATOR_TOOLS.contains(&"merge_notes"));
    e.finish();
}

#[tokio::test(flavor = "multi_thread")]
async fn consolidation_tools_are_for_the_investigator_and_global_changes_make_one_question() {
    let e = env().await;
    let who = || Who::Exec { run_id: &e.run_id, exec_id: &e.exec_id };
    for tool in ["consolidation_candidates", "merge_notes", "archive_note", "confirm_note", "write_wiki_page", "submit_global_changes"] {
        let err = mcp_call(&e.s, Some("demo"), Who::Prime, tool, &json!({})).await.unwrap().unwrap_err();
        assert!(err.contains("only the investigator"), "{tool}: {err}");
        let err = mcp_call(&e.s, Some("demo"), who(), tool, &json!({})).await.unwrap().unwrap_err();
        assert!(err.contains("only the investigator"), "{tool}: {err}");
    }
    let ident = e.investigator();
    let c = |name: &'static str, args: Value| {
        let ident = ident.clone();
        let (s, run, exec) = (e.s.clone(), e.run_id.clone(), e.exec_id.clone());
        async move { call(&s, "demo".into(), Who::Exec { run_id: &run, exec_id: &exec }, Some(ident), name, &args).await }
    };

    // Project scope applies at once.
    let a = e.seed(Scope::Project, "Deploy steps", "Run deploy_forge to build.");
    let b = e.seed(Scope::Project, "How to deploy", "deploy_forge builds and stages the service.");
    let cand = c("consolidation_candidates", json!({})).await.unwrap();
    assert_eq!(cand["scope"], "project");
    assert_eq!(cand["notes"], 2);
    let merged = c("merge_notes", json!({"ids": [a.id, b.id], "title": "Deploying", "body": "Run deploy_forge: it builds and stages the service.", "tags": ["ops"]})).await.unwrap();
    assert!(merged["id"].is_string() && merged["supersedes"].is_string());
    let page = c("write_wiki_page", json!({"topic": "Ops", "body": "Deploying: see the merged note."})).await.unwrap();
    assert_eq!(page["title"], "Wiki: Ops");
    let k = e.s.engine.knowledge();
    let m = k.find_note("demo", merged["id"].as_str().unwrap()).unwrap().unwrap().note;
    assert_eq!(m.author.name, "consolidation");
    assert_eq!(k.find_note("demo", &a.id).unwrap().unwrap().note.status.as_str(), "superseded");
    assert!(c("archive_note", json!({"id": merged["id"]})).await.unwrap_err().contains("reason"));
    assert_eq!(c("archive_note", json!({"id": page["id"], "reason": "test"})).await.unwrap()["status"], "archived");
    assert_eq!(c("confirm_note", json!({"id": merged["id"]})).await.unwrap()["message"], "confirmed");

    // Global scope: three active notes; every decision is only proposed...
    let g: Vec<_> = ["Rust tip one", "Rust tip two", "Stale advice"]
        .iter()
        .map(|t| {
            let n = e.seed(Scope::Project, t, &format!("{t}: cargo test --workspace and other things"));
            k.promote("demo", &n.id, Author::user("u"), Source::default(), true).unwrap().note
        })
        .collect();
    let questions = || e.s.engine.question_views("demo", None).len();
    let before = questions();
    let p1 = c("merge_notes", json!({"scope": "global", "ids": [g[0].id, g[1].id], "title": "Rust tips", "body": "Use cargo test --workspace."})).await.unwrap();
    assert_eq!(p1["proposed"], true);
    let p2 = c("archive_note", json!({"scope": "global", "id": g[2].id, "reason": "obsolete"})).await.unwrap();
    assert_eq!(p2["pending_changes"], 2);
    let p3 = c("write_wiki_page", json!({"scope": "global", "topic": "Rust", "body": "Tips: see Rust tips."})).await.unwrap();
    assert_eq!(p3["pending_changes"], 3);
    assert_eq!(questions(), before, "no question per change");
    assert_eq!(k.get(Scope::Global, "", &g[2].id).unwrap().unwrap().note.status.as_str(), "active");
    // A bad proposal fails when it is made.
    assert!(c("archive_note", json!({"scope": "global", "id": "missing", "reason": "x"})).await.is_err());
    // ...and ONE question lists them all.
    let sub = c("submit_global_changes", json!({})).await.unwrap();
    assert_eq!((sub["submitted"].as_bool(), sub["changes"].as_u64()), (Some(true), Some(3)));
    assert_eq!(questions(), before + 1);
    let qid = sub["question"].as_str().unwrap().to_string();
    let q = e.s.engine.question_views("demo", None).into_iter().find(|q| q.question.id == qid).unwrap().question;
    assert!(q.question.contains("3 proposed change"), "{}", q.question);
    let ctx = q.context.unwrap();
    assert!(ctx.contains("merge 2 notes") && ctx.contains("archive note") && ctx.contains("Wiki: Rust"), "{ctx}");
    assert_eq!(k.get(Scope::Global, "", &g[2].id).unwrap().unwrap().note.status.as_str(), "active", "nothing before the answer");
    assert_eq!(c("submit_global_changes", json!({})).await.unwrap()["submitted"], false, "the batch is submitted once");
    let (st, _) = e.http("POST", &format!("/api/projects/demo/questions/{qid}/answer"), None, Some(json!({"choices": ["Approve"]}))).await;
    assert_eq!(st, StatusCode::OK);
    let mut archived = false;
    for _ in 0..100 {
        archived = k.get(Scope::Global, "", &g[2].id).unwrap().unwrap().note.status.as_str() == "archived";
        if archived {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(archived, "approved -> applied");
    assert_eq!(k.get(Scope::Global, "", &g[0].id).unwrap().unwrap().note.status.as_str(), "superseded");
    e.finish();
}

#[tokio::test(flavor = "multi_thread")]
async fn consolidate_now_starts_the_pipeline_for_prime() {
    let e = env().await;
    let c = Ctx { s: e.s.clone(), project: "demo".into() };
    // A worker named `investigator` that isn't one: refused (a missing one would be created from the type).
    c.call("define_worker", &json!({"name": "investigator", "type": "coder"})).await.unwrap();
    let err = c.call("consolidate_now", &json!({})).await.unwrap_err();
    assert!(err.contains("define_worker"), "{err}");
    assert!(c.call("consolidate_now", &json!({"scope": "other"})).await.unwrap_err().contains("scope"));
    e.investigator();
    let out = c.call("consolidate_now", &json!({"scope": "global"})).await.unwrap();
    assert_eq!(out["pipeline"], "consolidate");
    let run = e.s.engine.get_run(out["run_id"].as_str().unwrap()).unwrap();
    assert_eq!(run.arguments["scope"], "global");
    let _ = e.s.engine.cancel_run(&run.id, "test");
    let (_, v) = e.http("POST", "/mcp/demo", Some(&e.s.chat.token("demo")), Some(json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}))).await;
    let names: Vec<&str> = v["result"]["tools"].as_array().unwrap().iter().filter_map(|t| t["name"].as_str()).collect();
    assert!(names.contains(&"consolidate_now") && names.contains(&"rate_note") && !names.contains(&"merge_notes"));
    e.finish();
}
