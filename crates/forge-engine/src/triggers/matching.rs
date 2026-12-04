//! Which events a trigger reacts to.

use super::*;

pub(super) fn filter_matches(f: &Filter, data: &Value) -> bool {
    let Ok(steps) = path_steps(&f.path) else { return false };
    match lookup(data, &steps, false) {
        None => false,
        Some(v) if *v == f.equals => true,
        // `equals: "3"` also matches 3 / true (forms and JSON paths are loose about types).
        Some(v) => matches!((v, &f.equals), (Value::Number(_) | Value::Bool(_), Value::String(s)) if v.to_string() == *s),
    }
}

/// Does `ev` satisfy an event trigger's filter?
pub fn event_matches(source: &Source, ev: &ForgeEvent) -> bool {
    let Source::Event { event_type, source_kind, source_id, filters } = source else { return false };
    let type_ok = if event_type.ends_with('.') { ev.r#type.starts_with(event_type.as_str()) } else { ev.r#type == *event_type };
    type_ok
        && source_kind.as_deref().is_none_or(|k| ev.source.kind.as_str() == k)
        && source_id.as_deref().is_none_or(|i| ev.source.id.as_deref() == Some(i))
        && filters.iter().all(|f| filter_matches(f, &ev.data))
}
