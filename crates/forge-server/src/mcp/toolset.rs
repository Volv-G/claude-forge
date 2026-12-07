//! Tool sets: groups of MCP tools that a surface (Prime, a pipeline agent, the overseer)
//! exposes. A set knows its definitions and which names are its own; a [`Surface`] is the
//! ordered list of sets one endpoint offers. The names a surface lists and the names it
//! dispatches come from the same sets, so they cannot drift apart.

use serde_json::Value;

pub(crate) trait ToolSet: Send + Sync {
    /// The definitions of the tools the set offers (what `tools/list` shows).
    fn defs(&self) -> Vec<Value>;

    /// Is `name` one of this set's tools? By default: it is defined by `defs`.
    fn handles(&self, name: &str) -> bool {
        self.defs().iter().any(|d| d["name"] == name)
    }
}

/// The ordered tool sets of one endpoint.
pub(crate) struct Surface(Vec<Box<dyn ToolSet>>);

impl Surface {
    pub(crate) fn new(sets: Vec<Box<dyn ToolSet>>) -> Surface {
        Surface(sets)
    }

    /// All definitions, set by set.
    pub(crate) fn defs(&self) -> Vec<Value> {
        self.0.iter().flat_map(|s| s.defs()).collect()
    }

    /// The sets that claim `name`.
    #[cfg(test)]
    pub(crate) fn owners(&self, name: &str) -> usize {
        self.0.iter().filter(|s| s.handles(name)).count()
    }
}

#[cfg(test)]
mod tests {
    use super::super::defs::{prime_surface, ConsolidateTools, DeployTools, EventTools, ProjectTools, StatusTools};
    use super::super::human::human_surface;
    use super::super::questions::QuestionTools;
    use super::*;
    use crate::knowledge_api::KnowledgeTools;
    use crate::overseer_api::overseer_surface;
    use crate::pages_api::PageTools;
    use crate::sessions_api::SessionTools;
    use crate::triggers_api::TriggerTools;
    use std::collections::BTreeSet;

    fn names(defs: &[Value]) -> Vec<String> {
        defs.iter().map(|d| d["name"].as_str().unwrap().to_string()).collect()
    }

    fn surfaces() -> Vec<(&'static str, Surface)> {
        vec![
            ("prime", prime_surface(false)),
            ("prime with self-deploy", prime_surface(true)),
            ("prime with grants", super::super::defs::prime_surface_with(true, true)),
            ("human", human_surface(false, false, false, false)),
            ("human backlog item", human_surface(false, true, false, false)),
            ("human investigator", human_surface(true, false, false, false)),
            ("human optimizer", human_surface(false, false, true, false)),
            ("human with grants", human_surface(false, false, false, true)),
            ("overseer", overseer_surface()),
            ("overseer with grants", crate::overseer_api::overseer_surface_with(true)),
        ]
    }

    /// The names of the match arms (`"name" =>`, `"a" | "b" =>`) of the dispatch function that
    /// starts at `start` in `src`, up to the first line `end`.
    fn arms(src: &str, start: &str, end: &str) -> BTreeSet<String> {
        let body = src.split(start).nth(1).unwrap_or_else(|| panic!("no `{start}`")).split(end).next().unwrap();
        body.lines()
            .map(str::trim)
            .filter(|l| l.starts_with('"') && l.contains("=>"))
            .flat_map(|l| l.split("=>").next().unwrap().split('|').map(|n| n.trim().trim_matches('"').to_string()).collect::<Vec<_>>())
            .collect()
    }

    fn set_names(sets: &[&dyn ToolSet]) -> BTreeSet<String> {
        sets.iter().flat_map(|s| names(&s.defs())).collect()
    }

    #[test]
    fn tool_names_are_unique_per_surface_and_owned_by_one_set() {
        for (what, surface) in surfaces() {
            let defs = names(&surface.defs());
            let unique: BTreeSet<&String> = defs.iter().collect();
            assert_eq!(unique.len(), defs.len(), "{what}: duplicate tool names in {defs:?}");
            for n in &defs {
                assert_eq!(surface.owners(n), 1, "{what}: `{n}` is claimed by {} sets", surface.owners(n));
            }
        }
    }

    #[test]
    fn prime_defs_equal_dispatch() {
        let src = include_str!("prime.rs");
        let dispatched = arms(src, "pub(crate) async fn call(&self, name: &str, a: &Value) -> ToolOut {", "other if");
        // Everything that is not routed through a registered set (knowledge, pages, triggers) has an
        // arm of its own; `fire_trigger` is a trigger tool with an arm because it is async.
        let mut defined = set_names(&[&ProjectTools, &QuestionTools, &StatusTools, &SessionTools, &EventTools, &ConsolidateTools, &DeployTools { enabled: true }]);
        defined.insert("fire_trigger".to_string());
        assert_eq!(dispatched, defined);
        // ...and the registered sets are exactly the rest of the listing.
        let listed: BTreeSet<String> = names(&prime_surface(true).defs()).into_iter().collect();
        let registered = set_names(&[&KnowledgeTools { writer: false }, &PageTools, &TriggerTools, &crate::pins_api::PinTools { overseer: false }, &crate::backlog_tools::BacklogTools { overseer: false }, &crate::insights_api::ImprovementReadTools { overseer: false }, &crate::screenshot_api::ScreenshotTools { overseer: false }, &crate::app_api::AppTools]);
        let mut expect = defined.clone();
        expect.extend(registered);
        assert_eq!(listed, expect);
    }

    #[test]
    fn overseer_defs_equal_dispatch() {
        let src = include_str!("../overseer_api.rs");
        let dispatched = arms(src, "pub(crate) async fn call(s: &AppState, name: &str, a: &Value) -> ToolOut {", "\n}\n");
        let listed: BTreeSet<String> = names(&overseer_surface().defs()).into_iter().collect();
        assert_eq!(dispatched, listed);
    }
}
