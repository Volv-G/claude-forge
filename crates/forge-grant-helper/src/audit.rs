//! The authoritative audit (design 8): an append-only JSON-lines file the forge account can neither read nor write.
//! One record per request seen, decision, application, cleanup, revocation, reconcile action, policy refusal,
//! self-check failure and helper start/stop.

use crate::clock::Clock;
use serde_json::{json, Map, Value};
use std::{
    fs::OpenOptions,
    io::Write,
    path::PathBuf,
    sync::{Arc, Mutex},
};

pub trait Audit: Send + Sync {
    /// Append one record `{at, event, ...fields}` (`fields` is a JSON object; anything else is stored as `data`).
    fn record(&self, event: &str, fields: Value);

    /// Append and report failure: the decision path refuses to apply anything it could not write to the audit first.
    fn record_checked(&self, event: &str, fields: Value) -> Result<(), String> {
        self.record(event, fields);
        Ok(())
    }
}

fn build(at: String, event: &str, fields: Value) -> Value {
    let mut m = Map::new();
    m.insert("at".into(), json!(at));
    m.insert("event".into(), json!(event));
    match fields {
        Value::Object(o) => {
            for (k, v) in o {
                if k != "at" && k != "event" {
                    m.insert(k, v);
                }
            }
        }
        Value::Null => {}
        other => {
            m.insert("data".into(), other);
        }
    }
    Value::Object(m)
}

/// The audit file. A write failure never stops the helper (it is logged to stderr), but the caller of a decision
/// records the decision *before* applying it, so an unwritable audit shows up as a failure there.
pub struct FileAudit {
    path: PathBuf,
    clock: Arc<dyn Clock>,
    lock: Mutex<()>,
}

impl FileAudit {
    pub fn new(path: PathBuf, clock: Arc<dyn Clock>) -> FileAudit {
        FileAudit {
            path,
            clock,
            lock: Mutex::new(()),
        }
    }

    /// Append, returning the error (used by the decision path, which refuses to apply when it can't audit).
    pub fn try_record(&self, event: &str, fields: Value) -> std::io::Result<()> {
        let _g = self.lock.lock().unwrap();
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let line = build(self.clock.now().to_rfc3339(), event, fields).to_string();
        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        writeln!(f, "{line}")
    }
}

impl Audit for FileAudit {
    fn record_checked(&self, event: &str, fields: Value) -> Result<(), String> {
        self.try_record(event, fields)
            .map_err(|e| format!("writing the audit: {e}"))
    }

    fn record(&self, event: &str, fields: Value) {
        if let Err(e) = self.try_record(event, fields) {
            eprintln!("grant helper: audit write failed: {e}");
        }
    }
}

/// An in-memory audit (tests).
#[derive(Default)]
pub struct MemAudit {
    records: Mutex<Vec<Value>>,
}

impl MemAudit {
    pub fn records(&self) -> Vec<Value> {
        self.records.lock().unwrap().clone()
    }

    /// The events recorded so far, in order.
    pub fn events(&self) -> Vec<String> {
        self.records()
            .iter()
            .filter_map(|r| r["event"].as_str().map(String::from))
            .collect()
    }

    pub fn count(&self, event: &str) -> usize {
        self.events().iter().filter(|e| *e == event).count()
    }
}

impl Audit for MemAudit {
    fn record(&self, event: &str, fields: Value) {
        self.records
            .lock()
            .unwrap()
            .push(build(String::new(), event, fields));
    }
}
