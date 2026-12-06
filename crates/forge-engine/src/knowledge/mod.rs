//! The knowledge base: notes agents keep instead of re-investigating, searched
//! by hybrid full-text + vector search. See docs/knowledge.md.
//!
//! Everything here blocks (SQLite, embedding, git): call it from
//! `spawn_blocking`, or through [`Knowledge::run`].

pub mod embed;
pub mod fresh;
pub mod guard;
pub mod consolidate;
pub mod files;
pub mod scope;
pub mod store;
pub mod types;

mod approval;
mod model;
mod query;
mod recall;
mod registry;
mod search;
mod write;

use crate::projects::ProjectStore;
use crate::questions::{Question, QuestionStatus};
use anyhow::{anyhow, bail, Result};
use chrono::Utc;
use embed::{Embedder, ModelState};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use scope::ScopeStore;
use serde::{Deserialize, Serialize};
use model::ModelInfo;
use search::{excerpt, hit_from};
pub use consolidate::Change;
pub use recall::{rank_for_auto_recall, render_block, is_relevant, AutoRecall, RateOut};
pub use search::{fts_expr, query_words};
pub use write::{NotePatch, RememberOut, RememberReq};
pub use types::*;

/// Lock a mutex, recovering the guard if another thread panicked while holding it
/// (the data behind these locks stays usable: caches, counters and handles).
pub(crate) fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// A note is auto-recalled when its cosine similarity reaches this...
pub const MIN_COSINE: f32 = 0.38;
/// ...or its BM25 score (title matches weigh 8x) reaches this.
pub const MIN_BM25: f64 = 4.0;
/// Vector candidates below this cosine are not results at all.
const FLOOR_COSINE: f32 = 0.2;
/// Cosine above which a new note is a duplicate of an existing one.
pub const DUPLICATE_COSINE: f32 = 0.9;
/// Hard cap of the auto-recall block, in characters.
pub const AUTO_RECALL_CHARS: usize = 1500;
const RRF_K: f64 = 60.0;
const CANDIDATES: usize = 50;
const MODEL_RETRY: std::time::Duration = std::time::Duration::from_secs(600);
const SYNC_INTERVAL: std::time::Duration = std::time::Duration::from_secs(60);

pub const INVESTIGATE_PIPELINE_NAME: &str = "investigate";
pub const INVESTIGATE_PIPELINE: &str = include_str!("investigate.yaml");
pub const CONSOLIDATE_PIPELINE_NAME: &str = "consolidate";
pub const CONSOLIDATE_PIPELINE: &str = include_str!("consolidate.yaml");
/// Cosine above which two notes are candidates for a merge by the consolidation.
pub const CLUSTER_COSINE: f32 = 0.85;
/// Most topic wiki pages a consolidation maintains.
pub const MAX_WIKI_PAGES: usize = 10;
pub use crate::types::knowledge::KIND_INVESTIGATOR;
pub const NOT_INVESTIGATOR: &str = "only the investigator records knowledge; ask it via the `investigate` pipeline";

/// Preconditions of starting one of the knowledge pipelines (`investigate`, `consolidate`):
/// the project needs an investigator worker for them to run as. Other pipelines (and
/// inline ones) pass.
pub fn check_run_preconditions(pipeline: &str, inline: bool, arguments: &serde_json::Map<String, Value>, project: Option<&crate::projects::Project>) -> std::result::Result<(), String> {
    // The base name: `builtin/investigate` is the same pipeline.
    let pipeline = forge_pipeline::library::base_name(pipeline);
    if inline || (pipeline != INVESTIGATE_PIPELINE_NAME && pipeline != CONSOLIDATE_PIPELINE_NAME) {
        return Ok(());
    }
    let worker = arguments.get("worker").and_then(Value::as_str).unwrap_or("investigator");
    match project.map(|p| p.workers.get(worker)) {
        Some(Some(w)) if w.kind.as_deref() == Some(KIND_INVESTIGATOR) => return Ok(()),
        // Missing and named like the built-in type: the run creates it from the type.
        Some(None) if worker == KIND_INVESTIGATOR => return Ok(()),
        _ => {}
    }
    Err(format!(
        "this project has no investigator role `{worker}`: create it first, e.g. define_role(name: \"{worker}\", type: \"investigator\")"
    ))
}

pub struct Knowledge {
    data_dir: PathBuf,
    projects: Arc<ProjectStore>,
    scopes: Mutex<HashMap<String, Arc<ScopeStore>>>,
    /// Global changes a consolidation run proposes, by run id (see `submit_global_changes`).
    proposals: Mutex<HashMap<String, Vec<Change>>>,
    /// Held while a saved batch is read and removed, so a batch is claimed by one caller only.
    batch_claim: Mutex<()>,
    embedder: RwLock<Option<Arc<dyn Embedder>>>,
    model: Mutex<ModelInfo>,
    fresh: fresh::Freshness,
    started: AtomicBool,
}

/// Run `f` on a blocking thread when inside a Tokio runtime, else inline.
pub fn run_blocking(f: impl FnOnce() + Send + 'static) {
    match tokio::runtime::Handle::try_current() {
        Ok(h) => {
            h.spawn_blocking(f);
        }
        Err(_) => f(),
    }
}

impl Knowledge {
    /// Run blocking knowledge work off the async runtime.
    pub async fn run<T: Send + 'static>(self: &Arc<Self>, f: impl FnOnce(&Knowledge) -> T + Send + 'static) -> T {
        let k = self.clone();
        tokio::task::spawn_blocking(move || f(&k)).await.expect("knowledge task panicked")
    }
}

impl Knowledge {
    /// A project's worker named `name` that is an investigator?
    pub fn is_investigator(&self, project: &str, worker: Option<&str>) -> bool {
        let Some(w) = worker else { return false };
        self.projects.get(project).and_then(|p| p.workers.get(w).map(|w| w.kind.as_deref() == Some(KIND_INVESTIGATOR))).unwrap_or(false)
    }
}

#[cfg(test)]
mod test_support;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_files;
