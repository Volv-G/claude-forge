use super::*;

impl ChatManager {
    /// A turn ended without end_turn even after the reminders: tell the chat and the overseer.
    pub(super) fn on_unfinished(self: &Arc<Self>, chat: &Arc<ProjectChat>, t: &TurnStatus) {
        let kind = ChatKind::of(&chat.project_id);
        chat.notice(
            format!("{} ended a turn without calling end_turn, even after {} reminders: its work may be unfinished.", kind.who(), t.retries),
            "error",
            None,
        );
        if kind == ChatKind::Prime {
            self.notify_overseer(format!(
                "[forge] Prime of project `{}` ended a turn without end_turn after {} reminders (status unfinished). It may have stopped in the middle of something; check the project chat.",
                chat.project_id, t.retries
            ));
        }
    }

    /// The `end_turn` tool of Prime (a project) or the overseer: validate and record
    /// what the running turn amounts to. The turn ends normally afterwards.
    pub fn end_turn(&self, chat_id: &str, args: &Value) -> Result<TurnStatus, String> {
        let chat = self.chat(chat_id).map_err(|e| e.to_string())?;
        let scope = ChatKind::of(chat_id).question_scope(chat_id);
        let end = turn::parse_end_turn(args, |given| turn::find_open_question(self.engine.questions(), scope, |q| q.asker.is_prime(), given))?;
        let mut st = chat.state.lock().unwrap();
        let started = st.turn.started_at.unwrap_or_else(Utc::now);
        st.turn.end = Some(end.clone());
        Ok(TurnStatus::from_end(end, started, st.turn.retries, st.turn.recovery))
    }

    // -- restart recovery ------------------------------------------------------------

    /// On startup: a Prime/overseer turn that was still running when the server
    /// stopped is marked `interrupted`, and the agent is re-prompted once (a turn
    /// that was itself a recovery turn is only flagged: no loop).
    pub fn recover_interrupted(self: &Arc<Self>) {
        let mut ids: Vec<String> = self.projects().list().into_iter().map(|p| p.id).collect();
        ids.push(OVERSEER_ID.to_string());
        for id in ids {
            let Some(last) = self.primes.get(&id).and_then(|p| p.last_turn) else { continue };
            if last.status != TurnState::Running {
                continue;
            }
            let Ok(chat) = self.chat(&id) else { continue };
            // A turn paused by a usage limit is no crash: it is delivered again, with the messages
            // it had not answered, and waits for the hold (docs/design/usage-limits.md section 7.3).
            if let Some(held) = self.primes.get(&id).and_then(|p| p.held_turn) {
                let text = turn::usage_resume_prompt(&held.prompt, &held.steered, held.progressed, held.paused_at);
                chat.notice("Restart during a usage-limit pause: this turn resumes when the limit resets.", "warning", None);
                chat.state.lock().unwrap().queue.push_back(Pending::Forge { text });
                self.kick(&chat);
                continue;
            }
            let mut t = last.clone();
            t.status = TurnState::Interrupted;
            t.ended_at = Some(Utc::now());
            t.summary = "interrupted by a server restart or crash".into();
            self.primes.update_warn(&id, |p| p.last_turn = Some(t.clone()));
            chat.append(LogBody::AgentResult { subtype: "interrupted".into(), is_error: true, num_turns: 0, cost_usd: 0.0, cumulative_cost_usd: None, result: None, structured_output: None, turn: Some(t.clone()), usage: None });
            if last.recovery {
                chat.notice("The recovery turn was interrupted too; not retrying again. Look at what it was doing.", "error", None);
                if ChatKind::of(&id) == ChatKind::Prime {
                    self.notify_overseer(format!("[forge] Prime of project `{id}` was interrupted twice in a row (a restart or crash); it was not re-prompted again."));
                }
                continue;
            }
            let recent = {
                let entries = chat.entries.lock().unwrap();
                let mut lines: Vec<String> = entries
                    .iter()
                    .rev()
                    .filter_map(|e| match &e.body {
                        LogBody::AgentText { text } => Some(format!("[you] {}", truncate(text.trim(), 400))),
                        LogBody::UserMessage { text, author, context, .. } => {
                            let about = context.as_ref().map(|c| format!("(about {}) ", c.refs().join(", "))).unwrap_or_default();
                            Some(format!("[{}] {about}{}", author.as_deref().unwrap_or("user"), truncate(text.trim(), 400)))
                        }
                        LogBody::ToolUse { name, .. } => Some(format!("[you called {name}]")),
                        LogBody::Notice { text, .. } => Some(format!("[forge] {}", truncate(text.trim(), 200))),
                        _ => None,
                    })
                    .take(3)
                    .collect();
                lines.reverse();
                lines.join(" | ")
            };
            let text = turn::recovery_prompt(last.started_at, &recent);
            chat.notice("Restart recovery: the previous turn was interrupted; re-prompting once.", "warning", None);
            {
                let mut st = chat.state.lock().unwrap();
                st.recovery_next = true;
                st.queue.push_back(Pending::Forge { text });
            }
            self.kick(&chat);
        }
    }
}
