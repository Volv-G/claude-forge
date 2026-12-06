//! Human review policies (docs/design/human-review.md section 7): stored on projects,
//! backlogs and runs, so they live with the leaf types.

use serde::{Deserialize, Serialize};

/// When a human review step asks a person.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewPolicy {
    /// Every review step asks; there is no "going forward" option.
    Always,
    /// Asks, and offers "Approve — no more reviews for <scope>", which sets the scope to `never`.
    UntilWaived,
    /// The step is skipped.
    Never,
}

impl ReviewPolicy {
    pub fn as_str(&self) -> &'static str {
        match self {
            ReviewPolicy::Always => "always",
            ReviewPolicy::UntilWaived => "until_waived",
            ReviewPolicy::Never => "never",
        }
    }

    /// A policy value as users and pipelines write it: `""` and `inherit` (any case) mean
    /// "not set here" (`Ok(None)`).
    pub fn parse(s: &str) -> Result<Option<ReviewPolicy>, String> {
        match s.trim().to_ascii_lowercase().replace('-', "_").as_str() {
            "" | "inherit" | "null" => Ok(None),
            "always" => Ok(Some(ReviewPolicy::Always)),
            "until_waived" => Ok(Some(ReviewPolicy::UntilWaived)),
            "never" => Ok(Some(ReviewPolicy::Never)),
            other => Err(format!("unknown human review policy `{other}` (always, until_waived, never; empty = inherit)")),
        }
    }

    /// How people read it: "always", "until waived", "never".
    pub fn label(&self) -> &'static str {
        match self {
            ReviewPolicy::Always => "always",
            ReviewPolicy::UntilWaived => "until waived",
            ReviewPolicy::Never => "never",
        }
    }
}

/// Where a resolved policy came from (the most specific level that is set wins).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "id", rename_all = "snake_case")]
pub enum PolicySource {
    /// The run family's override (`Run.review_policy` of the root run).
    Run,
    /// The review step's `policy` input (a run argument, passed down by parents).
    Input,
    /// The backlog's setting (its id).
    Backlog(String),
    Project,
    /// Nothing is set: `never`.
    Default,
}

impl PolicySource {
    /// "this run", "backlog `main`", "project", "default".
    pub fn label(&self) -> String {
        match self {
            PolicySource::Run => "this run".into(),
            PolicySource::Input => "the run's input".into(),
            PolicySource::Backlog(b) => format!("backlog `{b}`"),
            PolicySource::Project => "the project".into(),
            PolicySource::Default => "the default".into(),
        }
    }
}

/// A policy with its source, as resolved when a review step activates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedPolicy {
    pub policy: ReviewPolicy,
    pub source: PolicySource,
}

impl ResolvedPolicy {
    pub fn default_never() -> Self {
        ResolvedPolicy { policy: ReviewPolicy::Never, source: PolicySource::Default }
    }
    /// "until waived · backlog `main`".
    pub fn label(&self) -> String {
        format!("{} · {}", self.policy.label(), self.source.label())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_wire_forms() {
        assert_eq!(ReviewPolicy::parse(" Until-Waived ").unwrap(), Some(ReviewPolicy::UntilWaived));
        assert_eq!(ReviewPolicy::parse("").unwrap(), None);
        assert_eq!(ReviewPolicy::parse("inherit").unwrap(), None);
        assert!(ReviewPolicy::parse("sometimes").is_err());
        assert_eq!(serde_json::to_value(ReviewPolicy::UntilWaived).unwrap(), "until_waived");
        let r = ResolvedPolicy { policy: ReviewPolicy::Always, source: PolicySource::Backlog("main".into()) };
        assert_eq!(serde_json::to_value(&r).unwrap(), serde_json::json!({"policy": "always", "source": {"kind": "backlog", "id": "main"}}));
        assert_eq!(serde_json::to_value(PolicySource::Project).unwrap(), serde_json::json!({"kind": "project"}));
        assert_eq!(r.label(), "always · backlog `main`");
    }
}
