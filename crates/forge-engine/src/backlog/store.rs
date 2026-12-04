//! Persistence of backlogs: `projects/<id>/backlogs/<backlog>.json` (the snapshot, written
//! atomically after every applied change) and `<backlog>.log.jsonl` (an append-only audit log).

use super::model::{Backlog, LogLine};
use anyhow::{Context, Result};
use std::io::Write;
use std::path::PathBuf;

#[derive(Clone)]
pub struct BacklogStore {
    /// `<data dir>/projects`.
    root: PathBuf,
}

impl BacklogStore {
    pub fn new(data_dir: &std::path::Path) -> BacklogStore {
        BacklogStore { root: data_dir.join("projects") }
    }

    fn dir(&self, project: &str) -> PathBuf {
        self.root.join(project).join("backlogs")
    }

    fn file(&self, project: &str, backlog: &str) -> PathBuf {
        self.dir(project).join(format!("{backlog}.json"))
    }

    fn log_file(&self, project: &str, backlog: &str) -> PathBuf {
        self.dir(project).join(format!("{backlog}.log.jsonl"))
    }

    pub fn save(&self, b: &Backlog) -> Result<()> {
        let dir = self.dir(&b.project);
        std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        crate::util::fsx::write_atomic(&self.file(&b.project, &b.id), &serde_json::to_vec_pretty(b)?)?;
        Ok(())
    }

    pub fn load(&self, project: &str, backlog: &str) -> Result<Backlog> {
        let path = self.file(project, backlog);
        let text = std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
        serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))
    }

    /// Every readable backlog of every project; unreadable files are logged and skipped.
    pub fn load_all(&self) -> Vec<Backlog> {
        let mut out = Vec::new();
        let Ok(projects) = std::fs::read_dir(&self.root) else { return out };
        for p in projects.flatten() {
            let project = p.file_name().to_string_lossy().to_string();
            let Ok(files) = std::fs::read_dir(p.path().join("backlogs")) else { continue };
            for f in files.flatten() {
                let name = f.file_name().to_string_lossy().to_string();
                let Some(id) = name.strip_suffix(".json") else { continue };
                match self.load(&project, id) {
                    Ok(b) => out.push(b),
                    Err(e) => tracing::warn!("skipping backlog {project}/{id}: {e:#}"),
                }
            }
        }
        out.sort_by(|a, b| (&a.project, &a.id).cmp(&(&b.project, &b.id)));
        out
    }

    /// Ids of the backlogs of a project.
    pub fn ids(&self, project: &str) -> Vec<String> {
        let mut ids: Vec<String> = std::fs::read_dir(self.dir(project))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|f| f.file_name().to_string_lossy().strip_suffix(".json").filter(|n| !n.ends_with(".log")).map(String::from))
            .collect();
        ids.sort();
        ids
    }

    pub fn delete(&self, project: &str, backlog: &str) {
        let _ = std::fs::remove_file(self.file(project, backlog));
        let _ = std::fs::remove_file(self.log_file(project, backlog));
    }

    pub fn append_log(&self, project: &str, backlog: &str, lines: &[LogLine]) -> Result<()> {
        if lines.is_empty() {
            return Ok(());
        }
        std::fs::create_dir_all(self.dir(project))?;
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(self.log_file(project, backlog))?;
        let mut text = String::new();
        for l in lines {
            text.push_str(&serde_json::to_string(l)?);
            text.push('\n');
        }
        f.write_all(text.as_bytes())?;
        Ok(())
    }

    /// The newest `limit` lines of the audit log, oldest first.
    pub fn read_log(&self, project: &str, backlog: &str, limit: usize) -> Vec<LogLine> {
        let text = std::fs::read_to_string(self.log_file(project, backlog)).unwrap_or_default();
        let mut lines: Vec<LogLine> = text.lines().filter_map(|l| serde_json::from_str(l).ok()).collect();
        let skip = lines.len().saturating_sub(limit);
        lines.drain(..skip);
        lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backlog::model::*;

    fn dir(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("forge-backlog-store-{tag}-{}-{}", std::process::id(), rand::random::<u32>()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn snapshots_round_trip_and_the_log_keeps_the_newest_lines() {
        let d = dir("a");
        let store = BacklogStore::new(&d);
        let mut b = Backlog::new("demo", "main", "Main", "me");
        b.brief = "goal".into();
        b.items.insert(
            "x".into(),
            serde_json::from_value(serde_json::json!({
                "id": "x", "title": "X", "work": {"pipeline": {"name": "dev-loop", "arguments": {"task": "t"}}},
                "place": {"new_worktree": {"worker": "coder"}}, "deps": ["y", {"item": "z", "on_fail": "skip"}],
                "status": "queued", "created_by": "me", "created_at": "2026-01-01T00:00:00Z"
            }))
            .unwrap(),
        );
        assert_eq!(b.items["x"].deps, vec![Dep::wait("y"), Dep { item: "z".into(), on_fail: DepFail::Skip }]);
        assert_eq!(b.items["x"].max_attempts, 1);
        store.save(&b).unwrap();
        assert_eq!(store.load("demo", "main").unwrap(), b);
        assert_eq!(store.load_all(), vec![b.clone()]);
        assert_eq!(store.ids("demo"), vec!["main".to_string()]);
        assert!(!d.join("projects/demo/backlogs/main.tmp").exists());

        let lines: Vec<LogLine> = (1..=5).map(|rev| LogLine { rev, ts: chrono::Utc::now(), actor: "a".into(), op: "add".into(), item: None, detail: String::new() }).collect();
        store.append_log("demo", "main", &lines[..3]).unwrap();
        store.append_log("demo", "main", &lines[3..]).unwrap();
        let tail = store.read_log("demo", "main", 2);
        assert_eq!(tail.iter().map(|l| l.rev).collect::<Vec<_>>(), vec![4, 5]);
        assert_eq!(store.ids("demo"), vec!["main".to_string()], "the log file is not a backlog");
        store.delete("demo", "main");
        assert!(store.load_all().is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn an_unreadable_file_is_skipped() {
        let d = dir("b");
        let store = BacklogStore::new(&d);
        std::fs::create_dir_all(d.join("projects/demo/backlogs")).unwrap();
        std::fs::write(d.join("projects/demo/backlogs/bad.json"), "{").unwrap();
        store.save(&Backlog::new("demo", "ok", "Ok", "me")).unwrap();
        assert_eq!(store.load_all().len(), 1);
        let _ = std::fs::remove_dir_all(&d);
    }
}
