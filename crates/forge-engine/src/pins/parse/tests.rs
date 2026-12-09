use super::*;

fn gh(url: &str) -> PinTarget {
    parse_github(url).unwrap().unwrap_or_else(|| panic!("{url} is not github"))
}

fn fields(t: &PinTarget) -> (String, Option<u64>, Option<String>, Option<String>, Option<String>, Option<[u32; 2]>, String) {
    match t {
        PinTarget::Github { entity, number, sha, r#ref, path, lines, url, .. } => (entity.clone(), *number, sha.clone(), r#ref.clone(), path.clone(), *lines, url.clone()),
        _ => panic!("not github"),
    }
}

#[test]
fn github_urls_table() {
    let sha = "0123456789abcdef0123456789abcdef01234567";
    // (url, entity, number, sha, ref, path, lines, normalized url)
    type Row = (&'static str, &'static str, Option<u64>, Option<&'static str>, Option<&'static str>, Option<&'static str>, Option<[u32; 2]>, &'static str);
    let rows: Vec<Row> = vec![
        ("https://github.com/o/r", "repo", None, None, None, None, None, "https://github.com/o/r"),
        ("https://github.com/o/r/", "repo", None, None, None, None, None, "https://github.com/o/r"),
        ("https://github.com/o/r/issues/123", "issue", Some(123), None, None, None, None, "https://github.com/o/r/issues/123"),
        ("https://github.com/o/r/issues/123?x=1#issuecomment-5", "issue", Some(123), None, None, None, None, "https://github.com/o/r/issues/123"),
        ("https://github.com/o/r/pull/7", "pr", Some(7), None, None, None, None, "https://github.com/o/r/pull/7"),
        ("https://github.com/o/r/pull/7/files", "pr", Some(7), None, None, None, None, "https://github.com/o/r/pull/7"),
        ("https://github.com/o/r/pull/7/commits", "pr", Some(7), None, None, None, None, "https://github.com/o/r/pull/7"),
        ("https://github.com/o/r/pull/7#discussion_r99", "pr", Some(7), None, None, None, None, "https://github.com/o/r/pull/7"),
        ("https://github.com/o/r/discussions/45", "discussion", Some(45), None, None, None, None, "https://github.com/o/r/discussions/45"),
        ("https://github.com/o/r/blob/main/src/lib.rs#L10-L20", "file", None, None, Some("main"), Some("src/lib.rs"), Some([10, 20]), "https://github.com/o/r/blob/main/src/lib.rs#L10-L20"),
        ("https://github.com/o/r/blob/main/src/lib.rs#L10", "file", None, None, Some("main"), Some("src/lib.rs"), Some([10, 10]), "https://github.com/o/r/blob/main/src/lib.rs#L10"),
        ("https://github.com/o/r/blob/main/README.md", "file", None, None, Some("main"), Some("README.md"), None, "https://github.com/o/r/blob/main/README.md"),
        ("https://github.com/o/r/tree/dev/docs/design", "dir", None, None, Some("dev"), Some("docs/design"), None, "https://github.com/o/r/tree/dev/docs/design"),
        ("https://github.com/o/r/tree/dev", "dir", None, None, Some("dev"), None, None, "https://github.com/o/r/tree/dev"),
        ("https://github.com/o/r/releases/tag/v1.2.0", "release", None, None, Some("v1.2.0"), None, None, "https://github.com/o/r/releases/tag/v1.2.0"),
        ("https://github.com/o/r/actions/runs/5", "repo", None, None, None, None, None, "https://github.com/o/r/actions/runs/5"),
        ("https://github.com/o/r/issues", "repo", None, None, None, None, None, "https://github.com/o/r/issues"),
        ("https://www.github.com/o/r.git", "repo", None, None, None, None, None, "https://github.com/o/r"),
    ];
    for (url, entity, number, sha_, r, path, lines, norm) in rows {
        let (e, n, s, rr, p, l, u) = fields(&gh(url));
        assert_eq!((e.as_str(), n, s.as_deref(), rr.as_deref(), p.as_deref(), l, u.as_str()), (entity, number, sha_, r, path, lines, norm), "{url}");
    }
    let (e, n, s, _, _, _, u) = fields(&gh(&format!("https://github.com/o/r/commit/{sha}")));
    assert_eq!((e.as_str(), n, s.as_deref(), u), ("commit", None, Some(sha), format!("https://github.com/o/r/commit/{sha}")));
    let (e, n, s, _, _, _, u) = fields(&gh(&format!("https://github.com/o/r/pull/12/commits/{sha}")));
    assert_eq!((e.as_str(), n, s.as_deref(), u), ("commit", Some(12), Some(sha), format!("https://github.com/o/r/pull/12/commits/{sha}")));
}

#[test]
fn github_host_and_names() {
    assert!(parse_github("https://gitlab.com/o/r").unwrap().is_none());
    assert!(parse_github("https://github.example.com/o/r").unwrap().is_none());
    assert!(parse_github("https://github.com/only").is_err());
    assert!(parse_github("https://github.com/o/r$").is_err());
    // Other hosts become url pins.
    assert!(matches!(parse_url("https://example.com/a?b=1").unwrap(), PinTarget::Url { .. }));
    assert!(matches!(parse_url("https://github.com/o/r/pull/3").unwrap(), PinTarget::Github { .. }));
}

#[test]
fn url_guard() {
    for ok in ["https://example.com/a?keywords=x&monkey=1&sigma=2", "http://localhost:8080/x", "https://example.com/#frag"] {
        assert!(check_url(ok).is_ok(), "{ok}");
    }
    for bad in [
        "javascript:alert(1)",
        "data:text/html,x",
        "file:///etc/passwd",
        "ftp://example.com/x",
        "https://user:pass@example.com/",
        "https://user@example.com/",
        "https://example.com/?access_token=abc",
        "https://example.com/?x_api_key=abc",
        "https://example.com/?code=1",
        "https://example.com/?TOKEN=1",
        "https://example.com/?a=1&Signature=2",
        "https://example.com/?a=1&client_secret=2",
        "https://example.com/a b",
        "https://",
        "example.com",
    ] {
        assert!(check_url(bad).is_err(), "{bad}");
    }
    assert!(check_url(&format!("https://example.com/{}", "a".repeat(2048))).is_err());
}

fn project() -> Scope {
    Scope::Project("demo".into())
}
fn worker() -> Caller {
    Caller::Worker { run_id: "r1".into(), exec_id: "code#3".into() }
}
fn target(text: &str, scope: &Scope, caller: &Caller) -> PinTarget {
    match parse_ref(text, scope, caller).unwrap_or_else(|e| panic!("{text}: {e}")) {
        Parsed::Target(t) => t,
        other => panic!("{other:?}"),
    }
}
fn err(text: &str, scope: &Scope, caller: &Caller) -> String {
    parse_ref(text, scope, caller).err().unwrap_or_else(|| panic!("{text} should fail")).to_string()
}

#[test]
fn full_refs() {
    let log = PinTarget::LogEntry { run_id: "r1".into(), exec_id: "code#3".into(), seq: 5, ts: None };
    for caller in [Caller::User, Caller::Prime, Caller::Overseer, worker()] {
        assert_eq!(target("run:r1", &project(), &caller), PinTarget::Run { run_id: "r1".into() });
        assert_eq!(target("exec:r1/code#3", &project(), &caller), PinTarget::Execution { run_id: "r1".into(), exec_id: "code#3".into() });
        assert_eq!(target("log:r1/code#3#5", &project(), &caller), log);
        assert!(matches!(target("https://example.com/x", &project(), &caller), PinTarget::Url { .. }));
    }
}

#[test]
fn short_forms_per_caller() {
    let w = worker();
    assert_eq!(target("log:7", &project(), &w), PinTarget::LogEntry { run_id: "r1".into(), exec_id: "code#3".into(), seq: 7, ts: None });
    assert_eq!(target("exec:", &project(), &w), PinTarget::Execution { run_id: "r1".into(), exec_id: "code#3".into() });
    assert_eq!(target("exec:review#1", &project(), &w), PinTarget::Execution { run_id: "r1".into(), exec_id: "review#1".into() });
    assert_eq!(target("log:review#1#4", &project(), &w), PinTarget::LogEntry { run_id: "r1".into(), exec_id: "review#1".into(), seq: 4, ts: None });
    assert!(err("chat:3", &project(), &w).contains("workers have no chat"));
    assert!(err("chat:last", &project(), &w).contains("workers have no chat"));
    for caller in [Caller::User, Caller::Prime, Caller::Overseer] {
        for short in ["log:7", "exec:", "exec:review#1", "log:review#1#4"] {
            assert!(parse_ref(short, &project(), &caller).is_err(), "{short} for {caller:?}");
        }
    }
}

#[test]
fn chat_refs() {
    assert_eq!(target("chat:42", &project(), &Caller::Prime), PinTarget::ChatMessage { chat: "demo".into(), seq: 42, ts: None });
    assert_eq!(parse_ref("chat:last", &project(), &Caller::Prime).unwrap(), Parsed::ChatLast { chat: "demo".into(), user_only: false });
    assert_eq!(parse_ref("chat:last-user", &project(), &Caller::Prime).unwrap(), Parsed::ChatLast { chat: "demo".into(), user_only: true });
    assert!(parse_ref("chat:0", &project(), &Caller::Prime).is_err());
    assert!(parse_ref("chat:x", &project(), &Caller::Prime).is_err());
    assert!(parse_ref("overseer-chat:3", &project(), &Caller::Prime).is_err());
    assert!(parse_ref("chat:3", &project(), &Caller::User).is_err());
    assert!(parse_ref("chat:3", &Scope::Overseer, &Caller::Overseer).is_err());
    assert_eq!(target("overseer-chat:3", &Scope::Overseer, &Caller::Overseer), PinTarget::ChatMessage { chat: "_overseer".into(), seq: 3, ts: None });
    assert!(parse_ref("overseer-chat:3", &project(), &Caller::Overseer).is_err());
    assert!(parse_ref("overseer-chat:3", &Scope::Overseer, &Caller::User).is_err());
}

#[test]
fn deep_links() {
    let u = Caller::User;
    assert_eq!(target("https://forge.local:7300/#/projects/demo?msg=42", &project(), &u), PinTarget::ChatMessage { chat: "demo".into(), seq: 42, ts: None });
    assert_eq!(target("#/projects/demo?msg=42&section=pins", &project(), &u), PinTarget::ChatMessage { chat: "demo".into(), seq: 42, ts: None });
    assert_eq!(target("https://f/#/runs/r1", &project(), &u), PinTarget::Run { run_id: "r1".into() });
    assert_eq!(target("https://f/#/runs/r1?exec=code%233", &project(), &u), PinTarget::Execution { run_id: "r1".into(), exec_id: "code#3".into() });
    assert_eq!(target("https://f/#/runs/r1?exec=code%233&msg=7", &project(), &u), PinTarget::LogEntry { run_id: "r1".into(), exec_id: "code#3".into(), seq: 7, ts: None });
    assert_eq!(target("https://f/#/overseer?msg=9", &Scope::Overseer, &u), PinTarget::ChatMessage { chat: "_overseer".into(), seq: 9, ts: None });
    // An overseer pin may point into any project; a project's pins only into itself.
    assert_eq!(target("https://f/#/projects/other?msg=1", &Scope::Overseer, &Caller::Overseer), PinTarget::ChatMessage { chat: "other".into(), seq: 1, ts: None });
    assert!(parse_ref("https://f/#/projects/other?msg=1", &project(), &u).is_err());
    assert!(parse_ref("https://f/#/overseer?msg=1", &project(), &u).is_err());
    assert!(parse_ref("https://f/#/projects/demo", &project(), &u).is_err());
    assert!(parse_ref("https://f/#/projects/demo/pages", &project(), &u).is_err());
    assert!(parse_ref("https://f/#/runs/r1?msg=3", &project(), &u).is_err());
}

#[test]
fn bad_refs() {
    for t in ["", "nonsense", "run:", "run:a b", "exec:r1", "exec:r1/", "exec:r1/code", "log:r1/code#3", "log:r1/code#3#0", "pipeline:x", "page:a/b", "page:", "foo:bar", "javascript:alert(1)"] {
        assert!(parse_ref(t, &project(), &Caller::User).is_err(), "{t}");
    }
    assert!(parse_ref("https://example.com/?token=x", &project(), &Caller::User).is_err());
}

#[test]
fn percent_codec() {
    assert_eq!(percent_decode("code%233"), "code#3");
    assert_eq!(percent_decode("100%"), "100%");
    assert_eq!(percent_decode("%zz"), "%zz");
    assert_eq!(percent_encode("code#3"), "code%233");
    assert_eq!(percent_decode(&percent_encode("a b/é#")), "a b/é#");
}

#[test]
fn page_note_question_and_file_refs() {
    let u = Caller::User;
    let p = project();
    let o = Scope::Overseer;
    assert_eq!(target("page:home", &p, &u), PinTarget::Page { project: "demo".into(), page_id: "home".into() });
    assert_eq!(target("page:demo/home", &o, &Caller::Overseer), PinTarget::Page { project: "demo".into(), page_id: "home".into() });
    assert!(parse_ref("page:demo/home", &p, &u).is_err());
    assert!(parse_ref("page:home", &o, &Caller::Overseer).is_err());
    assert_eq!(target("https://f/#/projects/demo/pages/home", &p, &u), PinTarget::Page { project: "demo".into(), page_id: "home".into() });
    assert!(parse_ref("https://f/#/projects/other/pages/home", &p, &u).is_err());
    assert_eq!(target("note:n-1", &p, &u), PinTarget::Note { project: Some("demo".into()), note_id: "n-1".into(), scope: "project".into() });
    assert_eq!(target("note:global/n-1", &o, &Caller::Overseer), PinTarget::Note { project: None, note_id: "n-1".into(), scope: "project".into() });
    assert_eq!(target("note:demo/n-1", &o, &Caller::Overseer), PinTarget::Note { project: Some("demo".into()), note_id: "n-1".into(), scope: "project".into() });
    assert_eq!(target("https://f/#/projects/demo/knowledge?note=n-1", &p, &u), PinTarget::Note { project: Some("demo".into()), note_id: "n-1".into(), scope: "project".into() });
    assert_eq!(target("https://f/#/knowledge?note=n-2", &p, &u), PinTarget::Note { project: None, note_id: "n-2".into(), scope: "global".into() });
    assert!(parse_ref("https://f/#/knowledge", &p, &u).is_err());
    assert_eq!(target("question:Q3", &p, &Caller::Prime), PinTarget::Question { scope: "demo".into(), question_id: "Q3".into() });
    assert_eq!(target("question:demo/Q3", &o, &Caller::Overseer), PinTarget::Question { scope: "demo".into(), question_id: "Q3".into() });
    assert!(parse_ref("question:3", &p, &u).is_err());
    let f = |path: &str| PinTarget::File { project: "demo".into(), path: path.into(), lines: None, rev: None };
    assert_eq!(target("file:src/lib.rs", &p, &u), f("src/lib.rs"));
    assert_eq!(target("file:src\\lib.rs", &p, &u), f("src/lib.rs"));
    assert_eq!(target("file:./src//lib.rs", &p, &u), f("src/lib.rs"));
    assert_eq!(target("file:src/lib.rs#L10-L20", &p, &u), PinTarget::File { project: "demo".into(), path: "src/lib.rs".into(), lines: Some([10, 20]), rev: None });
    assert_eq!(target("file:a/b.rs@v1.2#L5", &p, &u), PinTarget::File { project: "demo".into(), path: "a/b.rs".into(), lines: Some([5, 5]), rev: Some("v1.2".into()) });
    // Absolute paths (with or without `file:`) are kept as typed for the resolver to check against the allowed roots.
    assert_eq!(target(r"file:C:\Users\x\docs\base.html", &p, &u), f(r"C:\Users\x\docs\base.html"));
    assert_eq!(target(r"C:\Users\x\docs\base.pdf", &p, &u), f(r"C:\Users\x\docs\base.pdf"));
    assert_eq!(target("/home/x/cv.pdf", &p, &Caller::Prime), f("/home/x/cv.pdf"));
    assert_eq!(target(r"\\srv\share\a b.docx", &p, &u), f(r"\\srv\share\a b.docx"));
    // file: URLs, lower-case drive letters, forward slashes and bare relative paths.
    let report = r"C:\Users\x\GitHub\private-repo\docs\draft\report-draft.html";
    assert_eq!(target("file:///C:/Users/x/GitHub/private-repo/docs/draft/report-draft.html", &p, &u), f("C:/Users/x/GitHub/private-repo/docs/draft/report-draft.html"));
    assert_eq!(target("file:///c:/Users/x/My%20CV.pdf#L3", &p, &u), PinTarget::File { project: "demo".into(), path: "c:/Users/x/My CV.pdf".into(), lines: Some([3, 3]), rev: None });
    assert_eq!(target("file://localhost/C:/Users/x/a.pdf", &p, &u), f("C:/Users/x/a.pdf"));
    assert_eq!(target("file:/C:/Users/x/a.pdf", &p, &u), f("C:/Users/x/a.pdf"));
    assert_eq!(target(&format!("file:{report}"), &p, &u), f(report));
    assert_eq!(target("private-repo/docs/draft/report-draft.pdf", &p, &u), f("private-repo/docs/draft/report-draft.pdf"));
    assert_eq!(target(r"private-repo\docs\Notes 2.1.doc", &p, &u), f("private-repo/docs/Notes 2.1.doc"));
    assert!(parse_ref("nonsense", &p, &u).is_err());
    assert!(parse_ref("file:C:\\x\u{0}y", &p, &u).is_err());
    assert!(parse_ref(r"C:\x\cv.pdf", &o, &Caller::Overseer).is_err());
    assert_eq!(crate::pins::file_label(r"C:\Users\x\docs\base.pdf"), "base.pdf");
    assert_eq!(crate::pins::file_label("src/lib.rs"), "src/lib.rs");
    assert!(PinTarget::File { project: "demo".into(), path: r"C:\Users\x\docs\base.pdf".into(), lines: None, rev: None }.default_title() == "base.pdf");
    assert!(!PinTarget::File { project: "demo".into(), path: r"C:\Users\x\docs\base.pdf".into(), lines: None, rev: None }.href().contains("Users"));
    assert!(parse_ref("file:src/lib.rs", &o, &Caller::Overseer).is_err());
    assert!(parse_ref("file:src/lib.rs#Lx", &p, &u).is_err());
}

#[test]
fn workspace_paths_stay_inside() {
    for ok in ["a", "a/b/c.rs", "./a", "a//b", "dir/.hidden", "a b/c"] {
        assert!(check_workspace_path(ok).is_ok(), "{ok}");
    }
    for bad in ["", " ", "/etc/passwd", "C:/x", "c:\\x", "../x", "a/../../x", "a/..", "..\\x", "a\0b", "a\nb", ".", "./", &"x".repeat(501)] {
        assert!(check_workspace_path(bad).is_err(), "{bad:?}");
    }
}
