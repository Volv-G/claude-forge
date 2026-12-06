//! Who a `self-improve` run may analyse (docs/design/self-improvement.md section 5.1).
//!
//! `scope` is an ordinary pipeline input and operators can start built-in pipelines in their project,
//! so the engine resolves it itself: a project run analyses its own project; `scope: all` is accepted
//! only for a run without a project that an authorised caller (the overseer, or a prime-role user
//! through the API) started. The resolved scope is recorded on the run, and the project list
//! the aggregation reads comes from it, never from inputs or templates.

use crate::model::InsightsScope;
use crate::projects::Project;
use serde_json::{Map, Value};

/// The name of the built-in pipeline.
pub const SELF_IMPROVE_PIPELINE: &str = "self-improve";

pub const ALL_REFUSED: &str = "`scope: all` needs a project-less run by the overseer or a prime-role user";

/// The scope of a run of `pipeline` with `arguments` in `project`; `None` for any other pipeline.
/// `authorised_all` is set by the server for a caller who may start an all-projects analysis.
pub fn resolve_scope(pipeline: &str, inline: bool, arguments: &Map<String, Value>, project: Option<&Project>, authorised_all: bool) -> Result<Option<InsightsScope>, String> {
    // The base name: `builtin/self-improve` is the same pipeline.
    if inline || forge_pipeline::library::base_name(pipeline) != SELF_IMPROVE_PIPELINE {
        return Ok(None);
    }
    match arguments.get("scope").and_then(Value::as_str).unwrap_or("project") {
        "project" => match project {
            Some(_) => Ok(Some(InsightsScope::Project)),
            None => Err("`scope: project` needs a project run (pass `project`)".into()),
        },
        "all" if project.is_none() && authorised_all => Ok(Some(InsightsScope::All)),
        "all" => Err(ALL_REFUSED.into()),
        other => Err(format!("unknown scope `{other}` (project or all)")),
    }
}

/// Value of `FORGE_INSIGHTS_PROJECTS` for the task nodes of a run: the projects its scope allows. Every
/// run gets one, so a task of any other pipeline can't widen its own scope with its `env:`: a project
/// run gets its own project and a project-less run an id that is no project.
pub fn projects_env(scope: Option<InsightsScope>, project: Option<&str>, all: &[String]) -> String {
    match (scope, project) {
        (Some(InsightsScope::All), _) => all.join(","),
        (_, Some(p)) => p.to_string(),
        (_, None) => "(none)".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn project() -> Project {
        serde_json::from_value(json!({"id": "demo", "name": "demo", "workspace": "/w", "created_at": "2026-01-01T00:00:00Z"})).unwrap()
    }

    fn args(scope: &str) -> Map<String, Value> {
        json!({"scope": scope}).as_object().unwrap().clone()
    }

    #[test]
    fn a_project_run_analyses_its_project_and_all_needs_an_authorised_project_less_run() {
        let p = project();
        assert_eq!(resolve_scope(SELF_IMPROVE_PIPELINE, false, &Map::new(), Some(&p), false), Ok(Some(InsightsScope::Project)));
        assert_eq!(resolve_scope(SELF_IMPROVE_PIPELINE, false, &args("project"), Some(&p), true), Ok(Some(InsightsScope::Project)));
        // all: refused in a project run (even when authorised) and when not authorised
        assert_eq!(resolve_scope(SELF_IMPROVE_PIPELINE, false, &args("all"), Some(&p), true), Err(ALL_REFUSED.into()));
        assert_eq!(resolve_scope(SELF_IMPROVE_PIPELINE, false, &args("all"), None, false), Err(ALL_REFUSED.into()));
        assert_eq!(resolve_scope(SELF_IMPROVE_PIPELINE, false, &args("all"), None, true), Ok(Some(InsightsScope::All)));
        assert!(resolve_scope(SELF_IMPROVE_PIPELINE, false, &Map::new(), None, true).is_err(), "project scope without a project");
        assert!(resolve_scope(SELF_IMPROVE_PIPELINE, false, &args("everything"), Some(&p), true).unwrap_err().contains("unknown scope"));
        // other pipelines and inline ones have no scope
        assert_eq!(resolve_scope("hello", false, &args("all"), None, false), Ok(None));
        assert_eq!(resolve_scope(SELF_IMPROVE_PIPELINE, true, &args("all"), None, false), Ok(None));
    }

    #[test]
    fn the_project_list_comes_from_the_scope_and_every_run_gets_one() {
        let all = vec!["a".to_string(), "b".to_string()];
        assert_eq!(projects_env(Some(InsightsScope::All), None, &all), "a,b");
        assert_eq!(projects_env(Some(InsightsScope::Project), Some("demo"), &all), "demo");
        assert_eq!(projects_env(None, Some("demo"), &all), "demo");
        assert_eq!(projects_env(None, None, &all), "(none)");
    }
}
