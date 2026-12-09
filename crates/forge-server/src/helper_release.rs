//! Where to download the grant helper: the newest `grant-helper-v*` release of the repository, resolved from the GitHub
//! API (cached briefly) so the UI's install command never points at a file name that does not exist. When GitHub cannot
//! be reached or has no such release, the answer falls back to the stable asset name
//! (`releases/latest/download/forge-grant-helper.exe`). Forge serves no binary; the URLs point at GitHub.

use serde_json::{json, Value};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const TAG_PREFIX: &str = "grant-helper-v";
/// A resolved answer is kept this long; a failed lookup is retried after the shorter time.
const TTL_OK: Duration = Duration::from_secs(600);
const TTL_FAIL: Duration = Duration::from_secs(60);

/// The newest grant-helper release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Release {
    pub tag: String,
    pub version: String,
}

/// `owner/repo` of a github.com repository URL, `None` for anything else.
pub(crate) fn repo_slug(url: &str) -> Option<String> {
    let rest = url
        .trim()
        .trim_start_matches("git+")
        .strip_prefix("https://github.com/")?;
    let mut it = rest.trim_end_matches('/').split('/');
    let owner = it.next()?;
    let repo = it.next()?.trim_end_matches(".git");
    let ok = |s: &str| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
    };
    (ok(owner) && ok(repo)).then(|| format!("{owner}/{repo}"))
}

/// The repository the helper is released from: `FORGE_GRANT_HELPER_REPO` (`owner/repo`) or this build's repository.
pub(crate) fn configured_repo() -> Option<String> {
    if let Ok(v) = std::env::var("FORGE_GRANT_HELPER_REPO") {
        if let Some(s) = repo_slug(&format!("https://github.com/{}", v.trim())) {
            return Some(s);
        }
    }
    repo_slug(env!("CARGO_PKG_REPOSITORY"))
}

fn version_key(v: &str) -> Vec<u64> {
    v.split(['.', '-'])
        .map(|p| p.parse::<u64>().unwrap_or(0))
        .collect()
}

fn valid_version(v: &str) -> bool {
    v.chars().next().is_some_and(|c| c.is_ascii_digit())
        && v.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+'))
}

/// The newest published, non-prerelease `grant-helper-v*` release in a GitHub "list releases" answer that carries the
/// versioned asset `forge-grant-helper-<version>.exe`.
pub(crate) fn pick_release(releases: &Value) -> Option<Release> {
    let mut best: Option<Release> = None;
    for r in releases.as_array()? {
        if r["draft"].as_bool() == Some(true) || r["prerelease"].as_bool() == Some(true) {
            continue;
        }
        let Some(tag) = r["tag_name"].as_str() else {
            continue;
        };
        let Some(version) = tag.strip_prefix(TAG_PREFIX) else {
            continue;
        };
        if !valid_version(version) {
            continue;
        }
        let want = format!("forge-grant-helper-{version}.exe");
        let has_asset = r["assets"]
            .as_array()
            .is_some_and(|a| a.iter().any(|x| x["name"].as_str() == Some(want.as_str())));
        if !has_asset {
            continue;
        }
        if best
            .as_ref()
            .is_none_or(|b| version_key(version) > version_key(&b.version))
        {
            best = Some(Release {
                tag: tag.to_string(),
                version: version.to_string(),
            });
        }
    }
    best
}

/// The answer for the UI. URLs are built here from the repository and tag, never taken from the API's answer.
pub(crate) fn answer(repo: &str, release: Option<&Release>) -> Value {
    let base = format!("https://github.com/{repo}/releases");
    match release {
        Some(r) => {
            let asset = format!("forge-grant-helper-{}.exe", r.version);
            json!({
                "repo": repo,
                "resolved": true,
                "version": r.version,
                "tag": r.tag,
                "asset_name": asset,
                "download_url": format!("{base}/download/{}/{asset}", r.tag),
                "sums_url": format!("{base}/download/{}/SHA256SUMS", r.tag),
                "release_page": format!("{base}/tag/{}", r.tag),
            })
        }
        None => json!({
            "repo": repo,
            "resolved": false,
            "version": null,
            "tag": null,
            "asset_name": "forge-grant-helper.exe",
            "download_url": format!("{base}/latest/download/forge-grant-helper.exe"),
            "sums_url": format!("{base}/latest/download/SHA256SUMS"),
            "release_page": format!("{base}/latest"),
        }),
    }
}

fn fetch(repo: &str) -> Option<Release> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(8)))
        .build()
        .into();
    let mut resp = agent
        .get(&format!(
            "https://api.github.com/repos/{repo}/releases?per_page=30"
        ))
        .header("Accept", "application/vnd.github+json")
        .header("User-Agent", "claude-forge")
        .call()
        .ok()?;
    let text = resp
        .body_mut()
        .with_config()
        .limit(4_000_000)
        .read_to_string()
        .ok()?;
    pick_release(&serde_json::from_str(&text).ok()?)
}

type Cache = Option<(Instant, String, Option<Release>)>;
static CACHE: Mutex<Cache> = Mutex::new(None);

/// The cached or freshly resolved answer for `repo`. Blocking (HTTP); call it from `spawn_blocking`.
pub(crate) fn resolve(repo: &str) -> Value {
    // `FORGE_GRANT_HELPER_OFFLINE=1`: never ask GitHub, answer with the stable-name fallback (tests, air-gapped hosts).
    if std::env::var_os("FORGE_GRANT_HELPER_OFFLINE").is_some_and(|v| v == "1") {
        return answer(repo, None);
    }
    if let Some((at, r, rel)) = CACHE.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        let ttl = if rel.is_some() { TTL_OK } else { TTL_FAIL };
        if r == repo && at.elapsed() < ttl {
            return answer(repo, rel.as_ref());
        }
    }
    let rel = fetch(repo);
    *CACHE.lock().unwrap_or_else(|e| e.into_inner()) =
        Some((Instant::now(), repo.to_string(), rel.clone()));
    answer(repo, rel.as_ref())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rel(tag: &str, assets: &[&str], extra: Value) -> Value {
        let mut v = json!({
            "tag_name": tag,
            "assets": assets.iter().map(|a| json!({"name": a})).collect::<Vec<_>>(),
        });
        for (k, x) in extra.as_object().unwrap() {
            v[k] = x.clone();
        }
        v
    }

    #[test]
    fn slug_of_github_urls() {
        assert_eq!(repo_slug("https://github.com/o/r").as_deref(), Some("o/r"));
        assert_eq!(
            repo_slug("git+https://github.com/o/r.git/").as_deref(),
            Some("o/r")
        );
        assert_eq!(repo_slug("https://example.com/o/r"), None);
        assert_eq!(repo_slug("https://github.com/o"), None);
        assert_eq!(repo_slug("https://github.com/o/r s"), None);
    }

    #[test]
    fn picks_the_newest_grant_helper_release_with_its_asset() {
        let list = json!([
            rel("v9.9.9", &["forge.zip"], json!({})),
            rel(
                "grant-helper-v0.1.10",
                &["forge-grant-helper-0.1.10.exe"],
                json!({})
            ),
            rel(
                "grant-helper-v0.1.2",
                &["forge-grant-helper-0.1.2.exe"],
                json!({})
            ),
            rel(
                "grant-helper-v0.2.0",
                &["forge-grant-helper-0.2.0.exe"],
                json!({"prerelease": true})
            ),
            rel(
                "grant-helper-v0.3.0",
                &["forge-grant-helper-0.3.0.exe"],
                json!({"draft": true})
            ),
            rel("grant-helper-v0.4.0", &["SHA256SUMS"], json!({})),
        ]);
        let r = pick_release(&list).unwrap();
        assert_eq!(r.version, "0.1.10");
        assert_eq!(r.tag, "grant-helper-v0.1.10");
    }

    #[test]
    fn nothing_usable_gives_none() {
        assert_eq!(pick_release(&json!([])), None);
        assert_eq!(pick_release(&json!({"message": "rate limited"})), None);
        assert_eq!(
            pick_release(&json!([rel(
                "grant-helper-v1.0;x",
                &["forge-grant-helper-1.0;x.exe"],
                json!({})
            )])),
            None
        );
    }

    #[test]
    fn answer_names_the_versioned_asset_or_falls_back_to_the_stable_name() {
        let r = Release {
            tag: "grant-helper-v0.1.2".into(),
            version: "0.1.2".into(),
        };
        let a = answer("o/r", Some(&r));
        assert_eq!(a["resolved"], true);
        assert_eq!(
            a["download_url"],
            "https://github.com/o/r/releases/download/grant-helper-v0.1.2/forge-grant-helper-0.1.2.exe"
        );
        assert_eq!(
            a["sums_url"],
            "https://github.com/o/r/releases/download/grant-helper-v0.1.2/SHA256SUMS"
        );
        let f = answer("o/r", None);
        assert_eq!(f["resolved"], false);
        assert_eq!(f["asset_name"], "forge-grant-helper.exe");
        assert_eq!(
            f["download_url"],
            "https://github.com/o/r/releases/latest/download/forge-grant-helper.exe"
        );
    }
}
