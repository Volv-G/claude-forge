//! Pipelines and reusable components loaded from directories of YAML/JSON files.

use forge_pipeline::library::{ORIGIN_BUILTIN, ORIGIN_LIBRARY, ORIGIN_PROJECT};
use forge_pipeline::validate::{validate_component, ComponentLibrary, Diagnostic};
use forge_pipeline::view::{graph_view, GraphView};
use forge_pipeline::{parse_component, ComponentSpec, InputSpec};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// A pipeline or component file (or built-in pipeline): name, file, text, parse result.
type Entry = (String, PathBuf, String, Result<ComponentSpec, String>);

/// The pipelines and components of some directories, plus built-in pipelines. Each file is
/// read and parsed once per value (lazily); build a new value to see changed files.
#[derive(Debug, Clone)]
pub struct FileLibrary {
    pub pipeline_dirs: Vec<PathBuf>,
    pub component_dirs: Vec<PathBuf>,
    /// Also offer these built-in pipelines, `(name, yaml)`; a file of the same name wins.
    pub builtin: &'static [(&'static str, &'static str)],
    /// How many of the leading `pipeline_dirs` are a project's own (their pipelines are
    /// "project copies" in diagnostics; see [`ComponentLibrary::origin`]).
    pub project_dirs: usize,
    pipelines: OnceLock<Vec<Entry>>,
    components: OnceLock<Vec<Entry>>,
}

/// The path recorded for built-in pipelines.
const BUILTIN_PATH: &str = "(built in)";

#[derive(Debug, Clone, Serialize)]
pub struct PipelineEntry {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub file: String,
    pub inputs: Vec<InputSpec>,
    pub diagnostics: Vec<Diagnostic>,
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

impl FileLibrary {
    pub fn new(pipeline_dirs: Vec<PathBuf>, component_dirs: Vec<PathBuf>, builtin: &'static [(&'static str, &'static str)]) -> Self {
        FileLibrary { pipeline_dirs, component_dirs, builtin, project_dirs: 0, pipelines: OnceLock::new(), components: OnceLock::new() }
    }

    /// Mark the first `n` pipeline directories as the project's own.
    pub fn with_project_dirs(mut self, n: usize) -> Self {
        self.project_dirs = n;
        self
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

    fn entries(dirs: &[PathBuf]) -> Vec<Entry> {
        let mut out: Vec<Entry> = Vec::new();
        for dir in dirs {
            for path in spec_files(dir) {
                let (text, spec) = Self::load(&path);
                let name = spec.as_ref().ok().and_then(|s| s.name.clone()).unwrap_or_else(|| file_stem(&path));
                if out.iter().any(|(n, ..)| n == &name) {
                    continue; // earlier directories win
                }
                out.push((name, path, text, spec));
            }
        }
        out
    }

    /// Pipelines of the directories, then the built-in ones (a file of the same name wins).
    fn pipeline_entries(&self) -> &[Entry] {
        self.pipelines.get_or_init(|| {
            let mut out = Self::entries(&self.pipeline_dirs);
            for (name, yaml) in self.builtin {
                if !out.iter().any(|(n, ..)| n == name) {
                    out.push((name.to_string(), PathBuf::from(BUILTIN_PATH), yaml.to_string(), parse_component(yaml)));
                }
            }
            out
        })
    }

    fn component_entries(&self) -> &[Entry] {
        self.components.get_or_init(|| Self::entries(&self.component_dirs))
    }

    pub fn list_pipelines(&self) -> Vec<PipelineEntry> {
        self.pipeline_entries()
            .iter()
            .map(|(name, path, _, spec)| match spec {
                Ok(spec) => PipelineEntry {
                    name: name.clone(),
                    description: spec.description.clone(),
                    file: path.display().to_string(),
                    inputs: spec.body.inputs.clone(),
                    diagnostics: validate_component(spec, self),
                },
                Err(e) => PipelineEntry {
                    name: name.clone(),
                    description: None,
                    file: path.display().to_string(),
                    inputs: vec![],
                    diagnostics: vec![Diagnostic { path: "/".into(), message: e.clone() }],
                },
            })
            .collect()
    }

    pub fn pipeline(&self, name: &str) -> Option<PipelineDetail> {
        self.pipeline_entries().iter().find(|(n, ..)| n == name).map(|(name, path, yaml, spec)| {
            let diagnostics = match spec {
                Ok(s) => validate_component(s, self),
                Err(e) => vec![Diagnostic { path: "/".into(), message: e.clone() }],
            };
            let graph = spec.as_ref().ok().and_then(|s| graph_view(s, self).ok());
            PipelineDetail { name: name.clone(), file: path.display().to_string(), spec: spec.clone().ok(), graph, yaml: yaml.clone(), diagnostics }
        })
    }

    pub fn list_components(&self) -> Vec<(String, String)> {
        self.component_entries().iter().map(|(n, p, ..)| (n.clone(), p.display().to_string())).collect()
    }
}

impl ComponentLibrary for FileLibrary {
    fn get(&self, name: &str) -> Option<ComponentSpec> {
        self.component_entries()
            .iter()
            .chain(self.pipeline_entries())
            .find(|(n, ..)| n == name)
            .and_then(|(_, _, _, spec)| spec.clone().ok())
    }

    /// The same lookup as `get`: components, then pipelines (directories in order, then built-ins).
    fn origin(&self, name: &str) -> Option<&'static str> {
        if self.component_entries().iter().any(|(n, ..)| n == name) {
            return Some(ORIGIN_LIBRARY);
        }
        let (_, path, ..) = self.pipeline_entries().iter().find(|(n, ..)| n == name)?;
        Some(if path.as_os_str() == BUILTIN_PATH {
            ORIGIN_BUILTIN
        } else if self.pipeline_dirs.iter().take(self.project_dirs).any(|d| path.starts_with(d)) {
            ORIGIN_PROJECT
        } else {
            ORIGIN_LIBRARY
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origin_names_the_copy() {
        let root = std::env::temp_dir().join(format!("forge-lib-origin-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let (project, shared) = (root.join("project"), root.join("shared"));
        std::fs::create_dir_all(&project).unwrap();
        std::fs::create_dir_all(&shared).unwrap();
        let pipeline = "nodes:\n  a: { task: { script: x } }\n";
        std::fs::write(project.join("mine.yaml"), pipeline).unwrap();
        std::fs::write(shared.join("theirs.yaml"), pipeline).unwrap();
        std::fs::write(shared.join("mine.yaml"), pipeline).unwrap(); // shadowed by the project copy
        static BUILTIN: &[(&str, &str)] = &[("core", "nodes:\n  a: { task: { script: x } }\n"), ("theirs", "nodes:\n  a: { task: { script: y } }\n")];
        let lib = FileLibrary::new(vec![project.clone(), shared.clone()], vec![], BUILTIN).with_project_dirs(1);
        assert_eq!(lib.origin("mine"), Some(ORIGIN_PROJECT));
        assert_eq!(lib.origin("theirs"), Some(ORIGIN_LIBRARY));
        assert_eq!(lib.origin("core"), Some(ORIGIN_BUILTIN));
        assert_eq!(lib.origin("nope"), None);
        // Without project directories nothing is a project copy.
        assert_eq!(FileLibrary::new(vec![project, shared], vec![], BUILTIN).origin("mine"), Some(ORIGIN_LIBRARY));
        std::fs::remove_dir_all(&root).unwrap();
    }
}
