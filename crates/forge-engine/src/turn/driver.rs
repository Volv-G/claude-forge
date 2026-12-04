//! The attempt loop shared by worker executions and Prime/overseer chats: run an attempt, ask
//! what it amounts to, remind the agent (up to [`super::MAX_RETRIES`] times, decided by
//! [`super::TurnCtx::decide`]) or finish the turn. What differs between the two (sink, how
//! the next attempt resumes, what is recorded) is behind [`TurnHost`].

use super::{TurnStatus, Verdict};

/// What one attempt amounted to, for [`drive`].
pub enum Step {
    /// The agent ended the attempt normally: this is what the turn amounts to.
    Verdict(Verdict),
    /// Run the attempt again without counting a reminder (e.g. a worker's stored session is
    /// gone and it starts a fresh one).
    Restart,
    /// No verdict: the attempt failed, was stopped, or turns aren't enforced. The host looks at
    /// the attempt it kept.
    Stop,
}

/// How the driver ended.
pub enum Driven {
    /// The turn is over with this status.
    Final(TurnStatus),
    /// The last attempt gave no verdict ([`Step::Stop`]).
    Stopped,
}

/// The parts of a turn that differ between workers and chats.
#[allow(async_fn_in_trait)]
pub trait TurnHost {
    /// Run one attempt (with the prompt the host holds) and say what it amounts to. The host
    /// keeps the attempt's result for itself.
    async fn attempt(&mut self) -> Step;

    /// The verdict was [`Verdict::Reprompt`]: count the reminder, tell whoever watches, and
    /// prepare the next attempt (same session, [`super::REPROMPT`] as the prompt).
    fn reprompt(&mut self);
}

/// Run attempts until the turn is over.
pub async fn drive<H: TurnHost>(host: &mut H) -> Driven {
    loop {
        match host.attempt().await {
            Step::Restart => continue,
            Step::Stop => return Driven::Stopped,
            Step::Verdict(Verdict::Final(t)) => return Driven::Final(t),
            Step::Verdict(Verdict::Reprompt) => host.reprompt(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::turn::TurnState;
    use chrono::Utc;

    struct Script {
        steps: Vec<Step>,
        attempts: u32,
        reminders: u32,
    }

    impl TurnHost for Script {
        async fn attempt(&mut self) -> Step {
            self.attempts += 1;
            self.steps.remove(0)
        }
        fn reprompt(&mut self) {
            self.reminders += 1;
        }
    }

    #[tokio::test]
    async fn reminds_restarts_and_finishes() {
        let done = TurnStatus::finished(TurnState::Done, "ok", Utc::now(), 1, false);
        let mut h = Script { steps: vec![Step::Restart, Step::Verdict(Verdict::Reprompt), Step::Verdict(Verdict::Final(done))], attempts: 0, reminders: 0 };
        assert!(matches!(drive(&mut h).await, Driven::Final(t) if t.status == TurnState::Done));
        assert_eq!((h.attempts, h.reminders), (3, 1));
    }

    #[tokio::test]
    async fn stops_without_a_verdict() {
        let mut h = Script { steps: vec![Step::Stop], attempts: 0, reminders: 0 };
        assert!(matches!(drive(&mut h).await, Driven::Stopped));
    }
}
