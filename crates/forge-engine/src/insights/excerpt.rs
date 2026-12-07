//! Log excerpts for the analysis agent (docs/design/self-improvement.md section 6): a short, readable
//! piece of a transcript around a message, at most [`MAX_CHARS`] characters, never an image. Secrets are
//! redacted by the caller's function.

use crate::model::{LogBody, LogEntry};
use std::io::{BufRead, BufReader};
use std::path::Path;

pub const MAX_CHARS: usize = 1500;
/// Excerpts one run may fetch.
pub const MAX_PER_RUN: u32 = 40;

/// What a link points at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// `#/runs/<run>?exec=<exec>[&msg=<seq>]`
    Execution { run: String, exec: Option<String>, msg: Option<u64> },
    /// `#/projects/<id>?msg=<seq>`
    ProjectChat { project: String, msg: Option<u64> },
    /// `#/overseer?msg=<seq>`
    Overseer { msg: Option<u64> },
}

fn query(q: &str, key: &str) -> Option<String> {
    q.split('&').find_map(|kv| kv.split_once('=').filter(|(k, _)| *k == key).map(|(_, v)| v.to_string()))
}

/// Parse a deep link of the format of docs/design/pins.md section 5.
pub fn parse_ref(r: &str) -> Result<Target, String> {
    let bad = || format!("`{r}` is not a link to a run, execution or chat message (like #/runs/<run>?exec=<exec>&msg=<seq>, #/projects/<id>?msg=<seq> or #/overseer?msg=<seq>)");
    let rest = r.trim().strip_prefix("#/").ok_or_else(bad)?;
    let (path, q) = rest.split_once('?').unwrap_or((rest, ""));
    let msg = query(q, "msg").map(|m| m.parse::<u64>().map_err(|_| bad())).transpose()?;
    let parts: Vec<&str> = path.split('/').collect();
    match parts.as_slice() {
        ["runs", run] if !run.is_empty() => Ok(Target::Execution { run: run.to_string(), exec: query(q, "exec"), msg }),
        ["projects", id] if !id.is_empty() => Ok(Target::ProjectChat { project: id.to_string(), msg }),
        ["overseer"] => Ok(Target::Overseer { msg }),
        _ => Err(bad()),
    }
}

/// All entries of a JSONL transcript (unparsable lines skipped).
pub fn read_entries(path: &Path) -> Vec<LogEntry> {
    let Ok(f) = std::fs::File::open(path) else { return vec![] };
    BufReader::new(f).lines().map_while(Result::ok).filter_map(|l| serde_json::from_str(&l).ok()).collect()
}

fn clip(s: &str, n: usize) -> String {
    let s = s.trim().replace('\n', " ");
    if s.chars().count() > n {
        format!("{}…", s.chars().take(n).collect::<String>())
    } else {
        s
    }
}

fn line(e: &LogEntry) -> Option<String> {
    let l = match &e.body {
        LogBody::UserMessage { text, author, .. } => format!("user{}: {}", author.as_deref().map(|a| format!(" ({a})")).unwrap_or_default(), clip(text, 300)),
        LogBody::AgentText { text } => format!("agent: {}", clip(text, 300)),
        LogBody::ToolUse { name, input, .. } => format!("tool {name}: {}", clip(&input.to_string(), 160)),
        LogBody::ToolResult { content, is_error, .. } => format!("result{}: {}", if *is_error { " (error)" } else { "" }, clip(content, 160)),
        LogBody::System { text } => format!("system: {}", clip(text, 160)),
        LogBody::AgentResult { subtype, num_turns, cost_usd, .. } => format!("turn ended ({subtype}, {num_turns} turns, ${cost_usd:.3})"),
        _ => return None,
    };
    Some(format!("#{} {l}", e.seq))
}

/// Render the entries around `msg` (up to five before and five after, the message itself first, then
/// its neighbours nearest first), or the last ten when there is no `msg`, as lines `#<seq> <what>` in
/// order, redacted by `redact` and cut to [`MAX_CHARS`]. An unknown `msg` gives nothing.
pub fn render(entries: &[LogEntry], msg: Option<u64>, redact: &dyn Fn(&str) -> String) -> String {
    let lines: Vec<String> = entries.iter().filter_map(line).collect();
    let seqs: Vec<u64> = entries.iter().filter(|e| line(e).is_some()).map(|e| e.seq).collect();
    let n = lines.len();
    let order: Vec<usize> = match msg {
        Some(m) => {
            let Some(c) = seqs.iter().position(|s| *s >= m) else { return String::new() };
            let mut o = vec![c];
            for d in 1..=5 {
                if c + d < n {
                    o.push(c + d);
                }
                if c >= d {
                    o.push(c - d);
                }
            }
            o
        }
        None => (n.saturating_sub(10)..n).rev().collect(),
    };
    let mut chosen: Vec<(usize, String)> = Vec::new();
    let mut used = 0;
    for i in order {
        let l = &lines[i];
        let cost = l.chars().count() + 1;
        if used + cost > MAX_CHARS {
            if chosen.is_empty() {
                // The message alone is longer than the limit: cut it.
                chosen.push((i, l.chars().take(MAX_CHARS - 1).collect()));
            }
            break;
        }
        used += cost;
        chosen.push((i, l.clone()));
    }
    chosen.sort_by_key(|(i, _)| *i);
    let text: String = chosen.into_iter().map(|(_, l)| l + "\n").collect();
    // Redaction can lengthen the text (`[redacted]`): keep the limit.
    redact(&text).chars().take(MAX_CHARS).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;

    fn e(seq: u64, body: LogBody) -> LogEntry {
        LogEntry { seq, ts: Utc::now(), body }
    }

    #[test]
    fn links_are_parsed_in_the_pins_format() {
        assert_eq!(parse_ref("#/runs/r1?exec=code%231&msg=7").unwrap(), Target::Execution { run: "r1".into(), exec: Some("code%231".into()), msg: Some(7) });
        assert_eq!(parse_ref("#/runs/r1").unwrap(), Target::Execution { run: "r1".into(), exec: None, msg: None });
        assert_eq!(parse_ref("#/projects/demo?msg=3").unwrap(), Target::ProjectChat { project: "demo".into(), msg: Some(3) });
        assert_eq!(parse_ref("#/overseer?msg=1").unwrap(), Target::Overseer { msg: Some(1) });
        for bad in ["", "runs/r1", "#/pages/x", "#/runs/", "#/runs/r1?msg=x", "#/projects/a/b"] {
            assert!(parse_ref(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn excerpts_are_short_redacted_and_text_only() {
        let entries: Vec<LogEntry> = (1..=30)
            .map(|i| e(i, LogBody::AgentText { text: format!("step {i} with key sk-ant-abcdefghij{}", "x".repeat(300)) }))
            .collect();
        let redact = |s: &str| s.replace("sk-ant-abcdefghij", "[redacted]");
        let x = render(&entries, Some(15), &redact);
        assert!(x.chars().count() <= MAX_CHARS);
        assert!(x.contains("#15 ") && !x.contains("sk-ant-") && x.contains("[redacted]"));
        assert!(!x.contains("#9 ") && !x.contains("#21 "), "{x}");
        // no msg: the end of the transcript; an unknown msg: nothing
        assert!(render(&entries, None, &redact).contains("#30 "));
        assert_eq!(render(&entries, Some(999), &redact), "");
        // images and other bodies are not rendered
        let imgs = vec![e(1, LogBody::UserMessage { text: "see [image-1]".into(), author: None, images: vec![], files: vec![], context: None, steer: false })];
        assert!(render(&imgs, None, &redact).contains("see [image-1]"));
    }
}
