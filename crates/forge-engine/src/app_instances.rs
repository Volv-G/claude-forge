//! Throwaway app instances (docs/screenshots.md, part B): a project's app started from its `app`
//! setting on a free loopback port, as a child process Forge can stop by its handle (a job object
//! on Windows, a process group on Unix; never by image name).
//!
//! An instance belongs to its owner (an execution, a chat turn or a REST user) and is stopped at the
//! first of: a stop request, the owner's end, its lifetime, Forge's shutdown. `start` returns as soon
//! as the process runs; readiness, the loopback check and the seed continue in the background, and
//! [`AppInstances::wait`] waits for them.

use crate::app_setting::{env_denied, AppSetting};
use crate::process;
use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::Write;
use std::net::{SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::watch;

/// The loopback ports instances get (`forge serve --app-ports`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PortRange {
    pub lo: u16,
    pub hi: u16,
}

impl Default for PortRange {
    fn default() -> Self {
        PortRange { lo: 21000, hi: 21999 }
    }
}

impl PortRange {
    /// `"21000-21999"`: ports ≥ 1024, at most 1000 of them.
    pub fn parse(s: &str) -> Result<PortRange, String> {
        let (a, b) = s.trim().split_once('-').ok_or("the app port range must look like 21000-21999")?;
        let lo: u16 = a.trim().parse().map_err(|_| format!("bad port `{a}`"))?;
        let hi: u16 = b.trim().parse().map_err(|_| format!("bad port `{b}`"))?;
        if lo < 1024 || hi < lo {
            return Err("the app port range must be ascending and start at 1024 or above".into());
        }
        if hi - lo >= 1000 {
            return Err("the app port range may hold at most 1000 ports".into());
        }
        Ok(PortRange { lo, hi })
    }
}

/// Who an instance belongs to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Owner {
    Exec { run_id: String, exec_id: String },
    Chat { chat_id: String, turn: u64 },
    Rest { username: String },
}

impl Owner {
    pub fn label(&self) -> String {
        match self {
            Owner::Exec { run_id, exec_id } => format!("{run_id}/{exec_id}"),
            Owner::Chat { chat_id, .. } => format!("chat {chat_id}"),
            Owner::Rest { username } => username.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum InstanceStatus {
    Starting,
    Seeding,
    Ready,
    Stopped { reason: String },
    Failed { error: String },
}

impl InstanceStatus {
    pub fn is_live(&self) -> bool {
        matches!(self, InstanceStatus::Starting | InstanceStatus::Seeding | InstanceStatus::Ready)
    }
    pub fn is_settled(&self) -> bool {
        !matches!(self, InstanceStatus::Starting | InstanceStatus::Seeding)
    }
}

/// What callers see of an instance.
#[derive(Debug, Clone, Serialize)]
pub struct InstanceInfo {
    pub id: String,
    pub project: String,
    pub owner: Owner,
    pub port: u16,
    pub url: String,
    pub cwd: String,
    #[serde(flatten)]
    pub status: InstanceStatus,
    pub started_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
}

/// The log of an instance is capped; beyond it one line says so and the rest is dropped.
pub const MAX_LOG_BYTES: u64 = 5 * 1024 * 1024;

/// Instance dirs are deleted this long after their instance stopped (logs stay viewable).
const KEEP_DIR_AFTER_STOP: Duration = Duration::from_secs(600);
/// Stopped instances are forgotten after this long.
const FORGET_AFTER: Duration = Duration::from_secs(3600);

struct Instance {
    info: InstanceInfo,
    dir: PathBuf,
    group: Arc<process::KillGroup>,
    status: watch::Sender<InstanceStatus>,
}

/// Called on `app.started`, `app.ready`, `app.stopped`, `app.failed`: (project, type, data).
pub type EventHook = Arc<dyn Fn(&str, &str, Value) + Send + Sync>;

pub struct AppInstances {
    inner: Mutex<HashMap<String, Instance>>,
    ports: Mutex<PortRange>,
    /// Forge's own port (never handed out).
    forge_port: Mutex<Option<u16>>,
    data_dir: PathBuf,
    hook: Mutex<Option<EventHook>>,
}

/// Remove a directory tree; a few retries while a process still holds files.
fn remove_dir(dir: &Path) {
    for _ in 0..5 {
        match std::fs::remove_dir_all(dir) {
            Ok(()) => return,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
            Err(_) => std::thread::sleep(Duration::from_millis(200)),
        }
    }
}

impl AppInstances {
    pub fn new(data_dir: impl Into<PathBuf>) -> Arc<Self> {
        Arc::new(AppInstances {
            inner: Mutex::new(HashMap::new()),
            ports: Mutex::new(PortRange::default()),
            forge_port: Mutex::new(None),
            data_dir: data_dir.into(),
            hook: Mutex::new(None),
        })
    }

    pub fn root(&self) -> PathBuf {
        self.data_dir.join("instances")
    }

    pub fn set_ports(&self, r: PortRange) {
        *self.ports.lock().unwrap() = r;
    }

    pub fn ports(&self) -> PortRange {
        *self.ports.lock().unwrap()
    }

    pub fn set_forge_port(&self, port: u16) {
        *self.forge_port.lock().unwrap() = Some(port);
    }

    pub fn set_event_hook(&self, hook: EventHook) {
        *self.hook.lock().unwrap() = Some(hook);
    }

    fn emit(&self, project: &str, ty: &str, data: Value) {
        let hook = self.hook.lock().unwrap().clone();
        if let Some(h) = hook {
            h(project, ty, data);
        }
    }

    /// At startup: instance dirs left by an earlier Forge (their processes died with it).
    pub fn cleanup(&self) -> usize {
        let Ok(rd) = std::fs::read_dir(self.root()) else { return 0 };
        let mut n = 0;
        for e in rd.filter_map(|e| e.ok()) {
            let name = e.file_name().to_string_lossy().to_string();
            if name.starts_with("ai-") && e.path().is_dir() {
                remove_dir(&e.path());
                n += 1;
            }
        }
        n
    }

    /// A free port of the range: a random start, skipping live instances and Forge's own, each
    /// candidate probed with a bind on 127.0.0.1.
    pub fn allocate_port(&self) -> Option<u16> {
        let r = self.ports();
        let used: Vec<u16> = self.inner.lock().unwrap().values().filter(|i| i.info.status.is_live()).map(|i| i.info.port).collect();
        let forge = *self.forge_port.lock().unwrap();
        let n = (r.hi - r.lo) as u32 + 1;
        let start = rand::random::<u32>() % n;
        (0..n).map(|k| r.lo + ((start + k) % n) as u16).find(|p| !used.contains(p) && Some(*p) != forge && TcpListener::bind(("127.0.0.1", *p)).is_ok())
    }

    pub fn get(&self, id: &str) -> Option<InstanceInfo> {
        self.inner.lock().unwrap().get(id).map(|i| i.info.clone())
    }

    /// The instances of a project, newest first.
    pub fn list(&self, project: &str) -> Vec<InstanceInfo> {
        let mut v: Vec<InstanceInfo> = self.inner.lock().unwrap().values().filter(|i| i.info.project == project).map(|i| i.info.clone()).collect();
        v.sort_by(|a, b| b.started_at.cmp(&a.started_at));
        v
    }

    pub fn log_path(&self, id: &str) -> PathBuf {
        self.root().join(id).join("app.log")
    }

    /// The last `tail` lines of an instance's log.
    pub fn log_tail(&self, id: &str, tail: usize) -> Option<Vec<String>> {
        self.inner.lock().unwrap().get(id)?;
        let text = std::fs::read(self.log_path(id)).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
        let lines: Vec<String> = text.lines().map(String::from).collect();
        Some(lines[lines.len().saturating_sub(tail)..].to_vec())
    }

    fn set_status(&self, id: &str, status: InstanceStatus) -> Option<(String, InstanceStatus)> {
        let mut map = self.inner.lock().unwrap();
        let inst = map.get_mut(id)?;
        if !inst.info.status.is_live() {
            return None; // already stopped or failed: the first end wins
        }
        let prev = inst.info.status.clone();
        inst.info.status = status.clone();
        let _ = inst.status.send(status);
        Some((inst.info.project.clone(), prev))
    }

    /// Start an instance of `project`'s app in `cwd`. Returns once the process runs.
    pub fn start(self: &Arc<Self>, project: &str, app: &AppSetting, owner: Owner, cwd: &Path, seed: bool) -> Result<InstanceInfo, String> {
        let start = app.start.as_deref().ok_or("this project defines no app (set the project setting `app.start`)")?;
        {
            let map = self.inner.lock().unwrap();
            let live = map.values().filter(|i| i.info.project == project && i.info.status.is_live()).count();
            if live >= app.max_instances {
                return Err(format!("at most {} app instances for this project; stop one with app_stop", app.max_instances));
            }
        }
        let port = self.allocate_port().ok_or("no free port in the app port range")?;
        let id = format!("ai-{:08x}", rand::random::<u32>());
        let dir = self.root().join(&id);
        let tmp = dir.join("tmp");
        std::fs::create_dir_all(&tmp).map_err(|e| format!("can't create {}: {e}", tmp.display()))?;
        let url = format!("http://127.0.0.1:{port}");
        let fwd = |p: &Path| p.to_string_lossy().replace('\\', "/");
        let scope = crate::app_setting::scope(port, &id, &fwd(&dir), &fwd(cwd));
        let render = |s: &str| forge_pipeline::template::render_str(s, &scope).map_err(|e| e.to_string());
        let command_text = render(start)?;

        let prefix = process::shell_prefix(Some(&json!("bash")))?;
        let mut cmd = process::command(&prefix[0]);
        cmd.args(&prefix[1..]).arg(&command_text).current_dir(cwd);
        // Forge's own settings must not leak into a child (a child Forge would read them).
        for (k, _) in std::env::vars_os() {
            if k.to_string_lossy().to_ascii_uppercase().starts_with("FORGE_") {
                cmd.env_remove(&k);
            }
        }
        // The same environment for `start` and `seed`: temp dirs, port, URL, then the setting's env.
        let tmp_s = tmp.to_string_lossy().into_owned();
        let mut child_env: Vec<(String, String)> = vec![
            ("TEMP".into(), tmp_s.clone()),
            ("TMP".into(), tmp_s.clone()),
            ("TMPDIR".into(), tmp_s),
            ("PORT".into(), port.to_string()),
            ("APP_URL".into(), url.clone()),
        ];
        for (k, v) in &app.env {
            if !env_denied(k) {
                child_env.push((k.clone(), render(v)?));
            }
        }
        cmd.envs(child_env.iter().map(|(k, v)| (k, v)));
        cmd.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
        let (mut child, group) = process::spawn(&mut cmd).map_err(|e| format!("can't start the app: {e}"))?;
        let pid = child.id();
        tracing::info!("app instance {id} of {project} started (pid {pid:?}, port {port})");

        let log = Arc::new(Mutex::new(LogFile::open(&dir.join("app.log"))));
        log.lock().unwrap().line(&format!("$ {command_text}\n"));
        for out in [child.stdout.take().map(|s| Box::new(s) as Box<dyn tokio::io::AsyncRead + Unpin + Send>), child.stderr.take().map(|s| Box::new(s) as _)]
            .into_iter()
            .flatten()
        {
            let log = log.clone();
            tokio::spawn(process::pump_lines(out, move |l| log.lock().unwrap().line(&l)));
        }

        let now = Utc::now();
        let info = InstanceInfo {
            id: id.clone(),
            project: project.to_string(),
            owner,
            port,
            url: url.clone(),
            cwd: cwd.to_string_lossy().into_owned(),
            status: InstanceStatus::Starting,
            started_at: now,
            expires_at: now + chrono::Duration::minutes(app.max_lifetime_mins as i64),
            pid,
        };
        let (tx, _) = watch::channel(InstanceStatus::Starting);
        let group = Arc::new(group);
        self.inner.lock().unwrap().insert(id.clone(), Instance { info: info.clone(), dir: dir.clone(), group: group.clone(), status: tx });
        self.emit(project, "app.started", json!({"id": id, "url": url, "owner": info.owner}));

        // The process ending.
        let (exit_tx, exit_rx) = watch::channel::<Option<String>>(None);
        {
            let this = self.clone();
            let id = id.clone();
            tokio::spawn(async move {
                let code = child.wait().await.map(|s| s.to_string()).unwrap_or_else(|e| e.to_string());
                let _ = exit_tx.send(Some(code.clone()));
                let tail = this.log_tail(&id, 40).unwrap_or_default().join("\n");
                this.end(&id, InstanceStatus::Failed { error: format!("the app exited ({code})\n{tail}") }).await;
            });
        }
        // The lifetime counts from the start, so the instance ends at the `expires_at` it reports.
        {
            let this = self.clone();
            let id = id.clone();
            let lifetime = Duration::from_secs(app.max_lifetime_mins * 60);
            tokio::spawn(async move {
                tokio::time::sleep(lifetime).await;
                this.end(&id, InstanceStatus::Stopped { reason: "max lifetime reached".into() }).await;
            });
        }
        // Readiness, loopback check, seed.
        {
            let this = self.clone();
            let (id, app, seed_cmd) = (id.clone(), app.clone(), if seed { app.seed.as_deref().map(render).transpose()? } else { None });
            let (cwd, prefix, log, child_env) = (cwd.to_path_buf(), prefix.clone(), log.clone(), child_env.clone());
            tokio::spawn(async move {
                let ready = wait_ready(&url, &app.ready_path, Duration::from_secs(app.ready_timeout_secs), exit_rx.clone()).await;
                if let Err(e) = ready {
                    let tail = this.log_tail(&id, 40).unwrap_or_default().join("\n");
                    this.end(&id, InstanceStatus::Failed { error: format!("{e}\n{tail}") }).await;
                    return;
                }
                if listens_beyond_loopback(port).await {
                    this.end(&id, InstanceStatus::Failed { error: "the app listens on all interfaces; bind it to {{ host }} (127.0.0.1)".into() }).await;
                    return;
                }
                if let Some(seed) = seed_cmd {
                    this.set_status(&id, InstanceStatus::Seeding);
                    if let Err(e) = run_seed(&prefix, &seed, &cwd, &child_env, log.clone(), Duration::from_secs(app.seed_timeout_secs)).await {
                        let tail = this.log_tail(&id, 40).unwrap_or_default().join("\n");
                        this.end(&id, InstanceStatus::Failed { error: format!("the seed failed: {e}\n{tail}") }).await;
                        return;
                    }
                }
                if let Some((project, _)) = this.set_status(&id, InstanceStatus::Ready) {
                    this.emit(&project, "app.ready", json!({"id": id, "url": url}));
                }
            });
        }
        Ok(info)
    }

    /// End an instance (once): kill its process tree by its handle, record why, clean up later.
    async fn end(self: &Arc<Self>, id: &str, status: InstanceStatus) {
        let Some((project, _)) = self.set_status(id, status.clone()) else { return };
        let (group, dir) = {
            let map = self.inner.lock().unwrap();
            let Some(i) = map.get(id) else { return };
            (i.group.clone(), i.dir.clone())
        };
        group.kill().await;
        tracing::info!("app instance {id} ended: {status:?}");
        let ty = if matches!(status, InstanceStatus::Failed { .. }) { "app.failed" } else { "app.stopped" };
        self.emit(&project, ty, json!({"id": id, "status": status}));
        let this = self.clone();
        let id = id.to_string();
        tokio::spawn(async move {
            tokio::time::sleep(KEEP_DIR_AFTER_STOP).await;
            let _ = tokio::task::spawn_blocking(move || remove_dir(&dir)).await;
            tokio::time::sleep(FORGET_AFTER.saturating_sub(KEEP_DIR_AFTER_STOP)).await;
            this.inner.lock().unwrap().remove(&id);
        });
    }

    /// Stop an instance on request.
    pub async fn stop(self: &Arc<Self>, id: &str, reason: &str) -> Option<InstanceInfo> {
        self.get(id)?;
        self.end(id, InstanceStatus::Stopped { reason: reason.to_string() }).await;
        self.get(id)
    }

    /// Stop every live instance whose owner matches.
    pub async fn stop_owned(self: &Arc<Self>, matches: impl Fn(&Owner) -> bool, reason: &str) -> usize {
        let ids: Vec<String> =
            self.inner.lock().unwrap().values().filter(|i| i.info.status.is_live() && matches(&i.info.owner)).map(|i| i.info.id.clone()).collect();
        for id in &ids {
            self.end(id, InstanceStatus::Stopped { reason: reason.to_string() }).await;
        }
        ids.len()
    }

    /// Forge shutting down.
    pub async fn stop_all(self: &Arc<Self>) -> usize {
        self.stop_owned(|_| true, "Forge stopped").await
    }

    /// Wait until the instance is ready, failed or stopped, or `timeout` passes; its state then.
    pub async fn wait(&self, id: &str, timeout: Duration) -> Option<InstanceInfo> {
        let mut rx = self.inner.lock().unwrap().get(id)?.status.subscribe();
        let _ = tokio::time::timeout(timeout, async {
            loop {
                if rx.borrow_and_update().is_settled() {
                    return;
                }
                if rx.changed().await.is_err() {
                    return;
                }
            }
        })
        .await;
        self.get(id)
    }
}

struct LogFile {
    file: Option<std::fs::File>,
    written: u64,
    truncated: bool,
}

impl LogFile {
    fn open(path: &Path) -> Self {
        LogFile { file: std::fs::OpenOptions::new().create(true).append(true).open(path).ok(), written: 0, truncated: false }
    }
    fn line(&mut self, l: &str) {
        let Some(f) = self.file.as_mut() else { return };
        if self.truncated {
            return;
        }
        if self.written + l.len() as u64 > MAX_LOG_BYTES {
            let _ = writeln!(f, "[log truncated at {} MB]", MAX_LOG_BYTES / (1024 * 1024));
            self.truncated = true;
            return;
        }
        self.written += l.len() as u64;
        let _ = f.write_all(l.as_bytes());
        if !l.ends_with('\n') {
            let _ = f.write_all(b"\n");
        }
    }
}

/// GET `<url><path>` every 500 ms until 2xx/3xx; fails on timeout or when the process exits first.
async fn wait_ready(url: &str, path: &str, timeout: Duration, mut exited: watch::Receiver<Option<String>>) -> Result<(), String> {
    let target = format!("{url}{path}");
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        if let Some(code) = exited.borrow_and_update().clone() {
            return Err(format!("the app exited before it was ready ({code})"));
        }
        let t = target.clone();
        let status = tokio::task::spawn_blocking(move || {
            let agent: ureq::Agent =
                ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(1))).http_status_as_error(false).max_redirects(0).build().into();
            agent.get(&t).call().map(|r| r.status().as_u16())
        })
        .await
        .ok()
        .and_then(|r| r.ok());
        if let Some(s) = status {
            if (200..400).contains(&s) {
                return Ok(());
            }
        }
        if tokio::time::Instant::now() >= deadline {
            let last = status.map(|s| format!(" (last answer: HTTP {s})")).unwrap_or_else(|| " (no answer; port in use?)".into());
            return Err(format!("the app wasn't ready at {target} within {} s{last}", timeout.as_secs()));
        }
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_millis(500)) => {}
            _ = exited.changed() => {}
        }
    }
}

/// The machine's primary non-loopback IPv4 address (no packet is sent: a UDP "connect" only picks
/// the route).
fn primary_ip() -> Option<std::net::IpAddr> {
    let s = UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("192.0.2.1:80").ok()?;
    let ip = s.local_addr().ok()?.ip();
    (!ip.is_loopback() && !ip.is_unspecified()).then_some(ip)
}

/// Whether the app also answers on the machine's network address.
async fn listens_beyond_loopback(port: u16) -> bool {
    tokio::task::spawn_blocking(move || match primary_ip() {
        Some(ip) => TcpStream::connect_timeout(&SocketAddr::new(ip, port), Duration::from_millis(300)).is_ok(),
        None => false,
    })
    .await
    .unwrap_or(false)
}

#[allow(clippy::too_many_arguments)]
async fn run_seed(prefix: &[String], seed: &str, cwd: &Path, env: &[(String, String)], log: Arc<Mutex<LogFile>>, timeout: Duration) -> Result<(), String> {
    log.lock().unwrap().line(&format!(
        "$ (seed) {seed}
"
    ));
    let mut cmd = process::command(&prefix[0]);
    cmd.args(&prefix[1..]).arg(seed).current_dir(cwd);
    for (k, _) in std::env::vars_os() {
        if k.to_string_lossy().to_ascii_uppercase().starts_with("FORGE_") {
            cmd.env_remove(&k);
        }
    }
    cmd.envs(env.iter().map(|(k, v)| (k, v)));
    cmd.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
    let (mut child, group) = process::spawn(&mut cmd).map_err(|e| format!("can't start the seed: {e}"))?;
    let mut pumps = Vec::new();
    for out in [child.stdout.take().map(|s| Box::new(s) as Box<dyn tokio::io::AsyncRead + Unpin + Send>), child.stderr.take().map(|s| Box::new(s) as _)]
        .into_iter()
        .flatten()
    {
        let log = log.clone();
        pumps.push(tokio::spawn(process::pump_lines(out, move |l| log.lock().unwrap().line(&l))));
    }
    let result = tokio::time::timeout(timeout, child.wait()).await;
    if result.is_ok() {
        for p in pumps {
            let _ = tokio::time::timeout(Duration::from_secs(2), p).await;
        }
    }
    match result {
        Ok(Ok(s)) if s.success() => Ok(()),
        Ok(Ok(s)) => Err(format!("exit {s}")),
        Ok(Err(e)) => Err(e.to_string()),
        Err(_) => {
            group.kill().await;
            Err(format!("timed out after {} s", timeout.as_secs()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn port_ranges_parse_and_validate() {
        assert_eq!(PortRange::parse("21000-21999").unwrap(), PortRange { lo: 21000, hi: 21999 });
        assert!(PortRange::parse("80-90").is_err());
        assert!(PortRange::parse("30000-20000").is_err());
        assert!(PortRange::parse("20000-21000").is_err(), "1001 ports");
        assert!(PortRange::parse("x").is_err());
    }

    #[test]
    fn allocation_stays_in_range_and_skips_taken_ports() {
        let dir = std::env::temp_dir().join(format!("forge-ai-ports-{}-{}", std::process::id(), rand::random::<u32>()));
        let a = AppInstances::new(&dir);
        let lo = 22000 + (rand::random::<u16>() % 5000);
        a.set_ports(PortRange { lo, hi: lo + 2 });
        let held = TcpListener::bind(("127.0.0.1", lo)).ok();
        a.set_forge_port(lo + 1);
        for _ in 0..10 {
            let p = a.allocate_port();
            assert!(p.is_none_or(|p| (lo..=lo + 2).contains(&p) && p != lo + 1 && (held.is_none() || p != lo)), "{p:?}");
        }
    }

    #[test]
    fn cleanup_removes_only_instance_dirs() {
        let dir = std::env::temp_dir().join(format!("forge-ai-clean-{}-{}", std::process::id(), rand::random::<u32>()));
        let a = AppInstances::new(&dir);
        std::fs::create_dir_all(a.root().join("ai-1234abcd").join("tmp")).unwrap();
        std::fs::create_dir_all(a.root().join("other")).unwrap();
        assert_eq!(a.cleanup(), 1);
        assert!(!a.root().join("ai-1234abcd").exists() && a.root().join("other").exists());
        std::fs::remove_dir_all(&dir).ok();
    }
}
