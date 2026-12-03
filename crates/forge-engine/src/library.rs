//! Pipelines and reusable components loaded from directories of YAML/JSON files.

use forge_pipeline::validate::{validate_component, ComponentLibrary, Diagnostic};
use forge_pipeline::view::{graph_view, GraphView};
use forge_pipeline::{parse_component, ComponentSpec, InputSpec};
use serde::Serialize;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct FileLibrary {
    pub pipeline_dirs: Vec<PathBuf>,
    pub component_dirs: Vec<PathBuf>,
    /// Also offer the pipelines embedded in Forge (`investigate`, `consolidate`, `dev-loop`, `design-loop`).
    pub builtin: bool,
}

/// Pipelines shipped inside the binary: `(name, yaml)`.
pub const BUILTIN_PIPELINES: &[(&str, &str)] = &[
    (crate::knowledge::INVESTIGATE_PIPELINE_NAME, crate::knowledge::INVESTIGATE_PIPELINE),
    (crate::knowledge::CONSOLIDATE_PIPELINE_NAME, crate::knowledge::CONSOLIDATE_PIPELINE),
    ("dev-loop", include_str!("pipelines/dev-loop.yaml")),
    ("design-loop", include_str!("pipelines/design-loop.yaml")),
];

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
    fn load(path: &Path) -> (String, Result<ComponentSpec, String>) {
        match std::fs::read_to_string(path) {
            Ok(text) => {
                let spec = parse_component(&text);
                (text, spec)
            }
            Err(e) => (String::new(), Err(format!("cannot read {}: {e}", path.display()))),
        }
    }

    fn entries(dirs: &[PathBuf]) -> Vec<(String, PathBuf, String, Result<ComponentSpec, String>)> {
        let mut out: Vec<(String, PathBuf, String, Result<ComponentSpec, String>)> = Vec::new();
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

    /// Pipelines of the directories, then the embedded ones (a file of the same name wins).
    fn pipeline_entries(&self) -> Vec<(String, PathBuf, String, Result<ComponentSpec, String>)> {
        let mut out = Self::entries(&self.pipeline_dirs);
        if self.builtin {
            for (name, yaml) in BUILTIN_PIPELINES {
                if !out.iter().any(|(n, ..)| n == name) {
                    out.push((name.to_string(), PathBuf::from("(built in)"), yaml.to_string(), parse_component(yaml)));
                }
            }
        }
        out
    }

    pub fn list_pipelines(&self) -> Vec<PipelineEntry> {
        self.pipeline_entries()
            .into_iter()
            .map(|(name, path, _, spec)| match spec {
                Ok(spec) => PipelineEntry {
                    name,
                    description: spec.description.clone(),
                    file: path.display().to_string(),
                    inputs: spec.body.inputs.clone(),
                    diagnostics: validate_component(&spec, self),
                },
                Err(e) => PipelineEntry {
                    name,
                    description: None,
                    file: path.display().to_string(),
                    inputs: vec![],
                    diagnostics: vec![Diagnostic { path: "/".into(), message: e }],
                },
            })
            .collect()
    }

    pub fn pipeline(&self, name: &str) -> Option<PipelineDetail> {
        self.pipeline_entries().into_iter().find(|(n, ..)| n == name).map(|(name, path, yaml, spec)| {
            let diagnostics = match &spec {
                Ok(s) => validate_component(s, self),
                Err(e) => vec![Diagnostic { path: "/".into(), message: e.clone() }],
            };
            let graph = spec.as_ref().ok().and_then(|s| graph_view(s, self).ok());
            PipelineDetail { name, file: path.display().to_string(), spec: spec.ok(), graph, yaml, diagnostics }
        })
    }

    pub fn list_components(&self) -> Vec<(String, String)> {
        Self::entries(&self.component_dirs).into_iter().map(|(n, p, ..)| (n, p.display().to_string())).collect()
    }
}

impl ComponentLibrary for FileLibrary {
    fn get(&self, name: &str) -> Option<ComponentSpec> {
        Self::entries(&self.component_dirs)
            .into_iter()
            .chain(self.pipeline_entries())
            .find(|(n, ..)| n == name)
            .and_then(|(_, _, _, spec)| spec.ok())
    }
}
