use super::*;
use crate::events::EventFilter;

struct Env {
    pins: Arc<Pins>,
    events: Arc<Events>,
    projects: Arc<ProjectStore>,
    project: String,
    root: PathBuf,
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn env(tag: &str) -> Env {
    let root = std::env::temp_dir().join(format!("forge-pins-{tag}-{}", rand::random::<u32>()));
    let ws = root.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let data = root.join("data");
    let projects = Arc::new(ProjectStore::open(&data).unwrap());
    let p = projects.create("Demo", None, &ws, None).unwrap();
    let events = Events::new(projects.clone());
    Env { pins: Pins::new(projects.clone(), events.clone(), data), events, projects, project: p.id, root }
}

fn user() -> Actor {
    Actor::new(crate::events::ActorKind::User, "ann")
}
fn agent(name: &str) -> Actor {
    Actor::new(crate::events::ActorKind::Agent, name)
}
fn run(id: &str) -> NewPin {
    NewPin { target: Some(PinTarget::Run { run_id: id.into() }), ..Default::default() }
}
fn always(_: &Pin) -> bool {
    true
}
fn never(_: &Pin) -> bool {
    false
}

#[test]
fn overseer_chat_id_matches_chat() {
    assert_eq!(OVERSEER_CHAT, crate::chat::OVERSEER_ID);
}

#[test]
fn add_list_order_remove_persist() {
    let e = env("crud");
    let s = Scope::Project(e.project.clone());
    assert!(e.pins.list(&s).unwrap().is_empty());
    let (a, created) = e.pins.add(&s, run("r1"), user(), None, &always).unwrap();
    assert!(created);
    assert!(a.id.starts_with("pin_") && a.id.len() == 12);
    assert_eq!(a.title, "run r1");
    let (b, _) = e.pins.add(&s, run("r2"), user(), None, &always).unwrap();
    let (c, _) = e.pins.add(&s, NewPin { position: Some(1), ..run("r3") }, user(), None, &always).unwrap();
    let ids = |e: &Env| e.pins.list(&s).unwrap().into_iter().map(|p| p.id).collect::<Vec<_>>();
    // New pins go on top; an explicit position places them.
    assert_eq!(ids(&e), vec![b.id.clone(), c.id.clone(), a.id.clone()]);
    e.pins.update(&s, &a.id, PinPatch { position: Some(0), ..Default::default() }).unwrap();
    assert_eq!(ids(&e), vec![a.id.clone(), b.id.clone(), c.id.clone()]);
    e.pins.update(&s, &a.id, PinPatch { position: Some(99), ..Default::default() }).unwrap();
    assert_eq!(ids(&e), vec![b.id.clone(), c.id.clone(), a.id.clone()]);
    assert!(e.root.join("data/projects").join(&e.project).join("pins.json").is_file());
    let gone = e.pins.remove(&s, &b.id, user(), None).unwrap();
    assert_eq!(gone.id, b.id);
    assert_eq!(ids(&e), vec![c.id.clone(), a.id.clone()]);
    assert!(matches!(e.pins.remove(&s, &b.id, user(), None), Err(PinError::NotFound(_))));
    assert!(matches!(e.pins.get(&s, "pin_nope"), Err(PinError::NotFound(_))));
    // A fresh service on the same files sees the same list.
    let again = Pins::new(e.projects.clone(), e.events.clone(), e.root.join("data"));
    assert_eq!(again.list(&s).unwrap().len(), 2);
}

#[test]
fn update_fields_and_validation() {
    let e = env("update");
    let s = Scope::Project(e.project.clone());
    let (p, _) = e.pins.add(&s, NewPin { note: Some("why".into()), labels: Some(vec!["a".into()]), ..run("r1") }, user(), None, &always).unwrap();
    assert_eq!(p.note.as_deref(), Some("why"));
    let u = e.pins.update(&s, &p.id, PinPatch { title: Some("  New ".into()), note: Some("".into()), labels: Some(vec!["B".into(), "b".into()]), position: None }).unwrap();
    assert_eq!((u.title.as_str(), u.note.clone(), u.labels.clone()), ("New", None, vec!["B".to_string()]));
    assert!(e.pins.update(&s, &p.id, PinPatch { title: Some("".into()), ..Default::default() }).is_err());
    assert!(e.pins.update(&s, &p.id, PinPatch { title: Some("x".repeat(201)), ..Default::default() }).is_err());
    assert!(e.pins.update(&s, &p.id, PinPatch { note: Some("x".repeat(1001)), ..Default::default() }).is_err());
    assert!(e.pins.update(&s, &p.id, PinPatch { labels: Some(vec!["x".repeat(41)]), ..Default::default() }).is_err());
    assert!(matches!(e.pins.update(&s, "pin_nope", PinPatch::default()), Err(PinError::NotFound(_))));
}

#[test]
fn dedup_and_edit_rule() {
    let e = env("dedup");
    let s = Scope::Project(e.project.clone());
    let (first, _) = e.pins.add(&s, NewPin { note: Some("user note".into()), labels: Some(vec!["x".into()]), ..run("r1") }, user(), None, &always).unwrap();
    // A caller that may not edit gets the pin back unchanged.
    let (same, created) = e.pins.add(&s, NewPin { note: Some("hijack".into()), labels: Some(vec!["y".into()]), ..run("r1") }, agent("coder"), None, &never).unwrap();
    assert!(!created);
    assert_eq!(same, first);
    assert_eq!(e.pins.get(&s, &first.id).unwrap().note.as_deref(), Some("user note"));
    // One that may edit updates the note and labels.
    let (upd, created) = e.pins.add(&s, NewPin { note: Some("new".into()), labels: Some(vec!["y".into()]), ..run("r1") }, user(), None, &always).unwrap();
    assert!(!created);
    assert_eq!((upd.id.clone(), upd.note.as_deref(), upd.labels.clone()), (first.id.clone(), Some("new"), vec!["y".to_string()]));
    // ...and giving neither leaves them alone.
    let (keep, _) = e.pins.add(&s, run("r1"), user(), None, &always).unwrap();
    assert_eq!(keep.note.as_deref(), Some("new"));
    assert_eq!(e.pins.list(&s).unwrap().len(), 1);
    // `ts` is not part of the identity.
    let m = |ts| NewPin { target: Some(PinTarget::ChatMessage { chat: e.project.clone(), seq: 3, ts }), ..Default::default() };
    e.pins.add(&s, m(None), user(), None, &always).unwrap();
    let (_, created) = e.pins.add(&s, m(Some(Utc::now())), user(), None, &always).unwrap();
    assert!(!created);
}

#[test]
fn limits_and_guards() {
    let e = env("limits");
    let s = Scope::Project(e.project.clone());
    for i in 0..MAX_PINS {
        e.pins.add(&s, run(&format!("r{i}")), user(), None, &always).unwrap();
    }
    assert!(matches!(e.pins.add(&s, run("one-more"), user(), None, &always), Err(PinError::Conflict(_))));
    // Dedup still works on a full list.
    assert!(!e.pins.add(&s, run("r0"), user(), None, &always).unwrap().1);
    let e = env("guards");
    let s = Scope::Project(e.project.clone());
    let key = format!("sk-{}", "a1B2c3D4e5".repeat(4));
    assert!(e.pins.add(&s, NewPin { note: Some(format!("the key is {key}")), ..run("r1") }, user(), None, &always).is_err());
    assert!(e.pins.add(&s, NewPin { title: Some(format!("{key}")), ..run("r1") }, user(), None, &always).is_err());
    assert!(e.pins.add(&s, NewPin { title: Some("x".repeat(201)), ..run("r1") }, user(), None, &always).is_err());
    assert!(e.pins.add(&s, NewPin { target: Some(PinTarget::Url { url: "https://example.com/?token=1".into() }), ..Default::default() }, user(), None, &always).is_err());
    assert!(e.pins.add(&s, NewPin::default(), user(), None, &always).is_err());
    assert!(e.pins.list(&s).unwrap().is_empty());
}

#[test]
fn archived_and_unknown_projects() {
    let e = env("archived");
    assert!(matches!(e.pins.list(&Scope::Project("nope".into())), Err(PinError::NotFound(_))));
    let s = Scope::Project(e.project.clone());
    e.pins.add(&s, run("r1"), user(), None, &always).unwrap();
    e.projects.update(&e.project, |p| p.archived_at = Some(Utc::now())).unwrap();
    assert_eq!(e.pins.list(&s).unwrap().len(), 1);
    assert!(matches!(e.pins.add(&s, run("r2"), user(), None, &always), Err(PinError::Conflict(_))));
    assert!(matches!(e.pins.remove(&s, "x", user(), None), Err(PinError::Conflict(_))));
}

#[test]
fn unreadable_file_is_never_overwritten() {
    let e = env("corrupt");
    let s = Scope::Project(e.project.clone());
    let path = e.projects.dir(&e.project).join("pins.json");
    std::fs::write(&path, "{ not json").unwrap();
    assert!(e.pins.list(&s).is_err());
    assert!(e.pins.add(&s, run("r1"), user(), None, &always).is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "{ not json");
}

#[test]
fn overseer_scope_has_its_own_file_and_no_events() {
    let e = env("overseer");
    let (p, created) = e.pins.add(&Scope::Overseer, run("r1"), agent("overseer"), None, &always).unwrap();
    assert!(created);
    assert!(e.root.join("data/overseer/pins.json").is_file());
    assert_eq!(e.pins.list(&Scope::Overseer).unwrap(), vec![p.clone()]);
    assert!(e.pins.list(&Scope::Project(e.project.clone())).unwrap().is_empty());
    assert!(e.events.recent(&e.project, 10, &EventFilter::default()).is_empty());
    e.pins.remove(&Scope::Overseer, &p.id, user(), None).unwrap();
}

#[test]
fn events_added_and_removed_with_cause() {
    let e = env("events");
    let s = Scope::Project(e.project.clone());
    let mut rx = e.events.subscribe();
    let cause = TriggerCause { trigger: "t1".into(), depth: 2 };
    let target = PinTarget::Github { url: "https://github.com/o/r/pull/9".into(), owner: "o".into(), repo: "r".into(), entity: "pr".into(), number: Some(9), sha: None, r#ref: None, path: None, lines: None };
    let (p, _) = e.pins.add(&s, NewPin { target: Some(target), note: Some("n".repeat(900)), labels: Some(vec!["rel".into()]), ..Default::default() }, agent("prime"), Some(cause.clone()), &always).unwrap();
    assert_eq!(p.title, "o/r#9");
    let ev = rx.try_recv().unwrap();
    assert_eq!(ev.r#type, "pin.added");
    assert_eq!(ev.source, EventSource::new(EventSourceKind::Pin, Some(p.id.clone())));
    assert_eq!(ev.actor, Some(agent("prime")));
    assert_eq!(ev.cause, Some(cause.clone()));
    assert_eq!(ev.data["pin_id"], p.id.as_str());
    assert_eq!(ev.data["kind"], "github");
    assert_eq!(ev.data["href"], "https://github.com/o/r/pull/9");
    assert_eq!(ev.data["labels"], json!(["rel"]));
    assert_eq!(ev.data["target"]["entity"], "pr");
    assert!(ev.data["note"].as_str().unwrap().chars().count() <= 500);
    // A dedup, an edit and a reorder emit nothing.
    e.pins.add(&s, NewPin { target: Some(p.target.clone()), ..Default::default() }, user(), None, &always).unwrap();
    e.pins.update(&s, &p.id, PinPatch { title: Some("t".into()), ..Default::default() }).unwrap();
    assert!(rx.try_recv().is_err());
    e.pins.remove(&s, &p.id, user(), Some(cause.clone())).unwrap();
    let ev = rx.try_recv().unwrap();
    assert_eq!(ev.r#type, "pin.removed");
    assert_eq!(ev.actor, Some(user()));
    assert_eq!(ev.data, json!({"pin_id": p.id, "kind": "github", "title": "t"}));
    assert_eq!(ev.cause, Some(cause));
}

#[test]
fn target_helpers() {
    let log = PinTarget::LogEntry { run_id: "r1".into(), exec_id: "code#3".into(), seq: 5, ts: None };
    assert_eq!(log.href(), "#/runs/r1?exec=code%233&msg=5");
    assert_eq!(PinTarget::Execution { run_id: "r1".into(), exec_id: "code#3".into() }.href(), "#/runs/r1?exec=code%233");
    assert_eq!(PinTarget::ChatMessage { chat: "demo".into(), seq: 4, ts: None }.href(), "#/projects/demo?msg=4");
    assert_eq!(PinTarget::ChatMessage { chat: "_overseer".into(), seq: 4, ts: None }.href(), "#/overseer?msg=4");
    let file = parse::parse_url("https://github.com/o/r/blob/main/src/a.rs#L3-L9").unwrap();
    assert_eq!(file.default_title(), "src/a.rs:3-9@main");
    let commit = parse::parse_url("https://github.com/o/r/commit/0123456789abcdef").unwrap();
    assert_eq!(commit.default_title(), "o/r@0123456");
    assert_eq!(PinTarget::Url { url: "https://example.com/a/".into() }.default_title(), "example.com/a");
    // The wire form is tagged by `kind`.
    assert_eq!(serde_json::to_value(&log).unwrap(), json!({"kind": "log_entry", "run_id": "r1", "exec_id": "code#3", "seq": 5}));
    assert_eq!(serde_json::to_value(&file).unwrap()["ref"], "main");
}
