use super::*;

/// Reports Prime's transcript into its chat.
pub(super) struct ChatSink {
    pub(super) chat: Arc<ProjectChat>,
    pub(super) primes: Arc<PrimeStore>,
    pub(super) project: String,
    pub(super) info: Mutex<AgentInfo>,
}

impl AgentSink for ChatSink {
    fn log(&self, body: LogBody) {
        let mut body = body;
        let mut final_turn = None;
        match &mut body {
            // User messages are logged by the chat itself (with their author);
            // the command line carries config paths; init is noise in a chat.
            LogBody::UserMessage { steer, .. } => {
                if *steer {
                    // The runtime wrote a steer message to the session: whatever was
                    // recorded with end_turn before it no longer describes the turn.
                    let mut st = self.chat.state.lock().unwrap();
                    st.track.on_written();
                    st.turn.end = None;
                }
                return;
            }
            LogBody::AgentInit { .. } => return,
            LogBody::ToolUse { name, .. } => {
                if !name.ends_with("end_turn") {
                    self.chat.state.lock().unwrap().turn.tool_calls += 1;
                }
            }
            LogBody::AgentText { text } => self.chat.state.lock().unwrap().turn.last_text = text.clone(),
            LogBody::AgentResult { is_error, turn, .. } => {
                let mut st = self.chat.state.lock().unwrap();
                st.track.on_result();
                if !*is_error && !st.compacting {
                    let verdict = st.turn.decide();
                    if let Verdict::Final(t) = &verdict {
                        *turn = Some(t.clone());
                        final_turn = Some(t.clone());
                    }
                    st.turn.verdict = Some(verdict);
                }
            }
            LogBody::System { text } if text.starts_with("$ ") => return,
            _ => {}
        }
        self.chat.append(body);
        if let Some(t) = final_turn {
            self.primes.update_warn(&self.project, |p| p.last_turn = Some(t));
        }
    }

    fn update_agent_with(&self, f: &mut dyn FnMut(&mut AgentInfo)) {
        let mut info = self.info.lock().unwrap();
        let before = info.session_id.clone();
        f(&mut info);
        if info.session_id != before {
            if let Some(id) = info.session_id.clone() {
                // Save as soon as it is known, so a crash mid-turn keeps the conversation.
                self.primes.update_warn(&self.project, |p| p.session_id = Some(id));
            }
        }
    }
}
