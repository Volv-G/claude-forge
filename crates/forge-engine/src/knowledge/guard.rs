//! What may be written to the knowledge base: size limits and secret detection.

use regex::Regex;
use std::sync::OnceLock;

pub const MAX_TITLE_CHARS: usize = 200;
pub const MAX_BODY_BYTES: usize = 20 * 1024;
pub const MAX_TAGS: usize = 20;
pub const MAX_TAG_CHARS: usize = 40;
pub const MAX_FILES: usize = 50;

fn patterns() -> &'static Vec<(&'static str, Regex)> {
    static P: OnceLock<Vec<(&'static str, Regex)>> = OnceLock::new();
    P.get_or_init(|| {
        let p = |name, re: &str| (name, Regex::new(re).unwrap());
        vec![
            p("an Anthropic API key (sk-ant-…)", r"sk-ant-[A-Za-z0-9_\-]{8,}"),
            p("an API key (sk-…)", r"\bsk-[A-Za-z0-9]{20,}"),
            p("a GitHub token (ghp_…)", r"\bgh[pousr]_[A-Za-z0-9]{20,}"),
            p("a GitHub token (github_pat_…)", r"\bgithub_pat_[A-Za-z0-9_]{20,}"),
            p("an AWS access key", r"\b(AKIA|ASIA)[0-9A-Z]{16}\b"),
            p("a Slack token", r"\bxox[abprs]-[A-Za-z0-9\-]{10,}"),
            p("a private key block", r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY"),
            p("a JSON web token", r"\beyJ[A-Za-z0-9_\-]{10,}\.eyJ[A-Za-z0-9_\-]{10,}\."),
            p("a bearer token", r"(?i)\bbearer\s+[A-Za-z0-9._~+/\-]{20,}"),
            p(
                "a credential assignment (password=…, secret=…, api_key=…)",
                r#"(?i)\b(password|passwd|pwd|secret|client_secret|api[_-]?key|access[_-]?key|auth[_-]?token|access[_-]?token|private[_-]?key)\b["']?\s*[=:]\s*["']?[^\s"'<>{}$()\[\]`,;]{6,}"#,
            ),
        ]
    })
}

/// The first kind of secret found in `text`, if any.
pub fn find_secret(text: &str) -> Option<&'static str> {
    patterns().iter().find(|(_, re)| re.is_match(text)).map(|(n, _)| *n)
}

/// `text` with every secret replaced by `[redacted]`.
pub fn redact(text: &str) -> String {
    patterns().iter().fold(text.to_string(), |t, (_, re)| re.replace_all(&t, "[redacted]").into_owned())
}

/// Lowercase, alphanumerics only, single spaces: for comparing titles.
pub fn normalize_title(t: &str) -> String {
    t.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ")
}

/// Trim, lowercase, dedupe; at most [`MAX_TAGS`] tags of [`MAX_TAG_CHARS`] characters.
pub fn clean_tags(tags: &[String]) -> anyhow::Result<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    for t in tags {
        let t = t.trim().to_lowercase();
        if t.is_empty() {
            continue;
        }
        if t.chars().count() > MAX_TAG_CHARS || t.chars().any(char::is_control) {
            anyhow::bail!("tag `{t}` is longer than {MAX_TAG_CHARS} characters or has control characters");
        }
        if !out.contains(&t) {
            out.push(t);
        }
    }
    if out.len() > MAX_TAGS {
        anyhow::bail!("at most {MAX_TAGS} tags per note");
    }
    Ok(out)
}

/// Validate a note's text fields: limits first, then secrets.
pub fn check_text(title: &str, body: &str, tags: &[String]) -> anyhow::Result<()> {
    if title.trim().is_empty() {
        anyhow::bail!("the title is empty");
    }
    if body.trim().is_empty() {
        anyhow::bail!("the body is empty");
    }
    if title.chars().count() > MAX_TITLE_CHARS {
        anyhow::bail!("the title is longer than {MAX_TITLE_CHARS} characters");
    }
    if body.len() > MAX_BODY_BYTES {
        anyhow::bail!("the body is larger than {} KB; split it into several focused notes", MAX_BODY_BYTES / 1024);
    }
    for (what, text) in std::iter::once(("title", title)).chain(std::iter::once(("body", body))).chain(tags.iter().map(|t| ("tag", t.as_str()))) {
        if let Some(kind) = find_secret(text) {
            anyhow::bail!(
                "refused: the {what} looks like it contains {kind}. Never record secrets; describe where the secret lives (file, env var, vault) instead."
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_are_found() {
        for s in [
            "key sk-ant-api03-abcdefghijklmnop",
            "token ghp_abcdefghijklmnopqrstuvwxyz0123456789",
            "AWS AKIAABCDEFGHIJKLMNOP here",
            "db password=hunter2hunter",
            "PASSWORD: \"s3cretvalue\"",
            "-----BEGIN RSA PRIVATE KEY-----\nabc",
            "Authorization: Bearer abcdefghijklmnopqrstuvwxyz123",
            "api_key = abcdef123456",
        ] {
            assert!(find_secret(s).is_some(), "{s}");
        }
    }

    #[test]
    fn ordinary_notes_pass() {
        for s in [
            "merge_worktree rebases onto main; set CARGO_TARGET_DIR to a shared dir",
            "The password field is optional; tokens are stored in tokens.json",
            "use `secret: <value>` placeholders",
            "see crates/forge-engine/src/chat.rs line 300",
        ] {
            assert!(find_secret(s).is_none(), "{s}");
        }
    }

    #[test]
    fn limits() {
        assert!(check_text("t", "b", &[]).is_ok());
        assert!(check_text(&"x".repeat(201), "b", &[]).unwrap_err().to_string().contains("title"));
        assert!(check_text("t", &"x".repeat(MAX_BODY_BYTES + 1), &[]).unwrap_err().to_string().contains("20 KB"));
        assert!(check_text("t", "password=abcdefgh", &[]).unwrap_err().to_string().contains("refused"));
        let many: Vec<String> = (0..21).map(|i| format!("t{i}")).collect();
        assert!(clean_tags(&many).is_err());
        assert_eq!(clean_tags(&[" A ".into(), "a".into(), "b".into()]).unwrap(), vec!["a", "b"]);
    }
}
