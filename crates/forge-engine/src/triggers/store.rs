//! Storage of triggers and their history, and the user-facing CRUD.

use super::*;

fn stamp_of(path: &std::path::Path) -> Option<FileStamp> {
    let m = std::fs::metadata(path).ok()?;
    Some((m.modified().ok()?, m.len()))
}

pub(super) fn valid_id(id: &str) -> bool {
    crate::util::ids::valid_slug(id, 40, false)
}

pub(super) fn slugify(name: &str) -> String {
    // The cut at 36 characters may leave a trailing dash.
    crate::util::ids::slugify(name, 36, "trigger").trim_end_matches('-').to_string()
}

impl Triggers {
    pub(super) fn file(&self, project: &str) -> PathBuf {
        self.engine.projects().dir(project).join("triggers.json")
    }

    pub(super) fn history_file(&self, project: &str, tid: &str) -> PathBuf {
        self.engine.projects().dir(project).join("triggers").join(format!("{tid}.jsonl"))
    }

    /// Read a project's triggers. A missing file is an empty list; a file that can't be read or
    /// parsed is an error (callers must not treat it as "no triggers" and write over it).
    pub(super) fn try_load(&self, project: &str) -> Result<Vec<Trigger>, TriggerError> {
        let path = self.file(project);
        // The parsed file is cached by its stamp: a file changed behind our back is read again.
        let stamp = stamp_of(&path);
        if let Some(stamp) = stamp {
            if let Some((cached, list)) = self.cache.lock().unwrap().get(project) {
                if *cached == stamp {
                    return Ok(list.clone());
                }
            }
        }
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
            Err(e) => {
                tracing::error!("triggers of project `{project}`: can't read {}: {e}", path.display());
                return Err(TriggerError::Invalid(format!("can't read triggers.json of project `{project}`: {e}")));
            }
        };
        let parsed: Result<Vec<Trigger>, TriggerError> = serde_json::from_str(&text).map_err(|e| {
            tracing::error!("triggers of project `{project}`: {} is unreadable ({e}); leaving the file untouched, no trigger of this project runs", path.display());
            TriggerError::Invalid(format!("triggers.json of project `{project}` is unreadable ({e}); fix or remove the file (it is not overwritten)"))
        });
        if let (Ok(list), Some(stamp)) = (&parsed, stamp) {
            self.cache.lock().unwrap().insert(project.to_string(), (stamp, list.clone()));
        }
        parsed
    }

    /// Like [try_load], for readers that can only skip: an unreadable file is logged (by
    /// [try_load]) and counts as empty.
    pub(super) fn load(&self, project: &str) -> Vec<Trigger> {
        self.try_load(project).unwrap_or_default()
    }

    pub(super) fn save(&self, project: &str, list: &[Trigger]) -> Result<(), TriggerError> {
        let path = self.file(project);
        let tmp = path.with_extension("json.tmp");
        let text = serde_json::to_string_pretty(list).map_err(|e| TriggerError::Invalid(e.to_string()))?;
        crate::util::fsx::write_atomic_via(&path, &tmp, text.as_bytes()).map_err(|e| TriggerError::Invalid(format!("can't save triggers: {e}")))?;
        match stamp_of(&path) {
            Some(stamp) => {
                self.cache.lock().unwrap().insert(project.to_string(), (stamp, list.to_vec()));
            }
            None => {
                self.cache.lock().unwrap().remove(project);
            }
        }
        Ok(())
    }

    /// The I/O lock of a project's triggers.json.
    fn io_lock(&self, project: &str) -> Arc<Mutex<()>> {
        self.io.lock().unwrap().entry(project.to_string()).or_default().clone()
    }

    pub(super) fn mutate<R>(&self, project: &str, f: impl FnOnce(&mut Vec<Trigger>) -> Result<R, TriggerError>) -> Result<R, TriggerError> {
        let lock = self.io_lock(project);
        let _g = lock.lock().unwrap();
        // Never start from an unreadable file: saving would overwrite every trigger in it.
        let mut list = self.try_load(project)?;
        let r = f(&mut list)?;
        self.save(project, &list)?;
        Ok(r)
    }

    pub fn list(&self, project: &str) -> Vec<Trigger> {
        self.load(project)
    }

    pub fn get(&self, project: &str, id: &str) -> Result<Trigger, TriggerError> {
        self.try_load(project)?.into_iter().find(|t| t.id == id).ok_or_else(|| TriggerError::NotFound(format!("trigger `{id}` not found")))
    }

    /// The project must exist.
    pub(super) fn require_project(&self, project: &str) -> Result<(), TriggerError> {
        if self.engine.projects().exists(project) {
            Ok(())
        } else {
            Err(TriggerError::NotFound(format!("project `{project}` not found")))
        }
    }

    pub(super) fn project_exists(&self, project: &str) -> Result<crate::projects::Project, TriggerError> {
        self.engine.projects().get(project).ok_or_else(|| TriggerError::NotFound(format!("project `{project}` not found")))
    }

    /// Create a trigger from JSON (see docs/triggers.md). The webhook secret is
    /// generated; the returned trigger carries it in full (show it once).
    pub fn create(&self, project: &str, input: Value, by: &str) -> Result<Trigger, TriggerError> {
        let p = self.project_exists(project)?;
        let mut t: Trigger = serde_json::from_value(input).map_err(|e| TriggerError::Invalid(format!("invalid trigger: {e}")))?;
        t.name = t.name.trim().to_string();
        t.created_by = Some(by.to_string());
        t.created_at = Utc::now();
        t.last_fired_at = None;
        t.last_result = None;
        t.last_tick = Some(Utc::now());
        if let Source::Webhook { secret, .. } = &mut t.source {
            *secret = generate_secret();
        }
        self.validate(&p, &t)?;
        let created = self.mutate(project, |list| {
            if t.id.trim().is_empty() {
                let base = slugify(&t.name);
                let mut id = base.clone();
                let mut n = 2;
                while list.iter().any(|x| x.id == id) {
                    id = format!("{base}-{n}");
                    n += 1;
                }
                t.id = id;
            } else {
                t.id = t.id.trim().to_string();
                if !valid_id(&t.id) {
                    return invalid(format!("invalid trigger id `{}`: use lowercase letters, digits and `-` (max 40 chars)", t.id));
                }
                if list.iter().any(|x| x.id == t.id) {
                    return Err(TriggerError::Conflict(format!("trigger `{}` already exists", t.id)));
                }
            }
            list.push(t.clone());
            Ok(t.clone())
        })?;
        self.notify.notify_one();
        Ok(created)
    }

    /// Change a trigger. `patch` holds the fields to replace (`source` and `target` as a whole;
    /// the webhook secret is kept unless regenerated).
    pub fn update(&self, project: &str, id: &str, patch: Value) -> Result<Trigger, TriggerError> {
        let p = self.project_exists(project)?;
        let Value::Object(patch) = patch else { return invalid("the update must be a JSON object") };
        let updated = self.mutate(project, |list| {
            let t = list.iter_mut().find(|t| t.id == id).ok_or_else(|| TriggerError::NotFound(format!("trigger `{id}` not found")))?;
            let mut cur = serde_json::to_value(&*t).map_err(|e| TriggerError::Invalid(e.to_string()))?;
            let m = cur.as_object_mut().unwrap();
            for (k, v) in patch {
                if matches!(k.as_str(), "id" | "created_by" | "created_at" | "last_fired_at" | "last_result" | "last_tick") {
                    continue;
                }
                m.insert(k, v);
            }
            let mut next: Trigger = serde_json::from_value(cur).map_err(|e| TriggerError::Invalid(format!("invalid trigger: {e}")))?;
            next.name = next.name.trim().to_string();
            // Secrets: only regenerate_secret changes the webhook secret; a masked github secret is kept.
            match (&mut next.source, &t.source) {
                (Source::Webhook { secret, github_secret }, old) => {
                    let (old_secret, old_gh) = match old {
                        Source::Webhook { secret, github_secret } => (secret.clone(), github_secret.clone()),
                        _ => (String::new(), None),
                    };
                    *secret = if old_secret.is_empty() { generate_secret() } else { old_secret };
                    if github_secret.as_deref().is_some_and(|g| g.starts_with(MASK_PREFIX)) {
                        *github_secret = old_gh;
                    }
                    if github_secret.as_deref().is_some_and(|g| g.trim().is_empty()) {
                        *github_secret = None;
                    }
                }
                _ => {}
            }
            self.validate(&p, &next)?;
            let schedule_changed = next.source != t.source;
            let resumed = next.enabled && !t.enabled;
            next.last_fired_at = t.last_fired_at;
            next.last_result = t.last_result.clone();
            next.last_tick = if schedule_changed || resumed { Some(Utc::now()) } else { t.last_tick };
            *t = next;
            Ok(t.clone())
        })?;
        if matches!(updated.source, Source::Schedule { .. }) {
            self.cursors.lock().unwrap().remove(&(project.to_string(), id.to_string()));
        }
        self.notify.notify_one();
        Ok(updated)
    }

    pub fn delete(&self, project: &str, id: &str) -> Result<(), TriggerError> {
        self.require_project(project)?;
        self.mutate(project, |list| {
            let n = list.len();
            list.retain(|t| t.id != id);
            if list.len() == n {
                return Err(TriggerError::NotFound(format!("trigger `{id}` not found")));
            }
            Ok(())
        })?;
        let key = (project.to_string(), id.to_string());
        self.cursors.lock().unwrap().remove(&key);
        self.pending.lock().unwrap().remove(&key);
        self.running.lock().unwrap().remove(&key);
        self.today.lock().unwrap().remove(&key);
        let _ = std::fs::remove_file(self.history_file(project, id));
        self.notify.notify_one();
        Ok(())
    }

    /// A new webhook secret; returned in full (once).
    pub fn regenerate_secret(&self, project: &str, id: &str) -> Result<Trigger, TriggerError> {
        self.require_project(project)?;
        self.mutate(project, |list| {
            let t = list.iter_mut().find(|t| t.id == id).ok_or_else(|| TriggerError::NotFound(format!("trigger `{id}` not found")))?;
            match &mut t.source {
                Source::Webhook { secret, .. } => *secret = generate_secret(),
                _ => return invalid("only webhook triggers have a secret"),
            }
            Ok(t.clone())
        })
    }

    pub(super) fn validate(&self, p: &crate::projects::Project, t: &Trigger) -> Result<(), TriggerError> {
        if t.name.is_empty() || t.name.len() > 80 {
            return invalid("`name` is required (at most 80 characters)");
        }
        let webhook = matches!(t.source, Source::Webhook { .. });
        match &t.source {
            Source::Schedule { cron, every, timezone } => {
                Schedule::new(cron.as_deref(), every.as_deref(), timezone.as_deref()).map_err(|e| TriggerError::Invalid(format!("source: {e}")))?;
            }
            Source::Webhook { github_secret, .. } => {
                if github_secret.as_deref().is_some_and(|g| g.len() > 256) {
                    return invalid("source: `github_secret` is too long");
                }
            }
            Source::Event { event_type, source_kind, filters, .. } => {
                let ok = if let Some(prefix) = event_type.strip_suffix('.') {
                    !prefix.is_empty() && prefix.split('.').all(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'))
                } else {
                    valid_event_type(event_type)
                };
                if !ok {
                    return invalid(format!("source: invalid event type `{event_type}` (an exact name like `run.failed`, or a prefix ending with `.` like `page.`)"));
                }
                if let Some(k) = source_kind.as_deref() {
                    if EventSourceKind::parse(k).is_none() {
                        return invalid(format!("source: unknown source_kind `{k}` (schedule, webhook, run, page, question, manual, system)"));
                    }
                }
                for f in filters {
                    path_steps(&f.path).map_err(|e| TriggerError::Invalid(format!("source: where: {e}")))?;
                }
            }
            Source::Manual => {}
        }
        let tpl = |s: &str, at: &str| validate_template(s, webhook).map_err(|e| TriggerError::Invalid(format!("target {at}: {e}")));
        let check_worktree = |w: &Option<String>| -> Result<(), TriggerError> {
            if let Some(w) = w {
                if !p.worktrees.contains_key(w) {
                    let known: Vec<&String> = p.worktrees.keys().collect();
                    return invalid(format!("target: worktree `{w}` not found in project `{}` (known: {})", p.id, if known.is_empty() { "none".into() } else { known.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ") }));
                }
            }
            Ok(())
        };
        match &t.target {
            TriggerTarget::Run { pipeline, arguments, worktree, label } => {
                let detail = self.engine.project_library(&p.id).pipeline(pipeline).ok_or_else(|| TriggerError::Invalid(format!("target: pipeline `{pipeline}` not found in project `{}`", p.id)))?;
                if let Some(spec) = &detail.spec {
                    for k in arguments.keys() {
                        if !spec.body.inputs.iter().any(|i| &i.name == k) {
                            let names: Vec<&str> = spec.body.inputs.iter().map(|i| i.name.as_str()).collect();
                            return invalid(format!("target: pipeline `{pipeline}` has no input `{k}` (inputs: {})", if names.is_empty() { "none".into() } else { names.join(", ") }));
                        }
                    }
                    let missing: Vec<&str> = spec.body.inputs.iter().filter(|i| !i.optional && i.default.is_none() && !arguments.contains_key(&i.name)).map(|i| i.name.as_str()).collect();
                    if !missing.is_empty() {
                        return invalid(format!("target: pipeline `{pipeline}` needs input(s) {} in `arguments`", missing.join(", ")));
                    }
                }
                for (k, v) in arguments {
                    validate_json_templates(v, webhook, &format!("target arguments.{k}")).map_err(TriggerError::Invalid)?;
                }
                check_worktree(worktree)?;
                if let Some(l) = label {
                    tpl(l, "label")?;
                }
            }
            TriggerTarget::Prime { message } => {
                if message.trim().is_empty() {
                    return invalid("target: `message` is required");
                }
                tpl(message, "message")?;
            }
            TriggerTarget::Worker { name, worktree, message } => {
                if !p.workers.contains_key(name) {
                    let known: Vec<&str> = p.workers.keys().map(|s| s.as_str()).collect();
                    return invalid(format!("target: worker `{name}` not found in project `{}` (known: {})", p.id, if known.is_empty() { "none".into() } else { known.join(", ") }));
                }
                check_worktree(worktree)?;
                if message.trim().is_empty() {
                    return invalid("target: `message` is required");
                }
                tpl(message, "message")?;
            }
        }
        if let Some(n) = t.caps.max_firings_per_day {
            if n == 0 {
                return invalid("caps: `max_firings_per_day` must be at least 1");
            }
        }
        if t.caps.max_cost_usd_per_day.is_some_and(|c| !(c > 0.0) || !c.is_finite()) {
            return invalid("caps: `max_cost_usd_per_day` must be a positive number");
        }
        Ok(())
    }

    /// The next scheduled time of a (schedule) trigger.
    pub fn next_fire(&self, project: &str, t: &Trigger) -> Option<DateTime<Utc>> {
        if !t.enabled {
            return None;
        }
        let sched = t.schedule()?.ok()?;
        let from = self.cursors.lock().unwrap().get(&(project.to_string(), t.id.clone())).copied().unwrap_or_else(Utc::now);
        sched.next_after(from)
    }

    /// JSON for the API and MCP: secrets masked unless `reveal`; `next_fire` for schedules.
    pub fn view(&self, project: &str, t: &Trigger, reveal: bool) -> Value {
        let mut v = serde_json::to_value(t).unwrap_or(Value::Null);
        if let Some(src) = v.get_mut("source").and_then(Value::as_object_mut) {
            if !reveal {
                if let Some(Value::String(s)) = src.get("secret") {
                    src.insert("secret".into(), Value::String(mask(s)));
                }
            }
            if let Some(Value::String(s)) = src.get("github_secret") {
                if !s.is_empty() {
                    src.insert("github_secret".into(), Value::String(if reveal { s.clone() } else { mask(s) }));
                }
            }
            if let Source::Schedule { timezone, .. } = &t.source {
                src.insert("timezone_effective".into(), Value::String(timezone.clone().filter(|z| !z.trim().is_empty()).unwrap_or_else(|| local_tz().name().to_string())));
            }
        }
        if let Some(m) = v.as_object_mut() {
            m.remove("last_tick");
            m.insert("next_fire".into(), self.next_fire(project, t).map(|d| json!(d)).unwrap_or(Value::Null));
            if matches!(t.source, Source::Webhook { .. }) {
                m.insert("webhook_path".into(), json!(format!("hooks/{project}/{}", t.id)));
            }
            m.insert("project".into(), json!(project));
        }
        v
    }

    pub fn history(&self, project: &str, id: &str, limit: usize) -> Result<Vec<HistoryEntry>, TriggerError> {
        self.get(project, id)?;
        Ok(self.read_history(project, id, limit))
    }

    /// The newest `limit` entries, newest first.
    pub(super) fn read_history(&self, project: &str, id: &str, limit: usize) -> Vec<HistoryEntry> {
        let text = std::fs::read_to_string(self.history_file(project, id)).unwrap_or_default();
        let mut v: Vec<HistoryEntry> = text.lines().rev().filter_map(|l| serde_json::from_str(l).ok()).take(limit).collect();
        v.shrink_to_fit();
        v
    }

    pub(super) fn append_history(&self, project: &str, id: &str, entry: &HistoryEntry) {
        let path = self.history_file(project, id);
        let _ = std::fs::create_dir_all(path.parent().unwrap());
        if std::fs::metadata(&path).is_ok_and(|m| m.len() > HISTORY_ROTATE_BYTES) {
            if let Ok(text) = std::fs::read_to_string(&path) {
                let lines: Vec<&str> = text.lines().collect();
                let keep = lines[lines.len().saturating_sub(HISTORY_KEEP_LINES)..].join("\n");
                let _ = std::fs::write(&path, format!("{keep}\n"));
            }
        }
        if let (Ok(line), Ok(mut f)) = (serde_json::to_string(entry), std::fs::OpenOptions::new().create(true).append(true).open(&path)) {
            let _ = writeln!(f, "{line}");
        }
    }
}
