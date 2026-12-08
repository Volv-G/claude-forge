//! App instances with a real app: `forge serve` itself (the Forge-on-Forge case of
//! docs/screenshots.md). Each test has its own data dir (deleted at the end) and its own window of
//! ports; the child Forge's embedding model dir is below a file, so nothing is ever downloaded.

use forge_engine::app_instances::{AppInstances, InstanceStatus, Owner, PortRange};
use forge_engine::app_setting::AppSetting;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

struct Env {
    dir: PathBuf,
    apps: Arc<AppInstances>,
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn env(tag: &str) -> Env {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().subsec_nanos();
    let dir = std::env::temp_dir().join(format!("forge-app-inst-{tag}-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(dir.join("ws")).unwrap();
    let apps = AppInstances::new(dir.join("data"));
    // The process id is mixed in so concurrent test runs on one machine pick different ranges.
    let lo = 21000 + ((nanos / 1000 + std::process::id().wrapping_mul(37)) % 450) as u16 * 20;
    apps.set_ports(PortRange { lo, hi: lo + 19 });
    Env { dir, apps }
}

fn fwd(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

/// The app setting that starts this build's `forge serve` on the allocated port.
fn forge_app(prefix: &str) -> AppSetting {
    let exe = fwd(Path::new(env!("CARGO_BIN_EXE_forge")));
    let mut a = AppSetting {
        start: Some(format!(
            "{prefix}mkdir -p \"{{{{ instance.dir }}}}/ws\" && echo no-model > \"{{{{ instance.dir }}}}/no-model\" && exec \"{exe}\" serve --host {{{{ host }}}} --port {{{{ port }}}} --data-dir \"{{{{ instance.dir }}}}/data\" -w \"{{{{ instance.dir }}}}/ws\""
        )),
        ready_path: "/api/health".into(),
        ready_timeout_secs: 60,
        ..AppSetting::default()
    };
    a.env.insert("FORGE_KNOWLEDGE_MODEL_DIR".into(), "{{ instance.dir }}/no-model/none".into());
    a
}

fn rest() -> Owner {
    Owner::Rest { username: "tester".into() }
}

/// A tiny GET without extra dependencies: the status code, or None when nothing answers.
fn get(url: &str) -> Option<u16> {
    use std::io::{Read, Write};
    let rest = url.strip_prefix("http://")?;
    let (host, path) = rest.split_once('/').map(|(h, p)| (h, format!("/{p}"))).unwrap_or((rest, "/".into()));
    let mut s = std::net::TcpStream::connect_timeout(&host.parse().ok()?, std::time::Duration::from_secs(2)).ok()?;
    s.set_read_timeout(Some(std::time::Duration::from_secs(5))).ok()?;
    write!(s, "GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n").ok()?;
    let mut buf = String::new();
    let _ = s.read_to_string(&mut buf);
    buf.split_whitespace().nth(1)?.parse().ok()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn starts_waits_answers_and_stops() {
    let e = env("basic");
    // A FORGE_* variable of this process must not reach the child; the explicit one must.
    std::env::set_var("FORGE_PORT", "1");
    let app = forge_app("echo \"inherited=[$FORGE_PORT] model=[$FORGE_KNOWLEDGE_MODEL_DIR]\"; ");
    let info = e.apps.start("p", &app, rest(), &e.dir.join("ws"), true).unwrap();
    assert_eq!(info.status, InstanceStatus::Starting);
    assert!(e.apps.ports().lo <= info.port && info.port <= e.apps.ports().hi);
    // A wait shorter than readiness answers `starting`.
    let early = e.apps.wait(&info.id, Duration::from_millis(1)).await.unwrap();
    assert!(matches!(early.status, InstanceStatus::Starting | InstanceStatus::Ready), "{:?}", early.status);
    let ready = e.apps.wait(&info.id, Duration::from_secs(90)).await.unwrap();
    assert_eq!(ready.status, InstanceStatus::Ready, "{:?}\n{:?}", ready.status, e.apps.log_tail(&info.id, 40));
    assert_eq!(get(&format!("{}/api/health", info.url)), Some(200));
    let log = e.apps.log_tail(&info.id, 200).unwrap().join("\n");
    assert!(log.contains("inherited=[]"), "{log}");
    assert!(log.contains("/no-model/none]"), "{log}");
    let stopped = e.apps.stop(&info.id, "test done").await.unwrap();
    assert_eq!(stopped.status, InstanceStatus::Stopped { reason: "test done".into() });
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(get(&format!("{}/api/health", info.url)), None, "the process tree is gone");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn readiness_timeout_and_early_exit_fail_with_the_log() {
    let e = env("fail");
    let mut app = forge_app("");
    app.ready_path = "/api/nope-404".into();
    app.ready_timeout_secs = 5;
    let info = e.apps.start("p", &app, rest(), &e.dir.join("ws"), true).unwrap();
    let r = e.apps.wait(&info.id, Duration::from_secs(60)).await.unwrap();
    match r.status {
        InstanceStatus::Failed { error } => assert!(error.contains("wasn't ready") && error.contains("HTTP 404"), "{error}"),
        other => panic!("{other:?}"),
    }
    let crash = AppSetting { start: Some("echo boom; exit 3 # {{ port }}".into()), ..AppSetting::default() };
    let info = e.apps.start("p", &crash, rest(), &e.dir.join("ws"), true).unwrap();
    let r = e.apps.wait(&info.id, Duration::from_secs(30)).await.unwrap();
    match r.status {
        InstanceStatus::Failed { error } => assert!(error.contains("exited") && error.contains("boom"), "{error}"),
        other => panic!("{other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn limits_owners_lifetime_and_seed() {
    let e = env("limits");
    let mut app = forge_app("");
    app.max_instances = 1;
    let owner = Owner::Exec { run_id: "r1".into(), exec_id: "code#1".into() };
    let info = e.apps.start("p", &app, owner.clone(), &e.dir.join("ws"), true).unwrap();
    let err = e.apps.start("p", &app, rest(), &e.dir.join("ws"), true).unwrap_err();
    assert!(err.contains("at most 1"), "{err}");
    // The owner's end stops it.
    assert_eq!(e.apps.stop_owned(|o| *o == owner, "the agent's turn ended").await, 1);
    assert!(matches!(e.apps.get(&info.id).unwrap().status, InstanceStatus::Stopped { .. }));

    // A failing seed stops the instance.
    let mut seeded = forge_app("");
    // The seed gets the same environment as start (the setting's env, TMPDIR).
    seeded.seed = Some("echo seeding {{ url }} env=[$FORGE_KNOWLEDGE_MODEL_DIR] tmp=[$TMPDIR]; exit 4".into());
    let info = e.apps.start("p", &seeded, rest(), &e.dir.join("ws"), true).unwrap();
    match e.apps.wait(&info.id, Duration::from_secs(90)).await.unwrap().status {
        InstanceStatus::Failed { error } => assert!(
            error.contains("seed failed") && error.contains("seeding http://127.0.0.1:") && error.contains("/no-model/none]") && !error.contains("tmp=[]"),
            "{error}"
        ),
        other => panic!("{other:?}"),
    }

    // Lifetime: zero minutes ends it right after it is ready.
    let mut short = forge_app("");
    short.max_lifetime_mins = 0;
    let info = e.apps.start("p", &short, rest(), &e.dir.join("ws"), true).unwrap();
    e.apps.wait(&info.id, Duration::from_secs(90)).await.unwrap();
    for _ in 0..450 {
        if !e.apps.get(&info.id).unwrap().status.is_live() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(e.apps.get(&info.id).unwrap().status, InstanceStatus::Stopped { reason: "max lifetime reached".into() });
    assert_eq!(e.apps.stop_all().await, 0);
}
