use super::*;

/// Prefix that tells Prime a message arrived while it was working.
pub(super) fn steer_line(author: &str, text: &str) -> String {
    format!("[{author}] (sent while you were working) {text}")
}

/// A user message delivered into a running turn.
pub(super) struct SteerMsg {
    pub(super) text: String,
    pub(super) author: String,
    pub(super) images: Vec<ChatImage>,
    /// A Forge message (e.g. a human answer), not typed by a user.
    pub(super) forge: bool,
    /// The event this message delivers to Prime (its delivery record follows the turn that answers it).
    pub(super) event: Option<String>,
}

/// Where the steer messages of the running turn stand, so that none is lost:
/// `sent` went into the session's input channel, `written` reached Claude
/// Code's stdin since its last result. Whatever is still in either when the
/// turn ends was never answered and is queued again.
#[derive(Default)]
pub(super) struct SteerTrack {
    pub(super) sent: VecDeque<SteerMsg>,
    pub(super) written: Vec<SteerMsg>,
    /// What the last result treated as answered: kept until the session ends, because a usage
    /// limit's result answers nothing (docs/design/usage-limits.md section 7.2).
    pub(super) last_answered: Vec<SteerMsg>,
}

impl SteerTrack {
    /// The runtime wrote the oldest sent message to the session.
    pub(super) fn on_written(&mut self) {
        if let Some(m) = self.sent.pop_front() {
            self.written.push(m);
        }
    }

    /// The session produced a result: what was written before it is answered (unless the result
    /// was a usage limit: see [`Self::take_for_resume`]).
    pub(super) fn on_result(&mut self) {
        self.last_answered = std::mem::take(&mut self.written);
    }

    /// Unanswered messages, oldest first (and forget them).
    pub(super) fn take_unanswered(&mut self) -> Vec<SteerMsg> {
        let mut out: Vec<SteerMsg> = self.written.drain(..).collect();
        out.extend(self.sent.drain(..));
        out
    }
}

/// The turn's session ended: nothing can be steered into it any more. Unless
/// it was cancelled (stop drops everything), steer messages it never answered
/// go back to the front of the queue as ordinary messages. Their transcript
/// entries already exist, so they are not logged again.
pub(super) fn finish_session(st: &mut ChatState, cancelled: bool) {
    st.steer = None;
    let lost = st.track.take_unanswered();
    if cancelled {
        return;
    }
    for m in lost.iter().filter_map(|m| m.event.clone()) {
        st.requeued_events.push(m);
    }
    for m in lost.into_iter().rev() {
        st.queue.push_front(if m.forge { Pending::Forge { text: m.text } } else { Pending::User { text: m.text, author: m.author, images: m.images } });
    }
}

impl SteerTrack {
    /// The session ended at a usage limit: the messages its last result "answered" and those it
    /// never saw, oldest first, for the resume prompt (and forget them).
    pub(super) fn take_for_resume(&mut self) -> Vec<SteerMsg> {
        let mut out: Vec<SteerMsg> = std::mem::take(&mut self.last_answered);
        out.extend(self.take_unanswered());
        out
    }
}
