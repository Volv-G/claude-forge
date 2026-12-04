//! Renamed tools and parameters. A tool or parameter that was renamed keeps working under its
//! old name: the JSON-RPC layer rewrites a `tools/call` to the current names before it reaches
//! the endpoint, so the old names are accepted but never listed in `tools/list` and the
//! dispatchers only know the current ones.
//!
//! To rename a tool or parameter, add a row to [`TOOLS`] or [`PARAMS`] (and use the new name
//! everywhere else). Rows apply to every MCP endpoint.

use serde_json::Value;

/// `(old tool name, current tool name)`.
pub(crate) const TOOLS: &[(&str, &str)] = &[
    ("define_worker", "define_role"),
    ("list_workers", "list_roles"),
    ("delete_worker", "delete_role"),
    ("reset_worker", "reset_role"),
];

/// `(current tool name, old parameter, current parameter)`.
pub(crate) const PARAMS: &[(&str, &str, &str)] = &[
    ("label_worker", "name", "role"),
    ("run_worker", "worker", "role"),
    ("create_worktree", "worker", "role"),
    ("list_worktrees", "worker", "role"),
    ("consolidate_now", "worker", "role"),
];

/// The current tool name and arguments for a call that may use renamed ones. If both the old and
/// the new parameter are given, the new one wins.
pub(crate) fn canonical(name: &str, args: &Value) -> (String, Value) {
    let name = TOOLS.iter().find(|(old, _)| *old == name).map_or(name, |(_, new)| *new);
    let mut args = args.clone();
    if let Some(obj) = args.as_object_mut() {
        for (_, old, new) in PARAMS.iter().filter(|(t, _, _)| *t == name) {
            if !obj.contains_key(*new) {
                if let Some(v) = obj.remove(*old) {
                    obj.insert((*new).to_string(), v);
                }
            }
        }
    }
    (name.to_string(), args)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn old_names_map_to_current_ones() {
        let (n, a) = canonical("reset_worker", &json!({"name": "coder"}));
        assert_eq!((n.as_str(), a), ("reset_role", json!({"name": "coder"})));
        let (n, a) = canonical("run_worker", &json!({"worker": "coder", "prompt": "x"}));
        assert_eq!((n.as_str(), a), ("run_worker", json!({"role": "coder", "prompt": "x"})));
        let (_, a) = canonical("label_worker", &json!({"name": "a", "role": "b"}));
        assert_eq!(a, json!({"name": "a", "role": "b"}), "the new parameter wins");
        let (n, a) = canonical("get_run", &json!({"worker": "x"}));
        assert_eq!((n.as_str(), a), ("get_run", json!({"worker": "x"})));
    }
}
