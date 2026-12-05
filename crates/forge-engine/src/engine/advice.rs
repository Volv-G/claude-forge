//! Asking the model advisor for an `auto` turn of an agent node (docs/design/self-improvement.md section 7).

use super::*;
use crate::advisor::{self, AdviceRequest, AdviceSubject, Ask, TASK_CLIP};
use crate::types::models::{ModelResolution, SelectionMode, AUTO_MODEL};

/// The decision for a turn whose model resolved to `auto`: updates the request's model and effort and returns the
/// resolution to record, plus `(advice id, history key)` when the advisor was involved.
pub(super) async fn advise_model(ctx: &RunCtx, exec_id: &str, worker: Option<&str>, req: &mut AgentRequest, mut models: ModelResolution, resumed: bool) -> (ModelResolution, Option<(String, String)>) {
    let project = ctx.run.project_id.clone();
    let settings = project.as_deref().and_then(|p| ctx.projects.get(p));
    let allowed = settings.as_ref().map(|p| p.models.allowed.clone()).filter(|a| !a.is_empty()).unwrap_or_else(|| vec!["haiku".into(), "sonnet".into(), "opus".into()]);
    // The `off` resolution: the middle allowed model.
    let middle = allowed.get(allowed.len() / 2).cloned();
    let fallback = models.model.clone().filter(|m| m != AUTO_MODEL).or(middle);
    let mode = settings.as_ref().map(|p| p.models.selection).unwrap_or_default();
    let (pipeline, node, attempt, round) = {
        let st = ctx.run.state.lock().unwrap();
        let e = st.executions.get(exec_id);
        (st.pipeline_name.clone(), e.map(|e| e.node_id.clone()).unwrap_or_default(), e.map(|e| e.attempt.saturating_sub(1)).unwrap_or(0), e.map(|e| e.activation))
    };
    let (kind, floor) = match (worker, settings.as_ref()) {
        (Some(w), Some(p)) => {
            let ty = p.workers.get(w).and_then(|x| x.worker_type.clone());
            (AdviceSubject::WorkerTurn { worker: w.to_string(), type_id: ty.clone() }, ty.and_then(|t| p.models.type_defaults.get(&t).and_then(|c| c.min.clone())))
        }
        _ => (AdviceSubject::NodeTurn { pipeline, node }, None),
    };
    let key = advisor::subject_key(project.as_deref().unwrap_or(""), &kind);
    let advisor = ctx.advisor.clone();
    let role_summary = req.system_prompt.as_deref().and_then(|s| s.lines().map(str::trim).find(|l| !l.is_empty())).unwrap_or("").chars().take(200).collect();
    let ask = Ask {
        project: project.clone().unwrap_or_default(),
        subject_key: key.clone(),
        subject: kind.clone(),
        mode: if project.is_some() { mode } else { SelectionMode::Off },
        request: AdviceRequest {
            task: req.prompt.chars().take(TASK_CLIP).collect(),
            kind,
            role_summary,
            attempt,
            round,
            session_model: if resumed { advisor.history().last_model(&key) } else { None },
            history: vec![],
            allowed,
            floor,
        },
        fallback_model: fallback,
        // The configured effort, not the one dropped for the middle model: the advisor may pick a model that supports it.
        effort: models.configured_effort.clone().or(models.effort.clone()),
        run_id: Some(ctx.run.id.clone()),
        exec_id: Some(exec_id.to_string()),
    };
    let v = advisor.decide(ask).await;
    let dropped = matches!((&v.model, &v.effort), (Some(m), Some(e)) if !crate::types::models::effort_supported(m, e));
    models.model = v.model;
    models.effort = if dropped { None } else { v.effort };
    models.effort_dropped = dropped;
    models.source = v.source;
    models.auto = false;
    req.model = models.model.clone();
    req.effort = models.effort.clone();
    let tag = v.advice_id.map(|id| (id, key));
    (models, tag)
}
