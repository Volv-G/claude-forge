use super::*;

use crate::projects::WorkerDefaults;

const QUICK: &str = "name: quick\ninputs:\n  - name: x\n    type: string\n    default: none\nnodes:\n  a:\n    task:\n      command: [\"powershell\", \"-NoProfile\", \"-Command\", \"exit 0\"]\n";
const SLOW: &str = "name: slow\nnodes:\n  a:\n    task:\n      command: [\"powershell\", \"-NoProfile\", \"-Command\", \"Start-Sleep -Seconds 60\"]\n";

struct Env {
    t: Arc<Triggers>,
    engine: Engine,
    chat: Arc<ChatManager>,
    project: String,
    root: PathBuf,
}

impl Drop for Env {
    fn drop(&mut self) {
        for r in self.engine.list_runs() {
            let _ = self.engine.cancel_run(&r.id, "test");
        }
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn env(tag: &str) -> Env {
    let root = std::env::temp_dir().join(format!("forge-trig-{tag}-{}", rand::random::<u32>()));
    let ws = root.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let engine = Engine::new(crate::engine::EngineConfig {
        data_dir: root.join("data"),
        pipeline_dirs: vec![],
        component_dirs: vec![],
        claude_bin: Some(root.join("no-such-claude")),
        max_parallel_agents: 1,
        max_parallel_tasks: 4,
        strip_api_key: true,
        default_workspace: ws.clone(),
    })
    .unwrap();
    let p = engine.projects().create("Demo", None, &ws, None).unwrap();
    engine.projects().save_pipeline(&p.id, "quick", QUICK).unwrap();
    engine.projects().save_pipeline(&p.id, "slow", SLOW).unwrap();
    engine.projects().define_worker(&p.id, WorkerDefaults { role: "r".into(), ..Default::default() }, "coder").unwrap();
    let chat = ChatManager::new(engine.clone());
    chat.set_mcp_base("http://127.0.0.1:1".into());
    let t = Triggers::new(engine.clone(), chat.clone());
    Env { t, engine, chat, project: p.id, root }
}

fn run_trigger(name: &str, pipeline: &str, source: Value) -> Value {
    json!({"name": name, "source": source, "target": {"kind": "run", "pipeline": pipeline, "arguments": {}}})
}

fn utc(s: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
}

#[test]
fn every_and_cron_parsing() {
    assert_eq!(parse_every("30s").unwrap(), 30);
    assert_eq!(parse_every("15m").unwrap(), 900);
    assert_eq!(parse_every("2h").unwrap(), 7200);
    assert_eq!(parse_every("1d").unwrap(), 86400);
    assert!(parse_every("29s").unwrap_err().contains("at least 30s"));
    assert!(parse_every("10").unwrap_err().contains("invalid `every`"));
    assert!(parse_every("abc").is_err() && parse_every("5x").is_err() && parse_every("").is_err());
    assert!(parse_cron("*/5 * * * *").is_ok());
    assert!(parse_cron("0 9 * * mon-fri").is_ok());
    assert!(parse_cron("* * * *").unwrap_err().contains("expected 5 fields"));
    assert!(parse_cron("0 0 9 * * *").unwrap_err().contains("expected 5 fields"));
    assert!(parse_cron("61 * * * *").unwrap_err().contains("invalid cron"));
    assert!(Schedule::new(Some("* * * * *"), Some("1m"), None).is_err());
    assert!(Schedule::new(None, None, None).is_err());
    assert!(Schedule::new(Some("* * * * *"), None, Some("Mars/Base")).unwrap_err().contains("unknown timezone"));
}

#[test]
fn next_times_across_dst_and_timezones() {
    let ny = Schedule::new(Some("0 9 * * *"), None, Some("America/New_York")).unwrap();
    // EST (UTC-5) before the change on 2026-03-08, EDT (UTC-4) after.
    assert_eq!(ny.next_after(utc("2026-03-07T15:00:00Z")), Some(utc("2026-03-08T13:00:00Z")));
    assert_eq!(ny.next_after(utc("2026-03-08T15:00:00Z")), Some(utc("2026-03-09T13:00:00Z")));
    assert_eq!(ny.next_after(utc("2026-03-07T10:00:00Z")), Some(utc("2026-03-07T14:00:00Z")));
    // Back to standard time on 2026-11-01.
    assert_eq!(ny.next_after(utc("2026-10-31T14:00:00Z")), Some(utc("2026-11-01T14:00:00Z")));
    // A time inside the spring-forward gap still gives a later time, once a day.
    let gap = Schedule::new(Some("30 2 * * *"), None, Some("America/New_York")).unwrap();
    let after = utc("2026-03-08T00:00:00Z");
    let n1 = gap.next_after(after).unwrap();
    assert!(n1 > after && n1 < after + chrono::Duration::hours(48), "{n1}");
    assert!(gap.next_after(n1).unwrap() > n1);
    let berlin = Schedule::new(Some("0 0 * * *"), None, Some("Europe/Berlin")).unwrap();
    assert_eq!(berlin.next_after(utc("2026-06-01T12:00:00Z")), Some(utc("2026-06-01T22:00:00Z")));
    assert_eq!(berlin.next_after(utc("2026-01-01T12:00:00Z")), Some(utc("2026-01-01T23:00:00Z")));
    let every = Schedule::new(None, Some("90s"), Some("UTC")).unwrap();
    assert_eq!(every.next_after(utc("2026-01-01T00:00:00Z")), Some(utc("2026-01-01T00:01:30Z")));
    assert_eq!(every.count_between(utc("2026-01-01T00:00:00Z"), utc("2026-01-01T00:10:00Z"), 100), 6);
    let hourly = Schedule::new(Some("0 * * * *"), None, Some("UTC")).unwrap();
    assert_eq!(hourly.count_between(utc("2026-01-01T00:30:00Z"), utc("2026-01-01T03:30:00Z"), 100), 3);
    assert_eq!(hourly.count_between(utc("2026-01-01T00:30:00Z"), utc("2026-01-01T03:30:00Z"), 2), 2);
    assert!(local_tz().name().len() > 1);
}

#[test]
fn templates_render_and_validate() {
    let ctx = json!({
        "event": {"type": "run.failed", "data": {"run_id": "r1", "items": [{"n": 7}], "ok": true}, "actor": {"name": "forge"}},
        "body": {"ref": "refs/heads/main", "n": 3}, "headers": {"x-github-event": "push"}, "query": {"q": "1"},
    });
    assert_eq!(render_string("{{ event.type }} {{ event.data.run_id }} by {{ event.actor.name }}", &ctx).unwrap(), "run.failed r1 by forge");
    assert_eq!(render_value("{{ body.n }}", &ctx).unwrap(), json!(3));
    assert_eq!(render_value("{{ event.data.ok }}", &ctx).unwrap(), json!(true));
    assert_eq!(render_value("n={{ body.n }}", &ctx).unwrap(), json!("n=3"));
    assert_eq!(render_string("{{ event.data.items[0].n }}|{{ headers.X-GitHub-Event }}|{{ query.q }}|{{ body.missing }}.", &ctx).unwrap(), "7|push|1|.");
    assert_eq!(render_string("lit {{{{ x", &ctx).unwrap(), "lit {{ x");
    assert_eq!(render_json(&json!({"a": ["{{ body.n }}", 5], "b": {"c": "{{ body.ref }}"}}), &ctx).unwrap(), json!({"a": [3, 5], "b": {"c": "refs/heads/main"}}));
    assert!(validate_template("{{ event.type }}", false).is_ok());
    assert!(validate_template("{{ body.x }}", true).is_ok());
    assert!(validate_template("{{ body.x }}", false).unwrap_err().contains("only available in webhook"));
    assert!(validate_template("{{ oops.x }}", true).unwrap_err().contains("unknown variable `oops`"));
    assert!(validate_template("{{ event.type", true).unwrap_err().contains("unclosed"));
    assert!(validate_template("{{ }}", true).unwrap_err().contains("empty"));
    assert!(validate_template("{{ event.a[x] }}", true).is_err());
}

fn ev(project: &str, ty: &str, kind: EventSourceKind, sid: Option<&str>, data: Value) -> ForgeEvent {
    ForgeEvent::new(project, EventSource::new(kind, sid.map(String::from)), ty, data)
}

#[test]
fn event_filters() {
    let src = |t: &str, k: Option<&str>, i: Option<&str>, f: Vec<Filter>| Source::Event { event_type: t.into(), source_kind: k.map(String::from), source_id: i.map(String::from), filters: f };
    let e = ev("p", "run.failed", EventSourceKind::Run, Some("r1"), json!({"pipeline": "dev", "n": 3, "list": [{"a": 1}]}));
    assert!(event_matches(&src("run.failed", None, None, vec![]), &e));
    assert!(event_matches(&src("run.", None, None, vec![]), &e));
    assert!(!event_matches(&src("run.finished", None, None, vec![]), &e));
    assert!(!event_matches(&src("run.fail", None, None, vec![]), &e), "exact names don't prefix-match");
    assert!(!event_matches(&src("page.", None, None, vec![]), &e));
    assert!(event_matches(&src("run.", Some("run"), Some("r1"), vec![]), &e));
    assert!(!event_matches(&src("run.", Some("page"), None, vec![]), &e));
    assert!(!event_matches(&src("run.", None, Some("r2"), vec![]), &e));
    let f = |p: &str, v: Value| Filter { path: p.into(), equals: v };
    assert!(event_matches(&src("run.", None, None, vec![f("pipeline", json!("dev")), f("list[0].a", json!(1))]), &e));
    assert!(!event_matches(&src("run.", None, None, vec![f("pipeline", json!("other"))]), &e));
    assert!(!event_matches(&src("run.", None, None, vec![f("nope", json!(1))]), &e));
    assert!(event_matches(&src("run.", None, None, vec![f("n", json!("3"))]), &e));
    assert!(!event_matches(&Source::Manual, &e));
}

#[test]
fn webhook_auth_methods() {
    let secret = "s3cret-value-s3cret-value-s3cret-value";
    let body = br#"{"a":1}"#;
    assert_eq!(verify_webhook(secret, None, &Presented::default(), body), None);
    assert_eq!(verify_webhook(secret, None, &Presented { secret_header: Some(secret), ..Default::default() }, body), Some("secret"));
    assert_eq!(verify_webhook(secret, None, &Presented { authorization: Some(&format!("Bearer {secret}")), ..Default::default() }, body), Some("secret"));
    assert_eq!(verify_webhook(secret, None, &Presented { query_secret: Some(secret), ..Default::default() }, body), Some("secret"));
    assert_eq!(verify_webhook(secret, None, &Presented { secret_header: Some("wrong"), ..Default::default() }, body), None);
    assert_eq!(verify_webhook(secret, None, &Presented { authorization: Some(secret), ..Default::default() }, body), None, "Bearer prefix is required");
    assert_eq!(verify_webhook("", None, &Presented { secret_header: Some(""), ..Default::default() }, body), None, "an empty secret never matches");
    // GitHub signature.
    let gh = "gh-secret";
    let sig = hmac_hex(gh, body);
    let good = format!("sha256={sig}");
    fn p(s: &str) -> Presented<'_> {
        Presented { github_signature: Some(s), ..Default::default() }
    }
    assert_eq!(verify_webhook(secret, Some(gh), &p(&good), body), Some("github"));
    assert_eq!(verify_webhook(secret, Some(gh), &p(&good), b"tampered"), None);
    assert_eq!(verify_webhook(secret, Some("other"), &p(&good), body), None);
    assert_eq!(verify_webhook(secret, None, &p(&good), body), None, "no github_secret configured");
    assert_eq!(verify_webhook(secret, Some(gh), &p(&sig), body), None, "needs the sha256= prefix");
    assert_eq!(verify_webhook(secret, Some(gh), &p("sha256=zz"), body), None);
    assert_eq!(verify_webhook(secret, Some(gh), &p("sha256=00"), body), None);
    assert!(github_signature_valid(gh, &good, body));
    // Constant-time helper: equal strings, different strings and different lengths.
    assert!(ct_eq("abc", "abc") && !ct_eq("abc", "abd") && !ct_eq("abc", "abcd") && !ct_eq("", "a"));
}

fn hmac_hex(secret: &str, body: &[u8]) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(body);
    mac.finalize().into_bytes().iter().map(|b| format!("{b:02x}")).collect()
}

#[tokio::test]
async fn crud_and_validation() {
    let e = env("crud");
    let p = &e.project;
    let t = e.t.create(p, run_trigger("Nightly tests", "quick", json!({"kind": "schedule", "cron": "0 3 * * *", "timezone": "UTC"})), "ann").unwrap();
    assert_eq!(t.id, "nightly-tests");
    assert!(t.enabled && t.overlap == Overlap::Skip && t.caps == Caps::default());
    assert_eq!(t.created_by.as_deref(), Some("ann"));
    let t2 = e.t.create(p, run_trigger("Nightly tests", "quick", json!({"kind": "manual"})), "ann").unwrap();
    assert_eq!(t2.id, "nightly-tests-2");
    assert!(matches!(e.t.create(p, json!({"id": "nightly-tests", "name": "x", "source": {"kind": "manual"}, "target": {"kind": "prime", "message": "hi"}}), "a"), Err(TriggerError::Conflict(_))));
    // Webhook: the secret is generated (>= 32 bytes) and masked in views.
    let w = e.t.create(p, run_trigger("Hook", "quick", json!({"kind": "webhook", "secret": "mine", "github_secret": "ghs-1234567"})), "ann").unwrap();
    let Source::Webhook { secret, .. } = &w.source else { panic!() };
    assert!(secret.len() >= 64 && secret != "mine");
    assert_eq!(e.t.view(p, &w, true)["source"]["secret"], json!(secret));
    let masked = e.t.view(p, &e.t.get(p, "hook").unwrap(), false);
    let ms = masked["source"]["secret"].as_str().unwrap();
    assert!(ms.starts_with('…') && ms.chars().count() == 5 && secret.ends_with(&ms['…'.len_utf8()..]), "{ms}");
    assert_eq!(masked["source"]["github_secret"], "…4567");
    assert_eq!(masked["webhook_path"], format!("hooks/{p}/hook"));
    let sched_view = e.t.view(p, &e.t.get(p, "nightly-tests").unwrap(), false);
    assert_eq!(sched_view["source"]["timezone_effective"], "UTC");
    // Update keeps the secret; regenerate changes it.
    let u = e.t.update(p, "hook", json!({"enabled": false, "source": {"kind": "webhook", "github_secret": "…4567"}})).unwrap();
    assert!(!u.enabled);
    assert_eq!(u.source, w.source, "secret and masked github secret are kept");
    let r = e.t.regenerate_secret(p, "hook").unwrap();
    assert_ne!(r.source, w.source);
    assert!(matches!(e.t.regenerate_secret(p, "nightly-tests"), Err(TriggerError::Invalid(_))));
    // Errors are precise.
    let err = |input: Value| e.t.create(p, input, "a").unwrap_err().to_string();
    assert!(err(run_trigger("x", "quick", json!({"kind": "schedule", "cron": "bad"}))).contains("invalid cron `bad`"));
    assert!(err(run_trigger("x", "quick", json!({"kind": "schedule", "every": "5s"}))).contains("at least 30s"));
    assert!(err(run_trigger("x", "quick", json!({"kind": "schedule", "cron": "* * * * *", "timezone": "Nope/Zone"}))).contains("unknown timezone `Nope/Zone`"));
    assert!(err(run_trigger("x", "nosuch", json!({"kind": "manual"}))).contains("pipeline `nosuch` not found"));
    assert!(err(json!({"name": "x", "source": {"kind": "manual"}, "target": {"kind": "run", "pipeline": "quick", "arguments": {"zzz": 1}}})).contains("has no input `zzz`"));
    assert!(err(json!({"name": "x", "source": {"kind": "manual"}, "target": {"kind": "worker", "name": "ghost", "message": "m"}})).contains("worker `ghost` not found"));
    assert!(err(json!({"name": "x", "source": {"kind": "manual"}, "target": {"kind": "worker", "name": "coder", "worktree": "coder/none", "message": "m"}})).contains("worktree `coder/none` not found"));
    assert!(err(json!({"name": "x", "source": {"kind": "manual"}, "target": {"kind": "prime", "message": "{{ event.type"}})).contains("unclosed"));
    assert!(err(json!({"name": "x", "source": {"kind": "manual"}, "target": {"kind": "prime", "message": "{{ body.a }}"}})).contains("only available in webhook"));
    assert!(err(json!({"name": "x", "source": {"kind": "event", "type": "Bad Type"}, "target": {"kind": "prime", "message": "m"}})).contains("invalid event type"));
    assert!(err(json!({"name": "x", "source": {"kind": "event", "type": "run.", "source_kind": "zzz"}, "target": {"kind": "prime", "message": "m"}})).contains("unknown source_kind"));
    assert!(err(json!({"name": "x", "source": {"kind": "manual"}, "target": {"kind": "prime", "message": "m"}, "caps": {"max_firings_per_day": 0}})).contains("max_firings_per_day"));
    assert!(err(json!({"name": "", "source": {"kind": "manual"}, "target": {"kind": "prime", "message": "m"}})).contains("name"));
    assert!(err(json!({"name": "x", "source": {"kind": "teleport"}, "target": {"kind": "prime", "message": "m"}})).contains("invalid trigger"));
    assert!(e.t.create("nosuch", json!({}), "a").is_err());
    // Event triggers: exact and prefix names are fine.
    e.t.create(p, json!({"name": "Fails", "source": {"kind": "event", "type": "run.failed", "where": [{"path": "pipeline", "equals": "quick"}]}, "target": {"kind": "prime", "message": "{{ event.data.run_id }} failed"}}), "a").unwrap();
    e.t.create(p, json!({"name": "Pages", "source": {"kind": "event", "type": "page."}, "target": {"kind": "prime", "message": "m"}}), "a").unwrap();
    assert_eq!(e.t.list(p).len(), 5);
    e.t.delete(p, "pages").unwrap();
    assert!(matches!(e.t.delete(p, "pages"), Err(TriggerError::NotFound(_))));
    assert_eq!(e.t.list(p).len(), 4);
}

#[tokio::test]
async fn missed_schedule_times_are_skipped_and_logged_once() {
    let e = env("missed");
    let p = &e.project;
    let t = e.t.create(p, run_trigger("Often", "quick", json!({"kind": "schedule", "every": "1m"})), "a").unwrap();
    // The server was down for ten minutes.
    e.t.set_tick(p, &t.id, Utc::now() - chrono::Duration::minutes(10));
    let next = e.t.scheduler_pass(Utc::now()).unwrap();
    assert!(next > Utc::now());
    let h = e.t.history(p, &t.id, 10).unwrap();
    assert_eq!(h.len(), 1, "{h:?}");
    assert_eq!(h[0].outcome.status, "skipped");
    assert!(h[0].outcome.reason.as_deref().unwrap().contains("missed 10 scheduled time(s)"), "{h:?}");
    assert!(e.engine.list_runs().is_empty(), "missed times are not replayed");
    // Not logged again.
    e.t.scheduler_pass(Utc::now());
    assert_eq!(e.t.history(p, &t.id, 10).unwrap().len(), 1);
    // A tick that is due fires once, even if several intervals passed.
    assert!(e.t.scheduler_pass(Utc::now() + chrono::Duration::minutes(5)).is_some());
    let h = e.t.history(p, &t.id, 10).unwrap();
    assert_eq!(h.len(), 2);
    assert_eq!(h[0].outcome.status, "started");
    assert_eq!(h[0].source["kind"], "schedule");
    assert_eq!(e.engine.list_runs().len(), 1);
    // Paused triggers are not served.
    e.t.update(p, &t.id, json!({"enabled": false})).unwrap();
    e.t.scheduler_pass(Utc::now() + chrono::Duration::minutes(30));
    assert_eq!(e.t.history(p, &t.id, 10).unwrap().len(), 2);
}

#[tokio::test]
async fn overlap_skip_queue_parallel() {
    let e = env("overlap");
    let p = &e.project;
    let mk = |name: &str, overlap: &str| {
        let mut v = run_trigger(name, "slow", json!({"kind": "manual"}));
        v["overlap"] = json!(overlap);
        e.t.create(p, v, "a").unwrap()
    };
    let fire = |id: &str| e.t.fire(p, id, FireInput::manual(p, id, "ann", Value::Null)).unwrap();
    // skip (the default)
    let skip = mk("S", "skip");
    let first = fire(&skip.id);
    assert_eq!(first.status, "started");
    let second = fire(&skip.id);
    assert_eq!(second.status, "skipped");
    assert!(second.reason.unwrap().starts_with("overlap"));
    // queue: one pending firing is held, the next is skipped; the held one starts when the run ends.
    let queue = mk("Q", "queue");
    let q1 = fire(&queue.id);
    assert_eq!(q1.status, "started");
    assert_eq!(fire(&queue.id).status, "queued");
    let third = fire(&queue.id);
    assert_eq!(third.status, "skipped");
    assert!(third.reason.unwrap().contains("already waiting"));
    let run_id = q1.run_id.unwrap();
    e.engine.cancel_run(&run_id, "test").unwrap();
    for _ in 0..600 {
        if e.engine.get_run(&run_id).unwrap().status != crate::RunStatus::Running {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    e.t.on_event(&ev(p, "run.cancelled", EventSourceKind::Run, Some(&run_id), json!({})));
    let h = e.t.history(p, &queue.id, 10).unwrap();
    assert_eq!(h[0].outcome.status, "started", "the held firing started: {h:?}");
    assert!(e.t.pending.lock().unwrap().is_empty());
    // parallel: always starts
    let par = mk("P", "parallel");
    assert_eq!(fire(&par.id).status, "started");
    assert_eq!(fire(&par.id).status, "started");
    // Runs carry the trigger (loop guard) and say who started them.
    let r = e.engine.get_run(&first.run_id.unwrap()).unwrap();
    assert_eq!(r.trigger, Some(TriggerCause { trigger: skip.id.clone(), depth: 1 }));
    assert_eq!(r.created_by.as_deref(), Some("trigger:s"));
    assert_eq!(r.origin, Some(crate::model::RunOrigin::Trigger));
}

#[tokio::test]
async fn caps_pause_the_trigger_and_post_a_notice() {
    let e = env("caps");
    let p = &e.project;
    let mut v = run_trigger("Capped", "quick", json!({"kind": "manual"}));
    v["caps"] = json!({"max_firings_per_day": 2});
    v["overlap"] = json!("parallel");
    let t = e.t.create(p, v, "a").unwrap();
    let fire = |id: &str| e.t.fire(p, id, FireInput::event(&ev(p, "thing.happened", EventSourceKind::Manual, None, json!({})))).unwrap();
    assert_eq!(fire(&t.id).status, "started");
    assert_eq!(fire(&t.id).status, "started");
    let third = fire(&t.id);
    assert_eq!(third.status, "skipped");
    assert!(third.reason.as_deref().unwrap().contains("2 firings per day reached"), "{third:?}");
    assert!(!e.t.get(p, &t.id).unwrap().enabled, "paused");
    let (_, entries) = e.chat.entries(p).unwrap();
    assert!(entries.iter().any(|x| matches!(&x.body, crate::LogBody::Notice { text, level, .. } if text.contains("Capped") && text.contains("paused") && level == "warning")));
    // Manual firings bypass the cap (and leave the trigger paused).
    let manual = e.t.fire(p, &t.id, FireInput::manual(p, &t.id, "ann", Value::Null)).unwrap();
    assert_eq!(manual.status, "started");
    assert!(!e.t.get(p, &t.id).unwrap().enabled);
    // Without caps nothing limits it.
    let u = e.t.create(p, json!({"name": "Free", "source": {"kind": "manual"}, "target": {"kind": "run", "pipeline": "quick", "arguments": {}}, "overlap": "parallel"}), "a").unwrap();
    for _ in 0..5 {
        assert_eq!(fire(&u.id).status, "started");
    }
}

#[tokio::test]
async fn event_triggers_and_the_loop_guard() {
    let e = env("loop");
    let p = &e.project;
    let a = e
        .t
        .create(p, json!({"name": "A", "overlap": "parallel", "source": {"kind": "event", "type": "thing.happened"}, "target": {"kind": "run", "pipeline": "quick", "arguments": {"x": "{{ event.data.what }}"}}}), "a")
        .unwrap();
    let plain = ev(p, "thing.happened", EventSourceKind::Manual, None, json!({"what": "hello"}));
    e.t.on_event(&plain);
    let h = e.t.history(p, &a.id, 10).unwrap();
    assert_eq!(h.len(), 1);
    assert_eq!(h[0].outcome.status, "started");
    assert_eq!(h[0].source["event_type"], "thing.happened");
    let run = e.engine.get_run(h[0].outcome.run_id.as_ref().unwrap()).unwrap();
    assert_eq!(run.arguments["x"], "hello", "event data rendered into arguments");
    assert_eq!(run.trigger, Some(TriggerCause { trigger: "a".into(), depth: 1 }));
    // An event the trigger caused itself never fires it again.
    let own = ev(p, "thing.happened", EventSourceKind::Run, Some("r"), json!({})).with_cause(Some(TriggerCause { trigger: "a".into(), depth: 1 }));
    e.t.on_event(&own);
    assert_eq!(e.t.history(p, &a.id, 10).unwrap().len(), 1);
    // Another trigger's event fires it one level deeper; the chain stops at depth 5.
    let other = ev(p, "thing.happened", EventSourceKind::Run, Some("r"), json!({})).with_cause(Some(TriggerCause { trigger: "zz".into(), depth: 3 }));
    e.t.on_event(&other);
    let h = e.t.history(p, &a.id, 10).unwrap();
    assert_eq!(h.len(), 2);
    let r = e.engine.get_run(h[0].outcome.run_id.as_ref().unwrap()).unwrap();
    assert_eq!(r.trigger.unwrap().depth, 4);
    let deep = ev(p, "thing.happened", EventSourceKind::Run, Some("r"), json!({})).with_cause(Some(TriggerCause { trigger: "zz".into(), depth: 5 }));
    e.t.on_event(&deep);
    let h = e.t.history(p, &a.id, 10).unwrap();
    assert_eq!(h.len(), 3);
    assert_eq!(h[0].outcome.status, "skipped");
    assert!(h[0].outcome.reason.as_deref().unwrap().contains("loop guard"));
    // Disabled triggers don't react; unrelated events are ignored.
    e.t.update(p, &a.id, json!({"enabled": false})).unwrap();
    e.t.on_event(&plain);
    e.t.on_event(&ev(p, "other.thing", EventSourceKind::Manual, None, json!({})));
    assert_eq!(e.t.history(p, &a.id, 10).unwrap().len(), 3);
    // trigger.fired events are published with the cause.
    let evs = e.engine.events().recent(p, 50, &crate::events::EventFilter { type_prefix: Some("trigger.fired".into()), source: Some(EventSourceKind::System) });
    assert!(evs.len() >= 2);
    assert_eq!(evs[0].data["trigger"], "a");
    assert_eq!(evs[0].cause.as_ref().map(|c| c.trigger.as_str()), Some("a"));
}

fn wh(headers: &[(&str, &str)], query: &[(&str, &str)], body: &str) -> WebhookRequest {
    WebhookRequest {
        method: "POST".into(),
        headers: headers.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
        query: query.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
        body: body.as_bytes().to_vec(),
    }
}

#[tokio::test]
async fn webhook_endpoint_logic() {
    let e = env("hook");
    let p = &e.project;
    let t = e
        .t
        .create(p, json!({"name": "Hook", "overlap": "parallel", "source": {"kind": "webhook"}, "target": {"kind": "run", "pipeline": "quick", "arguments": {"x": "{{ body.repo }}:{{ headers.x-github-event }}:{{ query.branch }}"}}}), "a")
        .unwrap();
    let Source::Webhook { secret, .. } = t.source.clone() else { panic!() };
    let json_ct = [("content-type", "application/json")];
    // Unknown trigger / not a webhook: 404.
    assert_eq!(e.t.webhook(p, "nope", wh(&[], &[], "")), WebhookResult::NotFound);
    let m = e.t.create(p, json!({"name": "M", "source": {"kind": "manual"}, "target": {"kind": "prime", "message": "m"}}), "a").unwrap();
    assert_eq!(e.t.webhook(p, &m.id, wh(&[], &[], "")), WebhookResult::NotFound);
    // Auth: none / wrong: 401; header, bearer, query: accepted.
    assert_eq!(e.t.webhook(p, "hook", wh(&json_ct, &[], "{}")), WebhookResult::Unauthorized);
    assert_eq!(e.t.webhook(p, "hook", wh(&[("x-forge-secret", "wrong")], &[], "{}")), WebhookResult::Unauthorized);
    let hdr = [("x-forge-secret", secret.as_str()), ("content-type", "application/json"), ("x-github-event", "push")];
    let WebhookResult::Accepted(o) = e.t.webhook(p, "hook", wh(&hdr, &[("branch", "main"), ("secret", &secret)], r#"{"repo": "forge"}"#)) else { panic!() };
    assert_eq!(o.status, "started");
    let run = e.engine.get_run(o.run_id.as_ref().unwrap()).unwrap();
    assert_eq!(run.arguments["x"], "forge:push:main", "body, headers and query reach the arguments");
    let bearer = format!("Bearer {secret}");
    assert!(matches!(e.t.webhook(p, "hook", wh(&[("authorization", &bearer), ("content-type", "text/plain")], &[], "plain text")), WebhookResult::Accepted(_)));
    assert!(matches!(e.t.webhook(p, "hook", wh(&[], &[("secret", &secret)], "")), WebhookResult::Accepted(_)));
    // Bad JSON with a json content type: 400.
    assert!(matches!(e.t.webhook(p, "hook", wh(&[("x-forge-secret", &secret), ("content-type", "application/json")], &[], "{nope")), WebhookResult::BadRequest(_)));
    // History records the source details, never the secret.
    let h = e.t.history(p, "hook", 20).unwrap();
    let first = h.iter().rev().find(|x| x.outcome.status == "started").unwrap();
    assert_eq!(first.source["method"], "POST");
    assert_eq!(first.source["content_type"], "application/json");
    assert_eq!(first.source["body_size"], 17);
    assert_eq!(first.source["verified"], true);
    assert!(!serde_json::to_string(&h).unwrap().contains(&secret));
    let published = e.engine.events().recent(p, 100, &crate::events::EventFilter::default());
    assert!(!serde_json::to_string(&published).unwrap().contains(&secret));
    // Paused: 409 (and logged as skipped).
    e.t.update(p, "hook", json!({"enabled": false})).unwrap();
    assert_eq!(e.t.webhook(p, "hook", wh(&[("x-forge-secret", &secret)], &[], "")), WebhookResult::Disabled);
    assert_eq!(e.t.history(p, "hook", 1).unwrap()[0].outcome.reason.as_deref(), Some("disabled"));
}

#[tokio::test]
async fn webhook_rate_limit_and_github_signature() {
    let e = env("rate");
    let p = &e.project;
    let t = e.t.create(p, json!({"name": "Hook", "source": {"kind": "webhook", "github_secret": "ghs-secret"}, "target": {"kind": "prime", "message": "{{ body.zen }}"}}), "a").unwrap();
    let Source::Webhook { secret, .. } = t.source.clone() else { panic!() };
    let body = r#"{"zen":"keep it simple"}"#;
    let sig = format!("sha256={}", hmac_hex("ghs-secret", body.as_bytes()));
    let ct = ("content-type", "application/json");
    assert!(matches!(e.t.webhook(p, "hook", wh(&[ct, ("x-hub-signature-256", &sig)], &[], body)), WebhookResult::Accepted(o) if o.status == "delivered"));
    assert_eq!(e.t.webhook(p, "hook", wh(&[ct, ("x-hub-signature-256", &sig)], &[], r#"{"zen":"tampered"}"#)), WebhookResult::Unauthorized);
    assert_eq!(e.t.webhook(p, "hook", wh(&[ct, ("x-hub-signature-256", "sha256=abcd")], &[], body)), WebhookResult::Unauthorized);
    // Rate limit: 60 per minute per trigger (one is used above), then 429.
    let mut accepted = 1;
    let mut limited = false;
    for _ in 0..70 {
        match e.t.webhook(p, "hook", wh(&[("x-forge-secret", &secret), ct], &[], body)) {
            WebhookResult::Accepted(_) => accepted += 1,
            WebhookResult::RateLimited => {
                limited = true;
                break;
            }
            other => panic!("{other:?}"),
        }
    }
    assert!(limited);
    assert_eq!(accepted, WEBHOOK_RATE_PER_MIN);
    // Failed attempts are limited too (2 failures happened above).
    let mut fails = 2;
    loop {
        match e.t.webhook(p, "hook", wh(&[("x-forge-secret", "bad")], &[], "")) {
            WebhookResult::Unauthorized => fails += 1,
            WebhookResult::RateLimited => break,
            other => panic!("{other:?}"),
        }
        assert!(fails < 100);
    }
    assert_eq!(fails, WEBHOOK_FAIL_PER_MIN);
}

#[tokio::test]
async fn worker_target_fires_a_worker_turn_run() {
    let e = env("worker");
    let p = &e.project;
    let t = e
        .t
        .create(p, json!({"name": "Ask coder", "source": {"kind": "manual"}, "target": {"kind": "worker", "name": "coder", "message": "look at {{ event.data.what }}"}}), "a")
        .unwrap();
    let o = e.t.fire(p, &t.id, FireInput::manual(p, &t.id, "ann", json!({"what": "the build"}))).unwrap();
    assert_eq!(o.status, "started", "{o:?}");
    let run = e.engine.get_run(o.run_id.as_ref().unwrap()).unwrap();
    let prompt = run.arguments["message"].as_str().unwrap();
    assert!(prompt.contains("look at the build") && prompt.starts_with("[event trigger.manual"), "{prompt}");
    assert_eq!(run.trigger, Some(TriggerCause { trigger: t.id.clone(), depth: 1 }));
    let (nodes, _) = run.spec.as_graph().unwrap();
    assert_eq!(nodes["turn"].agent.as_ref().unwrap().worker.as_deref(), Some("coder"));
    assert_eq!(e.t.read_history(p, &t.id, 1)[0].outcome.run_id, o.run_id);
}

#[tokio::test]
async fn prime_target_delivers_the_event() {
    let e = env("prime");
    let p = &e.project;
    let t = e
        .t
        .create(p, json!({"name": "Tell prime", "source": {"kind": "event", "type": "run.failed"}, "target": {"kind": "prime", "message": "Run {{ event.data.run_id }} failed, look into it"}}), "a")
        .unwrap();
    e.t.on_event(&ev(p, "run.failed", EventSourceKind::Run, Some("r9"), json!({"run_id": "r9"})));
    let h = e.t.history(p, &t.id, 5).unwrap();
    assert_eq!(h[0].outcome.status, "delivered", "{h:?}");
    assert_eq!(e.t.prime_cause(p), Some(TriggerCause { trigger: t.id.clone(), depth: 1 }));
    assert_eq!(e.t.prime_cause("other"), None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn simultaneous_firings_cannot_both_start_under_skip() {
    let e = env("race");
    let p = &e.project;
    let t = e.t.create(p, run_trigger("Racy", "slow", json!({"kind": "manual"})), "a").unwrap();
    for _round in 0..3 {
        let barrier = Arc::new(std::sync::Barrier::new(8));
        let handles: Vec<_> = (0..8)
            .map(|_| {
                let (tr, b, p, id, rt) = (e.t.clone(), barrier.clone(), p.clone(), t.id.clone(), tokio::runtime::Handle::current());
                std::thread::spawn(move || {
                    let _guard = rt.enter();
                    b.wait();
                    tr.fire(&p, &id, FireInput::manual(&p, &id, "ann", Value::Null)).unwrap()
                })
            })
            .collect();
        let outcomes: Vec<Outcome> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        let started = outcomes.iter().filter(|o| o.status == "started").count();
        // The first round starts exactly one run; later rounds find it still running.
        assert!(started <= 1, "{outcomes:?}");
        assert_eq!(outcomes.iter().filter(|o| o.status == "skipped").count(), 8 - started);
    }
    assert_eq!(e.engine.list_runs().len(), 1);
}

#[tokio::test]
async fn page_events_reach_workers_and_match_event_triggers() {
    let e = env("page");
    let p = &e.project;
    let page_ev = |targets: Vec<Target>| {
        ForgeEvent::new(p, EventSource::new(EventSourceKind::Page, Some("home".into())), "page.click", json!({"el": "ok", "n": 2}))
            .with_actor(Actor::new(crate::events::ActorKind::Guest, "gina"))
            .with_targets(targets)
    };
    // A page event with a worker target starts a worker-turn run.
    let ev1 = page_ev(vec![Target::Worker { name: "coder".into(), worktree: None }]);
    let out = e.chat.deliver(p, &ev1.targets[0], AgentMessage { text: "clicked".into(), images: vec![] }, &ev1).unwrap();
    assert_eq!(out, DeliveryOutcome::Started);
    let runs = e.engine.list_runs();
    assert_eq!(runs.len(), 1);
    let run = e.engine.get_run(&runs[0].id).unwrap();
    let prompt = run.arguments["message"].as_str().unwrap();
    assert!(prompt.starts_with("[event page.click from page/home by gina (guest)] clicked"), "{prompt}");
    assert_eq!(run.spec.as_graph().unwrap().0["turn"].agent.as_ref().unwrap().worker.as_deref(), Some("coder"));
    // And through the bus: published page events with a worker target are delivered automatically.
    let before = e.engine.list_runs().len();
    e.engine.events().publish(page_ev(vec![Target::Worker { name: "coder".into(), worktree: None }])).unwrap();
    for _ in 0..600 {
        if e.engine.list_runs().len() > before {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(e.engine.list_runs().len(), before + 1);
    // Event triggers match page.* events (prefix and exact, with a data filter).
    let t = e
        .t
        .create(p, json!({"name": "Pages", "overlap": "parallel", "source": {"kind": "event", "type": "page.", "source_kind": "page", "source_id": "home", "where": [{"path": "n", "equals": 2}]}, "target": {"kind": "run", "pipeline": "quick", "arguments": {"x": "{{ event.data.el }} by {{ event.actor.name }}"}}}), "a")
        .unwrap();
    e.t.on_event(&page_ev(vec![]));
    let h = e.t.history(p, &t.id, 5).unwrap();
    assert_eq!(h[0].outcome.status, "started", "{h:?}");
    assert_eq!(e.engine.get_run(h[0].outcome.run_id.as_ref().unwrap()).unwrap().arguments["x"], "ok by gina");
    let mut other = page_ev(vec![]);
    other.data = json!({"el": "ok", "n": 3});
    e.t.on_event(&other);
    assert_eq!(e.t.history(p, &t.id, 5).unwrap().len(), 1);
}

#[tokio::test]
async fn releasing_the_reservation_starts_the_held_firing() {
    let e = env("release");
    let p = &e.project;
    let mut v = run_trigger("Q", "slow", json!({"kind": "manual"}));
    v["overlap"] = json!("queue");
    let t = e.t.create(p, v, "a").unwrap();
    let key = (p.clone(), t.id.clone());
    let held = || FireInput::manual(p, &t.id, "ann", Value::Null);

    // A run that is really running keeps the list non-empty: nothing to release yet.
    let running = e.t.fire(p, &t.id, held()).unwrap();
    assert_eq!(running.status, "started");
    e.t.running.lock().unwrap().get_mut(&key).unwrap().push(RESERVED.to_string());
    assert!(!e.t.release_reservation(&key));
    assert_eq!(e.t.running.lock().unwrap()[&key], [running.run_id.clone().unwrap()]);

    // A run that ended before `execute` returned (or never existed) is dropped with the
    // reservation: the list is empty, and the held firing starts right away.
    e.engine.cancel_run(running.run_id.as_ref().unwrap(), "test").unwrap();
    for _ in 0..600 {
        if e.engine.get_run(running.run_id.as_ref().unwrap()).unwrap().status != crate::RunStatus::Running {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    e.t.running.lock().unwrap().insert(key.clone(), vec![RESERVED.to_string(), running.run_id.clone().unwrap()]);
    e.t.pending.lock().unwrap().insert(key.clone(), held());
    assert!(e.t.release_reservation(&key));
    e.t.fire_held(&key);
    assert!(e.t.pending.lock().unwrap().is_empty());
    let h = e.t.history(p, &t.id, 10).unwrap();
    assert_eq!(h[0].outcome.status, "started", "the held firing started: {h:?}");
}

#[tokio::test]
async fn an_unreadable_triggers_file_is_never_overwritten() {
    let e = env("corrupt");
    let p = &e.project;
    e.t.create(p, run_trigger("Keep", "quick", json!({"kind": "manual"})), "a").unwrap();
    let file = e.engine.projects().dir(p).join("triggers.json");
    let garbage = "[{\"id\": \"x\", \"source\": {\"kind\": \"from-the-future\"}}]";
    std::fs::write(&file, garbage).unwrap();
    // Reading by id says what is wrong; writing refuses.
    let err = e.t.get(p, "keep").unwrap_err().to_string();
    assert!(err.contains("unreadable"), "{err}");
    assert!(e.t.create(p, run_trigger("New", "quick", json!({"kind": "manual"})), "a").is_err());
    assert!(e.t.update(p, "keep", json!({"enabled": false})).is_err());
    assert!(e.t.delete(p, "keep").is_err());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), garbage, "the unreadable file must stay as it was");
    // Readers that can only skip treat it as empty without touching it.
    assert!(e.t.list(p).is_empty());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), garbage);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_firing_blocked_on_a_worktree_lock_does_not_stall_other_triggers() {
    let e = env("stall");
    let p = &e.project;
    let ws = e.root.join("ws");
    let wt = crate::projects::Worktree { worker: "coder".into(), name: "feat".into(), branch: "coder/feat".into(), base: "main".into(), path: ws.to_string_lossy().into(), created_at: Utc::now() };
    e.engine.projects().add_worktree(p, wt).unwrap();
    let mut blocked = run_trigger("Blocked", "quick", json!({"kind": "event", "type": "thing.happened"}));
    blocked["target"]["worktree"] = json!("coder/feat");
    let a = e.t.create(p, blocked, "a").unwrap();
    let b = e.t.create(p, run_trigger("Free", "quick", json!({"kind": "event", "type": "thing.happened"})), "a").unwrap();
    // A merge in progress holds the worktree's lock.
    let lock = e.engine.worktree_manager().lock(p, "coder/feat");
    let (release, held) = std::sync::mpsc::channel::<()>();
    let (locked_tx, locked_rx) = std::sync::mpsc::channel::<()>();
    let holder = std::thread::spawn(move || {
        let _g = lock.lock().unwrap();
        locked_tx.send(()).unwrap();
        let _ = held.recv();
    });
    locked_rx.recv().unwrap();
    let live = Triggers::start(e.engine.clone(), e.chat.clone());
    e.engine.events().publish(ev(p, "thing.happened", EventSourceKind::Manual, None, json!({}))).unwrap();
    let mut fired = false;
    for _ in 0..300 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        if !live.history(p, &b.id, 10).unwrap().is_empty() {
            fired = true;
            break;
        }
    }
    let a_done = !live.history(p, &a.id, 10).unwrap().is_empty();
    release.send(()).unwrap();
    holder.join().unwrap();
    assert!(!a_done, "the blocked firing must still be waiting");
    assert!(fired, "another trigger must fire while one firing is blocked");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_parsed_triggers_are_cached_but_a_changed_file_is_read_again() {
    let e = env("cache");
    let p = &e.project;
    e.t.create(p, run_trigger("First", "quick", json!({"kind": "manual"})), "a").unwrap();
    assert_eq!(e.t.list(p).len(), 1);
    assert_eq!(e.t.list(p).len(), 1, "served from the cache");
    // Edited behind our back (another length): seen at once.
    let file = e.engine.projects().dir(p).join("triggers.json");
    std::fs::write(&file, "[]").unwrap();
    assert!(e.t.list(p).is_empty());
    // Our own writes keep the cache right.
    e.t.create(p, run_trigger("Second", "quick", json!({"kind": "manual"})), "a").unwrap();
    assert_eq!(e.t.list(p).len(), 1);
    assert_eq!(e.t.list(p)[0].name, "Second");
}
