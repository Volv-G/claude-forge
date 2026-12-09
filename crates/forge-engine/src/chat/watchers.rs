use super::*;
use crate::model::RunOrigin;

impl ChatManager {
    /// Follow the event bus: show every event on the project's chat stream and
    /// deliver events that name targets, logging one notice per delivery.
    pub(super) async fn watch_events(weak: std::sync::Weak<Self>, mut rx: broadcast::Receiver<ForgeEvent>) {
        loop {
            let ev = rx.recv().await;
            let Some(this) = weak.upgrade() else { break };
            match ev {
                Ok(ev) => this.on_event(&ev),
                Err(broadcast::error::RecvError::Lagged(n)) => tracing::warn!("event watcher lagged by {n} events"),
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }
    }

    pub(super) fn on_event(self: &Arc<Self>, ev: &ForgeEvent) {
        let Ok(chat) = self.chat(&ev.project) else { return };
        let _ = chat.events.send(ChatEvent::ForgeEvent { event: ev.clone() });
        // Applied or reverted improvements (docs/design/self-improvement.md 5.3): Prime sees what changed.
        if let Some(what) = ev.r#type.strip_prefix("improvement.").filter(|w| *w == "applied" || *w == "reverted") {
            let by = ev.actor.as_ref().map(|a| a.name.as_str()).unwrap_or("someone");
            let field = |k: &str| ev.data.get(k).and_then(Value::as_str).unwrap_or("");
            chat.notice(format!("{by} {what} the improvement {} of report {}: {} ({})", field("proposal_id"), field("report_id"), field("title"), field("change")), "info", None);
        }
        for target in &ev.targets {
            let text = ev.data.get("text").and_then(Value::as_str).unwrap_or("").to_string();
            let mut steered = false;
            let (line, level) = match self.deliver(&ev.project, target, AgentMessage { text, images: vec![] }, ev) {
                Ok(DeliveryOutcome::Unsupported(why)) => {
                    self.engine.events().deliveries().failed(&ev.project, &ev.id, target);
                    (format!("Event {} to {}: not delivered ({why})", ev.r#type, target.label()), "warning")
                }
                Ok(o) => {
                    steered = o == DeliveryOutcome::Steered;
                    (format!("Event {} to {}: {}", ev.r#type, target.label(), o.describe()), "info")
                }
                Err(e) => {
                    self.engine.events().deliveries().failed(&ev.project, &ev.id, target);
                    (format!("Event {} to {}: delivery failed ({e:#})", ev.r#type, target.label()), "warning")
                }
            };
            if steered {
                chat.steered_notice(line);
            } else {
                chat.notice(line, level, None);
            }
        }
    }

    // -- following Prime's runs ------------------------------------------------

    /// Forward project changes to the project's chat stream (if its chat is loaded).
    pub(super) async fn watch_projects(weak: std::sync::Weak<Self>, mut rx: broadcast::Receiver<crate::projects::ProjectChange>) {
        loop {
            let ch = rx.recv().await;
            let Some(this) = weak.upgrade() else { break };
            match ch {
                Ok(ch) => {
                    let chat = this.chats.lock().unwrap().get(&ch.project).cloned();
                    if let Some(chat) = chat {
                        let _ = chat.events.send(ChatEvent::Project { reason: ch.reason.to_string() });
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }
    }

    pub(super) async fn watch_runs(weak: std::sync::Weak<Self>, mut rx: broadcast::Receiver<GlobalEvent>) {
        loop {
            let ev = rx.recv().await;
            let Some(this) = weak.upgrade() else { break };
            match ev {
                Ok(ev) => this.on_global(ev),
                Err(broadcast::error::RecvError::Lagged(n)) => tracing::warn!("chat watcher lagged by {n} events"),
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }
    }

    pub(super) fn first_report(&self, key: String) -> bool {
        self.notified.lock().unwrap().insert(key)
    }

    pub(super) fn on_global(self: &Arc<Self>, ev: GlobalEvent) {
        match ev {
            GlobalEvent::Run(summary) => {
                let Some(pid) = summary.project_id.clone() else { return };
                if summary.status != RunStatus::Running {
                    self.engine.events().deliveries().run_ended(&summary.id, summary.status == RunStatus::Succeeded);
                }
                let Ok(chat) = self.chat(&pid) else { return };
                let _ = chat.events.send(ChatEvent::Run { run: summary.clone() });
                if summary.status != RunStatus::Running && summary.origin == Some(RunOrigin::Prime) && self.first_report(summary.id.clone()) {
                    self.report_run_finished(&pid, &summary);
                }
            }
            GlobalEvent::Execution { run_id, project_id: Some(pid), origin, execution } => {
                // A worker turn that ended without end_turn even after the reminders.
                if let Some(t) = execution.agent.as_ref().and_then(|a| a.last_turn.as_ref()).filter(|t| t.status == TurnState::Unfinished) {
                    if self.first_report(format!("unfinished:{run_id}/{}#{}", execution.id, execution.attempt)) {
                        let worker = execution.agent.as_ref().and_then(|a| a.worker.clone()).unwrap_or_else(|| execution.id.clone());
                        self.notice(&pid, format!("Worker `{worker}` ended a turn without calling end_turn, even after {} reminders: its work may be unfinished.", t.retries), "error", Some(run_id.clone()));
                        self.notify_overseer(format!("[forge] Worker `{worker}` of project `{pid}` (run `{run_id}`) ended a turn without end_turn after {} reminders (status unfinished).", t.retries));
                    }
                }
                // Denied tool calls and a coder that changed nothing (docs/turns.md, "Denied tool calls").
                if let Some(a) = execution.agent.as_ref().filter(|a| !a.denied_tools.is_empty() || !a.warnings.is_empty()) {
                    if execution.status != ExecStatus::Running && self.first_report(format!("guard:{run_id}/{}#{}", execution.id, execution.attempt)) {
                        let worker = a.worker.clone().unwrap_or_else(|| execution.id.clone());
                        let mut what = Vec::new();
                        if !a.denied_tools.is_empty() {
                            what.push(format!("{} tool call(s) denied by permissions ({})", a.denied_tools.len(), a.denied_tools.join("; ")));
                            if !a.denied_rules.is_empty() {
                                let (role, rules) = (a.worker.as_deref().unwrap_or("<role>"), a.denied_rules.iter().map(|r| format!("`{r}`")).collect::<Vec<_>>().join(", "));
                                what.push(format!("to allow it: allow_role_tool(name: \"{role}\", rule: {rules}) or the \"Allow for role {role}\" button in the run view"));
                            }
                        }
                        what.extend(a.warnings.iter().cloned());
                        let what = what.join("; ");
                        let level = if execution.status == ExecStatus::Failed { "error" } else { "warning" };
                        self.notice(&pid, format!("Worker `{worker}`: {what}."), level, Some(run_id.clone()));
                        self.notify_overseer(format!("[forge] Worker `{worker}` of project `{pid}` (run `{run_id}`): {what}."));
                    }
                }
                if origin != Some(RunOrigin::Prime) {
                    return;
                }
                let e = &execution;
                let reportable = matches!(e.kind, ExecKind::Task | ExecKind::Agent | ExecKind::If)
                    && matches!(e.status, ExecStatus::Succeeded | ExecStatus::Failed);
                if !reportable || !self.first_report(format!("{run_id}/{}#{}", e.id, e.attempt)) {
                    return;
                }
                let level = if e.status == ExecStatus::Succeeded { "info" } else { "warning" };
                self.notice(&pid, progress_line(e), level, Some(run_id));
            }
            GlobalEvent::Execution { .. } => {}
        }
    }

    pub(super) fn report_run_finished(self: &Arc<Self>, project: &str, summary: &RunSummary) {
        let name = summary.label.clone().unwrap_or_else(|| summary.pipeline_name.clone());
        let status = summary.status.as_str();
        let took = summary.ended_at.map(|end| fmt_duration((end - summary.created_at).num_seconds())).unwrap_or_default();
        let level = match summary.status {
            RunStatus::Succeeded => "success",
            RunStatus::Cancelled => "warning",
            _ => "error",
        };
        let mut line = format!("Run {name} {status}{}", if took.is_empty() { String::new() } else { format!(" in {took}") });
        if let Some(err) = &summary.error {
            line.push_str(&format!(": {}", first_line(err, 200)));
        }
        self.notice(project, line, level, Some(summary.id.clone()));

        let mut msg = format!("[forge] Run `{}` ({name}) finished with status **{status}**", summary.id);
        if !took.is_empty() {
            msg.push_str(&format!(" after {took}"));
        }
        msg.push_str(".\n");
        if let Ok(run) = self.engine.get_run(&summary.id) {
            if !run.outputs.is_null() {
                msg.push_str(&format!("Outputs: {}\n", truncate(&run.outputs.to_string(), 3000)));
            }
            let failed: Vec<String> = run
                .executions
                .values()
                .filter(|e| e.status == ExecStatus::Failed && matches!(e.kind, ExecKind::Task | ExecKind::Agent))
                .map(|e| format!("- `{}`: {}", e.id, first_line(e.error.as_deref().unwrap_or("failed"), 300)))
                .collect();
            if !failed.is_empty() {
                msg.push_str(&format!("Failed nodes:\n{}\n", failed.join("\n")));
            }
        }
        if let Some(err) = &summary.error {
            msg.push_str(&format!("Error: {}\n", first_line(err, 500)));
        }
        msg.push_str("Report the outcome to the user (use get_run / get_logs for details if needed).");
        self.notify_prime(project, msg);
    }
}
