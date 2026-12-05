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
    let optimizer = ident.as_ref().is_some_and(|i| is_optimizer(s, run_id, i.project.as_deref(), i.worker.as_deref()));
    if !optimizer {
        return Some(Err(NOT_OPTIMIZER.to_string()));
    }
    Some(call(s, run_id, exec_id, ident.and_then(|i| i.project), name, a))
}

/// Is the execution an optimizer? A role of kind `optimizer` in the run's project, or the built-in optimizer of a
/// `self-improve` run over all projects (which has no project to keep a role in).
pub(crate) fn is_optimizer(s: &AppState, run_id: &str, project: Option<&str>, worker: Option<&str>) -> bool {
    let Some(w) = worker else { return false };
    match project {
        Some(p) => s.engine.projects().get(p).and_then(|p| p.workers.get(w).map(|w| w.kind.as_deref() == Some(forge_engine::types::knowledge::KIND_OPTIMIZER))).unwrap_or(false),
        None => w == forge_engine::engine::OPTIMIZER_ROLE && s.engine.run_insights_scope(run_id) == Some(forge_engine::InsightsScope::All),
    }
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
            // Another project's data only for a run that was authorised to analyse all of them.
            let all = s.engine.run_insights_scope(run_id) == Some(forge_engine::InsightsScope::All);
            s.engine.improvement_excerpt(run_id, link, all)
        }
        "get_definition" => {
            let kind = req_str(a, "kind")?;
            let project = project.or_else(|| opt_str(a, "project").map(String::from)).ok_or("this run has no project: give `project`")?;
            s.engine.improvement_definition(&project, kind, opt_str(a, "name").unwrap_or(""))
        }
        _ => Err(format!("unknown tool `{name}`")),
    }
}

/// `list_improvements` and `get_improvement_report` for Prime and the overseer: read-only. There is no tool to
/// approve, reject, apply or revert a proposal: only the user decides.
pub(crate) struct ImprovementReadTools {
    pub(crate) overseer: bool,
}

impl crate::mcp::ToolSet for ImprovementReadTools {
    fn defs(&self) -> Vec<Value> {
        let s = |d: &str| json!({"type": "string", "description": d});
        let scope = if self.overseer { json!({"project": s("a project id; omitted = the reports over all projects")}) } else { json!({}) };
        let mut list = scope.clone();
        let mut get = scope;
        list["limit"] = json!({"type": "integer", "description": "how many reports (default 5, newest first)"});
        get["id"] = s("the report id from list_improvements");
        vec![
            tool("list_improvements", "The improvement reports of the self-improvement analysis, newest first: id, date, findings, proposals and how many still wait for the user's decision. Only the user approves proposals.", list, &[]),
            tool("get_improvement_report", "One improvement report: ranked findings with evidence links and estimated savings, and its proposals with their status (proposed, approved, rejected, applied, apply_failed, reverted, superseded), the change, the risk and the measurement once there is one. Explain it to the user plainly; you can't approve a proposal.", get, &["id"]),
        ]
    }
}

/// Dispatch the read tools; `project` is Prime's own project, or what the overseer asked for (`None` = all projects).
pub(crate) fn read_call(s: &AppState, project: Option<&str>, name: &str, a: &Value) -> Option<ToolOut> {
    let scope = project.unwrap_or(forge_engine::insights::reports::SCOPE_ALL);
    let store = s.engine.improvements();
    Some(match name {
        "list_improvements" => {
            let limit = a.get("limit").and_then(Value::as_u64).unwrap_or(5).clamp(1, 20) as usize;
            let reports: Vec<_> = store.list(scope).into_iter().take(limit).collect();
            Ok(json!({"scope": scope, "reports": reports}))
        }
        "get_improvement_report" => req_str(a, "id").and_then(|id| match store.get(scope, id) {
            Some(r) => Ok(serde_json::to_value(r).unwrap_or_default()),
            None => Err(format!("report `{id}` not found in scope `{scope}`")),
        }),
        _ => return None,
    })
}

#[cfg(test)]
mod tests;
