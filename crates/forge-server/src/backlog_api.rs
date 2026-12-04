//! Backlogs on the server side (docs/design/backlog.md). For now: `backlog_note`, the one tool
//! of the per-execution `/mcp-human` surface that only the executions of a backlog's inner
//! runs see.

use crate::mcp::ToolOut;
use crate::support::{req_str, tool};
use crate::AppState;
use forge_engine::backlog::Op;
use serde_json::{json, Value};

/// `backlog_note`: leave a note for the items that follow.
pub(crate) struct BacklogNoteTool;

impl crate::mcp::ToolSet for BacklogNoteTool {
    fn defs(&self) -> Vec<Value> {
        vec![tool(
            "backlog_note",
            "You work on an item of a backlog. Leave a short note for the items that run after yours (e.g. `the config loader moved to src/cfg`). It joins the backlog's ledger and is shown to later items. No secrets.",
            json!({"text": {"type": "string", "description": "the note, at most about 1 KB"}}),
            &["text"],
        )]
    }
}

/// The backlog and item a run belongs to: its label is `<backlog>/<item>` and its origin `backlog`.
fn item_of_run(s: &AppState, run_id: &str) -> Option<(String, String, String)> {
    let run = s.engine.get_run(run_id).ok()?;
    if run.origin != Some(forge_engine::RunOrigin::Backlog) {
        return None;
    }
    let (backlog, item) = run.label.as_deref()?.split_once('/')?;
    Some((run.project_id?, backlog.to_string(), item.to_string()))
}

/// Does this execution belong to a backlog item?
pub(crate) fn is_backlog_run(s: &AppState, run_id: &str) -> bool {
    s.engine.get_run(run_id).ok().is_some_and(|r| r.origin == Some(forge_engine::RunOrigin::Backlog))
}

pub(crate) async fn note(s: &AppState, run_id: &str, a: &Value) -> ToolOut {
    let text = req_str(a, "text")?;
    let (project, backlog, item) = item_of_run(s, run_id).ok_or_else(|| "this run doesn't belong to a backlog item".to_string())?;
    let out = s.backlogs.mutate(&project, &backlog, Op::Note { item: item.clone(), text: text.to_string() }, None, &format!("worker of #{item}")).await.map_err(|e| e.to_string())?;
    Ok(json!({"noted": item, "rev": out.rev}))
}
