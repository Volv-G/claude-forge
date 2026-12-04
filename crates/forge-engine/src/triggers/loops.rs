//! The background loops: the event watcher and the scheduler.

use super::*;

impl Triggers {
    pub(super) async fn event_loop(self: Arc<Self>, mut rx: tokio::sync::broadcast::Receiver<ForgeEvent>) {
        loop {
            match rx.recv().await {
                Ok(ev) => {
                    // File I/O and firings can block (see [Triggers::spawn_fire]): off the async task.
                    let t = self.clone();
                    tokio::task::spawn_blocking(move || t.on_event_with(&ev, &*t.spawn_fire()));
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => tracing::warn!("trigger event watcher lagged by {n} events"),
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    }

    /// A firing dispatcher that runs each firing on its own blocking thread: a firing stuck
    /// on a worktree lock (a merge holds it for minutes) can't hold up other triggers.
    pub(super) fn spawn_fire(self: &Arc<Self>) -> Box<dyn Fn(&str, &str, FireInput) + Send + Sync> {
        let t = self.clone();
        Box::new(move |project: &str, id: &str, input: FireInput| {
            let (t, project, id) = (t.clone(), project.to_string(), id.to_string());
            tokio::task::spawn_blocking(move || {
                if let Err(e) = t.fire(&project, &id, input) {
                    tracing::warn!("trigger `{id}`: {e}");
                }
            });
        })
    }

    /// Handle one published event: release finished runs (queue), fire matching event triggers.
    pub fn on_event(&self, ev: &ForgeEvent) {
        self.on_event_with(ev, &|project, id, input| {
            if let Err(e) = self.fire(project, id, input) {
                tracing::warn!("trigger `{id}`: {e}");
            }
        });
    }

    pub(super) fn on_event_with(&self, ev: &ForgeEvent, fire: &dyn Fn(&str, &str, FireInput)) {
        if ev.source.kind == EventSourceKind::Run && ev.r#type.starts_with("run.") {
            if let Some(run_id) = ev.source.id.as_deref() {
                self.run_ended(&ev.project, run_id);
            }
        }
        for t in self.load(&ev.project) {
            if !t.enabled || !event_matches(&t.source, ev) {
                continue;
            }
            if let Some(c) = &ev.cause {
                if c.trigger == t.id {
                    tracing::info!("loop guard: trigger `{}` ignores event {} it caused itself", t.id, ev.r#type);
                    continue;
                }
                if c.depth >= MAX_DEPTH {
                    tracing::info!("loop guard: trigger `{}` not fired by {} (chain depth {})", t.id, ev.r#type, c.depth);
                    let input = FireInput::event(ev);
                    let entry = HistoryEntry { at: Utc::now(), source: input.details.clone(), outcome: Outcome::skipped(format!("loop guard: chain of trigger-caused events reached depth {MAX_DEPTH}")) };
                    self.append_history(&ev.project, &t.id, &entry);
                    continue;
                }
            }
            fire(&ev.project, &t.id, FireInput::event(ev));
        }
    }

    pub(super) fn run_ended(&self, project: &str, run_id: &str) {
        let keys: Vec<Key> = {
            let mut map = self.running.lock().unwrap();
            let mut keys = vec![];
            for (k, ids) in map.iter_mut() {
                if k.0 == project && ids.iter().any(|i| i == run_id) {
                    ids.retain(|i| i != run_id);
                    if ids.is_empty() {
                        keys.push(k.clone());
                    }
                }
            }
            for k in &keys {
                map.remove(k);
            }
            keys
        };
        for key in keys {
            self.fire_held(&key);
        }
    }

    /// Serve the schedules due at `now`; returns the earliest next fire time.
    /// Times missed while the server was down are skipped and logged once.
    pub fn scheduler_pass(&self, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
        self.scheduler_pass_with(now, &|project, id, input| {
            if let Err(e) = self.fire(project, id, input) {
                tracing::warn!("trigger `{id}`: {e}");
            }
        })
    }

    pub(super) fn scheduler_pass_with(&self, now: DateTime<Utc>, fire: &dyn Fn(&str, &str, FireInput)) -> Option<DateTime<Utc>> {
        let mut earliest: Option<DateTime<Utc>> = None;
        for p in self.engine.projects().list() {
            if p.archived_at.is_some() {
                continue;
            }
            for t in self.load(&p.id) {
                if !t.enabled {
                    continue;
                }
                let Some(Ok(sched)) = t.schedule() else { continue };
                let key = (p.id.clone(), t.id.clone());
                let cursor = self.cursors.lock().unwrap().get(&key).copied();
                let cursor = match cursor {
                    Some(c) => c,
                    None => {
                        // First sight (start-up, new or changed trigger).
                        let base = t.last_tick.unwrap_or(t.created_at);
                        let missed = sched.count_between(base, now, 10_000);
                        if missed > 0 {
                            let input = FireInput::schedule(&p.id, &t.id, now);
                            let reason = format!("missed {missed} scheduled time(s) while the server was down; not replayed");
                            tracing::info!("trigger `{}`: {reason}", t.id);
                            self.append_history(&p.id, &t.id, &HistoryEntry { at: now, source: input.details, outcome: Outcome::skipped(reason) });
                        }
                        self.set_tick(&p.id, &t.id, now);
                        self.cursors.lock().unwrap().insert(key.clone(), now);
                        now
                    }
                };
                let mut next = sched.next_after(cursor);
                if let Some(due) = next.filter(|n| *n <= now) {
                    self.cursors.lock().unwrap().insert(key.clone(), now);
                    self.set_tick(&p.id, &t.id, now);
                    fire(&p.id, &t.id, FireInput::schedule(&p.id, &t.id, due));
                    next = sched.next_after(now);
                }
                if let Some(n) = next {
                    earliest = Some(earliest.map_or(n, |e| e.min(n)));
                }
            }
        }
        earliest
    }

    pub(super) fn set_tick(&self, project: &str, id: &str, at: DateTime<Utc>) {
        let _ = self.mutate(project, |list| {
            if let Some(x) = list.iter_mut().find(|x| x.id == id) {
                x.last_tick = Some(at);
            }
            Ok(())
        });
    }

    pub(super) async fn scheduler_loop(self: Arc<Self>) {
        loop {
            let now = Utc::now();
            let t = self.clone();
            let earliest = tokio::task::spawn_blocking(move || t.scheduler_pass_with(now, &*t.spawn_fire())).await.unwrap_or_else(|e| {
                tracing::error!("trigger scheduler pass failed: {e}");
                None
            });
            let wait = earliest.map(|e| (e - Utc::now()).to_std().unwrap_or(Duration::ZERO)).unwrap_or(Duration::from_secs(60));
            let wait = wait.clamp(Duration::from_millis(200), Duration::from_secs(60));
            tokio::select! {
                _ = tokio::time::sleep(wait) => {}
                _ = self.notify.notified() => {}
            }
        }
    }
}
