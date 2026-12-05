//! What a started item gets to know (docs/design/backlog.md, section 7): the templates of its
//! arguments and prompt, rendered over the backlog scope, and the context block of the brief,
//! the ledger and its dependencies.

use super::model::*;
use forge_pipeline::expr::PathSeg;
use forge_pipeline::template::Template;
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;

/// The context block is at most this many bytes.
pub const MAX_CONTEXT_BYTES: usize = 6 * 1024;
/// Entries of "done so far".
const LEDGER_LINES: usize = 10;

/// The texts of an item's work that are templates: string values of the arguments (nested
/// ones too) and the prompt of a worker item.
fn template_texts(work: &Work) -> Vec<&str> {
    fn walk<'a>(v: &'a Value, out: &mut Vec<&'a str>) {
        match v {
            Value::String(s) => out.push(s),
            Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
            Value::Object(m) => m.values().for_each(|x| walk(x, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    match work {
        Work::Pipeline { arguments, .. } => arguments.values().for_each(|v| walk(v, &mut out)),
        Work::Worker { prompt, .. } => out.push(prompt),
    }
    out
}

/// The items the templates of `work` refer to (`items.<id>...`); a template that doesn't parse is
/// an error. These are implicit dependencies.
pub fn referenced_items(work: &Work) -> Result<BTreeSet<String>, String> {
    let mut ids = BTreeSet::new();
    for text in template_texts(work) {
        let t = Template::parse(text).map_err(|e| format!("template error: {e}"))?;
        for path in t.paths() {
            if let [PathSeg::Key(root), PathSeg::Key(id), ..] = path.as_slice() {
                if root == "items" {
                    ids.insert(id.clone());
                }
            }
        }
    }
    Ok(ids)
}

/// The scope templates are rendered in: `backlog.brief`, `backlog.ledger`, `item.id|title|attempt|
/// last_error` and `items.<id>.status|summary|outputs` for the items the work refers to.
fn scope(b: &Backlog, item: &Item, refs: &BTreeSet<String>) -> Value {
    let last_error = item.attempts.iter().rev().find_map(|a| a.error.clone()).unwrap_or_default();
    let mut items = Map::new();
    for id in refs {
        if let Some(i) = b.items.get(id) {
            let status = serde_json::to_value(i.status).unwrap_or(Value::Null);
            items.insert(id.clone(), json!({"status": status, "summary": i.summary.clone().unwrap_or_default(), "outputs": i.outputs}));
        }
    }
    json!({
        "backlog": {"brief": b.brief, "ledger": ledger_text(b, None, usize::MAX)},
        "item": {"id": item.id, "title": item.title, "attempt": item.attempts.len() + 1, "last_error": last_error},
        "items": items,
    })
}

/// The ledger as text, newest first, without the entries of `skip_item`.
fn ledger_text(b: &Backlog, skip_item: Option<&str>, max: usize) -> String {
    b.ledger
        .iter()
        .rev()
        .filter(|e| Some(e.item.as_str()) != skip_item)
        .take(max)
        .map(|e| {
            let what = if e.note { "note".to_string() } else { e.status.map(|s| format!("{s:?}").to_lowercase()).unwrap_or_default() };
            let text = if e.summary.is_empty() { String::new() } else { format!(": {}", e.summary) };
            let what = if what.is_empty() { String::new() } else { format!(" ({what})") };
            format!("#{} {}{what}{text}", e.item, e.title)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn render_value(v: &Value, scope: &Value) -> Result<Value, String> {
    Ok(match v {
        Value::String(s) => Template::parse(s).map_err(|e| format!("template error: {e}"))?.render_value(scope),
        Value::Array(a) => Value::Array(a.iter().map(|x| render_value(x, scope)).collect::<Result<_, _>>()?),
        Value::Object(m) => Value::Object(m.iter().map(|(k, x)| Ok((k.clone(), render_value(x, scope)?))).collect::<Result<_, String>>()?),
        other => other.clone(),
    })
}

/// The rendered work of an item about to start: the arguments of a pipeline item, or the prompt
/// of a worker item (in `arguments["prompt"]`'s place: see [`Rendered`]).
pub enum Rendered {
    Pipeline(Map<String, Value>),
    Worker(String),
}

pub fn render_work(b: &Backlog, item: &Item) -> Result<Rendered, String> {
    let refs = referenced_items(&item.work)?;
    let scope = scope(b, item, &refs);
    match &item.work {
        Work::Pipeline { arguments, .. } => {
            let mut out = Map::new();
            for (k, v) in arguments {
                out.insert(k.clone(), render_value(v, &scope)?);
            }
            Ok(Rendered::Pipeline(out))
        }
        Work::Worker { prompt, .. } => Ok(Rendered::Worker(Template::parse(prompt).map_err(|e| format!("template error: {e}"))?.render_string(&scope))),
    }
}

/// The context block for an item that is starting, or `None` when there is nothing to say.
pub fn context_block(b: &Backlog, item: &Item) -> Option<String> {
    let done = ledger_text(b, Some(&item.id), LEDGER_LINES);
    let deps: Vec<String> = item
        .deps
        .iter()
        .filter_map(|d| b.items.get(&d.item))
        .map(|i| {
            let outputs = match &i.outputs {
                Value::Null => String::new(),
                Value::Object(m) if m.is_empty() => String::new(),
                v => format!(", outputs: {}", clip(&v.to_string(), 600)),
            };
            format!("#{}: {}{outputs}", i.id, i.summary.clone().unwrap_or_else(|| format!("{:?}", i.status).to_lowercase()))
        })
        .collect();
    if b.brief.trim().is_empty() && done.is_empty() && deps.is_empty() {
        return None;
    }
    let mut s = format!("Backlog \"{}\" — brief:\n{}\n", b.title, b.brief.trim());
    if !done.is_empty() {
        s.push_str(&format!("\nDone so far (newest first, max {LEDGER_LINES}):\n{done}\n"));
    }
    if !deps.is_empty() {
        s.push_str(&format!("\nFrom your dependencies:\n{}\n", deps.join("\n")));
    }
    Some(clip(&s, MAX_CONTEXT_BYTES))
}
