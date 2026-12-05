//! Optional GitHub metadata for pins, through the `gh` CLI (docs/design/pins.md section 3.2).
//!
//! If a `gh` binary is on PATH and `gh auth status` succeeds (checked once, cached for 10 minutes),
//! Forge asks for the title and state of an issue, pull request, discussion or commit. `gh` runs as
//! the Forge service account with that account's own login: Forge never sees or stores a token.
//! Arguments are fixed vectors built from validated owner/repo/number/sha values, never from raw
//! URL text; there is no shell, a 10 s timeout, and the output is clipped. Pinning never fails
//! because of `gh`: without it a pin is simply not enriched.

use super::{clip_chars, PinMeta, PinTarget, MAX_TITLE_CHARS};
use chrono::Utc;
use futures::future::BoxFuture;
use serde_json::Value;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long a `gh auth status` answer is trusted, and the least time between two refreshes of a pin.
pub const CACHE: Duration = Duration::from_secs(10 * 60);
/// Longest a `gh` call may take.
pub const TIMEOUT: Duration = Duration::from_secs(10);

/// Runs `gh` with these arguments; the output, or why it failed.
pub type Runner = Arc<dyn Fn(Vec<String>) -> BoxFuture<'static, Result<String, String>> + Send + Sync>;

fn real_runner() -> Runner {
    Arc::new(|args: Vec<String>| {
        Box::pin(async move {
            let Some(bin) = crate::process::which("gh") else { return Err("the gh CLI is not installed".to_string()) };
            let mut cmd = crate::process::command(bin);
            cmd.args(&args).stdin(std::process::Stdio::null());
            match tokio::time::timeout(TIMEOUT, cmd.output()).await {
                Err(_) => Err(format!("gh timed out after {} s", TIMEOUT.as_secs())),
                Ok(Err(e)) => Err(format!("can't run gh: {e}")),
                Ok(Ok(out)) if out.status.success() => Ok(String::from_utf8_lossy(&out.stdout).into_owned()),
                Ok(Ok(out)) => Err(clip_chars(String::from_utf8_lossy(&out.stderr).trim(), 200)),
            }
        }) as BoxFuture<'static, Result<String, String>>
    })
}

pub struct Gh {
    runner: Runner,
    available: Mutex<Option<(Instant, bool)>>,
}

fn name_ok(s: &str) -> bool {
    !s.is_empty() && s.len() <= 100 && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

fn sha_ok(s: &str) -> bool {
    (7..=40).contains(&s.len()) && s.chars().all(|c| c.is_ascii_hexdigit())
}

/// One line, no control characters, clipped.
fn clean(s: &str) -> String {
    let flat: String = s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    clip_chars(flat.split_whitespace().collect::<Vec<_>>().join(" ").as_str(), MAX_TITLE_CHARS)
}

const DISCUSSION_QUERY: &str = "query($o:String!,$r:String!,$n:Int!){repository(owner:$o,name:$r){discussion(number:$n){title closed}}}";

/// The `gh` arguments that fetch a target's metadata, or `None` for targets without any.
pub fn args_for(target: &PinTarget) -> Option<Vec<String>> {
    let PinTarget::Github { owner, repo, entity, number, sha, .. } = target else { return None };
    if !name_ok(owner) || !name_ok(repo) {
        return None;
    }
    let s = |x: &str| x.to_string();
    match (entity.as_str(), number, sha) {
        ("issue" | "pr", Some(n), _) => Some(vec![s("api"), format!("repos/{owner}/{repo}/issues/{n}")]),
        ("discussion", Some(n), _) => Some(vec![s("api"), s("graphql"), s("-f"), format!("query={DISCUSSION_QUERY}"), s("-f"), format!("o={owner}"), s("-f"), format!("r={repo}"), s("-F"), format!("n={n}")]),
        ("commit", _, Some(h)) if sha_ok(h) => Some(vec![s("api"), format!("repos/{owner}/{repo}/commits/{h}")]),
        _ => None,
    }
}

/// Read `gh`'s answer for `target` into a [`PinMeta`] (without `fetched_at`).
pub fn parse_output(target: &PinTarget, out: &str) -> Result<PinMeta, String> {
    let v: Value = serde_json::from_str(out).map_err(|e| format!("unexpected gh output: {e}"))?;
    let PinTarget::Github { entity, .. } = target else { return Err("not a GitHub target".into()) };
    match entity.as_str() {
        "issue" | "pr" => {
            let title = v["title"].as_str().map(clean);
            let merged = v["pull_request"]["merged_at"].as_str().is_some();
            let state = if merged { Some("merged".to_string()) } else { v["state"].as_str().map(|s| s.to_ascii_lowercase()) };
            Ok(PinMeta { title, state, ..Default::default() })
        }
        "discussion" => {
            let d = &v["data"]["repository"]["discussion"];
            if d.is_null() {
                return Err("discussion not found".into());
            }
            Ok(PinMeta { title: d["title"].as_str().map(clean), state: Some(if d["closed"].as_bool().unwrap_or(false) { "closed" } else { "open" }.into()), ..Default::default() })
        }
        "commit" => Ok(PinMeta { title: v["commit"]["message"].as_str().and_then(|m| m.lines().next()).map(clean), ..Default::default() }),
        _ => Err("nothing to fetch".into()),
    }
}

impl Gh {
    pub fn new() -> Arc<Gh> {
        Self::with_runner(real_runner())
    }

    pub fn with_runner(runner: Runner) -> Arc<Gh> {
        Arc::new(Gh { runner, available: Mutex::new(None) })
    }

    /// No `gh` at all (tests, or a deployment that doesn't want it).
    pub fn disabled() -> Arc<Gh> {
        Self::with_runner(Arc::new(|_| Box::pin(async { Err("gh is disabled".to_string()) }) as BoxFuture<'static, Result<String, String>>))
    }

    /// `gh` is installed and logged in (`gh auth status`), cached for [`CACHE`].
    pub async fn available(&self) -> bool {
        if let Some((at, ok)) = *self.available.lock().unwrap() {
            if at.elapsed() < CACHE {
                return ok;
            }
        }
        let ok = (self.runner)(vec!["auth".into(), "status".into()]).await.is_ok();
        *self.available.lock().unwrap() = Some((Instant::now(), ok));
        ok
    }

    /// What GitHub says about `target`. `None`: nothing to fetch for this target, or `gh` isn't
    /// available (the pin stays as it is). A failed call is `Some` with `error` set.
    pub async fn fetch(&self, target: &PinTarget) -> Option<PinMeta> {
        let args = args_for(target)?;
        if !self.available().await {
            return None;
        }
        let now = Some(Utc::now());
        Some(match (self.runner)(args).await.and_then(|out| parse_output(target, &out)) {
            Ok(meta) => PinMeta { fetched_at: now, ..meta },
            Err(e) => PinMeta { fetched_at: now, error: Some(clip_chars(&clean(&e), 200)), ..Default::default() },
        })
    }
}

#[cfg(test)]
mod tests;
