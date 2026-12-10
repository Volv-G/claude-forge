//! Firing a trigger: reservations, overlap handling, caps and webhook calls.

use super::*;

/// One firing request.
#[derive(Debug, Clone)]
pub struct FireInput {
    /// The event handed to the template context and to agent deliveries.
    pub event: ForgeEvent,
    /// `body`, `headers`, `query` (webhooks).
    pub extra: Value,
    /// Source details for the history.
    pub details: Value,
    /// Chain depth of the firing (1 for schedule/webhook/manual).
    pub depth: u32,
    /// Manual firings work on paused triggers.
    pub manual: bool,
}

/// An HTTP webhook call, already split into parts (the server does no parsing).
pub struct WebhookRequest {
    pub method: String,
    /// Lower-case header names.
    pub headers: HashMap<String, String>,
    pub query: HashMap<String, String>,
    pub body: Vec<u8>,
}

#[derive(Debug, PartialEq)]
pub enum WebhookResult {
    NotFound,
    Unauthorized,
    Disabled,
    RateLimited,
    BadRequest(String),
    Accepted(Outcome),
}

impl FireInput {
    pub(super) fn synthetic(project: &str, tid: &str, kind: EventSourceKind, ty: &str, data: Value, details: Value, extra: Value, actor: Actor, manual: bool) -> Self {
        let event = ForgeEvent::new(project, EventSource::new(kind, Some(tid.to_string())), ty, data).with_actor(actor);
        FireInput { event, extra, details, depth: 1, manual }
    }

    pub fn schedule(project: &str, tid: &str, scheduled_for: DateTime<Utc>) -> Self {
        Self::synthetic(project, tid, EventSourceKind::Schedule, "schedule.tick", json!({"trigger": tid, "scheduled_for": scheduled_for}), json!({"kind": "schedule", "scheduled_for": scheduled_for}), Value::Null, Actor::system(), false)
    }

    /// A manual firing with an optional test payload (available as `event.data` and `body`).
    pub fn manual(project: &str, tid: &str, by: &str, payload: Value) -> Self {
        let extra = json!({"body": payload, "headers": {}, "query": {}});
        Self::synthetic(project, tid, EventSourceKind::Manual, "trigger.manual", payload, json!({"kind": "manual", "by": by}), extra, Actor::new(crate::events::ActorKind::User, by), true)
    }

    pub fn event(ev: &ForgeEvent) -> Self {
        let depth = ev.cause.as_ref().map(|c| c.depth).unwrap_or(0) + 1;
        FireInput { event: ev.clone(), extra: Value::Null, details: json!({"kind": "event", "event_type": ev.r#type, "event_id": ev.id}), depth, manual: false }
    }

    pub(super) fn context(&self) -> Value {
        let mut ctx = json!({"event": serde_json::to_value(&self.event).unwrap_or(Value::Null)});
        if let (Some(m), Some(x)) = (ctx.as_object_mut(), self.extra.as_object()) {
            for (k, v) in x {
                m.insert(k.clone(), v.clone());
            }
        }
        ctx
    }
}

impl Triggers {
    /// Fire a trigger (every kind of firing goes through here). Records history and
    /// publishes `trigger.fired`. Errors only for unknown project/trigger.
    pub fn fire(&self, project: &str, id: &str, input: FireInput) -> Result<Outcome, TriggerError> {
        let t = self.get(project, id)?;
        let key = (project.to_string(), id.to_string());
        if !t.enabled && !input.manual {
            return Ok(self.record(project, &t, &input, Outcome::skipped("disabled")));
        }
        // Manual firings bypass the daily caps (and never pause the trigger).
        if !input.manual {
            if let Some(why) = self.cap_reached(project, &t) {
                self.pause_for_cap(project, &t, &why);
                return Ok(self.record(project, &t, &input, Outcome::skipped(format!("cap: {why}; trigger paused"))));
            }
        }
        // Overlap applies to what leaves a run behind (run and worker targets). The check and the
        // reservation of the running slot are one step, so simultaneous firings can't both start.
        let reserve = !matches!(t.target, TriggerTarget::Prime { .. }) && t.overlap != Overlap::Parallel;
        if reserve && !self.try_reserve(&key) {
            return Ok(match t.overlap {
                Overlap::Queue => {
                    let mut pending = self.pending.lock().unwrap();
                    if pending.contains_key(&key) {
                        drop(pending);
                        self.record(project, &t, &input, Outcome::skipped("overlap: a firing is already waiting"))
                    } else {
                        pending.insert(key, input.clone());
                        drop(pending);
                        self.record(project, &t, &input, Outcome::new("queued", None, Some("waiting for the running run to end".into())))
                    }
                }
                _ => self.record(project, &t, &input, Outcome::skipped("overlap: the previous run is still running")),
            });
        }
        let outcome = self.execute(project, &t, &input).unwrap_or_else(|e| Outcome::failed(e));
        let drained = reserve && self.release_reservation(&key);
        let outcome = self.record(project, &t, &input, outcome);
        if drained {
            self.fire_held(&key);
        }
        Ok(outcome)
    }

    pub(super) fn execute(&self, project: &str, t: &Trigger, input: &FireInput) -> Result<Outcome, String> {
        let ctx = input.context();
        let cause = TriggerCause { trigger: t.id.clone(), depth: input.depth };
        let mut event = input.event.clone();
        event.cause = Some(cause.clone());
        let by = Some(format!("trigger:{}", t.id));
        let key = (project.to_string(), t.id.clone());
        match &t.target {
            TriggerTarget::Run { pipeline, arguments, worktree, label } => {
                let args = match render_json(&Value::Object(arguments.clone()), &ctx)? {
                    Value::Object(m) => m,
                    _ => Map::new(),
                };
                let label = label.as_deref().map(|l| render_string(l, &ctx)).transpose()?.filter(|l| !l.trim().is_empty()).or_else(|| Some(t.name.clone()));
                let run = self
                    .engine
                    .start_run(StartRunRequest {
                        pipeline: Some(pipeline.clone()),
                        arguments: args,
                        label,
                        project: Some(project.to_string()),
                        worktree: worktree.clone(),
                        created_by: by,
                        origin: Some("trigger".into()),
                        trigger: Some(cause),
                        ..Default::default()
                    })
                    .map_err(|e| e.to_string())?;
                self.chat.log_run_started(project, &run.id, &run.pipeline_name, run.label.clone());
                self.running.lock().unwrap().entry(key).or_default().push(run.id.clone());
                Ok(Outcome::new("started", Some(run.id), None))
            }
            TriggerTarget::Prime { message } => {
                let text = render_string(message, &ctx)?;
                let out = self.chat.deliver(project, &Target::Prime, AgentMessage { text, images: vec![] }, &event).map_err(|e| format!("{e:#}"))?;
                match out {
                    DeliveryOutcome::Unsupported(why) => Err(why),
                    o => {
                        self.prime_ctx.lock().unwrap().insert(project.to_string(), (cause, Instant::now()));
                        Ok(Outcome::new("delivered", None, Some(o.describe())))
                    }
                }
            }
            TriggerTarget::Worker { name, worktree, message } => {
                let text = self.engine.event_text(&event, &render_string(message, &ctx)?);
                let run = crate::worker_runs::start_worker_run(&self.engine, project, name, worktree.as_deref(), text, Some(format!("{} → {name}", t.name)), Some(cause), by, &self.chat.run_logger(project))
                    .map_err(|e| format!("{e:#}"))?;
                self.running.lock().unwrap().entry(key).or_default().push(run.id.clone());
                Ok(Outcome::new("started", Some(run.id), None))
            }
        }
    }

    /// Atomically: if no run of the trigger is active, take the running slot (a placeholder
    /// that `execute` replaces with the run id). False when a run is active or being started.
    pub(super) fn try_reserve(&self, key: &Key) -> bool {
        // Ask the engine without holding the lock; the check and the reservation below are one
        // step, and ids that appeared meanwhile are kept.
        let seen = self.running.lock().unwrap().get(key).cloned().unwrap_or_default();
        let alive = self.live_runs(&seen);
        let mut map = self.running.lock().unwrap();
        let ids = map.entry(key.clone()).or_default();
        ids.retain(|id| id == RESERVED || alive.contains(id) || !seen.contains(id));
        if !ids.is_empty() {
            return false;
        }
        ids.push(RESERVED.to_string());
        true
    }

    /// Which of these runs are still running.
    fn live_runs(&self, ids: &[String]) -> std::collections::HashSet<String> {
        ids.iter().filter(|id| id.as_str() != RESERVED && self.engine.run_status(id) == Some(crate::RunStatus::Running)).cloned().collect()
    }

    /// Give up the placeholder slot. Runs that already ended (instantly, before `execute` returned)
    /// are dropped too, since `run_ended` ran when the list was not yet empty. Returns whether
    /// the running list is now empty, i.e. a held firing may start.
    pub(super) fn release_reservation(&self, key: &Key) -> bool {
        let Some(seen) = self.running.lock().unwrap().get(key).cloned() else { return true };
        let alive = self.live_runs(&seen);
        let mut map = self.running.lock().unwrap();
        let Some(ids) = map.get_mut(key) else { return true };
        if let Some(i) = ids.iter().position(|id| id == RESERVED) {
            ids.remove(i);
        }
        ids.retain(|id| alive.contains(id) || !seen.contains(id));
        let empty = ids.is_empty();
        if empty {
            map.remove(key);
        }
        empty
    }

    /// Fire the held (queued) firing of a trigger, if any.
    pub(super) fn fire_held(&self, key: &Key) {
        let held = self.pending.lock().unwrap().remove(key);
        if let Some(input) = held {
            if let Err(e) = self.fire(&key.0, &key.1, input) {
                tracing::warn!("trigger `{}`: held firing dropped: {e}", key.1);
            }
        }
    }

    /// Record a firing: history, last result, `trigger.fired` event.
    pub(super) fn record(&self, project: &str, t: &Trigger, input: &FireInput, outcome: Outcome) -> Outcome {
        let entry = HistoryEntry { at: Utc::now(), source: input.details.clone(), outcome: outcome.clone() };
        {
            // The history line and the day's count change together (a counter being seeded
            // from the file sees the line or the count, not both).
            let mut counts = self.today.lock().unwrap();
            self.append_history(project, &t.id, &entry);
            if outcome.fired() {
                if let Some(c) = counts.get_mut(&(project.to_string(), t.id.clone())).filter(|c| c.day == entry.at.date_naive()) {
                    c.firings += 1;
                    c.run_ids.extend(outcome.run_id.clone());
                }
            }
        }
        let (id, o, fired) = (t.id.clone(), outcome.clone(), outcome.fired());
        let _ = self.mutate(project, |list| {
            if let Some(x) = list.iter_mut().find(|x| x.id == id) {
                x.last_result = Some(o);
                if fired {
                    x.last_fired_at = Some(entry.at);
                }
            }
            Ok(())
        });
        let data = json!({"trigger": t.id, "name": t.name, "source": input.details.get("kind"), "outcome": outcome.status, "run_id": outcome.run_id, "reason": outcome.reason});
        self.engine.events().emit(
            ForgeEvent::new(project, EventSource::new(EventSourceKind::System, Some(t.id.clone())), "trigger.fired", data)
                .with_actor(Actor::system())
                .with_cause(Some(TriggerCause { trigger: t.id.clone(), depth: input.depth })),
        );
        outcome
    }

    pub(super) fn cap_reached(&self, project: &str, t: &Trigger) -> Option<String> {
        if t.caps.max_firings_per_day.is_none() && t.caps.max_cost_usd_per_day.is_none() {
            return None;
        }
        let (firings, run_ids) = self.todays_firings(project, &t.id);
        if let Some(max) = t.caps.max_firings_per_day {
            if firings >= max {
                return Some(format!("{max} firings per day reached"));
            }
        }
        if let Some(max) = t.caps.max_cost_usd_per_day {
            let cost: f64 = run_ids
                .iter()
                .filter_map(|id| self.engine.get_run(id).ok())
                .map(|r| r.executions.values().filter_map(|e| e.agent.as_ref()).map(|a| a.cost_usd).sum::<f64>())
                .sum();
            if cost >= max {
                return Some(format!("daily cost cap ${max:.2} reached (${cost:.2} spent)"));
            }
        }
        None
    }

    /// How often the trigger fired today and the runs that started: counted in memory, seeded
    /// from the history file the first time (and on a new day).
    fn todays_firings(&self, project: &str, id: &str) -> (u32, Vec<String>) {
        let today = Utc::now().date_naive();
        let key = (project.to_string(), id.to_string());
        // Held while seeding, so a firing recorded meanwhile is counted once (see `record`).
        let mut counts = self.today.lock().unwrap();
        if let Some(c) = counts.get(&key).filter(|c| c.day == today) {
            return (c.firings, c.run_ids.clone());
        }
        let history = self.read_history(project, id, 5000);
        let todays: Vec<&HistoryEntry> = history.iter().filter(|h| h.at.date_naive() == today && h.outcome.fired()).collect();
        let count = DayCount { day: today, firings: todays.len() as u32, run_ids: todays.iter().filter_map(|h| h.outcome.run_id.clone()).collect() };
        let out = (count.firings, count.run_ids.clone());
        counts.insert(key, count);
        out
    }

    pub(super) fn pause_for_cap(&self, project: &str, t: &Trigger, why: &str) {
        let id = t.id.clone();
        let _ = self.mutate(project, |list| {
            if let Some(x) = list.iter_mut().find(|x| x.id == id) {
                x.enabled = false;
            }
            Ok(())
        });
        self.chat.notice(project, format!("Trigger `{}` paused: {why}. Resume it in the Triggers section when ready.", t.name), "warning", None);
        self.notify.notify_one();
    }

    /// The trigger behind Prime's current turn (events Prime emits carry it; loop guard).
    pub fn prime_cause(&self, project: &str) -> Option<TriggerCause> {
        let map = self.prime_ctx.lock().unwrap();
        map.get(project).filter(|(_, at)| at.elapsed() < PRIME_CTX_TTL).map(|(c, _)| c.clone())
    }

    pub(super) fn rate_hit(&self, project: &str, id: &str, authed: bool, limit: usize) -> bool {
        let mut map = self.rate.lock().unwrap();
        let q = map.entry((project.to_string(), id.to_string(), authed)).or_default();
        let now = Instant::now();
        while q.front().is_some_and(|t| now.duration_since(*t) > Duration::from_secs(60)) {
            q.pop_front();
        }
        if q.len() >= limit {
            return false;
        }
        q.push_back(now);
        true
    }

    /// Handle a webhook call (see docs/triggers.md): auth, rate limit, body parsing, firing.
    pub fn webhook(&self, project: &str, id: &str, req: WebhookRequest) -> WebhookResult {
        let Some(t) = self.load(project).into_iter().find(|t| t.id == id) else { return WebhookResult::NotFound };
        let Source::Webhook { secret, github_secret } = &t.source else { return WebhookResult::NotFound };
        let presented = Presented {
            secret_header: req.headers.get("x-forge-secret").map(String::as_str),
            authorization: req.headers.get("authorization").map(String::as_str),
            query_secret: req.query.get("secret").map(String::as_str),
            github_signature: req.headers.get("x-hub-signature-256").map(String::as_str),
        };
        let Some(via) = verify_webhook(secret, github_secret.as_deref(), &presented, &req.body) else {
            return if self.rate_hit(project, id, false, WEBHOOK_FAIL_PER_MIN) { WebhookResult::Unauthorized } else { WebhookResult::RateLimited };
        };
        if !self.rate_hit(project, id, true, WEBHOOK_RATE_PER_MIN) {
            return WebhookResult::RateLimited;
        }
        let content_type = req.headers.get("content-type").cloned().unwrap_or_default();
        let details = json!({"kind": "webhook", "method": req.method, "content_type": content_type, "body_size": req.body.len(), "verified": true, "via": via});
        // Credentials never reach the template context, the event or the history.
        let headers: Map<String, Value> = req
            .headers
            .iter()
            .filter(|(k, _)| !matches!(k.as_str(), "x-forge-secret" | "authorization" | "x-hub-signature-256" | "x-hub-signature" | "cookie"))
            .map(|(k, v)| (k.clone(), json!(v)))
            .collect();
        let query: Map<String, Value> = req.query.iter().filter(|(k, _)| k.as_str() != "secret").map(|(k, v)| (k.clone(), json!(v))).collect();
        let body = if content_type.to_ascii_lowercase().contains("json") {
            if req.body.iter().all(u8::is_ascii_whitespace) {
                Value::Null
            } else {
                match serde_json::from_slice(&req.body) {
                    Ok(v) => v,
                    Err(e) => return WebhookResult::BadRequest(format!("invalid JSON body: {e}")),
                }
            }
        } else {
            Value::String(String::from_utf8_lossy(&req.body).into_owned())
        };
        if !t.enabled {
            let input = FireInput::synthetic(project, id, EventSourceKind::Webhook, "webhook.received", Value::Null, details, Value::Null, Actor::system(), false);
            self.record(project, &t, &input, Outcome::skipped("disabled"));
            return WebhookResult::Disabled;
        }
        let data = json!({"body": body, "query": query, "headers": headers});
        let extra = json!({"body": body, "headers": headers, "query": query});
        let input = FireInput::synthetic(project, id, EventSourceKind::Webhook, "webhook.received", data, details, extra, Actor::system(), false);
        match self.fire(project, id, input) {
            Ok(o) => WebhookResult::Accepted(o),
            Err(_) => WebhookResult::NotFound,
        }
    }
}
