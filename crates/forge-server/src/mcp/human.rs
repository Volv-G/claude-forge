//! The per-execution endpoint of pipeline agent nodes: `POST /mcp-human`.

use super::*;
use crate::pages_api::PageTools;

/// `POST /mcp-human`: the per-execution endpoint of pipeline agent nodes. Loopback
/// only; the bearer token identifies the execution. Tools: `ask_human`, `cancel_question`,
/// `end_turn`, the page tools and the knowledge tools.
pub(crate) async fn mcp_human_post(State(s): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    if let Some(r) = rpc::refuse_proxied(&headers) {
        return r;
    }
    let token = bearer_token(&headers);
    let Some((run_id, exec_id)) = s.engine.resolve_exec_token(token) else {
        return (StatusCode::UNAUTHORIZED, "invalid MCP token").into_response();
    };
    rpc::serve(&HumanHost { s, run_id, exec_id }, &body, BatchMode::Unwrap).await
}

/// The tools of one execution of a pipeline agent node.
pub(super) struct HumanHost {
    s: AppState,
    run_id: String,
    exec_id: String,
}

impl rpc::ToolHost for HumanHost {
    fn server_name(&self) -> &'static str {
        "forge-human"
    }

    fn instructions(&self) -> &'static str {
        "Ask the human user a question when you are blocked on a decision only they can make; create and update interactive pages (create_page, patch_page_state, …) of this run's project."
    }

    fn tools(&self) -> Vec<Value> {
        let (s, run_id, exec_id) = (&self.s, &self.run_id, &self.exec_id);
        let investigator = s.engine.exec_identity(run_id, exec_id).ok().is_some_and(|i| i.project.as_deref().is_some_and(|p| s.engine.knowledge().is_investigator(p, i.worker.as_deref())));
        let optimizer = s.engine.exec_identity(run_id, exec_id).ok().is_some_and(|i| crate::insights_api::is_optimizer(s, run_id, i.project.as_deref(), i.worker.as_deref()));
        human_surface(investigator, crate::backlog_api::is_backlog_run(s, run_id), optimizer, s.grant_helper.paired()).defs()
    }

    async fn call(&self, name: &str, args: &Value) -> ToolOut {
        let (s, run_id, exec_id) = (&self.s, self.run_id.as_str(), self.exec_id.as_str());
        let project = s.engine.exec_identity(run_id, exec_id).ok().and_then(|i| i.project);
        if name == "ask_human" {
            ask_human(s, Asking::Exec(run_id, exec_id), args).await
        } else if name == "cancel_question" {
            req_str(args, "qid").and_then(|q| cancel_question(s, Asking::Exec(run_id, exec_id), q))
        } else if name == "backlog_note" {
            crate::backlog_api::note(s, run_id, args).await
        } else if name == "end_turn" {
            s.engine.end_turn_exec(run_id, exec_id, args).map(end_turn_ack).map_err(|e| e.to_string())
        } else if let Some(r) = crate::app_api::mcp_call(s, crate::app_api::Who::Exec { run_id, exec_id }, name, args).await {
            r
        } else if let Some(r) = crate::screenshot_api::mcp_call(s, crate::screenshot_api::Who::Exec { run_id, exec_id }, name, args).await {
            r
        } else if let Some(r) = crate::grants_api::mcp_call(s, forge_engine::GrantAsker::Exec(run_id, exec_id), name, args).await {
            r
        } else if let Some(r) = crate::insights_api::mcp_call(s, run_id, exec_id, name, args) {
            r
        } else if let Some(r) = crate::pins_api::mcp_call(s, crate::pins_api::Who::Exec { run_id, exec_id }, name, args).await {
            r
        } else if let Some(r) = crate::knowledge_api::mcp_call(s, project.as_deref(), crate::knowledge_api::Who::Exec { run_id, exec_id }, name, args).await {
            r
        } else {
            // Page tools are scoped to the project of the run.
            match s.engine.get_run(run_id).ok().and_then(|r| r.project_id) {
                Some(project) => pages_api::call(s, &project, "agent", name, args).unwrap_or_else(|| Err(format!("unknown tool `{name}`"))),
                None if PageTools.handles(name) => Err("page tools need a run that belongs to a project".to_string()),
                None => Err(format!("unknown tool `{name}`")),
            }
        }
    }

    /// Compact JSON, unlike the other endpoints.
    fn render(&self, v: &Value) -> String {
        v.to_string()
    }
}

/// The tools of a pipeline agent's endpoint; investigators also get the knowledge write tools, optimizers the improvement tools and
/// the item run of a backlog its note tool; the access-grant tools are listed while a grant helper is paired.
pub(crate) fn human_surface(investigator: bool, backlog: bool, optimizer: bool, grants: bool) -> Surface {
    let mut sets: Vec<Box<dyn ToolSet>> = vec![
        Box::new(QuestionTools),
        Box::new(crate::grants_api::GrantTools { enabled: grants, exec: true }),
        Box::new(PageTools),
        Box::new(crate::pins_api::PinTools { overseer: false }),
        Box::new(crate::knowledge_api::KnowledgeTools { writer: investigator }),
        Box::new(crate::insights_api::ImprovementTools { optimizer }),
        Box::new(crate::screenshot_api::ScreenshotTools { overseer: false }),
        Box::new(crate::app_api::AppTools),
    ];
    if backlog {
        sets.push(Box::new(crate::backlog_api::BacklogNoteTool));
    }
    Surface::new(sets)
}
