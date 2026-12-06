//! Resolving `component: <ref>` and `pipeline: <ref>` references.
//!
//! A reference is a plain name (`dev-loop`) or names a scope and, for the shared
//! scope, a version: `[scope "/"] name ["@" version]`, e.g. `shared/dev-loop@2`,
//! `builtin/dev-loop`, `project/dev-loop`. `name@3` implies the shared scope.
//! A plain name is looked up project > shared > library > built-in.

use crate::spec::ComponentSpec;
use std::collections::HashMap;

/// Where a library entry came from, as named in diagnostics.
pub const ORIGIN_PROJECT: &str = "project copy";
pub const ORIGIN_SHARED: &str = "shared";
pub const ORIGIN_LIBRARY: &str = "library";
pub const ORIGIN_BUILTIN: &str = "built-in";

/// A scope a pipeline or component can come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    /// The project's own copies.
    Project,
    /// The Forge-wide shared scope (versioned).
    Shared,
    /// The read-only directories configured with `--pipelines` / `--components`.
    Library,
    /// Shipped in the binary.
    Builtin,
}

impl Scope {
    pub const ALL: [Scope; 4] = [Scope::Project, Scope::Shared, Scope::Library, Scope::Builtin];

    /// The word used in references and canonical ids (`project`, `shared`, `library`, `builtin`).
    pub fn as_str(self) -> &'static str {
        match self {
            Scope::Project => "project",
            Scope::Shared => "shared",
            Scope::Library => "library",
            Scope::Builtin => "builtin",
        }
    }

    pub fn parse(s: &str) -> Option<Scope> {
        Scope::ALL.into_iter().find(|sc| sc.as_str() == s)
    }

    /// The origin label used in diagnostics.
    pub fn origin(self) -> &'static str {
        match self {
            Scope::Project => ORIGIN_PROJECT,
            Scope::Shared => ORIGIN_SHARED,
            Scope::Library => ORIGIN_LIBRARY,
            Scope::Builtin => ORIGIN_BUILTIN,
        }
    }
}

impl std::fmt::Display for Scope {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A parsed `pipeline:` / `component:` reference.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PipelineRef {
    /// `None`: a plain name, looked up in every scope in order.
    pub scope: Option<Scope>,
    pub name: String,
    /// An exact shared version (`@N`); implies [`Scope::Shared`].
    pub version: Option<u32>,
}

impl PipelineRef {
    /// Parse `[scope "/"] name ["@" version]`. Names never contain `/`, `@` or whitespace.
    pub fn parse(s: &str) -> Result<PipelineRef, String> {
        let (scope, rest) = match s.split_once('/') {
            Some((sc, rest)) => {
                let scope = Scope::parse(sc).ok_or_else(|| format!("unknown scope `{sc}` in `{s}` (scopes: project, shared, library, builtin)"))?;
                (Some(scope), rest)
            }
            None => (None, s),
        };
        let (name, version) = match rest.split_once('@') {
            Some((name, v)) => {
                let ok = !v.is_empty() && !v.starts_with('0') && v.chars().all(|c| c.is_ascii_digit());
                let n: u32 = if ok { v.parse().map_err(|_| format!("bad version `{v}` in `{s}`"))? } else { return Err(format!("bad version `{v}` in `{s}` (a version is a number from 1)")) };
                (name, Some(n))
            }
            None => (rest, None),
        };
        if name.is_empty() || name.contains(['/', '@']) || name.chars().any(char::is_whitespace) {
            return Err(format!("bad pipeline reference `{s}` (expected `[scope/]name[@version]`)"));
        }
        let scope = match (scope, version) {
            (None, Some(_)) => Some(Scope::Shared),
            (Some(sc), Some(_)) if sc != Scope::Shared => return Err(format!("`{s}`: only shared pipelines have versions (`shared/{name}@N`)")),
            (sc, _) => sc,
        };
        Ok(PipelineRef { scope, name: name.to_string(), version })
    }

    /// The canonical id of an entry: `project/x`, `shared/x@3`, `library/x`, `builtin/x`.
    pub fn canonical_id(scope: Scope, name: &str, version: Option<u32>) -> String {
        match version {
            Some(v) => format!("{scope}/{name}@{v}"),
            None => format!("{scope}/{name}"),
        }
    }
}

/// The `name` part of a reference (`shared/dev-loop@2` -> `dev-loop`), or the input
/// unchanged when it doesn't parse. Checks keyed on a pipeline's name compare this,
/// so a scoped reference can't bypass them.
pub fn base_name(r: &str) -> &str {
    if PipelineRef::parse(r).is_err() {
        return r;
    }
    let rest = r.split_once('/').map_or(r, |(_, rest)| rest);
    rest.split_once('@').map_or(rest, |(name, _)| name)
}

/// Resolves `component: <ref>` and `pipeline: <ref>` references.
pub trait ComponentLibrary: Send + Sync {
    fn get(&self, name: &str) -> Option<ComponentSpec>;
    /// Which copy `get(name)` returns: [`ORIGIN_PROJECT`], [`ORIGIN_SHARED`],
    /// [`ORIGIN_LIBRARY`] or [`ORIGIN_BUILTIN`]; `None` when unknown. Diagnostics
    /// about a referenced pipeline name it, so the user knows which copy to fix.
    fn origin(&self, _name: &str) -> Option<&'static str> {
        None
    }
    /// The canonical id of the entry `get(name)` returns (`project/x`, `shared/x@3`,
    /// `library/x`, `builtin/x`). Cycle checks compare these, so two spellings of
    /// the same entry are one pipeline. The default is the reference itself.
    fn canonical(&self, name: &str) -> Option<String> {
        Some(name.to_string())
    }
}

/// A library with no components.
pub struct EmptyLibrary;
impl ComponentLibrary for EmptyLibrary {
    fn get(&self, _: &str) -> Option<ComponentSpec> {
        None
    }
}

impl ComponentLibrary for HashMap<String, ComponentSpec> {
    fn get(&self, name: &str) -> Option<ComponentSpec> {
        HashMap::get(self, name).cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_refs() {
        let p = |s: &str| PipelineRef::parse(s);
        assert_eq!(p("dev-loop"), Ok(PipelineRef { scope: None, name: "dev-loop".into(), version: None }));
        assert_eq!(p("shared/dev-loop@2"), Ok(PipelineRef { scope: Some(Scope::Shared), name: "dev-loop".into(), version: Some(2) }));
        assert_eq!(p("dev-loop@12"), Ok(PipelineRef { scope: Some(Scope::Shared), name: "dev-loop".into(), version: Some(12) }));
        assert_eq!(p("builtin/x").unwrap().scope, Some(Scope::Builtin));
        assert_eq!(p("project/x").unwrap().scope, Some(Scope::Project));
        assert_eq!(p("library/x").unwrap().scope, Some(Scope::Library));
        assert!(p("bogus/x").unwrap_err().contains("unknown scope `bogus`"));
        assert!(p("builtin/x@2").unwrap_err().contains("only shared"));
        for bad in ["x@0", "x@", "x@01", "x@a", "", "shared/", "a/b/c", "x@1@2", "a b"] {
            assert!(p(bad).is_err(), "{bad}");
        }
        assert_eq!(PipelineRef::canonical_id(Scope::Shared, "x", Some(3)), "shared/x@3");
        assert_eq!(PipelineRef::canonical_id(Scope::Builtin, "x", None), "builtin/x");
    }

    #[test]
    fn base_names() {
        assert_eq!(base_name("dev-loop"), "dev-loop");
        assert_eq!(base_name("shared/dev-loop@2"), "dev-loop");
        assert_eq!(base_name("builtin/self-improve"), "self-improve");
        assert_eq!(base_name("self-improve@1"), "self-improve");
        assert_eq!(base_name("bogus/x"), "bogus/x");
    }
}
