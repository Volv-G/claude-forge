//! File-based persistence: one directory per run.
//!
//! ```text
//! <data_dir>/runs/<run_id>/run.json          latest snapshot of the Run
//! <data_dir>/runs/<run_id>/logs/<exec>.jsonl  log entries per execution
//! <data_dir>/runs/<run_id>/raw/<exec>.jsonl   raw agent runtime output
//! <data_dir>/runs/<run_id>/work/<exec>/       task work dirs (outputs/)
//! ```

use crate::model::{LogEntry, Run};
use anyhow::{Context, Result};
use std::fs;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct Store {
    root: PathBuf,
}

/// Turn an execution id (`build/2/fix`) into a file-name-safe token.
pub fn exec_file_token(exec_id: &str) -> String {
    exec_id
        .chars()
        .map(|c| match c {
            '/' => '~',
            c if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' => c,
            _ => '_',
        })
        .collect()
}

impl Store {
    pub fn new(root: impl Into<PathBuf>) -> Result<Self> {
        let root = root.into();
        fs::create_dir_all(root.join("runs")).with_context(|| format!("creating {}", root.display()))?;
        Ok(Store { root })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn run_dir(&self, run_id: &str) -> PathBuf {
        self.root.join("runs").join(run_id)
    }

    pub fn work_dir(&self, run_id: &str, exec_id: &str) -> PathBuf {
        self.run_dir(run_id).join("work").join(exec_file_token(exec_id))
    }

    /// The MCP config file of an agent execution (see `register_human_mcp`).
    pub fn mcp_config_path(&self, run_id: &str, exec_id: &str) -> PathBuf {
        self.run_dir(run_id).join("mcp").join(format!("{}.json", exec_file_token(exec_id)))
    }

    pub fn save_run(&self, run: &Run) -> Result<()> {
        let dir = self.run_dir(&run.id);
        fs::create_dir_all(&dir)?;
        let tmp = dir.join("run.json.tmp");
        let data = serde_json::to_vec_pretty(run)?;
        fs::write(&tmp, data)?;
        fs::rename(&tmp, dir.join("run.json"))?;
        Ok(())
    }

    pub fn load_runs(&self) -> Vec<Run> {
        let mut runs = Vec::new();
        let Ok(entries) = fs::read_dir(self.root.join("runs")) else { return runs };
        for entry in entries.flatten() {
            let path = entry.path().join("run.json");
            match fs::read(&path).map_err(anyhow::Error::from).and_then(|b| Ok(serde_json::from_slice::<Run>(&b)?)) {
                Ok(run) => runs.push(run),
                Err(e) => tracing::warn!("skipping {}: {e}", path.display()),
            }
        }
        runs.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        runs
    }

    fn append_line(path: &Path, line: &[u8]) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut f = fs::OpenOptions::new().create(true).append(true).open(path)?;
        f.write_all(line)?;
        f.write_all(b"\n")?;
        Ok(())
    }

    pub fn append_log(&self, run_id: &str, exec_id: &str, entry: &LogEntry) -> Result<()> {
        let path = self.run_dir(run_id).join("logs").join(format!("{}.jsonl", exec_file_token(exec_id)));
        Self::append_line(&path, &serde_json::to_vec(entry)?)
    }

    pub fn append_raw(&self, run_id: &str, exec_id: &str, line: &str) -> Result<()> {
        let path = self.run_dir(run_id).join("raw").join(format!("{}.jsonl", exec_file_token(exec_id)));
        Self::append_line(&path, line.as_bytes())
    }

    pub fn read_log(&self, run_id: &str, exec_id: &str) -> Vec<LogEntry> {
        let path = self.run_dir(run_id).join("logs").join(format!("{}.jsonl", exec_file_token(exec_id)));
        let Ok(f) = fs::File::open(path) else { return vec![] };
        std::io::BufReader::new(f)
            .lines()
            .map_while(|l| l.ok())
            .filter_map(|l| serde_json::from_str(&l).ok())
            .collect()
    }
}
