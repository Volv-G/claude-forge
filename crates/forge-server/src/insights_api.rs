//! The analysis agent's tools (docs/design/self-improvement.md section 5.1) on `/mcp-human`, only for
//! workers of kind `optimizer`, like the knowledge write tools are only for investigators:
//! `submit_improvement_report`, `get_excerpt` and `get_definition`.
//!
//! Nothing here approves anything: the report goes to the user as one batched question.

use crate::mcp::ToolOut;
use crate::support::{opt_str, req_str, tool};
use crate::AppState;
use serde_json::{json, Value};

pub(crate) const TOOLS: &[&str] = &["submit_improvement_report", "get_excerpt", "get_definition"];

pub(crate) const NOT_OPTIMIZER: &str = "these tools are only for the optimizer (a role of the `optimizer` type); it is started by the `self-improve` pipeline";

/// The optimizer's tools, offered to workers of kind `optimizer` only (`handles` knows them for everyone,
/// so a call by anybody else is refused with a reason, not reported as unknown).
pub(crate) struct ImprovementTools {
    pub(crate) optimizer: bool,
}

impl crate::mcp::ToolSet for ImprovementTools {
    fn defs(&self) -> Vec<Value> {
        if self.optimizer {
            tool_defs()
        } else {
            vec![]
        }
    }

    fn handles(&self, name: &str) -> bool {
        TOOLS.contains(&name)
    }
}

pub(crate) fn tool_defs() -> Vec<Value> {
    let s = |d: &str| json!({"type": "string", "description": d});
    vec![
        tool(
            "submit_improvement_report",
            "Submit your report once, then end your turn. It is stored and the user is asked once about all proposals (Approve all / Review in the UI / Reject all); only the user approves, and a proposal is applied only if what it changes is still as you saw it. Every proposal's change is checked now; a bad one rejects the whole call so you can fix it.",
            json!({"report": {
                "type": "object",
                "description": "{headline: {totals}, window?: {since, until}, findings: [{rank, title, kind, evidence: [links], metrics, savings: {usd_per_week, minutes_per_week, basis}, confidence, explanation}], proposals: [{finding: <rank>, project?, title, rationale, change, risk, expected: {subject, metric, direction: down|up, estimate}}]}. `project` is required on every proposal of a report over all projects. `change` is one of: {kind: role_extras, role, extras} (the extra instructions of a typed role, replaced as a whole), {kind: role_model, role, model?, effort?}, {kind: type_default, type, model?, effort?}, {kind: prime_model, model?, effort?}, {kind: worker_context, text}, {kind: pipeline, name, yaml} (the full new text; for a built-in pipeline this creates a project copy that shadows the shipped one: say so in `risk`), {kind: setting, field: knowledge_k|knowledge_auto_recall|models_selection|models_allowed, value}, {kind: advice, text} (never applied automatically). Built-in types' shipped role texts can't be changed.",
            }}),
            &["report"],
        ),
        tool(
            "get_excerpt",
            "A short excerpt (at most 1,500 characters, secrets redacted, at most 40 per run) of a transcript around a link from the report's evidence: #/runs/<run>?exec=<exec>&msg=<seq>, #/projects/<id>?msg=<seq> or #/overseer?msg=<seq>. Only links into this analysis run's own project.",
            json!({"ref": s("the link")}),
            &["ref"],
        ),
        tool(
            "get_definition",
            "The current definition of something a proposal would change, so you can write the new text: kind `role` (name = the role), `pipeline` (name), `worker_context`, `prime`, `models` or `knowledge`. In a report over all projects give `project`.",
            json!({"kind": s("role | pipeline | worker_context | prime | models | knowledge"), "name": s("the role or pipeline name (not needed for the others)"), "project": s("only in a report over all projects")}),
            &["kind"],
        ),
    ]
}

/// Dispatch a tool of an execution of a pipeline agent node; `None` when `name` isn't one of these.
pub(crate) fn mcp_call(s: &AppState, run_id: &str, exec_id: &str, name: &str, a: &Value) -> Option<ToolOut> {
    if !TOOLS.contains(&name) {
        return None;
    }
    let ident = s.engine.exec_identity(run_id, exec_id).ok();
    let optimizer = ident.as_ref().is_some_and(|i| is_optimizer(s, i.project.as_deref(), i.worker.as_deref()));
    if !optimizer {
        return Some(Err(NOT_OPTIMIZER.to_string()));
    }
    Some(call(s, run_id, exec_id, ident.and_then(|i| i.project), name, a))
}

/// Is `worker` of `project` an optimizer? (In a project-less run too: only the `self-improve` pipeline
/// of an authorised `all` run gets there.)
pub(crate) fn is_optimizer(s: &AppState, project: Option<&str>, worker: Option<&str>) -> bool {
    let (Some(w), Some(p)) = (worker, project) else { return false };
    s.engine.projects().get(p).and_then(|p| p.workers.get(w).map(|w| w.kind.as_deref() == Some(forge_engine::types::knowledge::KIND_OPTIMIZER))).unwrap_or(false)
}

/// The tools themselves, after the gate.
pub(crate) fn call(s: &AppState, run_id: &str, exec_id: &str, project: Option<String>, name: &str, a: &Value) -> ToolOut {
    match name {
        "submit_improvement_report" => {
            let report = a.get("report").ok_or("missing `report`")?;
            s.engine.submit_improvement_report(run_id, exec_id, report)
        }
        "get_excerpt" => {
            let link = req_str(a, "ref")?;
            // `allow_all` becomes the run's authorised scope with the `self-improve` pipeline (step A5).
            s.engine.improvement_excerpt(run_id, link, false)
        }
        "get_definition" => {
            let kind = req_str(a, "kind")?;
            let project = project.or_else(|| opt_str(a, "project").map(String::from)).ok_or("this run has no project: give `project`")?;
            s.engine.improvement_definition(&project, kind, opt_str(a, "name").unwrap_or(""))
        }
        _ => Err(format!("unknown tool `{name}`")),
    }
}

#[cfg(test)]
mod tests;
