//! Discovery: list the Claude Code sessions Forge can read, with enough
//! metadata (workspace, title, first prompt) to pick one to restore.

use super::{claude_config_dir, is_session_id, search_dirs};
use serde::Serialize;
use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

/// One discovered Claude Code session.
#[derive(Debug, Clone, Serialize)]
pub struct SessionInfo {
    pub session_id: String,
    /// The store folder name (Claude Code's encoded cwd).
    pub folder: String,
    /// The real working directory (from the transcript), else decoded from `folder`.
    pub workspace: String,
    /// True when `workspace` was read from the transcript (not guessed from the folder name).
    pub workspace_exact: bool,
    pub title: Option<String>,
    pub first_user_message: Option<String>,
    pub last_modified: Option<chrono::DateTime<chrono::Utc>>,
    pub size_bytes: u64,
    /// User + assistant entries.
    pub message_count: u64,
    /// Where it came from: `account` (the service account's own store) or the `--sessions-dir` path.
    pub store: String,
    /// Full path of the transcript on the server.
    pub path: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct SessionList {
    pub sessions: Vec<SessionInfo>,
    /// Matches before `limit` was applied.
    pub total: usize,
    pub searched: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Clone)]
struct Meta {
    cwd: Option<String>,
    title: Option<String>,
    first: Option<String>,
    messages: u64,
}

type CacheKey = (Option<SystemTime>, u64);
static CACHE: Mutex<Option<HashMap<PathBuf, (CacheKey, Meta)>>> = Mutex::new(None);

const FIRST_MESSAGE_CHARS: usize = 200;
/// Lines (from the top) parsed while looking for the cwd and first message.
const HEAD_LINES: usize = 400;
const MAX_PARSE_LINE: usize = 2 * 1024 * 1024;

fn text_of_content(c: &serde_json::Value) -> Option<String> {
    match c {
        serde_json::Value::String(s) => Some(s.clone()),
        serde_json::Value::Array(items) => {
            let parts: Vec<&str> = items.iter().filter(|i| i["type"] == "text").filter_map(|i| i["text"].as_str()).collect();
            (!parts.is_empty()).then(|| parts.join("\n"))
        }
        _ => None,
    }
}

/// A genuine user prompt: not meta, a command wrapper, a notice or a tool result.
fn genuine_user_text(v: &serde_json::Value) -> Option<String> {
    if v["type"] != "user" || v["isMeta"] == true || v["isSidechain"] == true || v.get("toolUseResult").is_some() {
        return None;
    }
    let t = text_of_content(&v["message"]["content"])?;
    let t = t.trim();
    const SKIP: [&str; 7] = ["<command-", "<local-command", "<system-reminder", "<bash-", "Caveat:", "[Request interrupted", "<user-prompt-submit-hook"];
    if t.is_empty() || SKIP.iter().any(|p| t.starts_with(p)) {
        return None;
    }
    let one: String = t.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out: String = one.chars().take(FIRST_MESSAGE_CHARS).collect();
    if one.chars().count() > FIRST_MESSAGE_CHARS {
        out.push('…');
    }
    Some(out)
}

/// Stream a transcript: counts messages by substring (no JSON parse per line),
/// parses only the head (cwd, first message) and the title lines.
fn scan_file(path: &Path) -> Option<Meta> {
    let f = std::fs::File::open(path).ok()?;
    let mut r = BufReader::with_capacity(256 * 1024, f);
    let mut buf = Vec::new();
    let user = memchr::memmem::Finder::new(br#""type":"user""#);
    let asst = memchr::memmem::Finder::new(br#""type":"assistant""#);
    let ai = memchr::memmem::Finder::new(br#""type":"ai-title""#);
    let sum = memchr::memmem::Finder::new(br#""type":"summary""#);
    let mut m = Meta { cwd: None, title: None, first: None, messages: 0 };
    let mut n = 0usize;
    loop {
        buf.clear();
        match r.read_until(b'\n', &mut buf) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        n += 1;
        let is_user = user.find(&buf).is_some();
        let is_asst = !is_user && asst.find(&buf).is_some();
        if is_user || is_asst {
            m.messages += 1;
        }
        let is_title = !is_user && !is_asst && (ai.find(&buf).is_some() || sum.find(&buf).is_some());
        let head = n <= HEAD_LINES && (m.cwd.is_none() || m.first.is_none());
        if (is_title || head) && buf.len() <= MAX_PARSE_LINE {
            let Ok(v) = serde_json::from_slice::<serde_json::Value>(&buf) else { continue };
            if head {
                if m.cwd.is_none() {
                    m.cwd = v["cwd"].as_str().filter(|c| !c.is_empty()).map(String::from);
                }
                if m.first.is_none() {
                    m.first = genuine_user_text(&v);
                }
            }
            if is_title {
                let t = match v["type"].as_str() {
                    Some("ai-title") => v["aiTitle"].as_str().or_else(|| v["title"].as_str()),
                    Some("summary") => v["summary"].as_str(),
                    _ => None,
                };
                if let Some(t) = t.map(str::trim).filter(|t| !t.is_empty()) {
                    m.title = Some(t.to_string());
                }
            }
        }
    }
    Some(m)
}

fn meta_cached(path: &Path, md: &std::fs::Metadata) -> Option<Meta> {
    let key: CacheKey = (md.modified().ok(), md.len());
    if let Some((k, m)) = CACHE.lock().ok()?.get_or_insert_with(HashMap::new).get(path) {
        if *k == key {
            return Some(m.clone());
        }
    }
    let m = scan_file(path)?;
    CACHE.lock().ok()?.get_or_insert_with(HashMap::new).insert(path.to_path_buf(), (key, m.clone()));
    Some(m)
}

/// Best-effort inverse of `project_dir_name` (lossy: `-` could have been any
/// non-alphanumeric character).
pub fn decode_folder_name(folder: &str) -> String {
    let b = folder.as_bytes();
    if b.len() >= 3 && b[0].is_ascii_alphabetic() && &folder[1..3] == "--" {
        return format!("{}:\\{}", &folder[..1], folder[3..].replace('-', "\\"));
    }
    if let Some(rest) = folder.strip_prefix('-') {
        return format!("/{}", rest.replace('-', "/"));
    }
    folder.to_string()
}

/// Lowercase, `/` → `\`, no trailing separators and no `\\?\` prefix.
pub fn normalize_path(p: &str) -> String {
    let p = p.trim().replace('/', "\\");
    let p = p.strip_prefix("\\\\?\\").unwrap_or(&p);
    p.trim_end_matches('\\').to_lowercase()
}

/// The dir itself (a single project folder) and its sub-folders (a projects root).
fn project_folders(dir: &Path) -> Vec<PathBuf> {
    let mut out = vec![dir.to_path_buf()];
    if let Ok(entries) = std::fs::read_dir(dir) {
        out.extend(entries.flatten().map(|e| e.path()).filter(|p| p.is_dir()));
    }
    out
}

/// Every session in the readable stores (the account's own and `extra`),
/// newest first, filtered by `query` (workspace, title, first message, folder)
/// and `workspace` (path prefix), truncated to `limit`.
pub fn list_sessions(extra: &[PathBuf], query: Option<&str>, workspace: Option<&str>, limit: usize) -> SessionList {
    list_sessions_in(search_dirs(extra), query, workspace, limit)
}

/// `list_sessions` over exactly `dirs` (the first-party store is the one under `claude_config_dir`).
fn list_sessions_in(dirs: Vec<PathBuf>, query: Option<&str>, workspace: Option<&str>, limit: usize) -> SessionList {
    let own = claude_config_dir().map(|c| c.join("projects"));
    let q = query.map(|q| q.trim().to_lowercase()).filter(|q| !q.is_empty());
    let wq = workspace.map(normalize_path).filter(|w| !w.is_empty());
    let mut all: Vec<SessionInfo> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for dir in &dirs {
        let store = if Some(dir) == own.as_ref() { "account".to_string() } else { dir.display().to_string() };
        for folder in project_folders(dir) {
            let Ok(entries) = std::fs::read_dir(&folder) else { continue };
            let folder_name = folder.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            for e in entries.flatten() {
                let path = e.path();
                let Some(id) = path.file_name().and_then(|n| n.to_str()).and_then(|n| n.strip_suffix(".jsonl")).filter(|s| is_session_id(s)).map(String::from) else { continue };
                let Ok(md) = e.metadata() else { continue };
                if !md.is_file() || !seen.insert(path.clone()) {
                    continue;
                }
                let Some(meta) = meta_cached(&path, &md) else { continue };
                let (workspace, exact) = match &meta.cwd {
                    Some(c) => (c.clone(), true),
                    None => (decode_folder_name(&folder_name), false),
                };
                if let Some(w) = &wq {
                    if !normalize_path(&workspace).starts_with(w.as_str()) {
                        continue;
                    }
                }
                if let Some(q) = &q {
                    let hit = [Some(workspace.as_str()), meta.title.as_deref(), meta.first.as_deref(), Some(folder_name.as_str())]
                        .into_iter()
                        .flatten()
                        .any(|f| f.to_lowercase().contains(q));
                    if !hit {
                        continue;
                    }
                }
                all.push(SessionInfo {
                    session_id: id,
                    folder: folder_name.clone(),
                    workspace,
                    workspace_exact: exact,
                    title: meta.title,
                    first_user_message: meta.first,
                    last_modified: md.modified().ok().map(chrono::DateTime::<chrono::Utc>::from),
                    size_bytes: md.len(),
                    message_count: meta.messages,
                    store: store.clone(),
                    path: path.display().to_string(),
                });
            }
        }
    }
    all.sort_by(|a, b| b.last_modified.cmp(&a.last_modified).then_with(|| a.session_id.cmp(&b.session_id)));
    let total = all.len();
    all.truncate(limit);
    let searched: Vec<String> = dirs.iter().map(|d| d.display().to_string()).collect();
    let note = (total == 0).then(|| {
        format!(
            "No sessions matched. Searched: {}. Sessions in other users' profiles are only visible after `deploy\\grant-sessions.ps1 -Folder <folder>` (run elevated) grants the service account read access, or by uploading the .jsonl file.",
            searched.join(", ")
        )
    });
    SessionList { sessions: all, total, searched, note }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("forge-sessions-{tag}-{}", rand::random::<u32>()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn discovery_reads_head_title_count_and_filters() {
        let root = tmp("disc");
        let folder = root.join("C--Users-alice-GitHub-Demo-App");
        std::fs::create_dir_all(&folder).unwrap();
        let sid = "1bbabc3f-ff2b-41b0-98df-fd41a3a8163d";
        let cwd = r"C:\\Users\\alice\\GitHub\\Demo App";
        let lines = [
            r#"{"type":"file-history-snapshot","messageId":"x"}"#.to_string(),
            format!(r#"{{"type":"user","isMeta":true,"cwd":"{cwd}","sessionId":"{sid}","message":{{"role":"user","content":"<system-reminder>x</system-reminder>"}}}}"#),
            format!(r#"{{"type":"user","cwd":"{cwd}","sessionId":"{sid}","message":{{"role":"user","content":"<command-name>/clear</command-name>"}}}}"#),
            format!(r#"{{"parentUuid":null,"type":"user","cwd":"{cwd}","sessionId":"{sid}","message":{{"role":"user","content":[{{"type":"text","text":"Add a  recipe\nimporter"}}]}}}}"#),
            r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"Sure"}]}}"#.to_string(),
            r#"{"type":"ai-title","sessionId":"x","aiTitle":"Old title"}"#.to_string(),
            r#"{"type":"ai-title","sessionId":"x","aiTitle":"Recipe importer"}"#.to_string(),
        ];
        std::fs::write(folder.join(format!("{sid}.jsonl")), lines.join("\n") + "\n").unwrap();
        // a folder without cwd in its transcript falls back to the decoded name
        let f2 = root.join("C--tmp-other");
        std::fs::create_dir_all(&f2).unwrap();
        std::fs::write(f2.join("2bbabc3f-ff2b-41b0-98df-fd41a3a8163d.jsonl"), "{\"type\":\"summary\",\"summary\":\"S\"}\n").unwrap();

        let all = list_sessions_in(vec![root.clone()], None, None, 20);
        let s = all.sessions.iter().find(|s| s.session_id == sid).unwrap();
        assert_eq!(s.workspace, r"C:\Users\alice\GitHub\Demo App");
        assert!(s.workspace_exact);
        assert_eq!(s.title.as_deref(), Some("Recipe importer"));
        assert_eq!(s.first_user_message.as_deref(), Some("Add a recipe importer"));
        assert_eq!(s.message_count, 4);
        let o = all.sessions.iter().find(|s| s.folder == "C--tmp-other").unwrap();
        assert_eq!((o.workspace.as_str(), o.workspace_exact, o.title.as_deref()), (r"C:\tmp\other", false, Some("S")));

        assert_eq!(list_sessions_in(vec![root.clone()], None, Some("c:/users/ALICE/github/demo app/"), 20).total, 1);
        assert_eq!(list_sessions_in(vec![root.clone()], Some("IMPORTER"), None, 20).total, 1);
        assert_eq!(list_sessions_in(vec![root.clone()], Some("c--tmp"), None, 20).total, 1);
        assert_eq!(list_sessions_in(vec![root.clone()], None, None, 1).sessions.len(), 1);
        let none = list_sessions_in(vec![root.clone()], Some("zzz-nothing"), None, 20);
        let note = none.note.unwrap();
        assert!(note.contains("grant-sessions.ps1") && note.contains(&root.display().to_string()), "{note}");
        // a single project folder as a sessions dir works too
        assert_eq!(list_sessions_in(vec![folder.clone()], Some("importer"), None, 20).total, 1);
        let _ = std::fs::remove_dir_all(&root);
    }
}
