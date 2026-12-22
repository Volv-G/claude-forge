//! Interactive pages: agent-written React pages pinned to a project, opened by a
//! secret link, whose elements send events and that agents modify live.
//! See docs/pages.md. Layout: `data/projects/<id>/pages/<page>/` with
//! `page.json`, `v<N>.tsx` (all versions), `state.json`.

use crate::events::{valid_event_type, Actor, ActorKind, Events, EventSource, EventSourceKind, ForgeEvent, Target};
use crate::attachments::PageOwner;
use crate::projects::{valid_name, ProjectStore};
use crate::types::attachments::ChatFile;
use crate::util::rate::RateLimiter;
use crate::error::PageError;
use anyhow::{bail, ensure, Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::broadcast;

pub const MAX_SOURCE_BYTES: usize = 256 * 1024;
pub const MAX_STATE_BYTES: usize = 1024 * 1024;
pub const MAX_EVENT_DATA_BYTES: usize = 16 * 1024;
pub const MAX_EVENTS_PER_MINUTE: usize = 30;
pub const MAX_PAGES_PER_PROJECT: usize = 100;
/// File uploads through one page per minute and user.
pub const MAX_UPLOADS_PER_MINUTE: usize = 30;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PageInfo {
    pub id: String,
    pub title: String,
    pub current_version: u32,
    pub targets: Vec<Target>,
    pub share_secret: String,
    pub created_by: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl PageInfo {
    /// Public path of the shared page, relative to the Forge root (no host/prefix).
    pub fn share_path(&self, project: &str) -> String {
        format!("p/{project}/{}/{}", self.id, self.share_secret)
    }

    /// The owner key page-uploaded files carry (id plus creation time).
    pub fn owner(&self) -> PageOwner {
        PageOwner { id: self.id.clone(), created_at: self.created_at }
    }
}

/// Something changed on a page; viewers re-read the page from disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageNotice {
    pub project: String,
    pub page: String,
    pub kind: NoticeKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeKind {
    State,
    Source,
    /// The share secret was regenerated: old links stop working.
    Revoked,
    Deleted,
}

/// One operation of `patch_state`.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct StateOp {
    pub op: String,
    #[serde(default)]
    pub path: String,
    /// `None` only when the key is absent: an explicit JSON `null` is `Some(Value::Null)`
    /// (so `{"op":"test","path":"x","value":null}` means "x is absent or null").
    #[serde(default, deserialize_with = "present_value", skip_serializing_if = "Option::is_none")]
    pub value: Option<Value>,
}

fn present_value<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Value>, D::Error> {
    Value::deserialize(d).map(Some)
}

pub struct Pages {
    projects: Arc<ProjectStore>,
    events: Arc<Events>,
    tx: broadcast::Sender<PageNotice>,
    /// Serializes writes (state patches, versions, deletes).
    write: Mutex<()>,
    rate: RateLimiter<(String, String, String)>,
    /// Uploads through a page, per page and signed-in user.
    upload_rate: RateLimiter<(String, String, String)>,
}

impl Pages {
    pub fn new(projects: Arc<ProjectStore>, events: Arc<Events>) -> Arc<Self> {
        let (tx, _) = broadcast::channel(256);
        Arc::new(Pages { projects, events, tx, write: Mutex::new(()), rate: RateLimiter::new(Duration::from_secs(60)).gc_above(10_000), upload_rate: RateLimiter::new(Duration::from_secs(60)).gc_above(10_000) })
    }

    pub fn subscribe(&self) -> broadcast::Receiver<PageNotice> {
        self.tx.subscribe()
    }

    pub fn events(&self) -> &Arc<Events> {
        &self.events
    }

    fn notify(&self, project: &str, page: &str, kind: NoticeKind) {
        let _ = self.tx.send(PageNotice { project: project.into(), page: page.into(), kind });
    }

    fn pages_dir(&self, project: &str) -> PathBuf {
        self.projects.dir(project).join("pages")
    }

    fn dir(&self, project: &str, page: &str) -> Result<PathBuf> {
        ensure!(valid_name(project), "invalid project id");
        ensure!(valid_name(page), "invalid page id `{page}` (lowercase letters, digits, `-`, `_`; max 64)");
        Ok(self.pages_dir(project).join(page))
    }

    // -- reads ---------------------------------------------------------------

    pub fn get(&self, project: &str, page: &str) -> Result<PageInfo> {
        let dir = self.dir(project, page)?;
        let text = std::fs::read_to_string(dir.join("page.json")).map_err(|_| anyhow::Error::from(PageError::NotFound(format!("page `{page}` not found"))))?;
        serde_json::from_str(&text).with_context(|| format!("page `{page}` is corrupt"))
    }

    /// Pages of a project, newest-updated first.
    pub fn list(&self, project: &str) -> Vec<PageInfo> {
        let mut out: Vec<PageInfo> = std::fs::read_dir(self.pages_dir(project))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| self.get(project, e.file_name().to_str()?).ok())
            .collect();
        out.sort_by(|a, b| b.updated_at.cmp(&a.updated_at).then(a.id.cmp(&b.id)));
        out
    }

    pub fn source(&self, project: &str, page: &str, version: u32) -> Result<String> {
        let dir = self.dir(project, page)?;
        std::fs::read_to_string(dir.join(format!("v{version}.tsx"))).map_err(|_| anyhow::anyhow!("page `{page}` has no version {version}"))
    }

    pub fn current_source(&self, project: &str, page: &str) -> Result<(PageInfo, String)> {
        let info = self.get(project, page)?;
        let src = self.source(project, page, info.current_version)?;
        Ok((info, src))
    }

    /// Version numbers with their file times, ascending.
    pub fn versions(&self, project: &str, page: &str) -> Result<Vec<Value>> {
        let dir = self.dir(project, page)?;
        let mut v: Vec<(u32, Value)> = std::fs::read_dir(&dir)
            .map_err(|_| anyhow::Error::from(PageError::NotFound(format!("page `{page}` not found"))))?
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().to_string();
                let n: u32 = name.strip_prefix('v')?.strip_suffix(".tsx")?.parse().ok()?;
                let ts: Option<DateTime<Utc>> = e.metadata().ok()?.modified().ok().map(Into::into);
                Some((n, json!({"version": n, "bytes": e.metadata().ok()?.len(), "modified": ts})))
            })
            .collect();
        v.sort_by_key(|(n, _)| *n);
        Ok(v.into_iter().map(|(_, j)| j).collect())
    }

    pub fn state(&self, project: &str, page: &str) -> Result<Value> {
        let dir = self.dir(project, page)?;
        if !dir.join("page.json").is_file() {
            return Err(PageError::NotFound(format!("page `{page}` not found")).into());
        }
        Ok(std::fs::read_to_string(dir.join("state.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_else(|| json!({})))
    }

    /// Latest event time per page id (from the bus history).
    pub fn last_events(&self, project: &str) -> HashMap<String, DateTime<Utc>> {
        let filter = crate::events::EventFilter { type_prefix: None, source: Some(EventSourceKind::Page) };
        let mut out: HashMap<String, DateTime<Utc>> = HashMap::new();
        for ev in self.events.recent(project, 2000, &filter) {
            if let Some(id) = ev.source.id {
                let e = out.entry(id).or_insert(ev.ts);
                if ev.ts > *e {
                    *e = ev.ts;
                }
            }
        }
        out
    }

    /// Recent events of one page (oldest first).
    pub fn page_events(&self, project: &str, page: &str, limit: usize) -> Vec<ForgeEvent> {
        let filter = crate::events::EventFilter { type_prefix: None, source: Some(EventSourceKind::Page) };
        let mut all: Vec<ForgeEvent> = self.events.recent(project, 5000, &filter).into_iter().filter(|e| e.source.id.as_deref() == Some(page)).collect();
        let skip = all.len().saturating_sub(limit);
        all.drain(..skip);
        all
    }

    // -- writes --------------------------------------------------------------

    fn write_info(&self, project: &str, info: &PageInfo) -> Result<()> {
        let dir = self.dir(project, &info.id)?;
        write_atomic(&dir.join("page.json"), &serde_json::to_string_pretty(info)?)
    }

    pub fn create(&self, project: &str, id: &str, title: &str, source: &str, targets: Option<Vec<Target>>, created_by: &str) -> Result<PageInfo> {
        if !self.projects.exists(project) {
            return Err(PageError::NotFound(format!("project `{project}` not found")).into());
        }
        let dir = self.dir(project, id)?;
        check_source(source)?;
        let title = title.trim();
        ensure!(!title.is_empty() && title.len() <= 120, "title must be 1-120 characters");
        let _g = self.write.lock().unwrap();
        ensure!(!dir.join("page.json").exists(), "page `{id}` already exists (use update_page_source)");
        ensure!(self.list(project).len() < MAX_PAGES_PER_PROJECT, "too many pages in this project (max {MAX_PAGES_PER_PROJECT})");
        std::fs::create_dir_all(&dir)?;
        let now = Utc::now();
        let info = PageInfo {
            id: id.into(),
            title: title.into(),
            current_version: 1,
            targets: targets.unwrap_or_else(|| vec![Target::Prime]),
            share_secret: new_secret(),
            created_by: created_by.into(),
            created_at: now,
            updated_at: now,
        };
        write_atomic(&dir.join("v1.tsx"), source)?;
        write_atomic(&dir.join("state.json"), "{}")?;
        self.write_info(project, &info)?;
        self.notify(project, id, NoticeKind::Source);
        Ok(info)
    }

    /// New version with `source` (current version + 1). State is kept.
    pub fn update_source(&self, project: &str, id: &str, source: &str, title: Option<&str>) -> Result<PageInfo> {
        check_source(source)?;
        let _g = self.write.lock().unwrap();
        let mut info = self.get(project, id)?;
        let dir = self.dir(project, id)?;
        let next = self.versions(project, id)?.len().max(info.current_version as usize) as u32 + 1;
        write_atomic(&dir.join(format!("v{next}.tsx")), source)?;
        info.current_version = next;
        info.updated_at = Utc::now();
        if let Some(t) = title.map(str::trim).filter(|t| !t.is_empty()) {
            ensure!(t.len() <= 120, "title must be 1-120 characters");
            info.title = t.into();
        }
        self.write_info(project, &info)?;
        self.notify(project, id, NoticeKind::Source);
        Ok(info)
    }

    /// Change the title only; the id, version and share link stay.
    pub fn rename(&self, project: &str, id: &str, title: &str) -> Result<PageInfo> {
        let title = title.trim();
        ensure!(!title.is_empty() && title.len() <= 120, "title must be 1-120 characters");
        let _g = self.write.lock().unwrap();
        let mut info = self.get(project, id)?;
        info.title = title.into();
        info.updated_at = Utc::now();
        self.write_info(project, &info)?;
        self.notify(project, id, NoticeKind::Source);
        Ok(info)
    }

    /// Rollback = a new version that copies an old one.
    pub fn rollback(&self, project: &str, id: &str, version: u32) -> Result<PageInfo> {
        let old = self.source(project, id, version)?;
        self.update_source(project, id, &old, None)
    }

    pub fn delete(&self, project: &str, id: &str) -> Result<()> {
        let _g = self.write.lock().unwrap();
        self.get(project, id)?;
        std::fs::remove_dir_all(self.dir(project, id)?)?;
        self.notify(project, id, NoticeKind::Deleted);
        Ok(())
    }

    /// New share secret; old links stop working immediately.
    pub fn regenerate_secret(&self, project: &str, id: &str) -> Result<PageInfo> {
        let _g = self.write.lock().unwrap();
        let mut info = self.get(project, id)?;
        info.share_secret = new_secret();
        self.write_info(project, &info)?;
        self.notify(project, id, NoticeKind::Revoked);
        Ok(info)
    }

    /// Apply `ops` atomically to the page state and broadcast. Returns the new state.
    pub fn patch_state(&self, project: &str, id: &str, ops: &[StateOp]) -> Result<Value> {
        let _g = self.write.lock().unwrap();
        let dir = self.dir(project, id)?;
        self.get(project, id)?;
        let mut state = self.state(project, id)?;
        apply_ops(&mut state, ops)?;
        let text = serde_json::to_string(&state)?;
        ensure!(text.len() <= MAX_STATE_BYTES, "page state would exceed {} KB", MAX_STATE_BYTES / 1024);
        write_atomic(&dir.join("state.json"), &text)?;
        self.notify(project, id, NoticeKind::State);
        Ok(state)
    }

    /// Check a presented share secret (constant time). `None` for any mismatch.
    pub fn verify(&self, project: &str, id: &str, secret: &str) -> Option<PageInfo> {
        let info = self.get(project, id).ok()?;
        ct_eq(info.share_secret.as_bytes(), secret.as_bytes()).then_some(info)
    }

    /// Rate limit for visitor events: [`MAX_EVENTS_PER_MINUTE`] per page and client.
    pub fn rate_ok(&self, project: &str, page: &str, client: &str) -> bool {
        self.rate_ok_at(project, page, client, Instant::now())
    }

    fn rate_ok_at(&self, project: &str, page: &str, client: &str, now: Instant) -> bool {
        self.rate.hit((project.into(), page.into(), client.into()), MAX_EVENTS_PER_MINUTE, now)
    }

    /// Remove files of pages that no longer exist (or whose id was reused) from a project.
    pub fn sweep_orphan_files(&self, attachments: &crate::attachments::AttachmentStore, project: &str) -> usize {
        let live: Vec<PageOwner> = self.list(project).iter().map(PageInfo::owner).collect();
        attachments.sweep_orphans(project, &live)
    }

    /// Rate limit for uploads through a page: [`MAX_UPLOADS_PER_MINUTE`] per page and user.
    pub fn upload_rate_ok(&self, project: &str, page: &str, user: &str) -> bool {
        self.upload_rate.hit((project.into(), page.into(), user.into()), MAX_UPLOADS_PER_MINUTE, Instant::now())
    }

    /// Publish an event from a page. `ty` gets the `page.` prefix when missing;
    /// `targets` (default: all of the page's) must be within the page's allowed targets.
    pub fn emit(&self, info: &PageInfo, project: &str, ty: &str, data: Value, targets: Option<Vec<Target>>, actor: Actor) -> Result<ForgeEvent> {
        self.emit_with_files(info, project, ty, data, targets, actor, vec![])
    }

    /// [`Self::emit`] with the already validated files the event refers to.
    #[allow(clippy::too_many_arguments)]
    pub fn emit_with_files(
        &self,
        info: &PageInfo,
        project: &str,
        ty: &str,
        data: Value,
        targets: Option<Vec<Target>>,
        actor: Actor,
        files: Vec<ChatFile>,
    ) -> Result<ForgeEvent> {
        let ty = page_event_type(ty)?;
        ensure!(data.to_string().len() <= MAX_EVENT_DATA_BYTES, "event data is too large (max {} KB)", MAX_EVENT_DATA_BYTES / 1024);
        let targets = match targets {
            None => info.targets.clone(),
            Some(t) => {
                for x in &t {
                    ensure!(info.targets.contains(x), "target `{}` is not allowed for this page (allowed: {})", x.label(), info.targets.iter().map(Target::label).collect::<Vec<_>>().join(", "));
                }
                t
            }
        };
        let mut ev = ForgeEvent::new(project, EventSource::new(EventSourceKind::Page, Some(info.id.clone())), &ty, data).with_actor(actor).with_targets(targets).with_files(files);
        if ev.id.trim().is_empty() {
            ev.id = uuid::Uuid::new_v4().to_string();
        }
        // Recorded before the publish: the delivery watcher updates these records.
        if !ev.targets.is_empty() {
            self.events.deliveries().sent(project, &info.id, &ev.id, &ev.r#type, &ev.targets);
        }
        self.events.publish(ev)
    }
}

pub fn guest() -> Actor {
    Actor::new(ActorKind::Guest, "guest")
}

/// Prefix `page.` when missing and validate the name.
pub fn page_event_type(ty: &str) -> Result<String> {
    let ty = ty.trim();
    let full = if ty.starts_with("page.") { ty.to_string() } else { format!("page.{ty}") };
    ensure!(valid_event_type(&full), "invalid event type `{full}`: use dotted lowercase names like `page.click` (max 64 chars)");
    Ok(full)
}

pub fn new_secret() -> String {
    crate::util::secrets::generate_base64(24)
}

pub use crate::util::secrets::ct_eq;

fn write_atomic(path: &std::path::Path, text: &str) -> Result<()> {
    crate::util::fsx::write_atomic(path, text.as_bytes())?;
    Ok(())
}

/// Cheap server-side sanity check of page source (the real compile happens in the
/// viewer, which reports failures as `page.error` events).
pub fn check_source(src: &str) -> Result<()> {
    ensure!(src.len() <= MAX_SOURCE_BYTES, "page source is too large ({} bytes, max {} KB)", src.len(), MAX_SOURCE_BYTES / 1024);
    ensure!(src.contains("export default"), "page source must `export default function Page() {{ … }}`");
    ensure!(!src.contains("import("), "dynamic import() is not allowed; pages may only import `react` and `forge`");
    for m in import_specifiers(src) {
        ensure!(m == "react" || m == "forge", "pages may only import `react` and `forge`, not `{m}`");
    }
    Ok(())
}

/// Module names in `from "x"`, `import "x"` and `require("x")` positions (best effort).
fn import_specifiers(src: &str) -> Vec<String> {
    let mut out = Vec::new();
    for (key, skip_ws) in [("from", true), ("import", true), ("require(", false)] {
        let mut rest = src;
        while let Some(i) = rest.find(key) {
            let before_ok = i == 0 || !rest[..i].chars().next_back().is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '$' || c == '.');
            let mut after = &rest[i + key.len()..];
            if skip_ws {
                after = after.trim_start();
            }
            if before_ok {
                if let Some(q) = after.chars().next().filter(|c| *c == '"' || *c == '\'' || *c == '`') {
                    if let Some(end) = after[1..].find(q) {
                        out.push(after[1..1 + end].to_string());
                    }
                }
            }
            rest = &rest[i + key.len()..];
        }
    }
    out
}

// -- state patching ------------------------------------------------------------

/// Path syntax: dot-separated keys, numeric keys index arrays (`items.0.name`); empty = root.
fn segments(path: &str) -> Result<Vec<&str>> {
    let p = path.trim().trim_matches('.');
    if p.is_empty() {
        return Ok(vec![]);
    }
    let segs: Vec<&str> = p.split('.').collect();
    ensure!(segs.iter().all(|s| !s.is_empty() && *s != "__proto__"), "invalid path `{path}`");
    Ok(segs)
}

fn index(seg: &str, len: usize, allow_end: bool) -> Result<usize> {
    let i: usize = seg.parse().map_err(|_| anyhow::anyhow!("`{seg}` is not an array index"))?;
    ensure!(i < len || (allow_end && i == len), "index {i} out of range (length {len})");
    Ok(i)
}

/// Walk to the container at `segs` creating objects as needed.
fn walk_mut<'a>(mut cur: &'a mut Value, segs: &[&str]) -> Result<&'a mut Value> {
    for s in segs {
        if cur.is_null() {
            *cur = json!({});
        }
        cur = match cur {
            Value::Object(m) => m.entry(s.to_string()).or_insert(Value::Null),
            Value::Array(a) => {
                let i = index(s, a.len(), false)?;
                &mut a[i]
            }
            _ => bail!("cannot descend into a non-container at `{s}`"),
        };
    }
    Ok(cur)
}

fn deep_merge(dst: &mut Value, src: &Value) {
    match (dst, src) {
        (Value::Object(d), Value::Object(s)) => {
            for (k, v) in s {
                match d.get_mut(k) {
                    Some(dv) if dv.is_object() && v.is_object() => deep_merge(dv, v),
                    _ => {
                        d.insert(k.clone(), v.clone());
                    }
                }
            }
        }
        (d, s) => *d = s.clone(),
    }
}

/// Apply `ops` to `state` atomically (on error `state` is untouched).
/// `set` writes a value (creating objects on the way; an array index equal to the
/// length appends), `merge` deep-merges an object, `append` pushes onto an array
/// (created when missing), `remove` deletes a key or array element (missing: no-op).
pub fn apply_ops(state: &mut Value, ops: &[StateOp]) -> Result<()> {
    let mut work = state.clone();
    for (n, op) in ops.iter().enumerate() {
        apply_one(&mut work, op).with_context(|| format!("op {n} (`{}` at `{}`)", op.op, op.path))?;
    }
    *state = work;
    Ok(())
}

fn apply_one(root: &mut Value, op: &StateOp) -> Result<()> {
    let segs = segments(&op.path)?;
    let need_value = || op.value.clone().ok_or_else(|| anyhow::anyhow!("`{}` needs a `value`", op.op));
    match op.op.as_str() {
        "set" => {
            let v = need_value()?;
            let Some((last, parent)) = segs.split_last() else {
                ensure!(v.is_object(), "the root state must be an object");
                *root = v;
                return Ok(());
            };
            let container = walk_mut(root, parent)?;
            if container.is_null() {
                *container = json!({});
            }
            match container {
                Value::Object(m) => {
                    m.insert(last.to_string(), v);
                }
                Value::Array(a) => {
                    let i = index(last, a.len(), true)?;
                    if i == a.len() {
                        a.push(v);
                    } else {
                        a[i] = v;
                    }
                }
                _ => bail!("cannot set into a non-container"),
            }
        }
        "merge" => {
            let v = need_value()?;
            ensure!(v.is_object(), "`merge` needs an object value");
            let target = walk_mut(root, &segs)?;
            if target.is_null() {
                *target = json!({});
            }
            ensure!(target.is_object(), "`merge` target is not an object");
            deep_merge(target, &v);
        }
        "append" => {
            let v = need_value()?;
            let target = walk_mut(root, &segs)?;
            if target.is_null() {
                *target = json!([]);
            }
            match target {
                Value::Array(a) => a.push(v),
                _ => bail!("`append` target is not an array"),
            }
        }
        "remove" => {
            let Some((last, parent)) = segs.split_last() else {
                *root = json!({});
                return Ok(());
            };
            // Don't create containers just to remove from them.
            let mut cur: &mut Value = root;
            for s in parent {
                let next = match cur {
                    Value::Object(m) => m.get_mut(*s),
                    Value::Array(a) => s.parse::<usize>().ok().and_then(|i| a.get_mut(i)),
                    _ => None,
                };
                match next {
                    Some(n) => cur = n,
                    None => return Ok(()),
                }
            }
            match cur {
                Value::Object(m) => {
                    m.remove(*last);
                }
                Value::Array(a) => {
                    if let Ok(i) = last.parse::<usize>() {
                        if i < a.len() {
                            a.remove(i);
                        }
                    }
                }
                _ => {}
            }
        }
        "test" => {
            let v = need_value()?;
            let cur = get_path(root, &op.path).unwrap_or(&Value::Null);
            ensure!(json_eq(cur, &v), "value at `{}` changed", op.path);
        }
        other => bail!("unknown op `{other}` (use set, merge, append, remove or test)"),
    }
    Ok(())
}

/// Deep equality where numbers compare by value (`1` equals `1.0`).
fn json_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x == y || x.as_f64() == y.as_f64(),
        (Value::Array(x), Value::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(p, q)| json_eq(p, q)),
        (Value::Object(x), Value::Object(y)) => x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| json_eq(v, w))),
        _ => a == b,
    }
}

/// Value at a dotted path (None when missing).
pub fn get_path<'a>(state: &'a Value, path: &str) -> Option<&'a Value> {
    let mut cur = state;
    for s in segments(path).ok()? {
        cur = match cur {
            Value::Object(m) => m.get(s)?,
            Value::Array(a) => a.get(s.parse::<usize>().ok()?)?,
            _ => return None,
        };
    }
    Some(cur)
}

/// Parse `ops` from a JSON array.
pub fn parse_ops(v: &Value) -> Result<Vec<StateOp>> {
    ensure!(v.is_array(), "`ops` must be an array of {{op, path, value?}}");
    serde_json::from_value(v.clone()).map_err(|e| anyhow::anyhow!("invalid `ops`: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn op(op: &str, path: &str, value: Option<Value>) -> StateOp {
        StateOp { op: op.into(), path: path.into(), value }
    }

    #[test]
    fn ops_set_merge_append_remove() {
        let mut s = json!({});
        apply_ops(&mut s, &[op("set", "answers.q1", Some(json!("hi"))), op("append", "items", Some(json!("a"))), op("append", "items", Some(json!("b")))]).unwrap();
        assert_eq!(s, json!({"answers": {"q1": "hi"}, "items": ["a", "b"]}));
        apply_ops(&mut s, &[op("merge", "answers", Some(json!({"q2": "yo", "n": {"x": 1}}))), op("merge", "answers", Some(json!({"n": {"y": 2}})))]).unwrap();
        assert_eq!(s["answers"], json!({"q1": "hi", "q2": "yo", "n": {"x": 1, "y": 2}}));
        apply_ops(&mut s, &[op("remove", "items.0", None), op("remove", "answers.q1", None), op("remove", "nope.x", None)]).unwrap();
        assert_eq!(s, json!({"answers": {"q2": "yo", "n": {"x": 1, "y": 2}}, "items": ["b"]}));
        apply_ops(&mut s, &[op("set", "items.1", Some(json!("c"))), op("set", "items.0", Some(json!("z")))]).unwrap();
        assert_eq!(s["items"], json!(["z", "c"]));
        apply_ops(&mut s, &[op("set", "", Some(json!({"fresh": true})))]).unwrap();
        assert_eq!(s, json!({"fresh": true}));
    }

    #[test]
    fn op_test_compares_and_is_atomic() {
        let mut s = json!({"d": {"n": [1, 2], "x": "a"}});
        apply_ops(&mut s, &[op("test", "d", Some(json!({"x": "a", "n": [1.0, 2]}))), op("set", "d.x", Some(json!("b")))]).unwrap();
        assert_eq!(s["d"]["x"], json!("b"));
        // A missing path equals null.
        apply_ops(&mut s, &[op("test", "nope", Some(json!(null))), op("set", "k", Some(json!(1)))]).unwrap();
        let before = s.clone();
        let err = apply_ops(&mut s, &[op("set", "k", Some(json!(2))), op("test", "d.x", Some(json!("zzz")))]).unwrap_err();
        assert!(format!("{err:#}").contains("value at `d.x` changed"), "{err:#}");
        assert_eq!(s, before);
        assert!(apply_ops(&mut s, &[op("test", "d.x", None)]).is_err());
    }

    #[test]
    fn op_value_null_is_a_value_but_absent_is_not() {
        let with_null: StateOp = serde_json::from_value(json!({"op": "test", "path": "diagram", "value": null})).unwrap();
        assert_eq!(with_null.value, Some(Value::Null));
        let without: StateOp = serde_json::from_value(json!({"op": "test", "path": "diagram"})).unwrap();
        assert_eq!(without.value, None);
        let mut s = json!({});
        apply_ops(&mut s, &[with_null, op("set", "diagram", Some(json!({"v": 1})))]).unwrap();
        assert_eq!(s["diagram"], json!({"v": 1}));
        let err = apply_ops(&mut s, &[without]).unwrap_err();
        assert!(format!("{err:#}").contains("needs a `value`"), "{err:#}");
        // A null `set` is allowed too.
        apply_ops(&mut s, &[op("set", "diagram", Some(json!(null)))]).unwrap();
    }

    #[test]
    fn ops_are_atomic_and_validated() {
        let mut s = json!({"a": 1});
        let before = s.clone();
        let err = apply_ops(&mut s, &[op("set", "b", Some(json!(2))), op("append", "a", Some(json!(3)))]).unwrap_err();
        assert!(format!("{err:#}").contains("not an array"), "{err:#}");
        assert_eq!(s, before);
        assert!(apply_ops(&mut s, &[op("bogus", "a", None)]).is_err());
        assert!(apply_ops(&mut s, &[op("set", "a", None)]).is_err());
        assert!(apply_ops(&mut s, &[op("set", "__proto__.x", Some(json!(1)))]).is_err());
        assert!(apply_ops(&mut s, &[op("set", "", Some(json!(5)))]).is_err());
        assert!(apply_ops(&mut s, &[op("merge", "a", Some(json!({"x": 1})))]).is_err());
        assert_eq!(s, before);
    }

    #[test]
    fn get_path_reads_nested() {
        let s = json!({"a": {"b": [10, {"c": 3}]}});
        assert_eq!(get_path(&s, "a.b.1.c"), Some(&json!(3)));
        assert_eq!(get_path(&s, ""), Some(&s));
        assert_eq!(get_path(&s, "a.x"), None);
    }

    #[test]
    fn source_checks() {
        assert!(check_source("import {emit} from 'forge';\nimport React from \"react\";\nexport default function Page(){return null}").is_ok());
        assert!(check_source("import x from 'lodash';\nexport default function Page(){}").is_err());
        assert!(check_source("export default function Page(){ import('x') }").is_err());
        assert!(check_source("const a = require('fs'); export default function Page(){}").is_err());
        assert!(check_source("function Page(){}").is_err());
        assert!(check_source(&format!("export default 1;{}", "x".repeat(MAX_SOURCE_BYTES))).is_err());
    }

    #[test]
    fn event_types_get_page_prefix() {
        assert_eq!(page_event_type("click").unwrap(), "page.click");
        assert_eq!(page_event_type("page.submit").unwrap(), "page.submit");
        assert!(page_event_type("Bad Type").is_err());
    }

    #[test]
    fn constant_time_compare() {
        assert!(ct_eq(b"abc", b"abc"));
        assert!(!ct_eq(b"abc", b"abd"));
        assert!(!ct_eq(b"abc", b"abcd"));
    }

    fn env() -> (Arc<Pages>, PathBuf, String) {
        let dir = std::env::temp_dir().join(format!("forge-pages-{}", rand::random::<u32>()));
        let _ = std::fs::remove_dir_all(&dir);
        let projects = Arc::new(ProjectStore::open(&dir).unwrap());
        let p = projects.create("Demo", None, &dir, None).unwrap();
        let events = Events::new(projects.clone());
        (Pages::new(projects, events), dir, p.id)
    }

    const SRC: &str = "import { Ask } from 'forge';\nexport default function Page() { return <Ask id=\"q\" prompt=\"?\" />; }";

    #[test]
    fn crud_versions_rollback() {
        let (pages, _d, p) = env();
        let info = pages.create(&p, "home", "Home", SRC, None, "prime").unwrap();
        assert_eq!(info.current_version, 1);
        assert_eq!(info.targets, vec![Target::Prime]);
        assert!(pages.create(&p, "home", "Again", SRC, None, "prime").is_err());
        assert!(pages.create(&p, "Bad Id", "x", SRC, None, "prime").is_err());
        let v2 = pages.update_source(&p, "home", "export default function Page(){ return <b>2</b> }", Some("Home 2")).unwrap();
        assert_eq!((v2.current_version, v2.title.as_str()), (2, "Home 2"));
        let v3 = pages.rollback(&p, "home", 1).unwrap();
        assert_eq!(v3.current_version, 3);
        assert_eq!(pages.current_source(&p, "home").unwrap().1, SRC);
        assert_eq!(pages.versions(&p, "home").unwrap().len(), 3);
        let before = pages.get(&p, "home").unwrap();
        let mut rx = pages.subscribe();
        let r = pages.rename(&p, "home", "  Renamed ").unwrap();
        let n = rx.try_recv().unwrap();
        assert_eq!((n.page.as_str(), n.kind), ("home", NoticeKind::Source), "viewers are notified");
        assert_eq!((r.title.as_str(), r.id.as_str(), r.current_version), ("Renamed", "home", 3));
        assert_eq!(r.share_secret, before.share_secret);
        assert!(r.updated_at >= before.updated_at);
        assert!(pages.rename(&p, "home", "   ").is_err());
        assert!(pages.rename(&p, "home", &"x".repeat(121)).is_err());
        assert!(pages.rename(&p, "nope", "T").is_err());
        assert_eq!(pages.get(&p, "home").unwrap().title, "Renamed");
        assert!(pages.rollback(&p, "home", 9).is_err());
        assert_eq!(pages.list(&p).len(), 1);
        pages.delete(&p, "home").unwrap();
        assert!(pages.get(&p, "home").is_err());
        assert!(pages.list(&p).is_empty());
    }

    #[test]
    fn state_patch_persists_and_notifies() {
        let (pages, _d, p) = env();
        pages.create(&p, "home", "Home", SRC, None, "prime").unwrap();
        let mut rx = pages.subscribe();
        let st = pages.patch_state(&p, "home", &[op("set", "answers.q", Some(json!("A")))]).unwrap();
        assert_eq!(st, json!({"answers": {"q": "A"}}));
        assert_eq!(pages.state(&p, "home").unwrap(), st);
        assert_eq!(rx.try_recv().unwrap().kind, NoticeKind::State);
        let big = "x".repeat(MAX_STATE_BYTES);
        assert!(pages.patch_state(&p, "home", &[op("set", "big", Some(json!(big)))]).is_err());
        assert_eq!(pages.state(&p, "home").unwrap(), st);
    }

    #[test]
    fn secret_verify_and_regenerate_revokes() {
        let (pages, _d, p) = env();
        let info = pages.create(&p, "home", "Home", SRC, None, "prime").unwrap();
        assert!(pages.verify(&p, "home", &info.share_secret).is_some());
        assert!(pages.verify(&p, "home", "nope").is_none());
        assert!(pages.verify(&p, "other", &info.share_secret).is_none());
        let new = pages.regenerate_secret(&p, "home").unwrap();
        assert_ne!(new.share_secret, info.share_secret);
        assert!(pages.verify(&p, "home", &info.share_secret).is_none());
        assert!(pages.verify(&p, "home", &new.share_secret).is_some());
    }

    #[test]
    fn emit_targets_actor_limits() {
        let (pages, _d, p) = env();
        let info = pages.create(&p, "home", "Home", SRC, Some(vec![Target::Prime, Target::parse("worker:coder").unwrap()]), "prime").unwrap();
        let mut rx = pages.events().subscribe();
        let ev = pages.emit(&info, &p, "question", json!({"id": "q", "text": "hi"}), None, guest()).unwrap();
        assert_eq!(ev.r#type, "page.question");
        assert_eq!(ev.targets.len(), 2);
        assert_eq!(ev.actor.as_ref().unwrap().kind, ActorKind::Guest);
        assert_eq!(ev.source.id.as_deref(), Some("home"));
        assert_eq!(rx.try_recv().unwrap().id, ev.id);
        let sub = pages.emit(&info, &p, "page.click", json!(null), Some(vec![Target::Prime]), guest()).unwrap();
        assert_eq!(sub.targets, vec![Target::Prime]);
        assert!(pages.emit(&info, &p, "page.click", json!(null), Some(vec![Target::parse("worker:other").unwrap()]), guest()).is_err());
        assert!(pages.emit(&info, &p, "Bad Type!", json!(null), None, guest()).is_err());
        assert!(pages.emit(&info, &p, "big", json!("x".repeat(MAX_EVENT_DATA_BYTES)), None, guest()).is_err());
        assert_eq!(pages.page_events(&p, "home", 10).len(), 2);
        assert!(pages.last_events(&p).contains_key("home"));
    }

    #[test]
    fn rate_limit_per_page_and_client() {
        let (pages, _d, p) = env();
        let t = Instant::now();
        for _ in 0..MAX_EVENTS_PER_MINUTE {
            assert!(pages.rate_ok_at(&p, "home", "1.2.3.4", t));
        }
        assert!(!pages.rate_ok_at(&p, "home", "1.2.3.4", t));
        assert!(pages.rate_ok_at(&p, "home", "5.6.7.8", t));
        assert!(pages.rate_ok_at(&p, "other", "1.2.3.4", t));
        assert!(pages.rate_ok_at(&p, "home", "1.2.3.4", t + Duration::from_secs(61)));
    }
}
