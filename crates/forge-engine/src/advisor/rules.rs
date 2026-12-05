//! The deterministic baseline advisor: no model, microseconds, always available. It is also what a failing
//! advisor falls back to (through the `off` resolution): prompt length, the subject's history, the loop round.

use super::{model_for, Advice, AdviceRequest, AdviceSubject, ModelAdvisor};

pub struct RulesAdvisor;

/// Turns of one subject that all succeeded without a re-prompt before the advisor tries a cheaper model.
const CHEAPER_AFTER: usize = 5;

impl ModelAdvisor for RulesAdvisor {
    fn name(&self) -> &str {
        "rules"
    }

    fn advise(&self, req: &AdviceRequest) -> anyhow::Result<Advice> {
        let len = req.task.chars().count();
        let mut d: i32 = match len {
            0..=399 => 1,
            400..=1499 => 2,
            1500..=3999 => 3,
            _ => 4,
        };
        let mut why = vec![format!("{len} characters of task")];
        if matches!(req.kind, AdviceSubject::PrimeTurn) {
            d = 5;
            why.push("a conversational turn".into());
        }
        if let Some(r) = req.round.filter(|r| *r >= 2) {
            let up = (r as i32 - 1).min(2);
            d += up;
            why.push(format!("round {r} of a loop (+{up})"));
        }
        if req.attempt > 0 {
            d += 1;
            why.push(format!("retry {} (+1)", req.attempt));
        }
        // Escalate after a failure on the model it ran on; try cheaper after a run of clean successes.
        if let Some(last) = req.history.last() {
            if !last.ok || last.retries > 0 {
                d += 1;
                why.push("the last turn needed a retry or failed (+1)".into());
            }
        }
        let clean = req.history.len() >= CHEAPER_AFTER && req.history.iter().rev().take(CHEAPER_AFTER).all(|h| h.ok && h.retries == 0);
        if clean && req.attempt == 0 {
            d -= 1;
            why.push(format!("the last {CHEAPER_AFTER} turns went cleanly (-1)"));
        }
        let difficulty = d.clamp(1, 5) as u8;
        let model = model_for(&req.allowed, difficulty).ok_or_else(|| anyhow::anyhow!("no model to choose from"))?;
        Ok(Advice { difficulty, model, effort: None, confidence: 0.6, reason: why.join("; "), cost_usd: 0.0 })
    }
}
