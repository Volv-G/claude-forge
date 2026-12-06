//! The backlog tools of Prime (`backlog_create`, `backlog_get`, `backlog_add`, `backlog_edit`,
//! `backlog_item`, `backlog_control`) and the overseer's two (`backlog_get`, `backlog_control`,
//! with a `project` argument). docs/design/backlog.md, section 8.2.
//!
//! Every mutating tool answers with the new `rev` and one line per item it touched, so the
//! caller can chain calls without reading again.

use crate::mcp::ToolOut;
use crate::support::{opt_str, req_str, tool};
use crate::AppState;
use forge_engine::backlog::{AddAt, Backlog, BacklogPatch, DepsPatch, ItemInput, ItemPatch, ItemStatus, Op, Outcome};
use serde_json::{json, Value};

pub(crate) struct BacklogTools {
    pub(crate) overseer: bool,
}

/// Who calls: Prime of a project, or the overseer.
pub(crate) enum Who<'a> {
    Prime(&'a str),
    Overseer,
}

impl Who<'_> {
    fn actor(&self) -> &'static str {
        match self {
            Who::Prime(_) => "prime",
            Who::Overseer => "overseer",
        }
    }
}

const ITEM_FIELDS: &str = "title, pipeline + arguments (+ context_input) or role + prompt (+ outputs), place (`main`, `{new_worktree: {role, name?}}`, `{worktree: {id}}`), deps (item ids or `{item, on_fail: wait|skip|run}`), lane, priority (lower first), on_failure (`stop`, `skip`, `ask`, `{retry: {max, then}}`), merge (`never`, `on_success`, `ask`), success_when (expression over `outputs`, e.g. `outputs.done`), max_attempts";

impl crate::mcp::ToolSet for BacklogTools {
    fn defs(&self) -> Vec<Value> {
        let st = |d: &str| json!({"type": "string", "description": d});
        let id = st("backlog id (default `main`)");
        let project = st("project id");
        let rev = json!({"type": "integer", "description": "fail with a conflict when the backlog is no longer at this revision"});
        let settings = json!({"type": "object", "description": "settings to change: max_concurrency, lanes ({lane: n}), on_failure, merge, base, budget_usd, max_worktrees, keep_open, notify (all|failures|none), yield_to_interactive, auto_resolve_conflicts (default true: a merge that hits rebase conflicts lets the item's role resolve them once before asking), human_review (always | until_waived | never; \"\" or inherit = the project's)"});
        if self.overseer {
            return vec![
                tool(
                    "backlog_get",
                    "Backlogs of projects. Without `project`: every backlog of every project in one line each. With `project`: that project's backlogs, or one backlog (`id`) with its running, ready, blocked and waiting items.",
                    json!({"project": project, "id": id, "detail": st("summary (default) or full")}),
                    &[],
                ),
                tool(
                    "backlog_control",
                    "Pause, resume or stop a backlog of a project (e.g. when the machine is busy), or change its settings or brief.",
                    json!({"project": project, "id": id, "state": st("pause, resume or stop"), "settings": settings, "brief": st("the shared brief (4 KB; no secrets)"), "expected_rev": rev}),
                    &["project"],
                ),
            ];
        }
        vec![
            tool(
                "backlog_create",
                "Create a backlog: a persisted list of work items with dependencies, lanes and limits that Forge runs for you (each item is an ordinary run), surviving restarts. Use it for work of 3+ tasks. The `brief` is the shared context of all items (goal, constraints; no secrets).",
                json!({"id": st("backlog id, default `main`"), "title": st("what this is"), "brief": st("shared context, at most 4 KB"), "settings": settings}),
                &["title"],
            ),
            tool(
                "backlog_get",
                "A backlog: compact by default (counts, running, ready, blocked and waiting items one line each, cost, the last ledger lines); `detail: full` has every item with attempts, outputs and the whole ledger. Without `id`: `main`, or the project's backlogs when there is none.",
                json!({"id": id, "detail": st("summary (default) or full")}),
                &[],
            ),
            tool(
                "backlog_add",
                &format!("Append items to a backlog (a batch; all or none); Forge picks them up at once. Each item: {{id?, {ITEM_FIELDS}}}. Arguments and prompts are templates: `{{{{ items.<id>.outputs.<name> }}}}` hands an output of another item on and makes it a dependency. `position`: end (default), top, or after:<item>."),
                json!({"id": id, "items": {"type": "array", "items": {"type": "object"}, "description": "the items to add"}, "position": st("end, top or after:<item>"), "expected_rev": rev}),
                &["items"],
            ),
            tool(
                "backlog_edit",
                &format!("Change one item: {ITEM_FIELDS}. Work and place can't change while the item runs (cancel it first). `deps` is `{{set?, add?, remove?}}` (cycles and unknown items are refused). Empty `lane` or `success_when` clears it."),
                json!({"id": id, "item": st("item id"), "deps": {"type": "object"}, "expected_rev": rev}),
                &["item"],
            ),
            tool(
                "backlog_item",
                "Act on one item: cancel (any unfinished item; a running one is cancelled), retry (failed, cancelled or waiting: a new attempt), skip, merge (an item whose merge waits for a decision: merge its worktree now), keep (accept it without merging, the worktree stays) or remove (`force` drops the dependencies of others on it).",
                json!({"id": id, "item": st("item id"), "action": st("cancel, retry, skip, merge, keep or remove"), "force": {"type": "boolean"}, "expected_rev": rev}),
                &["item", "action"],
            ),
            tool(
                "backlog_control",
                "Control the backlog: `state` pause (nothing new starts; running items continue), resume, or stop (cancels running items; resume starts it again); change `settings` or `brief`; `reorder` the queued items (a list of item ids in their new order).",
                json!({"id": id, "state": st("pause, resume or stop"), "settings": settings, "brief": st("the shared brief (4 KB; no secrets)"), "title": st("new title"), "reorder": {"type": "array", "items": {"type": "string"}}, "expected_rev": rev}),
                &[],
            ),
        ]
    }
}

/// Run a backlog tool; `None` when `name` is not one of the caller's.
pub(crate) async fn mcp_call(s: &AppState, who: Who<'_>, name: &str, a: &Value) -> Option<ToolOut> {
    let set = BacklogTools { overseer: matches!(who, Who::Overseer) };
    if !crate::mcp::ToolSet::handles(&set, name) {
        return None;
    }
    Some(call(s, who, name, a).await)
}

fn project_of(who: &Who<'_>, a: &Value) -> Result<String, String> {
    match who {
        Who::Prime(p) => Ok(p.to_string()),
        Who::Overseer => req_str(a, "project").map(String::from),
    }
}

fn writable(s: &AppState, project: &str) -> Result<(), String> {
    let p = s.engine.projects().get(project).ok_or_else(|| format!("project `{project}` not found"))?;
    if p.archived_at.is_some() {
        return Err(format!("project `{project}` is archived; restore it to change its backlogs"));
    }
    Ok(())
}

fn backlog_id(a: &Value) -> &str {
    opt_str(a, "id").map(str::trim).filter(|s| !s.is_empty()).unwrap_or("main")
}

fn rev_of(a: &Value) -> Option<u64> {
    a.get("expected_rev").and_then(Value::as_u64)
}

/// `#id (title): status, ...` for the lines of a backlog.
fn item_line(b: &Backlog, id: &str) -> String {
    let Some(i) = b.items.get(id) else { return format!("#{id}: removed") };
    let status = serde_json::to_value(i.status).ok().and_then(|v| v.as_str().map(|s| s.replace('_', " "))).unwrap_or_default();
    let mut line = format!("#{id} ({}): {status}", i.title);
    if matches!(i.status, ItemStatus::Running | ItemStatus::Failed | ItemStatus::WaitingForHuman | ItemStatus::MergeConflict) || i.attempts.len() > 1 {
        line.push_str(&format!(", attempt {}/{}", i.attempts.len().max(1), i.max_attempts));
    }
    if let Some(w) = &i.worktree {
        line.push_str(&format!(", worktree {w}"));
    }
    if let Some(by) = i.blocked_by.as_deref().filter(|_| matches!(i.status, ItemStatus::Blocked | ItemStatus::MergeConflict)) {
        line.push_str(&format!(", {by}"));
    }
    if let Some(sum) = i.summary.as_deref().filter(|s| !s.is_empty() && i.status.is_terminal()) {
        line.push_str(&format!(" - {}", forge_engine::backlog::clip(sum, 140)));
    }
    line
}

/// What a mutation answers: the new `rev` and one line per touched item.
fn answer(s: &AppState, project: &str, backlog: &str, out: Outcome) -> Value {
    let b = s.backlogs.get(project, backlog);
    let results: Vec<String> = out.items.iter().map(|id| b.as_ref().map(|b| item_line(b, id)).unwrap_or_else(|| format!("#{id}"))).collect();
    json!({"backlog": backlog, "rev": out.rev, "items": out.items, "results": results})
}

/// The compact view: counts, the items that matter now, cost and the newest ledger lines.
fn summary(b: &Backlog) -> Value {
    use ItemStatus::*;
    let lines = |f: &dyn Fn(ItemStatus) -> bool| -> Vec<String> { forge_engine::backlog::sched::start_order(b).into_iter().filter(|i| f(i.status)).map(|i| item_line(b, &i.id)).collect() };
    let mut counts = serde_json::Map::new();
    for i in b.items.values() {
        let k = serde_json::to_value(i.status).ok().and_then(|v| v.as_str().map(String::from)).unwrap_or_default();
        let n = counts.get(&k).and_then(Value::as_u64).unwrap_or(0) + 1;
        counts.insert(k, json!(n));
    }
    let ledger: Vec<String> = b.ledger.iter().rev().take(5).map(|e| format!("#{} {}{}", e.item, if e.note { "note: " } else { "" }, forge_engine::backlog::clip(&e.summary, 140))).collect();
    json!({
        "id": b.id, "title": b.title, "state": b.derived_state(), "rev": b.rev, "counts": counts,
        "cost_usd": (b.spent() * 100.0).round() / 100.0, "budget_usd": b.settings.budget_usd,
        "max_concurrency": b.settings.max_concurrency,
        "running": lines(&|s| matches!(s, Running | Merging)),
        "ready": lines(&|s| s == Queued),
        "blocked": lines(&|s| s == Blocked),
        "waiting": lines(&|s| matches!(s, WaitingForHuman | MergeConflict)),
        "ledger": ledger,
    })
}

fn list_of(s: &AppState, project: &str) -> Value {
    let rows: Vec<Value> = s.backlogs.list(project).into_iter().map(|r| json!({"project": project, "id": r.id, "title": r.title, "state": r.state, "counts": r.counts, "cost_usd": (r.cost_usd * 100.0).round() / 100.0, "rev": r.rev})).collect();
    json!({"backlogs": rows})
}

async fn call(s: &AppState, who: Who<'_>, name: &str, a: &Value) -> ToolOut {
    match name {
        "backlog_get" => get(s, &who, a),
        "backlog_create" => {
            let project = project_of(&who, a)?;
            writable(s, &project)?;
            let settings = match a.get("settings").filter(|v| !v.is_null()) {
                Some(v) => Some(serde_json::from_value(v.clone()).map_err(|e| format!("invalid settings: {e}"))?),
                None => None,
            };
            let b = s.backlogs.create(&project, opt_str(a, "id"), req_str(a, "title")?, settings, opt_str(a, "brief").map(String::from), who.actor()).map_err(|e| e.to_string())?;
            Ok(json!({"backlog": b.id, "rev": b.rev, "state": b.derived_state(), "hint": "add items with backlog_add"}))
        }
        "backlog_add" => {
            let project = project_of(&who, a)?;
            writable(s, &project)?;
            let items: Vec<ItemInput> = serde_json::from_value(a.get("items").cloned().unwrap_or(Value::Null)).map_err(|e| format!("invalid items: {e}"))?;
            let at = AddAt::parse(opt_str(a, "position").unwrap_or("end")).map_err(|e| e.to_string())?;
            let op = if at == AddAt::End { Op::Add(items) } else { Op::AddAt(items, at) };
            mutate(s, &project, backlog_id(a), op, a, &who).await
        }
        "backlog_edit" => {
            let project = project_of(&who, a)?;
            writable(s, &project)?;
            let item = req_str(a, "item")?.to_string();
            let patch = item_patch(a, &item)?;
            mutate(s, &project, backlog_id(a), Op::Edit { item, patch }, a, &who).await
        }
        "backlog_item" => {
            let project = project_of(&who, a)?;
            writable(s, &project)?;
            let item = req_str(a, "item")?.to_string();
            let op = match req_str(a, "action")? {
                "cancel" => Op::Cancel(item),
                "retry" => Op::Retry(item),
                "skip" => Op::Skip(item),
                "merge" => Op::Merge(item),
                "keep" => Op::Keep(item),
                "remove" => Op::Remove { item, force: a.get("force").and_then(Value::as_bool).unwrap_or(false) },
                other => return Err(format!("unknown action `{other}` (cancel, retry, skip, merge, keep, remove)")),
            };
            mutate(s, &project, backlog_id(a), op, a, &who).await
        }
        "backlog_control" => control(s, &who, a).await,
        other => Err(format!("unknown tool `{other}`")),
    }
}

async fn mutate(s: &AppState, project: &str, backlog: &str, op: Op, a: &Value, who: &Who<'_>) -> ToolOut {
    let out = s.backlogs.mutate(project, backlog, op, rev_of(a), who.actor()).await.map_err(|e| e.to_string())?;
    Ok(answer(s, project, backlog, out))
}

fn get(s: &AppState, who: &Who<'_>, a: &Value) -> ToolOut {
    let full = opt_str(a, "detail") == Some("full");
    let project = match who {
        Who::Prime(p) => p.to_string(),
        Who::Overseer => match opt_str(a, "project") {
            Some(p) => p.to_string(),
            None => {
                let all: Vec<Value> = s.engine.projects().list().iter().flat_map(|p| list_of(s, &p.id)["backlogs"].as_array().cloned().unwrap_or_default()).collect();
                return Ok(json!({"backlogs": all}));
            }
        },
    };
    if s.engine.projects().get(&project).is_none() {
        return Err(format!("project `{project}` not found"));
    }
    // No id: `main`, or the project's list.
    let id = match opt_str(a, "id") {
        Some(id) => id.to_string(),
        None if s.backlogs.get(&project, "main").is_some() => "main".to_string(),
        None => return Ok(list_of(s, &project)),
    };
    let b = s.backlogs.get(&project, &id).ok_or_else(|| format!("backlog `{id}` not found in project `{project}`"))?;
    Ok(if full { crate::backlog_api::view(&b) } else { summary(&b) })
}

/// The patch of `backlog_edit`: the item fields as given, with the work built from the flat
/// `pipeline`/`arguments` or `role`/`prompt` fields and `deps` as a list meaning `set`.
fn item_patch(a: &Value, item: &str) -> Result<ItemPatch, String> {
    let mut fields = a.clone();
    if let Some(o) = fields.as_object_mut() {
        o.remove("deps"); // a list means `set`, see below
        o.remove("work"); // built from the flat fields
    }
    let mut patch: ItemPatch = serde_json::from_value(fields).map_err(|e| format!("invalid fields: {e}"))?;
    if let Some(Value::Object(_)) = a.get("deps") {
        patch.deps = Some(serde_json::from_value(a["deps"].clone()).map_err(|e| format!("invalid deps: {e}"))?);
    }
    if let Some(Value::Array(_)) = a.get("deps") {
        patch.deps = Some(DepsPatch { set: Some(serde_json::from_value(a["deps"].clone()).map_err(|e| format!("invalid deps: {e}"))?), ..Default::default() });
    }
    let has_work = ["pipeline", "arguments", "context_input", "role", "worker", "prompt", "outputs"].iter().any(|k| a.get(*k).is_some());
    if has_work {
        let input: ItemInput = serde_json::from_value(a.clone()).map_err(|e| format!("invalid work: {e}"))?;
        patch.work = Some(input.work(item).map_err(|e| e.to_string())?);
    }
    Ok(patch)
}

async fn control(s: &AppState, who: &Who<'_>, a: &Value) -> ToolOut {
    let project = project_of(who, a)?;
    writable(s, &project)?;
    let backlog = backlog_id(a);
    let mut rev = rev_of(a);
    let actor = who.actor();
    let mut last: Option<Outcome> = None;
    let update = BacklogPatch { title: opt_str(a, "title").map(String::from), brief: opt_str(a, "brief").map(String::from), settings: a.get("settings").filter(|v| !v.is_null()).cloned() };
    if update.title.is_some() || update.brief.is_some() || update.settings.is_some() {
        last = Some(s.backlogs.mutate(&project, backlog, Op::Update(update), rev.take(), actor).await.map_err(|e| e.to_string())?);
    }
    if let Some(order) = a.get("reorder").filter(|v| !v.is_null()) {
        let order: Vec<String> = serde_json::from_value(order.clone()).map_err(|e| format!("invalid reorder: {e}"))?;
        last = Some(s.backlogs.mutate(&project, backlog, Op::Reorder(order), rev.take(), actor).await.map_err(|e| e.to_string())?);
    }
    if let Some(state) = opt_str(a, "state") {
        let op = match state {
            "pause" | "paused" => Op::Pause,
            "resume" | "active" => Op::Resume,
            "stop" | "stopped" => Op::Stop,
            other => return Err(format!("unknown state `{other}` (pause, resume, stop)")),
        };
        last = Some(s.backlogs.mutate(&project, backlog, op, rev.take(), actor).await.map_err(|e| e.to_string())?);
    }
    let out = last.ok_or_else(|| "nothing to do: give state, settings, brief, title or reorder".to_string())?;
    let b = s.backlogs.get(&project, backlog);
    let mut v = answer(s, &project, backlog, out);
    v["state"] = json!(b.as_ref().map(|b| b.derived_state()));
    Ok(v)
}
