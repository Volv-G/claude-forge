use super::*;
use crate::events::{Actor, ActorKind, Events};
use crate::pins::{NewPin, Pins, Scope};
use crate::projects::ProjectStore;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

fn gh_target(url: &str) -> PinTarget {
    match crate::pins::parse::parse_url(url).unwrap() {
        t @ PinTarget::Github { .. } => t,
        t => panic!("{t:?}"),
    }
}

#[test]
fn arguments_are_fixed_vectors_of_validated_values() {
    let a = |u: &str| args_for(&gh_target(u));
    assert_eq!(a("https://github.com/o/r/pull/12/files").unwrap(), ["api", "repos/o/r/issues/12"]);
    assert_eq!(a("https://github.com/o/r/issues/3").unwrap(), ["api", "repos/o/r/issues/3"]);
    assert_eq!(a("https://github.com/o/r/commit/0123456789abcdef").unwrap(), ["api", "repos/o/r/commits/0123456789abcdef"]);
    let d = a("https://github.com/o/r/discussions/45").unwrap();
    assert_eq!(&d[..3], ["api", "graphql", "-f"]);
    assert!(d.contains(&"o=o".to_string()) && d.contains(&"r=r".to_string()) && d.contains(&"n=45".to_string()));
    assert_eq!(d.iter().filter(|x| x.starts_with("query=")).count(), 1);
    // No metadata for the rest.
    assert!(a("https://github.com/o/r").is_none());
    assert!(a("https://github.com/o/r/blob/main/a.rs").is_none());
    assert!(args_for(&PinTarget::Url { url: "https://example.com".into() }).is_none());
    // Values that don't validate never reach gh (a hand-made target, not from the parser).
    let evil = PinTarget::Github { url: String::new(), owner: "o/../x".into(), repo: "r".into(), entity: "issue".into(), number: Some(1), sha: None, r#ref: None, path: None, lines: None };
    assert!(args_for(&evil).is_none());
    let bad_sha = PinTarget::Github { url: String::new(), owner: "o".into(), repo: "r".into(), entity: "commit".into(), number: None, sha: Some("--flag".into()), r#ref: None, path: None, lines: None };
    assert!(args_for(&bad_sha).is_none());
}

#[test]
fn output_is_read_and_clipped() {
    let pr = gh_target("https://github.com/o/r/pull/1");
    let m = parse_output(&pr, r#"{"title":"Fix\nlogin","state":"closed","pull_request":{"merged_at":"2026-01-01T00:00:00Z"}}"#).unwrap();
    assert_eq!((m.title.as_deref(), m.state.as_deref()), (Some("Fix login"), Some("merged")));
    let m = parse_output(&pr, r#"{"title":"x","state":"OPEN","pull_request":{"merged_at":null}}"#).unwrap();
    assert_eq!(m.state.as_deref(), Some("open"));
    let long = format!(r#"{{"title":"{}","state":"open"}}"#, "t".repeat(500));
    assert_eq!(parse_output(&gh_target("https://github.com/o/r/issues/2"), &long).unwrap().title.unwrap().chars().count(), MAX_TITLE_CHARS);
    let d = gh_target("https://github.com/o/r/discussions/3");
    let m = parse_output(&d, r#"{"data":{"repository":{"discussion":{"title":"Q","closed":true}}}}"#).unwrap();
    assert_eq!((m.title.as_deref(), m.state.as_deref()), (Some("Q"), Some("closed")));
    assert!(parse_output(&d, r#"{"data":{"repository":{"discussion":null}}}"#).is_err());
    let c = gh_target("https://github.com/o/r/commit/0123456");
    let m = parse_output(&c, r#"{"commit":{"message":"First line\n\nbody"}}"#).unwrap();
    assert_eq!((m.title.as_deref(), m.state), (Some("First line"), None));
    assert!(parse_output(&pr, "not json").is_err());
}

/// A runner that answers `auth status` and counts every call.
fn fake(auth_ok: bool, answer: Result<&'static str, &'static str>, calls: Arc<AtomicUsize>) -> Runner {
    Arc::new(move |args: Vec<String>| {
        calls.fetch_add(1, Ordering::SeqCst);
        let r = if args.first().map(String::as_str) == Some("auth") {
            if auth_ok { Ok(String::new()) } else { Err("not logged in".to_string()) }
        } else {
            answer.map(String::from).map_err(String::from)
        };
        Box::pin(async move { r }) as BoxFuture<'static, Result<String, String>>
    })
}

#[tokio::test]
async fn availability_is_checked_once_and_cached() {
    let calls = Arc::new(AtomicUsize::new(0));
    let gh = Gh::with_runner(fake(true, Ok(r#"{"title":"T","state":"open"}"#), calls.clone()));
    let t = gh_target("https://github.com/o/r/issues/1");
    for _ in 0..3 {
        assert_eq!(gh.fetch(&t).await.unwrap().title.as_deref(), Some("T"));
    }
    assert_eq!(calls.load(Ordering::SeqCst), 1 + 3, "one auth check, three fetches");
    // Unavailable (not logged in): nothing is fetched, and that is cached too.
    let calls = Arc::new(AtomicUsize::new(0));
    let gh = Gh::with_runner(fake(false, Ok("{}"), calls.clone()));
    assert!(gh.fetch(&t).await.is_none());
    assert!(gh.fetch(&t).await.is_none());
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(Gh::disabled().fetch(&t).await.is_none());
}

struct Env {
    pins: Arc<Pins>,
    scope: Scope,
    projects: Arc<ProjectStore>,
    root: PathBuf,
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn env(tag: &str, gh: Arc<Gh>) -> Env {
    let root = std::env::temp_dir().join(format!("forge-gh-{tag}-{}", rand::random::<u32>()));
    let ws = root.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let projects = Arc::new(ProjectStore::open(&root.join("data")).unwrap());
    let p = projects.create("Demo", None, &ws, None).unwrap();
    let pins = Pins::new(projects.clone(), Events::new(projects.clone()), root.join("data"));
    pins.set_gh(gh);
    Env { pins, scope: Scope::Project(p.id), projects, root }
}

fn add(e: &Env, target: PinTarget) -> crate::pins::Pin {
    e.pins.add(&e.scope, NewPin { target: Some(target), ..Default::default() }, Actor::new(ActorKind::User, "ann"), None, &|_| true).unwrap().0
}

#[tokio::test]
async fn refresh_stores_meta_at_most_every_ten_minutes_and_keeps_old_facts_on_errors() {
    let calls = Arc::new(AtomicUsize::new(0));
    let e = env("refresh", Gh::with_runner(fake(true, Ok(r#"{"title":"Rework","state":"open"}"#), calls.clone())));
    let p = add(&e, gh_target("https://github.com/o/r/pull/7"));
    assert!(p.meta.is_none());
    let mut rx = e.projects.subscribe_changes();
    let r = e.pins.refresh(&e.scope, &p.id).await.unwrap();
    let m = r.meta.unwrap();
    assert_eq!((m.title.as_deref(), m.state.as_deref(), m.error), (Some("Rework"), Some("open"), None));
    assert!(m.fetched_at.is_some());
    assert_eq!(e.pins.get(&e.scope, &p.id).unwrap().meta.unwrap().title.as_deref(), Some("Rework"));
    assert_eq!(rx.try_recv().unwrap().reason, "pins");
    // Again within ten minutes: no call.
    let before = calls.load(Ordering::SeqCst);
    e.pins.refresh(&e.scope, &p.id).await.unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), before);
    // A pin that was fetched long ago, whose fetch now fails, keeps its title and state and gets the error.
    e.pins.set_meta(&e.scope, &p.id, PinMeta { title: Some("Old".into()), state: Some("merged".into()), fetched_at: Some(Utc::now() - chrono::Duration::minutes(11)), error: None }).unwrap();
    e.pins.set_gh(Gh::with_runner(fake(true, Err("HTTP 404"), Arc::new(AtomicUsize::new(0)))));
    let r = e.pins.refresh(&e.scope, &p.id).await.unwrap().meta.unwrap();
    assert_eq!((r.title.as_deref(), r.state.as_deref(), r.error.as_deref()), (Some("Old"), Some("merged"), Some("HTTP 404")));
}

#[tokio::test]
async fn pinning_never_depends_on_gh() {
    let e = env("off", Gh::disabled());
    let p = add(&e, gh_target("https://github.com/o/r/issues/1"));
    assert_eq!(e.pins.refresh(&e.scope, &p.id).await.unwrap().meta, None);
    let u = add(&e, PinTarget::Url { url: "https://example.com/x".into() });
    assert_eq!(e.pins.refresh(&e.scope, &u.id).await.unwrap().meta, None);
    assert!(matches!(e.pins.refresh(&e.scope, "pin_nope").await, Err(crate::pins::PinError::NotFound(_))));
}

#[tokio::test]
async fn spawn_enrich_fills_in_meta_in_the_background() {
    let e = env("spawn", Gh::with_runner(fake(true, Ok(r#"{"title":"Bg","state":"closed"}"#), Arc::new(AtomicUsize::new(0)))));
    let p = add(&e, gh_target("https://github.com/o/r/issues/9"));
    e.pins.spawn_enrich(&e.scope, &p);
    for _ in 0..100 {
        if e.pins.get(&e.scope, &p.id).unwrap().meta.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(e.pins.get(&e.scope, &p.id).unwrap().meta.unwrap().title.as_deref(), Some("Bg"));
}
