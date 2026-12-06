//! The Forge-wide **shared** pipeline scope (docs/design/pipeline-library.md, section 2).
//!
//! Layout under `<data-dir>/shared/pipelines/<name>/`: `meta.json` (kind, owner, versions)
//! and `v<N>.yaml`, the text of version N, which never changes. Every publish makes a new
//! version; a version number is never reused after a delete, so a canonical id
//! (`shared/<name>@<N>`) always means the same text. Each name has an owner (the project that
//! first published it, or `forge`), which limits who may publish to it or delete from it.
//!
//! A store in the layering sense: it doesn't import the engine. The engine passes in what
//! needs the rest of Forge (the project pins, what a name shadows, neutral-view validation).

use crate::util::fsx::write_atomic;
use chrono::{DateTime, Utc};
use forge_pipeline::validate::Diagnostic;
use forge_pipeline::{parse_component, ComponentSpec};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// The largest text that can be published.
pub const MAX_SHARED_TEXT: usize = 256 * 1024;

/// Names the engine depends on by exact contract: never published to shared.
pub const RESERVED_NAMES: &[&str] = &[crate::knowledge::INVESTIGATE_PIPELINE_NAME, crate::knowledge::CONSOLIDATE_PIPELINE_NAME, crate::insights::scope::SELF_IMPROVE_PIPELINE];

pub use crate::error::LibraryError;

/// What a shared name holds: a pipeline (a graph) or a component (one node).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum EntryKind {
    #[default]
    Pipeline,
    Component,
}

impl EntryKind {
    pub fn of(spec: &ComponentSpec) -> EntryKind {
        if !spec.body.nodes.is_empty() {
            EntryKind::Pipeline
        } else {
            EntryKind::Component
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            EntryKind::Pipeline => "pipeline",
            EntryKind::Component => "component",
        }
    }
}

/// Who owns a shared name: `{"project": "<id>"}` or `"forge"` (admins and the overseer).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Owner {
    Project { project: String },
    Forge(ForgeOwner),
}

/// The literal `"forge"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ForgeOwner {
    Forge,
}

impl Owner {
    pub fn forge() -> Owner {
        Owner::Forge(ForgeOwner::Forge)
    }
    pub fn project(id: &str) -> Owner {
        Owner::Project { project: id.to_string() }
    }
    pub fn describe(&self) -> String {
        match self {
            Owner::Project { project } => format!("project `{project}`"),
            Owner::Forge(_) => "forge".into(),
        }
    }
    /// Parse `"forge"` or a project id.
    pub fn parse(s: &str) -> Owner {
        if s == "forge" {
            Owner::forge()
        } else {
            Owner::project(s)
        }
    }
}

/// Who publishes or deletes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LibraryActor {
    /// A project's Prime: limited by the owner rules.
    Prime { project: String },
    Overseer,
    /// A human admin (UI/REST).
    Admin { user: String },
}

impl LibraryActor {
    fn privileged(&self) -> bool {
        !matches!(self, LibraryActor::Prime { .. })
    }
    pub fn publisher(&self) -> Publisher {
        match self {
            LibraryActor::Prime { project } => Publisher { kind: "prime".into(), name: "prime".into(), project: Some(project.clone()) },
            LibraryActor::Overseer => Publisher { kind: "overseer".into(), name: "overseer".into(), project: None },
            LibraryActor::Admin { user } => Publisher { kind: "user".into(), name: user.clone(), project: None },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Publisher {
    /// `prime`, `overseer` or `user`.
    pub kind: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VersionInfo {
    pub version: u32,
    pub published_at: DateTime<Utc>,
    pub published_by: Publisher,
    #[serde(default)]
    pub notes: String,
    pub sha256: String,
}

/// `meta.json` of a shared name.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SharedMeta {
    pub name: String,
    #[serde(default)]
    pub kind: EntryKind,
    pub owner: Owner,
    /// The highest version that still exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest: Option<u32>,
    /// The highest version ever published (never reused).
    #[serde(default)]
    pub last_version: u32,
    #[serde(default)]
    pub versions: Vec<VersionInfo>,
}

impl SharedMeta {
    pub fn has_version(&self, v: u32) -> bool {
        self.versions.iter().any(|i| i.version == v)
    }
    fn recompute_latest(&mut self) {
        self.latest = self.versions.iter().map(|v| v.version).max();
    }
}

/// The directory of a name.
pub fn name_dir(root: &Path, name: &str) -> PathBuf {
    root.join(name)
}

/// The file of one version.
pub fn version_path(root: &Path, name: &str, v: u32) -> PathBuf {
    name_dir(root, name).join(format!("v{v}.yaml"))
}

/// The meta of a name, if it exists and reads.
pub fn read_meta(root: &Path, name: &str) -> Option<SharedMeta> {
    // The name becomes a path: never `..`, separators or anything else outside the name grammar.
    if !crate::projects::valid_name(name) {
        return None;
    }
    let text = std::fs::read_to_string(name_dir(root, name).join("meta.json")).ok()?;
    serde_json::from_str(&text).ok()
}

/// Every name with a meta file, sorted.
pub fn list_metas(root: &Path) -> Vec<SharedMeta> {
    let mut out: Vec<SharedMeta> = std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter_map(|e| read_meta(root, &e.file_name().to_string_lossy()))
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

fn sha256_hex(text: &str) -> String {
    Sha256::digest(text.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

/// What to publish.
#[derive(Debug, Clone)]
pub struct PublishRequest {
    /// `None`: from the text (a graph is a pipeline, anything else a component).
    pub kind: Option<EntryKind>,
    pub name: String,
    pub text: String,
    pub notes: String,
    pub actor: LibraryActor,
    /// Allow the name to hide a built-in or library entry (admins and the overseer only).
    pub shadow: bool,
    /// Change (or set) the owner (admins and the overseer only).
    pub owner: Option<Owner>,
}

/// The result of a publish.
#[derive(Debug, Clone, Serialize)]
pub struct Published {
    pub name: String,
    pub canonical: String,
    pub version: u32,
    /// The text equals the latest version: nothing was written.
    pub unchanged: bool,
    pub warnings: Vec<Diagnostic>,
    pub owner: Owner,
}

/// How a delete may go beyond the defaults.
#[derive(Debug, Clone, Copy, Default)]
pub struct DeleteMode {
    /// Delete versions that projects pin (admins only).
    pub force: bool,
    /// Remove the name and its owner completely (admins only).
    pub purge: bool,
}

/// The result of a delete.
#[derive(Debug, Clone, Serialize)]
pub struct Deleted {
    pub name: String,
    /// The versions removed.
    pub versions: Vec<u32>,
    /// The name (meta and owner) is gone.
    pub purged: bool,
}

/// The shared scope on disk.
pub struct SharedLibrary {
    root: PathBuf,
    write: Mutex<()>,
}

impl SharedLibrary {
    /// The store under `<data-dir>/shared/pipelines`.
    pub fn new(data_dir: &Path) -> SharedLibrary {
        SharedLibrary { root: Self::root_of(data_dir), write: Mutex::new(()) }
    }

    pub fn root_of(data_dir: &Path) -> PathBuf {
        data_dir.join("shared").join("pipelines")
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn list(&self) -> Vec<SharedMeta> {
        list_metas(&self.root)
    }

    pub fn meta(&self, name: &str) -> Option<SharedMeta> {
        crate::projects::valid_name(name).then(|| read_meta(&self.root, name)).flatten()
    }

    /// The text of version `v`.
    pub fn text(&self, name: &str, v: u32) -> Option<String> {
        let meta = self.meta(name)?;
        meta.has_version(v).then(|| std::fs::read_to_string(version_path(&self.root, name, v)).ok()).flatten()
    }

    /// Does version `v` of `name` exist?
    pub fn exists(&self, name: &str, v: u32) -> bool {
        self.meta(name).is_some_and(|m| m.has_version(v))
    }

    /// Publish a new version.
    ///
    /// - `shadows`: what the name hides when it isn't shadowed explicitly (`"built-in"`,
    ///   `"library"`); the engine looks it up.
    /// - `validate(spec, canonical id of the new version)`: the neutral-view validation; any
    ///   diagnostic it returns blocks, unless `is_warning` says it is only a warning.
    pub fn publish(
        &self,
        req: PublishRequest,
        shadows: Option<&str>,
        validate: impl FnOnce(&ComponentSpec, &str) -> Vec<Diagnostic>,
    ) -> Result<Published, LibraryError> {
        let invalid = LibraryError::Invalid;
        let name = req.name.trim().to_string();
        if !crate::projects::valid_name(&name) {
            return Err(invalid(format!("invalid name `{name}`: lowercase letters, digits, `-` or `_` (max 64)")));
        }
        if RESERVED_NAMES.contains(&name.as_str()) {
            return Err(invalid(format!("`{name}` is reserved: the engine depends on its exact contract, so it can't be published to shared")));
        }
        if req.text.len() > MAX_SHARED_TEXT {
            return Err(invalid(format!("the text is too large ({} bytes, max {MAX_SHARED_TEXT})", req.text.len())));
        }
        let spec = parse_component(&req.text).map_err(|e| invalid(format!("the text doesn't parse: {e}")))?;
        if let Some(n) = spec.name.as_deref().filter(|n| *n != name) {
            return Err(invalid(format!("the YAML `name: {n}` differs from `{name}`")));
        }
        let kind = EntryKind::of(&spec);
        if let Some(k) = req.kind.filter(|k| *k != kind) {
            return Err(invalid(format!("`{name}` is a {}, not a {}", kind.as_str(), k.as_str())));
        }
        if req.owner.is_some() && !req.actor.privileged() {
            return Err(LibraryError::Conflict("only admins and the overseer can set the owner of a shared name".into()));
        }
        if req.shadow && !req.actor.privileged() {
            return Err(LibraryError::Conflict("only admins and the overseer can publish with `shadow` (hiding a built-in or library entry)".into()));
        }
        if let (Some(what), false) = (shadows, req.shadow) {
            return Err(LibraryError::Conflict(format!(
                "`{name}` would hide the {what} `{name}` in every project; publish it under another name{}",
                if req.actor.privileged() { ", or pass `shadow: true`" } else { " (only admins and the overseer may shadow)" }
            )));
        }

        let _g = self.write.lock().unwrap_or_else(|e| e.into_inner());
        let existing = read_meta(&self.root, &name);
        if let Some(m) = &existing {
            if m.kind != kind {
                return Err(LibraryError::Conflict(format!("`{name}` holds a {} in shared, not a {}", m.kind.as_str(), kind.as_str())));
            }
            if let LibraryActor::Prime { project } = &req.actor {
                if m.owner != Owner::project(project) {
                    return Err(LibraryError::Conflict(format!(
                        "`{name}` is owned by {}; ask the overseer or an admin to publish it, or publish under another name",
                        m.owner.describe()
                    )));
                }
            }
        }
        let owner = match (&req.owner, &existing, &req.actor) {
            (Some(o), ..) => o.clone(),
            (None, Some(m), _) => m.owner.clone(),
            (None, None, LibraryActor::Prime { project }) => Owner::project(project),
            (None, None, _) => Owner::forge(),
        };
        let sha = sha256_hex(&req.text);
        if let Some(m) = &existing {
            if let Some(latest) = m.versions.iter().filter(|v| Some(v.version) == m.latest).find(|v| v.sha256 == sha) {
                let mut meta = m.clone();
                if meta.owner != owner {
                    meta.owner = owner.clone();
                    self.write_meta(&meta)?;
                }
                return Ok(Published {
                    name: name.clone(),
                    canonical: format!("shared/{name}@{}", latest.version),
                    version: latest.version,
                    unchanged: true,
                    warnings: vec![],
                    owner,
                });
            }
        }
        let next = existing.as_ref().map(|m| m.last_version.max(m.latest.unwrap_or(0))).unwrap_or(0) + 1;
        let canonical = format!("shared/{name}@{next}");
        let diags = validate(&spec, &canonical);
        let (warnings, errors): (Vec<Diagnostic>, Vec<Diagnostic>) = diags.into_iter().partition(|d| d.message.starts_with(WARNING_PREFIX));
        if !errors.is_empty() {
            let lines: Vec<String> = errors.iter().map(|d| format!("{}: {}", d.path, d.message)).collect();
            return Err(invalid(format!("`{name}` is invalid in the shared scope:\n{}", lines.join("\n"))));
        }
        let mut warnings = warnings;
        if spec.description.as_deref().is_none_or(|d| d.trim().is_empty()) {
            warnings.push(Diagnostic { path: "/".into(), message: format!("{WARNING_PREFIX}no `description`: other projects see only the name") });
        }
        std::fs::create_dir_all(name_dir(&self.root, &name)).map_err(|e| LibraryError::Internal(e.to_string()))?;
        write_atomic(&version_path(&self.root, &name, next), req.text.as_bytes()).map_err(|e| LibraryError::Internal(e.to_string()))?;
        let mut meta = existing.unwrap_or(SharedMeta { name: name.clone(), kind, owner: owner.clone(), latest: None, last_version: 0, versions: vec![] });
        meta.owner = owner.clone();
        meta.last_version = next;
        meta.versions.push(VersionInfo { version: next, published_at: Utc::now(), published_by: req.actor.publisher(), notes: req.notes.trim().to_string(), sha256: sha });
        meta.recompute_latest();
        self.write_meta(&meta)?;
        Ok(Published { name, canonical, version: next, unchanged: false, warnings, owner })
    }

    /// Delete one version (`Some(v)`) or every version (`None`) of `name`. `pinned` lists the
    /// `(project, version)` pins on this name. Without `purge` the meta (and its owner) stays,
    /// so the name can't be taken over by deleting it.
    pub fn delete(&self, name: &str, version: Option<u32>, actor: &LibraryActor, mode: DeleteMode, pinned: &[(String, u32)]) -> Result<Deleted, LibraryError> {
        if (mode.force || mode.purge) && !matches!(actor, LibraryActor::Admin { .. }) {
            return Err(LibraryError::Conflict("only admins can delete pinned versions (`force`) or remove a name (`purge`)".into()));
        }
        let _g = self.write.lock().unwrap_or_else(|e| e.into_inner());
        let mut meta = self.meta(name).ok_or_else(|| LibraryError::NotFound(format!("shared `{name}` not found")))?;
        if let LibraryActor::Prime { project } = actor {
            if meta.owner != Owner::project(project) {
                return Err(LibraryError::Conflict(format!("`{name}` is owned by {}; only its owner, the overseer or an admin can delete it", meta.owner.describe())));
            }
        }
        let targets: Vec<u32> = match version {
            Some(v) if meta.has_version(v) => vec![v],
            Some(v) => return Err(LibraryError::NotFound(format!("shared `{name}` has no version {v}"))),
            None => meta.versions.iter().map(|v| v.version).collect(),
        };
        let blocking: Vec<String> = pinned.iter().filter(|(_, v)| targets.contains(v)).map(|(p, v)| format!("`{p}` (v{v})")).collect();
        if !blocking.is_empty() && !mode.force {
            return Err(LibraryError::Conflict(format!("pinned by {}; unpin first{}", blocking.join(", "), if matches!(actor, LibraryActor::Admin { .. }) { " or use `force`" } else { "" })));
        }
        for v in &targets {
            let _ = std::fs::remove_file(version_path(&self.root, name, *v));
        }
        meta.versions.retain(|v| !targets.contains(&v.version));
        meta.recompute_latest();
        if mode.purge {
            std::fs::remove_dir_all(name_dir(&self.root, name)).map_err(|e| LibraryError::Internal(e.to_string()))?;
        } else {
            self.write_meta(&meta)?;
        }
        Ok(Deleted { name: name.to_string(), versions: targets, purged: mode.purge })
    }

    fn write_meta(&self, meta: &SharedMeta) -> Result<(), LibraryError> {
        let dir = name_dir(&self.root, &meta.name);
        std::fs::create_dir_all(&dir).map_err(|e| LibraryError::Internal(e.to_string()))?;
        let data = serde_json::to_vec_pretty(meta).map_err(|e| LibraryError::Internal(e.to_string()))?;
        write_atomic(&dir.join("meta.json"), &data).map_err(|e| LibraryError::Internal(e.to_string()))
    }
}

/// Diagnostics a `validate` callback returns with this prefix are warnings, not errors.
pub const WARNING_PREFIX: &str = "warning: ";

#[cfg(test)]
mod tests;
