//! A structured reference to code that a chat message is about (a question from the VS Code
//! extension: path, line ranges, the selected code, branch/commit). Stored on the
//! `user_message` entry; [`CodeContext::render_for_agent`] is the one place that turns it
//! into the text Prime reads.

use serde::{Deserialize, Serialize};

/// Where the reference came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CodeSource {
    Vscode,
}

impl CodeSource {
    pub fn label(self) -> &'static str {
        match self {
            CodeSource::Vscode => "VS Code",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodeContext {
    pub source: CodeSource,
    /// Relative to the workspace or worktree root, forward slashes.
    pub path: String,
    /// Empty: the whole file.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ranges: Vec<CodeRange>,
    /// The editor's language id (`rust`, `typescript`, ...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// The commit the user's checkout is on (full or short sha).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    /// The file has uncommitted changes on the user's side.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dirty: bool,
    /// The Forge worktree id the client resolved its folder to, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodeRange {
    /// 1-based, inclusive.
    pub start_line: u32,
    pub end_line: u32,
    /// The selected text (capped by the client).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
}

/// Where Forge will look for the file: the main workspace or a worktree, resolved by the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaceInfo {
    /// The worktree id (`coder/x`); `None` for the main workspace.
    pub worktree: Option<String>,
    /// Its absolute path on the Forge machine.
    pub path: String,
    /// Its HEAD (short sha), when known.
    pub head: Option<String>,
}

pub const MAX_RANGES: usize = 20;
pub const MAX_CODE_BYTES: usize = 64 * 1024;
const MAX_PATH: usize = 1024;
const MAX_REF: usize = 200;

impl CodeRange {
    /// `12` or `12-20`.
    pub fn lines(&self) -> String {
        if self.start_line == self.end_line {
            self.start_line.to_string()
        } else {
            format!("{}-{}", self.start_line, self.end_line)
        }
    }
}

fn short_ref(v: &str, what: &str) -> Result<(), String> {
    if v.is_empty() || v.chars().count() > MAX_REF || v.chars().any(char::is_control) {
        return Err(format!("context.{what} must be 1-{MAX_REF} characters without control characters"));
    }
    Ok(())
}

impl CodeContext {
    /// Checks the shape: a relative normalised path, sane ranges and sizes.
    pub fn validate(&self) -> Result<(), String> {
        let p = &self.path;
        let bad_path = p.is_empty()
            || p.len() > MAX_PATH
            || p.starts_with('/')
            || p.contains('\\')
            || p.as_bytes().get(1) == Some(&b':')
            || p.chars().any(char::is_control)
            || p.split('/').any(|seg| seg.is_empty() || seg == "." || seg == "..");
        if bad_path {
            return Err("context.path must be a relative path with forward slashes, without `.`/`..` segments".into());
        }
        if self.ranges.len() > MAX_RANGES {
            return Err(format!("context.ranges: at most {MAX_RANGES}"));
        }
        let mut code = 0;
        for r in &self.ranges {
            if r.start_line == 0 || r.end_line < r.start_line {
                return Err("context.ranges: lines are 1-based and start_line <= end_line".into());
            }
            code += r.code.as_ref().map_or(0, String::len);
        }
        if code > MAX_CODE_BYTES {
            return Err(format!("context: at most {} KiB of code", MAX_CODE_BYTES / 1024));
        }
        if let Some(l) = &self.language {
            let ok = !l.is_empty() && l.len() <= 64 && l.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '+' | '.' | '-'));
            if !ok {
                return Err("context.language must be 1-64 characters: letters, digits, `_+.-`".into());
            }
        }
        for (v, what) in [(&self.branch, "branch"), (&self.commit, "commit"), (&self.worktree, "worktree")] {
            if let Some(v) = v {
                short_ref(v, what)?;
            }
        }
        Ok(())
    }

    /// `src/a.rs:12-20` per range, or the path alone for the whole file.
    pub fn refs(&self) -> Vec<String> {
        if self.ranges.is_empty() {
            vec![self.path.clone()]
        } else {
            self.ranges.iter().map(|r| format!("{}:{}", self.path, r.lines())).collect()
        }
    }

    /// The text Prime receives (after the `[author] ` prefix the chat adds): a header line
    /// with the reference and where to find it, the question, and one fenced block per range.
    pub fn render_for_agent(&self, question: &str, place: Option<&PlaceInfo>) -> String {
        let mut head = format!("(from {}) about ", self.source.label());
        if self.ranges.is_empty() {
            head.push_str(&format!("the file `{}`", self.path));
        } else {
            head.push_str(&self.refs().iter().map(|r| format!("`{r}`")).collect::<Vec<_>>().join(", "));
        }
        if let Some(l) = &self.language {
            head.push_str(&format!(" ({l})"));
        }
        match (&self.branch, &self.commit) {
            (Some(b), Some(c)) => head.push_str(&format!(", branch `{b}` @ {}", short(c))),
            (Some(b), None) => head.push_str(&format!(", branch `{b}`")),
            (None, Some(c)) => head.push_str(&format!(", commit {}", short(c))),
            (None, None) => {}
        }
        if self.dirty {
            head.push_str(", uncommitted local changes");
        }
        if let Some(p) = place {
            match &p.worktree {
                Some(w) => head.push_str(&format!("; in worktree `{w}` ({}", p.path)),
                None => head.push_str(&format!("; in the main workspace ({}", p.path)),
            }
            if let Some(h) = &p.head {
                head.push_str(&format!(", HEAD {}", short(h)));
            }
            head.push(')');
            let differs = matches!((&self.commit, &p.head), (Some(c), Some(h)) if !same_commit(c, h));
            if differs || self.dirty {
                head.push_str(". The user's copy differs from that checkout: the quoted code is what they see");
            }
        }
        let mut out = head;
        let question = question.trim();
        if !question.is_empty() {
            out.push('\n');
            out.push_str(question);
        }
        let lang = self.language.as_deref().unwrap_or("");
        for r in &self.ranges {
            let reference = format!("{}:{}", self.path, r.lines());
            match &r.code {
                Some(code) => {
                    let mut body = code.trim_end_matches(['\r', '\n']).to_string();
                    if r.truncated {
                        body.push_str("\n… (truncated)");
                    }
                    let fence = "`".repeat(longest_backtick_run(&body).max(2) + 1);
                    out.push_str(&format!("\n`{reference}`:\n{fence}{lang}\n{body}\n{fence}"));
                }
                None => out.push_str(&format!("\n`{reference}`: code not included (read the file)")),
            }
        }
        out
    }
}

fn short(sha: &str) -> &str {
    let end = sha.char_indices().nth(7).map_or(sha.len(), |(i, _)| i);
    &sha[..end]
}

/// Two shas name the same commit when one is a prefix of the other (short vs full).
fn same_commit(a: &str, b: &str) -> bool {
    let (a, b) = (a.to_ascii_lowercase(), b.to_ascii_lowercase());
    a.starts_with(&b) || b.starts_with(&a)
}

fn longest_backtick_run(s: &str) -> usize {
    let (mut best, mut cur) = (0, 0);
    for c in s.chars() {
        if c == '`' {
            cur += 1;
            best = best.max(cur);
        } else {
            cur = 0;
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(ranges: Vec<CodeRange>) -> CodeContext {
        CodeContext {
            source: CodeSource::Vscode,
            path: "src/retry.rs".into(),
            ranges,
            language: Some("rust".into()),
            branch: Some("feature/x".into()),
            commit: Some("1a2b3c4d5e6f".into()),
            dirty: false,
            worktree: None,
        }
    }

    fn range(start: u32, end: u32, code: Option<&str>) -> CodeRange {
        CodeRange { start_line: start, end_line: end, code: code.map(String::from), truncated: false }
    }

    #[test]
    fn validation() {
        assert!(ctx(vec![range(12, 20, Some("x"))]).validate().is_ok());
        assert!(ctx(vec![]).validate().is_ok(), "whole file");
        for bad in ["", "/etc/passwd", "C:/x.rs", "a\\b.rs", "../x.rs", "a/./b", "a//b", "a/", "a\nb"] {
            let mut c = ctx(vec![]);
            c.path = bad.into();
            assert!(c.validate().is_err(), "{bad:?}");
        }
        assert!(ctx(vec![range(0, 1, None)]).validate().is_err());
        assert!(ctx(vec![range(5, 4, None)]).validate().is_err());
        assert!(ctx((1..=21).map(|i| range(i, i, None)).collect()).validate().is_err());
        let big = "x".repeat(MAX_CODE_BYTES + 1);
        assert!(ctx(vec![range(1, 1, Some(&big))]).validate().is_err());
        let mut c = ctx(vec![]);
        c.language = Some("c++ <script>".into());
        assert!(c.validate().is_err());
        let mut c = ctx(vec![]);
        c.branch = Some("x\u{7}".into());
        assert!(c.validate().is_err());
        let mut c = ctx(vec![]);
        c.worktree = Some("w".repeat(201));
        assert!(c.validate().is_err());
    }

    #[test]
    fn renders_a_selection_with_its_place() {
        let mut c = ctx(vec![range(12, 20, Some("loop {\n    retry();\n}\n"))]);
        c.worktree = Some("coder/x".into());
        let place = PlaceInfo { worktree: Some("coder/x".into()), path: "C:/work/demo-wt/coder-x".into(), head: Some("1a2b3c4".into()) };
        let text = c.render_for_agent("Why does this retry twice?", Some(&place));
        assert_eq!(
            text,
            "(from VS Code) about `src/retry.rs:12-20` (rust), branch `feature/x` @ 1a2b3c4; in worktree `coder/x` (C:/work/demo-wt/coder-x, HEAD 1a2b3c4)\n\
             Why does this retry twice?\n\
             `src/retry.rs:12-20`:\n```rust\nloop {\n    retry();\n}\n```"
        );
    }

    #[test]
    fn renders_one_line_several_ranges_and_the_whole_file() {
        let one = ctx(vec![range(7, 7, Some("let x = 1;"))]).render_for_agent("q", None);
        assert!(one.starts_with("(from VS Code) about `src/retry.rs:7` (rust)"), "{one}");
        let multi = ctx(vec![range(1, 2, Some("a")), range(10, 12, Some("b"))]).render_for_agent("q", None);
        assert!(multi.contains("about `src/retry.rs:1-2`, `src/retry.rs:10-12`"), "{multi}");
        assert_eq!(multi.matches("```rust").count(), 2);
        let mut whole = ctx(vec![]);
        whole.language = None;
        whole.branch = None;
        whole.commit = None;
        let whole = whole.render_for_agent("what is this?", None);
        assert_eq!(whole, "(from VS Code) about the file `src/retry.rs`\nwhat is this?");
    }

    #[test]
    fn truncated_and_omitted_code() {
        let mut r = range(1, 400, Some("fn a() {}"));
        r.truncated = true;
        let text = ctx(vec![r, range(500, 600, None)]).render_for_agent("q", None);
        assert!(text.contains("fn a() {}\n… (truncated)\n```"), "{text}");
        assert!(text.contains("`src/retry.rs:500-600`: code not included (read the file)"), "{text}");
    }

    #[test]
    fn fences_are_longer_than_backticks_in_the_code() {
        let text = ctx(vec![range(1, 3, Some("let s = \"```\";\n````"))]).render_for_agent("q", None);
        assert!(text.contains("\n`````rust\n"), "{text}");
        assert!(text.ends_with("\n`````"), "{text}");
    }

    #[test]
    fn says_when_the_users_copy_differs() {
        let place = PlaceInfo { worktree: None, path: "C:/work/demo-app".into(), head: Some("1a2b3c4".into()) };
        let same = ctx(vec![]).render_for_agent("q", Some(&place));
        assert!(same.contains("; in the main workspace (C:/work/demo-app, HEAD 1a2b3c4)") && !same.contains("differs"), "{same}");
        let mut other = ctx(vec![]);
        other.commit = Some("ffff000".into());
        assert!(other.render_for_agent("q", Some(&place)).contains("the quoted code is what they see"));
        let mut dirty = ctx(vec![]);
        dirty.dirty = true;
        let text = dirty.render_for_agent("q", Some(&place));
        assert!(text.contains(", uncommitted local changes;") && text.contains("differs"), "{text}");
    }

    #[test]
    fn serde_shape() {
        let c: CodeContext = serde_json::from_value(serde_json::json!({
            "source": "vscode", "path": "a.rs", "ranges": [{"start_line": 1, "end_line": 2, "code": "x"}]
        }))
        .unwrap();
        assert_eq!(c.ranges[0].lines(), "1-2");
        assert!(!c.dirty && c.language.is_none());
        let v = serde_json::to_value(&c).unwrap();
        assert_eq!(v, serde_json::json!({"source": "vscode", "path": "a.rs", "ranges": [{"start_line": 1, "end_line": 2, "code": "x"}]}));
        assert!(serde_json::from_value::<CodeContext>(serde_json::json!({"source": "emacs", "path": "a"})).is_err());
    }
}
