//! The shared pipeline scope through the engine: what the store can't decide alone (what a
//! name shadows, validation in the neutral view, project pins, events).
//! docs/design/pipeline-library.md, sections 2.5 and 2.6.

use super::*;
use crate::error::LibraryError;
use crate::events::ActorKind;
use crate::shared_library::{DeleteMode, Deleted, LibraryActor, PublishRequest, Published};
use forge_pipeline::library::{PipelineRef, Scope};

/// The result of a delete, plus the pipelines that still mention a removed version.
#[derive(Debug, Clone, Serialize)]
pub struct SharedDeleted {
    #[serde(flatten)]
    pub deleted: Deleted,
    /// Canonical ids of pipelines (project copies, shared versions) whose text mentions
    /// `shared/<name>@<v>` or `<name>@<v>` of a removed version.
    pub mentioned_by: Vec<String>,
}

impl Engine {
    /// Publish a new version to the shared scope (owner and `shadow` rules, validation in the
    /// neutral view). Emits `library.published` into the publisher's project.
    pub fn publish_shared(&self, req: PublishRequest) -> Result<Published, LibraryError> {
        let neutral = self.library();
        let name = req.name.trim().to_string();
        let shadows = if neutral.has(Scope::Library, &name) {
            Some("library entry")
        } else if neutral.has(Scope::Builtin, &name) {
            Some("built-in")
        } else {
            None
        };
        let project_view = match &req.actor {
            LibraryActor::Prime { project } => Some((project.clone(), self.project_library(project))),
            _ => None,
        };
        let actor = req.actor.clone();
        let published = self.inner.shared.publish(req, shadows, |spec, id| shared_diagnostics(spec, id, &neutral, project_view.as_ref().map(|(p, l)| (p.as_str(), l))))?;
        if !published.unchanged {
            self.library_event(&actor, "library.published", json!({"name": published.name, "canonical": published.canonical, "version": published.version, "publisher": actor.publisher()}));
        }
        Ok(published)
    }

    /// Delete one version (or all) of a shared name; pinned versions only with `force`
    /// (admins). Emits `library.deleted` into the deleter's project.
    pub fn delete_shared(&self, name: &str, version: Option<u32>, actor: &LibraryActor, mode: DeleteMode) -> Result<SharedDeleted, LibraryError> {
        let pinned = self.shared_pins(name);
        let deleted = self.inner.shared.delete(name, version, actor, mode, &pinned)?;
        let mentioned_by = self.mentions_of(name, &deleted.versions);
        self.library_event(actor, "library.deleted", json!({"name": name, "versions": deleted.versions, "purged": deleted.purged, "publisher": actor.publisher()}));
        Ok(SharedDeleted { deleted, mentioned_by })
    }

    /// Validate `yaml` as the project copy it would become and save it. `name` must match the
    /// YAML's `name:` when both are given. Returns the name and the (non-blocking) diagnostics;
    /// errors are messages that start with "not saved".
    pub fn save_project_pipeline(&self, project: &str, name: Option<&str>, yaml: &str) -> std::result::Result<(String, Vec<Diagnostic>), String> {
        let v = self.validate_in_project(Some(project), yaml);
        if let Some(e) = v.error {
            return Err(format!("not saved — parse error: {e}"));
        }
        let spec_name = v.spec.as_ref().and_then(|s| s.name.clone());
        let name = match (name, spec_name.as_deref()) {
            (Some(n), Some(sn)) if n != sn => return Err(format!("not saved — `name` ({n}) differs from the YAML's name ({sn})")),
            (Some(n), _) => n.to_string(),
            (None, Some(sn)) => sn.to_string(),
            (None, None) => return Err("not saved — give a `name` (or set `name:` in the YAML)".into()),
        };
        if !crate::projects::valid_name(&name) {
            return Err("not saved — pipeline names use lowercase letters, digits, `-` and `_`".into());
        }
        if v.diagnostics.iter().any(is_blocking) {
            return Err(format!(
                "not saved — fix these problems:\n{}",
                v.diagnostics.iter().map(|d| format!("- {}: {}", d.path, d.message)).collect::<Vec<_>>().join("\n")
            ));
        }
        self.inner.projects.save_pipeline(project, &name, yaml).map_err(|e| format!("{e:#}"))?;
        Ok((name, v.diagnostics))
    }

    /// `(project, version)` of every project that pins shared `name`.
    pub fn shared_pins(&self, name: &str) -> Vec<(String, u32)> {
        self.inner.projects.list().into_iter().filter_map(|p| p.library.pins.get(name).map(|v| (p.id.clone(), *v))).collect()
    }

    /// Pipelines whose text mentions one of `versions` of shared `name`.
    fn mentions_of(&self, name: &str, versions: &[u32]) -> Vec<String> {
        if versions.is_empty() {
            return vec![];
        }
        let needles: Vec<String> = versions.iter().map(|v| format!("{name}@{v}")).collect();
        let mentions = |text: &str| needles.iter().any(|n| text.contains(n.as_str()));
        let mut out: Vec<String> = Vec::new();
        for p in self.inner.projects.list() {
            for (id, text) in self.project_pipelines(&p.id).entry_texts() {
                if mentions(&text) {
                    out.push(format!("{} ({})", id, p.id));
                }
            }
        }
        for (id, text) in self.library().entry_texts().into_iter().filter(|(id, _)| id.starts_with("shared/")) {
            if mentions(&text) {
                out.push(id);
            }
        }
        out
    }

    /// Check a `library` patch's pins against the shared store: a new or changed pin must name
    /// a version that exists.
    pub(super) fn check_library_patch(&self, current: &Project, v: &Value) -> Result<(), ProjectError> {
        let next = crate::projects::apply_library_patch(&current.library, v).map_err(ProjectError::Invalid)?;
        for (name, ver) in &next.pins {
            if current.library.pins.get(name) != Some(ver) && !self.inner.shared.exists(name, *ver) {
                return Err(ProjectError::Invalid(format!("library.pins.{name}: shared `{name}` has no version {ver}")));
            }
        }
        Ok(())
    }

    fn library_event(&self, actor: &LibraryActor, ty: &str, data: Value) {
        let (project, who) = match actor {
            LibraryActor::Prime { project } => (project.as_str(), Actor::new(ActorKind::Agent, "prime")),
            // Forge-wide actions without a project have no project feed to land in.
            _ => return,
        };
        let id = data.get("canonical").or_else(|| data.get("name")).and_then(Value::as_str).map(str::to_string);
        self.inner.events.emit(ForgeEvent::new(project, EventSource::new(EventSourceKind::System, id), ty, data).with_actor(who));
    }
}

/// Validation of a text published as `id` in the neutral view (`shared > library > built-in`):
/// every diagnostic, plus `project/` references and plain references that resolve only to the
/// publisher's own project copy. All of them block.
fn shared_diagnostics(spec: &ComponentSpec, id: &str, neutral: &FileLibrary, project: Option<(&str, &FileLibrary)>) -> Vec<Diagnostic> {
    let mut diags = forge_pipeline::validate::validate_component_as(spec, neutral, Some(id));
    for (node, n) in &spec.body.nodes {
        let Some(r) = n.pipeline.as_ref().or(n.component.as_ref()) else { continue };
        let path = format!("nodes/{node}");
        if PipelineRef::parse(r).is_ok_and(|p| p.scope == Some(Scope::Project)) {
            diags.push(Diagnostic { path, message: format!("`{r}`: `project/` references mean nothing in the shared scope") });
            continue;
        }
        if let Some((p, lib)) = project {
            if neutral.get(r).is_none() && lib.get(r).is_some() {
                diags.push(Diagnostic { path, message: format!("references `{r}`, which exists only in project `{p}`: publish `{r}` first or embed it") });
            }
        }
    }
    diags
}

#[cfg(test)]
mod tests;
