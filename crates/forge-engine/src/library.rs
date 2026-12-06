//! Pipelines and reusable components by scope: a project's own copies, the Forge-wide
//! **shared** scope (versioned, see [`crate::shared_library`]), the read-only **library**
//! directories (`--pipelines` / `--components`) and the **built-in** pipelines.
//!
//! A plain name resolves project > shared (the project's pin, else the latest version) >
//! library > built-in; a reference can name a scope or a shared version
//! (`shared/dev-loop@2`, `builtin/dev-loop`, `project/dev-loop`; see
//! [`forge_pipeline::library::PipelineRef`]). docs/design/pipeline-library.md, section 2.

use crate::shared_library::{self, EntryKind, Owner, SharedMeta};
use forge_pipeline::library::{PipelineRef, Scope};
use forge_pipeline::validate::{validate_component_as, ComponentLibrary, Diagnostic};
use forge_pipeline::view::{graph_view, GraphView};
use forge_pipeline::{parse_component, ComponentSpec, InputSpec};
use indexmap::IndexMap;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// The shared scope as one project sees it: the store's directory and the project's pins
/// (name -> version). No pins: every name follows its latest version.
#[derive(Debug, Clone, Default)]
pub struct SharedView {
    pub root: PathBuf,
    pub pins: IndexMap<String, u32>,
}

/// One pipeline or component of some scope.
#[derive(Debug, Clone)]
struct Entry {
    name: String,
    scope: Scope,
    /// The shared version.
    version: Option<u32>,
    kind: EntryKind,
    path: PathBuf,
    text: String,
    spec: Result<ComponentSpec, String>,
}

impl Entry {
    fn canonical(&self) -> String {
        PipelineRef::canonical_id(self.scope, &self.name, self.version)
    }
}

/// A shared name as this view resolves it.
#[derive(Debug, Clone)]
struct SharedSlot {
    meta: SharedMeta,
    pinned: Option<u32>,
    /// What a plain name or `shared/<name>` resolves to: `Ok(None)` when no version is left
    /// (plain names fall through), `Err` when the pinned version is gone (resolution fails).
    current: Result<Option<Entry>, String>,
}

/// The pipelines and components of some directories, the shared scope and the built-in
/// pipelines. Each file is read and parsed once per value (lazily); build a new value to see
/// changed files.
#[derive(Debug, Clone)]
pub struct FileLibrary {
    pub pipeline_dirs: Vec<PathBuf>,
    pub component_dirs: Vec<PathBuf>,
    /// Built-in pipelines, `(name, yaml)`.
    pub builtin: &'static [(&'static str, &'static str)],
    /// How many of the leading `pipeline_dirs` are a project's own (scope `project`; the rest
    /// are the `library` scope).
    pub project_dirs: usize,
    /// The shared scope, if this view has one.
    pub shared: Option<SharedView>,
    pipelines: OnceLock<Vec<Entry>>,
    components: OnceLock<Vec<Entry>>,
    shared_slots: OnceLock<Vec<SharedSlot>>,
}

/// The path recorded for built-in pipelines.
const BUILTIN_PATH: &str = "(built in)";

/// A listed pipeline or component.
#[derive(Debug, Clone, Serialize)]
pub struct PipelineEntry {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub file: String,
    pub inputs: Vec<InputSpec>,
    pub diagnostics: Vec<Diagnostic>,
    /// `project`, `shared`, `library` or `builtin`.
    pub scope: Scope,
    /// `pipeline` or `component`.
    pub kind: EntryKind,
    /// `project/x`, `shared/x@3`, `library/x`, `builtin/x`.
    pub canonical: String,
    /// The shared version this entry is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<u32>,
    /// Shared: the latest version.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latest: Option<u32>,
    /// Shared: the version this project pins.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pinned: Option<u32>,
    /// Shared: who may publish to the name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner: Option<Owner>,
    /// A plain reference to the name resolves to this entry.
    pub effective: bool,
    /// Not effective: the scope of the entry that wins.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shadowed_by: Option<Scope>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PipelineDetail {
    pub name: String,
    pub file: String,
    pub spec: Option<ComponentSpec>,
    /// Resolved nodes/ports/wires for rendering (absent if a node can't be resolved).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub graph: Option<GraphView>,
    pub yaml: String,
    pub diagnostics: Vec<Diagnostic>,
    pub scope: Scope,
    pub canonical: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<u32>,
}

fn spec_files(dir: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && matches!(p.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).as_deref(), Some("yaml" | "yml" | "json"))
        })
        .collect();
    out.sort();
    out
}

fn file_stem(p: &Path) -> String {
    p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

fn load(path: &Path) -> (String, Result<ComponentSpec, String>) {
    match std::fs::read_to_string(path) {
        Ok(text) => {
            let spec = parse_component(&text);
            (text, spec)
        }
        Err(e) => (String::new(), Err(format!("cannot read {}: {e}", path.display()))),
    }
}

/// Entries of some directories, one per name (earlier directories win).
fn dir_entries(dirs: &[PathBuf], scope: Scope, kind: EntryKind, out: &mut Vec<Entry>) {
    let first = out.len();
    for dir in dirs {
        for path in spec_files(dir) {
            let (text, spec) = load(&path);
            let name = spec.as_ref().ok().and_then(|s| s.name.clone()).unwrap_or_else(|| file_stem(&path));
            if out[first..].iter().any(|e| e.name == name) {
                continue;
            }
            out.push(Entry { name, scope, version: None, kind, path, text, spec });
        }
    }
}

fn shared_entry(root: &Path, meta: &SharedMeta, v: u32) -> Entry {
    let path = shared_library::version_path(root, &meta.name, v);
    let (text, spec) = load(&path);
    Entry { name: meta.name.clone(), scope: Scope::Shared, version: Some(v), kind: meta.kind, path, text, spec }
}

impl FileLibrary {
    pub fn new(pipeline_dirs: Vec<PathBuf>, component_dirs: Vec<PathBuf>, builtin: &'static [(&'static str, &'static str)]) -> Self {
        FileLibrary {
            pipeline_dirs,
            component_dirs,
            builtin,
            project_dirs: 0,
            shared: None,
            pipelines: OnceLock::new(),
            components: OnceLock::new(),
            shared_slots: OnceLock::new(),
        }
    }

    /// Mark the first `n` pipeline directories as the project's own.
    pub fn with_project_dirs(mut self, n: usize) -> Self {
        self.project_dirs = n;
        self
    }

    /// Add the shared scope.
    pub fn with_shared(mut self, view: SharedView) -> Self {
        self.shared = Some(view);
        self
    }

    /// Project and library pipelines of the directories, then the built-ins.
    fn pipeline_entries(&self) -> &[Entry] {
        self.pipelines.get_or_init(|| {
            let n = self.project_dirs.min(self.pipeline_dirs.len());
            let mut out = Vec::new();
            dir_entries(&self.pipeline_dirs[..n], Scope::Project, EntryKind::Pipeline, &mut out);
            dir_entries(&self.pipeline_dirs[n..], Scope::Library, EntryKind::Pipeline, &mut out);
            for (name, yaml) in self.builtin {
                out.push(Entry {
                    name: name.to_string(),
                    scope: Scope::Builtin,
                    version: None,
                    kind: EntryKind::Pipeline,
                    path: PathBuf::from(BUILTIN_PATH),
                    text: yaml.to_string(),
                    spec: parse_component(yaml),
                });
            }
            out
        })
    }

    fn component_entries(&self) -> &[Entry] {
        self.components.get_or_init(|| {
            let mut out = Vec::new();
            dir_entries(&self.component_dirs, Scope::Library, EntryKind::Component, &mut out);
            out
        })
    }

    fn shared_slots(&self) -> &[SharedSlot] {
        self.shared_slots.get_or_init(|| {
            let Some(view) = &self.shared else { return vec![] };
            let mut slots: Vec<SharedSlot> = shared_library::list_metas(&view.root)
                .into_iter()
                .map(|meta| {
                    let pinned = view.pins.get(&meta.name).copied();
                    let current = match pinned {
                        Some(v) if meta.has_version(v) => Ok(Some(shared_entry(&view.root, &meta, v))),
                        Some(v) => Err(format!("`{}` is pinned to shared v{v}, which no longer exists: pin another version or follow latest", meta.name)),
                        None => Ok(meta.latest.map(|v| shared_entry(&view.root, &meta, v))),
                    };
                    SharedSlot { meta, pinned, current }
                })
                .collect();
            // A pin on a name that is gone completely fails the same way.
            for (name, v) in &view.pins {
                if !slots.iter().any(|s| &s.meta.name == name) {
                    let meta = SharedMeta { name: name.clone(), kind: EntryKind::Pipeline, owner: Owner::forge(), latest: None, last_version: 0, versions: vec![] };
                    slots.push(SharedSlot { meta, pinned: Some(*v), current: Err(format!("`{name}` is pinned to shared v{v}, which no longer exists: pin another version or follow latest")) });
                }
            }
            slots
        })
    }

    fn by_scope<'a>(&'a self, scope: Scope, name: &str, kind: Option<EntryKind>) -> Option<&'a Entry> {
        let ok = |e: &&Entry| e.name == name && e.scope == scope && kind.is_none_or(|k| k == e.kind);
        match scope {
            // Inside the library scope components come before pipelines (as always).
            Scope::Library => self.component_entries().iter().find(ok).or_else(|| self.pipeline_entries().iter().find(ok)),
            _ => self.pipeline_entries().iter().find(ok),
        }
    }

    /// Shared `name` at the pin or latest: `None` when absent (no view, no such name, no versions).
    fn shared_current(&self, name: &str, kind: Option<EntryKind>) -> Option<Result<Entry, String>> {
        let slot = self.shared_slots().iter().find(|s| s.meta.name == name)?;
        match &slot.current {
            Err(e) => Some(Err(e.clone())),
            Ok(Some(e)) if kind.is_none_or(|k| k == e.kind) => Some(Ok(e.clone())),
            Ok(_) => None,
        }
    }

    /// Resolve a reference to the entry it names. Errors name what is wrong (bad syntax,
    /// unknown, a pinned version that is gone).
    fn resolve(&self, r: &str, kind: Option<EntryKind>) -> Result<Entry, String> {
        let pr = PipelineRef::parse(r)?;
        let what = match kind {
            Some(EntryKind::Component) => "component",
            _ => "pipeline",
        };
        let not_found = || format!("{what} `{r}` not found");
        let name = pr.name.as_str();
        match pr.scope {
            None => {
                if let Some(e) = self.by_scope(Scope::Project, name, kind) {
                    return Ok(e.clone());
                }
                if let Some(res) = self.shared_current(name, kind) {
                    return res;
                }
                self.by_scope(Scope::Library, name, kind).or_else(|| self.by_scope(Scope::Builtin, name, kind)).cloned().ok_or_else(not_found)
            }
            Some(Scope::Project) if self.project_dirs == 0 => Err(format!("`{r}`: `project/` references only work inside a project")),
            Some(Scope::Shared) => {
                let Some(view) = &self.shared else { return Err(not_found()) };
                match pr.version {
                    None => self.shared_current(name, kind).unwrap_or_else(|| Err(not_found())),
                    Some(v) => {
                        // The name becomes a path: only names of the shared grammar (`valid_name`).
                        if !crate::projects::valid_name(name) {
                            return Err(not_found());
                        }
                        let meta = shared_library::read_meta(&view.root, name).filter(|m| m.has_version(v)).ok_or_else(|| format!("shared `{name}` has no version {v}"))?;
                        let e = shared_entry(&view.root, &meta, v);
                        if kind.is_some_and(|k| k != e.kind) {
                            return Err(not_found());
                        }
                        Ok(e)
                    }
                }
            }
            Some(scope) => self.by_scope(scope, name, kind).cloned().ok_or_else(not_found),
        }
    }

    /// Why `r` doesn't resolve (`None` when it does).
    pub fn resolve_error(&self, r: &str) -> Option<String> {
        self.resolve(r, Some(EntryKind::Pipeline)).err()
    }

    /// The canonical id a pipeline reference resolves to.
    pub fn canonical_pipeline(&self, r: &str) -> Result<String, String> {
        self.resolve(r, Some(EntryKind::Pipeline)).map(|e| e.canonical())
    }

    fn diagnostics(&self, e: &Entry) -> Vec<Diagnostic> {
        match &e.spec {
            Ok(spec) => validate_component_as(spec, self, Some(&e.canonical())),
            Err(err) => vec![Diagnostic { path: "/".into(), message: err.clone() }],
        }
    }

    fn listed(&self, e: &Entry, slot: Option<&SharedSlot>) -> PipelineEntry {
        let canonical = e.canonical();
        let winner = self.resolve(&e.name, None).ok();
        let effective = winner.as_ref().is_some_and(|w| w.canonical() == canonical);
        PipelineEntry {
            name: e.name.clone(),
            description: e.spec.as_ref().ok().and_then(|s| s.description.clone()),
            file: e.path.display().to_string(),
            inputs: e.spec.as_ref().map(|s| s.body.inputs.clone()).unwrap_or_default(),
            diagnostics: self.diagnostics(e),
            scope: e.scope,
            kind: e.kind,
            canonical,
            version: e.version,
            latest: slot.and_then(|s| s.meta.latest),
            pinned: slot.and_then(|s| s.pinned),
            owner: slot.map(|s| s.meta.owner.clone()),
            effective,
            shadowed_by: if effective { None } else { winner.map(|w| w.scope) },
        }
    }

    /// Every entry of every scope (pipelines and components; shared names at the pin or the
    /// latest version), each marked `effective` or `shadowed_by`, in lookup order.
    pub fn list_entries(&self) -> Vec<PipelineEntry> {
        let mut out = Vec::new();
        for e in self.pipeline_entries().iter().filter(|e| e.scope == Scope::Project) {
            out.push(self.listed(e, None));
        }
        for slot in self.shared_slots() {
            match &slot.current {
                Ok(Some(e)) => out.push(self.listed(e, Some(slot))),
                // Every version deleted: the name keeps its owner, so it stays listed (it can be
                // republished by its owner or purged by an admin); plain names fall through.
                Ok(None) => out.push(PipelineEntry {
                    name: slot.meta.name.clone(),
                    description: Some("no versions left; the name keeps its owner".into()),
                    file: String::new(),
                    inputs: vec![],
                    diagnostics: vec![],
                    scope: Scope::Shared,
                    kind: slot.meta.kind,
                    canonical: format!("shared/{}", slot.meta.name),
                    version: None,
                    latest: None,
                    pinned: None,
                    owner: Some(slot.meta.owner.clone()),
                    effective: false,
                    shadowed_by: self.resolve(&slot.meta.name, None).ok().map(|w| w.scope),
                }),
                Err(err) => out.push(PipelineEntry {
                    name: slot.meta.name.clone(),
                    description: None,
                    file: String::new(),
                    inputs: vec![],
                    diagnostics: vec![Diagnostic { path: "/".into(), message: err.clone() }],
                    scope: Scope::Shared,
                    kind: slot.meta.kind,
                    canonical: format!("shared/{}", slot.meta.name),
                    version: slot.pinned,
                    latest: slot.meta.latest,
                    pinned: slot.pinned,
                    owner: Some(slot.meta.owner.clone()),
                    effective: true,
                    shadowed_by: None,
                }),
            }
        }
        for e in self.component_entries().iter().chain(self.pipeline_entries().iter().filter(|e| e.scope != Scope::Project)) {
            out.push(self.listed(e, None));
        }
        out
    }

    /// The pipelines a plain name reaches: one per name, the effective entry.
    pub fn list_pipelines(&self) -> Vec<PipelineEntry> {
        self.list_entries().into_iter().filter(|e| e.effective && e.kind == EntryKind::Pipeline).collect()
    }

    /// A pipeline by reference.
    pub fn pipeline(&self, r: &str) -> Option<PipelineDetail> {
        let e = self.resolve(r, Some(EntryKind::Pipeline)).ok()?;
        let diagnostics = self.diagnostics(&e);
        let graph = e.spec.as_ref().ok().and_then(|s| graph_view(s, self).ok());
        Some(PipelineDetail {
            name: e.name.clone(),
            file: e.path.display().to_string(),
            spec: e.spec.clone().ok(),
            graph,
            yaml: e.text.clone(),
            diagnostics,
            scope: e.scope,
            canonical: e.canonical(),
            version: e.version,
        })
    }

    pub fn list_components(&self) -> Vec<(String, String)> {
        self.component_entries().iter().map(|e| (e.name.clone(), e.path.display().to_string())).collect()
    }

    /// `(canonical id, text)` of the project, library and built-in entries and the shared
    /// entries at their pin or latest version.
    pub fn entry_texts(&self) -> Vec<(String, String)> {
        let shared = self.shared_slots().iter().filter_map(|s| s.current.as_ref().ok().cloned().flatten());
        self.pipeline_entries().iter().chain(self.component_entries()).cloned().chain(shared).map(|e| (e.canonical(), e.text)).collect()
    }

    /// Is there an entry of `name` in `scope` (any kind)?
    pub fn has(&self, scope: Scope, name: &str) -> bool {
        self.by_scope(scope, name, None).is_some()
    }
}

impl ComponentLibrary for FileLibrary {
    fn get(&self, name: &str) -> Option<ComponentSpec> {
        self.resolve(name, None).ok().and_then(|e| e.spec.ok())
    }

    fn origin(&self, name: &str) -> Option<&'static str> {
        self.resolve(name, None).ok().map(|e| e.scope.origin())
    }

    fn canonical(&self, name: &str) -> Option<String> {
        self.resolve(name, None).ok().map(|e| e.canonical())
    }
}

/// How a project copy compares to the built-in of the same name (migration of project copies,
/// docs/design/pipeline-library.md section 6).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Comparison {
    /// The same pipeline (descriptions aside).
    Same,
    /// Only the defaults of these inputs differ. `hint` says what to do instead of a copy.
    DefaultsOnly {
        inputs: Vec<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        hint: Option<String>,
    },
    /// The graph differs.
    Modified,
}

/// Compare a copy with the built-in: the parsed specs as JSON values, without descriptions
/// and with input defaults compared separately.
pub fn classify(copy: &ComponentSpec, builtin: &ComponentSpec) -> Comparison {
    fn strip(spec: &ComponentSpec) -> (serde_json::Value, IndexMap<String, Option<serde_json::Value>>) {
        let mut s = spec.clone();
        s.description = None;
        let defaults: IndexMap<String, Option<serde_json::Value>> = s.body.inputs.iter_mut().map(|i| (i.name.clone(), i.default.take())).collect();
        for i in &mut s.body.inputs {
            i.description = None;
        }
        (serde_json::to_value(&s).unwrap_or_default(), defaults)
    }
    let ((a, da), (b, db)) = (strip(copy), strip(builtin));
    if a != b {
        return Comparison::Modified;
    }
    let inputs: Vec<String> = da.iter().filter(|(k, v)| db.get(*k) != Some(*v)).map(|(k, _)| k.clone()).collect();
    if inputs.is_empty() {
        return Comparison::Same;
    }
    let toolchain = inputs.iter().all(|i| i == "test_command" || i == "build_command");
    let hint = toolchain.then(|| "move these commands to the project's `toolchain` settings (update_project) and delete the copy".to_string());
    Comparison::DefaultsOnly { inputs, hint }
}

/// [`classify`] the project copy `name` of `view` against the built-in of that name.
pub fn compare_to_builtin(view: &FileLibrary, builtin: &FileLibrary, name: &str) -> Option<Comparison> {
    let copy = view.by_scope(Scope::Project, name, Some(EntryKind::Pipeline))?.spec.as_ref().ok()?;
    let shipped = builtin.by_scope(Scope::Builtin, name, Some(EntryKind::Pipeline))?.spec.as_ref().ok()?;
    Some(classify(copy, shipped))
}

#[cfg(test)]
mod tests;
