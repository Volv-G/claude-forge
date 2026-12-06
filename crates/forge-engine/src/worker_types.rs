//! Built-in worker types: templates (role text, model, permissions, tools, kind) a project's
//! workers can be linked to with `type`. See docs/design/builtin-workers.md.
//!
//! A typed worker is *linked*, not copied: the template is read from the binary on every
//! turn, and the worker's own fields are project-level overrides on top of it ([resolve]).

use crate::types::knowledge::{KIND_INVESTIGATOR, KIND_OPTIMIZER};

mod resolve;
pub use resolve::{model_of, project_json, resolve, summary_line, types_json, worker_json, ResolvedWorker};

pub struct WorkerType {
    /// `coder`; also the default worker name.
    pub id: &'static str,
    pub display_name: &'static str,
    /// One line, for the picker, Prime's prompt and `list_workers`.
    pub summary: &'static str,
    pub role: &'static str,
    pub model: Option<&'static str>,
    /// Shipped effort (`None` for every built-in type: Claude Code's default).
    pub effort: Option<&'static str>,
    pub permission_mode: Option<&'static str>,
    pub allowed_tools: &'static [&'static str],
    pub disallowed_tools: &'static [&'static str],
    pub kind: Option<&'static str>,
}

const READ_ONLY_TOOLS: &[&str] = &["Read", "Glob", "Grep", "Bash"];
const NO_WRITE: &[&str] = &["Edit", "Write", "NotebookEdit"];

pub static WORKER_TYPES: &[WorkerType] = &[
    WorkerType {
        id: "coder",
        display_name: "Coder",
        summary: "implements tasks and addresses review/test feedback",
        role: include_str!("worker_types/coder.md"),
        model: Some("sonnet"),
        effort: None,
        permission_mode: Some("acceptEdits"),
        allowed_tools: &["Read", "Edit", "Write", "Glob", "Grep", "Bash"],
        disallowed_tools: &[],
        kind: None,
    },
    WorkerType {
        id: "reviewer",
        display_name: "Reviewer",
        summary: "reviews uncommitted changes against the task, read-only",
        role: include_str!("worker_types/reviewer.md"),
        model: Some("sonnet"),
        effort: None,
        permission_mode: None,
        allowed_tools: READ_ONLY_TOOLS,
        disallowed_tools: NO_WRITE,
        kind: None,
    },
    WorkerType {
        id: "investigator",
        display_name: "Investigator",
        summary: "finds things out and records them in the knowledge base (the only kind that writes it)",
        role: include_str!("worker_types/investigator.md"),
        model: Some("sonnet"),
        effort: None,
        permission_mode: None,
        allowed_tools: &["Read", "Glob", "Grep", "Bash", "WebSearch", "WebFetch"],
        disallowed_tools: NO_WRITE,
        kind: Some(KIND_INVESTIGATOR),
    },
    WorkerType {
        id: "designer",
        display_name: "Designer",
        summary: "writes design documents (and interactive pages when asked)",
        role: include_str!("worker_types/designer.md"),
        model: Some("opus"),
        effort: None,
        permission_mode: Some("acceptEdits"),
        allowed_tools: &[
            "Read",
            "Glob",
            "Grep",
            "Bash",
            "Write",
            "Edit",
            "WebSearch",
            "WebFetch",
            "mcp__forge-human__create_page",
            "mcp__forge-human__update_page_source",
            "mcp__forge-human__patch_page_state",
            "mcp__forge-human__get_page",
            "mcp__forge-human__list_pages",
        ],
        disallowed_tools: &[],
        kind: None,
    },
    WorkerType {
        id: "design-reviewer",
        display_name: "Design reviewer",
        summary: "reviews designs against the request and the code, read-only",
        role: include_str!("worker_types/design-reviewer.md"),
        model: Some("opus"),
        effort: None,
        permission_mode: None,
        allowed_tools: READ_ONLY_TOOLS,
        disallowed_tools: NO_WRITE,
        kind: None,
    },
    WorkerType {
        id: "auditor",
        display_name: "Auditor",
        summary: "audits one area in depth and reports findings, read-only (one worker per area)",
        role: include_str!("worker_types/auditor.md"),
        model: Some("opus"),
        effort: None,
        permission_mode: None,
        allowed_tools: READ_ONLY_TOOLS,
        disallowed_tools: NO_WRITE,
        kind: None,
    },
    WorkerType {
        id: "optimizer",
        display_name: "Optimizer",
        summary: "analyses usage and proposes cost and time savings for the user to approve, read-only (used by the self-improve pipeline)",
        role: include_str!("worker_types/optimizer.md"),
        model: Some("opus"),
        effort: None,
        permission_mode: None,
        allowed_tools: &["Read", "Glob", "Grep"],
        disallowed_tools: &["Bash", "Edit", "Write", "NotebookEdit"],
        kind: Some(KIND_OPTIMIZER),
    },
];

pub fn worker_type(id: &str) -> Option<&'static WorkerType> {
    WORKER_TYPES.iter().find(|t| t.id == id)
}

/// `coder, reviewer, …` for error messages.
pub fn type_ids() -> String {
    WORKER_TYPES.iter().map(|t| t.id).collect::<Vec<_>>().join(", ")
}

/// Error for a type id Forge doesn't know.
pub fn unknown_type_error(id: &str) -> String {
    format!("unknown type \"{id}\" (built-in types: {})", type_ids())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_is_consistent() {
        let mut ids: Vec<_> = WORKER_TYPES.iter().map(|t| t.id).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), 7);
        for t in WORKER_TYPES {
            assert!(!t.role.trim().is_empty() && !t.summary.is_empty(), "{}", t.id);
            assert!(!t.role.contains("forge-") && !t.role.contains("7300"), "{} must be project-agnostic", t.id);
        }
        assert_eq!(worker_type("investigator").unwrap().kind, Some(KIND_INVESTIGATOR));
        assert_eq!(worker_type("optimizer").unwrap().kind, Some(KIND_OPTIMIZER));
        assert!(worker_type("optimizer").unwrap().disallowed_tools.contains(&"Bash"));
        assert!(worker_type("nope").is_none());
        let coder = worker_type("coder").unwrap().role;
        assert!(coder.contains("image name") && coder.contains("HARD RULES"));
        // Coders follow the repository's agent instructions and update docs as part of done.
        assert!(coder.contains("AGENTS.md") && coder.contains("CLAUDE.md") && coder.contains("docs are part of done"));
        assert!(worker_type("reviewer").unwrap().role.contains("AGENTS.md"));
    }
}
