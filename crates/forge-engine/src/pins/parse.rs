//! Typed refs: the one string form agents and the UI use to name what to pin (docs/design/pins.md
//! section 3.3), the GitHub URL parser (3.2) and the URL guard (11). Pure: no I/O, no network.
//!
//! Parsing checks syntax and what the caller's surface may say. Whether the target exists (a run
//! of the project, a message with that seq) is checked by the resolver, which has the registry and
//! the chats.

use super::{Caller, PinError, PinTarget, Scope, MAX_URL_CHARS, OVERSEER_CHAT};

/// What a ref parses to. `chat:last` and `chat:last-user` name the newest entry of a chat, which
/// only the resolver can find.
#[derive(Debug, Clone, PartialEq)]
pub enum Parsed {
    Target(PinTarget),
    ChatLast { chat: String, user_only: bool },
}

fn bad<T>(msg: impl Into<String>) -> Result<T, PinError> {
    Err(PinError::Invalid(msg.into()))
}

/// Query parameter names (exactly, or as a `_`-separated suffix) that carry secrets.
const SECRET_PARAMS: &[&str] = &["token", "access_token", "api_key", "apikey", "key", "secret", "sig", "signature", "password", "passwd", "code"];

fn secret_param(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    SECRET_PARAMS.iter().any(|s| n == *s || n.ends_with(&format!("_{s}")))
}

/// Split `scheme://rest` into (scheme lowercased, rest).
fn split_scheme(url: &str) -> Option<(String, &str)> {
    let (scheme, rest) = url.split_once("://")?;
    Some((scheme.to_ascii_lowercase(), rest))
}

/// The URL guard: http(s) only, no userinfo, no control characters or spaces, at most 2048
/// characters, and no query parameter that looks like a secret.
pub fn check_url(url: &str) -> Result<(), PinError> {
    if url.chars().count() > MAX_URL_CHARS {
        return bad(format!("the URL is longer than {MAX_URL_CHARS} characters"));
    }
    if url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return bad("the URL contains spaces or control characters");
    }
    let Some((scheme, rest)) = split_scheme(url) else { return bad("not a URL (expected http:// or https://)") };
    if scheme != "http" && scheme != "https" {
        return bad(format!("refused: only http and https URLs can be pinned, not `{scheme}:`"));
    }
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..end];
    if authority.is_empty() {
        return bad("the URL has no host");
    }
    if authority.contains('@') {
        return bad("refused: the URL contains credentials (user:password@)");
    }
    let no_frag = rest.split('#').next().unwrap_or("");
    if let Some((_, query)) = no_frag.split_once('?') {
        for pair in query.split('&') {
            let name = pair.split('=').next().unwrap_or("");
            if secret_param(&percent_decode(name)) {
                return bad(format!("refused: the URL has a `{}` query parameter, which looks like a secret", percent_decode(name)));
            }
        }
    }
    Ok(())
}

pub fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Some(v) = s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Percent-encode everything but unreserved characters (for hash routes).
pub fn percent_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn name_ok(s: &str) -> bool {
    !s.is_empty() && s.len() <= 100 && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

fn number(s: &str) -> Option<u64> {
    (!s.is_empty() && s.len() <= 12 && s.chars().all(|c| c.is_ascii_digit())).then(|| s.parse().ok()).flatten()
}

fn sha_ok(s: &str) -> bool {
    (7..=40).contains(&s.len()) && s.chars().all(|c| c.is_ascii_hexdigit())
}

/// `L10-L20`, `L10`, `L10C2-L20C8` -> [a, b].
fn lines_of(fragment: &str) -> Option<[u32; 2]> {
    let f = fragment.strip_prefix('L')?;
    let num = |s: &str| -> Option<u32> {
        let digits: String = s.chars().take_while(|c| c.is_ascii_digit()).collect();
        digits.parse().ok().filter(|n| *n > 0)
    };
    match f.split_once('-') {
        None => num(f).map(|a| [a, a]),
        Some((a, b)) => {
            let (a, b) = (num(a)?, num(b.strip_prefix('L').unwrap_or(b))?);
            Some(if a <= b { [a, b] } else { [b, a] })
        }
    }
}

/// Parse a `github.com` URL into a [`PinTarget::Github`]. `Ok(None)` when the host is not GitHub.
pub fn parse_github(url: &str) -> Result<Option<PinTarget>, PinError> {
    let Some((scheme, rest)) = split_scheme(url) else { return Ok(None) };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let host = rest[..end].to_ascii_lowercase();
    if scheme != "https" && scheme != "http" || (host != "github.com" && host != "www.github.com") {
        return Ok(None);
    }
    let after = &rest[end..];
    let (before_frag, fragment) = match after.split_once('#') {
        Some((a, f)) => (a, Some(f)),
        None => (after, None),
    };
    let path = before_frag.split('?').next().unwrap_or("");
    let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    if segs.len() < 2 {
        return bad("a GitHub URL needs an owner and a repository (github.com/<owner>/<repo>)");
    }
    let (owner, repo) = (segs[0], segs[1].strip_suffix(".git").unwrap_or(segs[1]));
    if !name_ok(owner) || !name_ok(repo) {
        return bad("invalid GitHub owner or repository name");
    }
    let tail = &segs[2..];
    let mut t = PinTarget::Github {
        url: String::new(),
        owner: owner.into(),
        repo: repo.into(),
        entity: "repo".into(),
        number: None,
        sha: None,
        r#ref: None,
        path: None,
        lines: None,
    };
    let mut keep_lines = false;
    if let PinTarget::Github { entity, number: num, sha, r#ref, path: p, lines, .. } = &mut t {
        match tail {
            ["issues", n, ..] if number(n).is_some() => {
                *entity = "issue".into();
                *num = number(n);
            }
            ["pull", n, "commits", s, ..] if number(n).is_some() && sha_ok(s) => {
                *entity = "commit".into();
                *num = number(n);
                *sha = Some(s.to_ascii_lowercase());
            }
            ["pull", n, ..] if number(n).is_some() => {
                *entity = "pr".into();
                *num = number(n);
            }
            ["commit", s, ..] if sha_ok(s) => {
                *entity = "commit".into();
                *sha = Some(s.to_ascii_lowercase());
            }
            ["discussions", n, ..] if number(n).is_some() => {
                *entity = "discussion".into();
                *num = number(n);
            }
            ["blob", r, file @ ..] if !file.is_empty() => {
                *entity = "file".into();
                *r#ref = Some(percent_decode(r));
                *p = Some(percent_decode(&file.join("/")));
                *lines = fragment.and_then(lines_of);
                keep_lines = lines.is_some();
            }
            ["tree", r, dir @ ..] => {
                *entity = "dir".into();
                *r#ref = Some(percent_decode(r));
                if !dir.is_empty() {
                    *p = Some(percent_decode(&dir.join("/")));
                }
            }
            ["releases", "tag", tag, ..] => {
                *entity = "release".into();
                *r#ref = Some(percent_decode(tag));
            }
            _ => {}
        }
    }
    let norm_path = match &t {
        // Entities that name one resource are cut after it; the rest keep their path.
        PinTarget::Github { entity, .. } if matches!(entity.as_str(), "issue" | "pr" | "discussion") => segs[..4].join("/"),
        PinTarget::Github { entity, sha: Some(_), .. } if entity == "commit" && tail[0] == "pull" => segs[..6].join("/"),
        PinTarget::Github { entity, .. } if entity == "commit" => segs[..4].join("/"),
        PinTarget::Github { entity, .. } if entity == "release" => segs[..5].join("/"),
        PinTarget::Github { entity, .. } if entity == "repo" && tail.is_empty() => format!("{owner}/{repo}"),
        _ => segs.join("/"),
    };
    let mut norm = format!("https://github.com/{norm_path}");
    if keep_lines {
        if let Some(f) = fragment {
            norm.push('#');
            norm.push_str(f);
        }
    }
    if let PinTarget::Github { url, .. } = &mut t {
        *url = norm;
    }
    Ok(Some(t))
}

/// A URL pin target: GitHub when the host is `github.com`, otherwise a plain URL. Applies the
/// URL guard.
pub fn parse_url(url: &str) -> Result<PinTarget, PinError> {
    let url = url.trim();
    check_url(url)?;
    match parse_github(url)? {
        Some(t) => Ok(t),
        None => Ok(PinTarget::Url { url: url.to_string() }),
    }
}

fn valid_run_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 64 && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

fn valid_exec_id(s: &str) -> bool {
    // `<node>#<activation>`, or `root` (the pipeline itself).
    (s == "root" || s.contains('#')) && s.len() <= 120 && s.chars().all(|c| !c.is_control() && !c.is_whitespace() && c != '/')
}

fn run_id(s: &str) -> Result<String, PinError> {
    if valid_run_id(s) { Ok(s.to_string()) } else { bad(format!("invalid run id `{s}`")) }
}

fn exec_id(s: &str) -> Result<String, PinError> {
    if valid_exec_id(s) { Ok(s.to_string()) } else { bad(format!("invalid execution id `{s}`")) }
}

fn seq(s: &str) -> Result<u64, PinError> {
    match s.trim().parse::<u64>() {
        Ok(n) if n > 0 => Ok(n),
        _ => bad(format!("invalid message number `{s}` (a positive integer)")),
    }
}

/// `<run>/<exec>` or, for a worker, `<exec>` alone (the current run).
fn run_exec(s: &str, caller: &Caller) -> Result<(String, String), PinError> {
    match s.split_once('/') {
        Some((r, e)) => Ok((run_id(r)?, exec_id(e)?)),
        None => match caller {
            Caller::Worker { run_id: r, .. } => Ok((r.clone(), exec_id(s)?)),
            _ => bad(format!("name the run: `<run>/<exec>` (a bare execution id only works for workers), got `{s}`")),
        },
    }
}

fn chat_of_scope(scope: &Scope) -> Result<String, PinError> {
    match scope {
        Scope::Project(p) => Ok(p.clone()),
        Scope::Overseer => bad("`chat:` in the overseer scope needs a deep link naming the project"),
    }
}

/// Parse a ref (docs/design/pins.md 3.3) for `caller` pinning in `scope`.
pub fn parse_ref(text: &str, scope: &Scope, caller: &Caller) -> Result<Parsed, PinError> {
    let text = text.trim();
    if text.is_empty() {
        return bad("empty ref");
    }
    if text.starts_with("http://") || text.starts_with("https://") {
        if let Some((_, frag)) = text.split_once('#') {
            if frag.starts_with("/projects/") || frag == "/overseer" || frag.starts_with("/overseer?") || frag.starts_with("/runs/") || frag == "/knowledge" || frag.starts_with("/knowledge?") {
                return parse_link(frag, scope);
            }
        }
        return parse_url(text).map(Parsed::Target);
    }
    if text.starts_with("#/") {
        return parse_link(&text[1..], scope);
    }
    // A bare absolute path is a file pin (`C:\Users\x\cv.pdf`, `/home/x/cv.pdf`).
    if crate::util::paths::is_absolute_str(text) {
        return parse_ref(&format!("file:{text}"), scope, caller);
    }
    // A bare relative path (`cv/draft/a.pdf`, `notes\a.md`) is a file pin inside the workspace.
    if !text.contains(':') && text.contains(['/', '\\', '.']) {
        return parse_ref(&format!("file:{text}"), scope, caller);
    }
    let Some((kind, arg)) = text.split_once(':') else { return bad(format!("unrecognised ref `{text}` (a URL, or `run:<id>`, `exec:<run>/<exec>`, `log:<run>/<exec>#<seq>`, `chat:<n>`)")) };
    let arg = arg.trim();
    match kind {
        "chat" => {
            match caller {
                Caller::Prime => {}
                Caller::Worker { .. } => return bad("workers have no chat; pin your own transcript with `log:`"),
                Caller::Overseer => return bad("the overseer pins project chat messages with a deep link naming the project (…#/projects/<id>?msg=<n>); `overseer-chat:<n>` is its own chat"),
                Caller::User => return bad("use the full link of the message (…#/projects/<id>?msg=<n>), not the short `chat:` form"),
            }
            let chat = chat_of_scope(scope)?;
            match arg {
                "last" => Ok(Parsed::ChatLast { chat, user_only: false }),
                "last-user" => Ok(Parsed::ChatLast { chat, user_only: true }),
                n => Ok(Parsed::Target(PinTarget::ChatMessage { chat, seq: seq(n)?, ts: None })),
            }
        }
        "overseer-chat" => {
            if !matches!(caller, Caller::Overseer) || !matches!(scope, Scope::Overseer) {
                return bad("`overseer-chat:` is for the overseer pinning in its own scope");
            }
            match arg {
                "last" => Ok(Parsed::ChatLast { chat: OVERSEER_CHAT.into(), user_only: false }),
                "last-user" => Ok(Parsed::ChatLast { chat: OVERSEER_CHAT.into(), user_only: true }),
                n => Ok(Parsed::Target(PinTarget::ChatMessage { chat: OVERSEER_CHAT.into(), seq: seq(n)?, ts: None })),
            }
        }
        "run" => Ok(Parsed::Target(PinTarget::Run { run_id: run_id(arg)? })),
        "exec" => {
            if arg.is_empty() {
                return match caller {
                    Caller::Worker { run_id, exec_id } => Ok(Parsed::Target(PinTarget::Execution { run_id: run_id.clone(), exec_id: exec_id.clone() })),
                    _ => bad("`exec:` needs `<run>/<exec>`; the short form is for workers"),
                };
            }
            let (run_id, exec_id) = run_exec(arg, caller)?;
            Ok(Parsed::Target(PinTarget::Execution { run_id, exec_id }))
        }
        "log" => {
            // `log:<seq>`, `log:<exec>#<seq>`, `log:<run>/<exec>#<seq>` (exec ids contain `#`).
            if let Ok(n) = arg.parse::<u64>() {
                return match caller {
                    Caller::Worker { run_id, exec_id } if n > 0 => Ok(Parsed::Target(PinTarget::LogEntry { run_id: run_id.clone(), exec_id: exec_id.clone(), seq: n, ts: None })),
                    Caller::Worker { .. } => bad("invalid message number 0"),
                    _ => bad("give the run: `log:<run>/<exec>#<seq>` (the short forms are for workers)"),
                };
            }
            let Some((head, n)) = arg.rsplit_once('#') else { return bad("`log:` needs a position: `log:<run>/<exec>#<seq>`") };
            let (run_id, exec_id) = run_exec(head, caller)?;
            Ok(Parsed::Target(PinTarget::LogEntry { run_id, exec_id, seq: seq(n)?, ts: None }))
        }
        "page" => {
            let (project, page_id) = project_and_id(arg, scope, "page", "page:<project>/<id>")?;
            Ok(Parsed::Target(PinTarget::Page { project, page_id }))
        }
        "note" => {
            // `note:<id>`, in the overseer's scope `note:<project>/<id>` or `note:global/<id>`.
            let (project, note_id) = match (scope, arg.split_once('/')) {
                (Scope::Project(p), None) => (Some(p.clone()), arg.to_string()),
                (Scope::Overseer, Some(("global", id))) => (None, id.to_string()),
                (Scope::Overseer, Some((p, id))) => (Some(p.to_string()), id.to_string()),
                (Scope::Project(_), Some(_)) => return bad("`note:<id>` takes the id of a note of this project (or a global one)"),
                (Scope::Overseer, None) => return bad("in the overseer's scope use `note:<project>/<id>` or `note:global/<id>`"),
            };
            Ok(Parsed::Target(PinTarget::Note { project, note_id: item_id(&note_id, "note")?, scope: "project".into() }))
        }
        "question" => {
            let (project, question_id) = project_and_id(arg, scope, "question", "question:<project>/<id>")?;
            if !is_question_id(&question_id) {
                return bad(format!("invalid question id `{question_id}` (like Q3)"));
            }
            Ok(Parsed::Target(PinTarget::Question { scope: project, question_id }))
        }
        "screenshot" => {
            // `screenshot:<scope>/<uuid>` (scope: `run:<id>`, a project id or `_overseer`); in a project also
            // `screenshot:<uuid>` for a shot of the project's own chat.
            let (shot_scope, id) = match (arg.rsplit_once('/'), scope) {
                (Some((s, id)), _) if !s.is_empty() => (s.to_string(), id),
                (None, Scope::Project(p)) => (p.clone(), arg),
                _ => return bad("`screenshot:` needs `<scope>/<id>` (scope: run:<id>, a project id or _overseer)"),
            };
            if crate::screenshot::store::valid_shot_file(&format!("{id}.png")).is_none() {
                return bad(format!("invalid screenshot id `{id}`"));
            }
            Ok(Parsed::Target(PinTarget::Screenshot { scope: shot_scope, shot_id: id.to_string() }))
        }
        "file" => {
            let Scope::Project(project) = scope else { return bad("file pins belong to a project's workspace: pin them in a project") };
            let url_form = file_url_path(arg);
            let arg = url_form.as_deref().unwrap_or(arg);
            let (path_part, lines) = match arg.split_once('#') {
                Some((p, frag)) => (p, Some(lines_of(frag).ok_or_else(|| PinError::Invalid(format!("invalid line range `#{frag}` (like #L10-L20)")))?)),
                None => (arg, None),
            };
            if crate::util::paths::is_absolute_str(path_part) {
                // An absolute path: checked against the project's allowed roots when it is pinned.
                let p = path_part.trim();
                if p.chars().any(char::is_control) || p.chars().count() > 1000 {
                    return bad("the file path has control characters or is longer than 1000 characters");
                }
                return Ok(Parsed::Target(PinTarget::File { project: project.clone(), path: p.to_string(), lines, rev: None }));
            }
            // `<path>@<rev>`: the last `@` starts a revision when what follows looks like one.
            let (path, rev) = match path_part.rsplit_once('@') {
                Some((p, r)) if !p.is_empty() && rev_ok(r) => (p, Some(r.to_string())),
                _ => (path_part, None),
            };
            Ok(Parsed::Target(PinTarget::File { project: project.clone(), path: check_workspace_path(path)?, lines, rev }))
        }
        "pipeline" | "worktree" => bad(format!("`{kind}:` pins are not supported yet")),
        _ => bad(format!("unrecognised ref `{text}`")),
    }
}

/// The path of a `file:` URL body (`///C:/x/a.pdf`, `//localhost/C:/x`, `/C:/x`, with `%20` escapes):
/// `None` when `arg` is not in URL form (a plain path, absolute or relative).
fn file_url_path(arg: &str) -> Option<String> {
    let rest = if let Some(r) = arg.strip_prefix("//") {
        // `//host/path`: an empty host or `localhost` means this machine.
        let r = r.strip_prefix("localhost").unwrap_or(r);
        if !r.starts_with('/') {
            return None;
        }
        r
    } else if arg.starts_with('/') && arg.as_bytes().get(2) == Some(&b':') && arg.as_bytes().get(1).is_some_and(u8::is_ascii_alphabetic) {
        arg
    } else {
        return None;
    };
    // Keep a `#L10` fragment out of the decoding.
    let (path, frag) = match rest.split_once('#') {
        Some((p, f)) => (p, Some(f)),
        None => (rest, None),
    };
    let mut path = percent_decode(path);
    let b = path.as_bytes();
    // `/C:/x` -> `C:/x`; a Unix path `/home/x` stays.
    if b.len() >= 3 && b[0] == b'/' && b[1].is_ascii_alphabetic() && b[2] == b':' {
        path.remove(0);
    }
    if let Some(f) = frag {
        path.push('#');
        path.push_str(f);
    }
    Some(path)
}

fn rev_ok(s: &str) -> bool {
    !s.is_empty() && s.len() <= 100 && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/'))
}

fn is_question_id(s: &str) -> bool {
    s.strip_prefix('Q').is_some_and(|n| !n.is_empty() && n.len() <= 9 && n.chars().all(|c| c.is_ascii_digit()))
}

/// Ids of pages and notes: plain names.
fn item_id(s: &str, what: &str) -> Result<String, PinError> {
    if !s.is_empty() && s.len() <= 80 && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')) {
        Ok(s.to_string())
    } else {
        bad(format!("invalid {what} id `{s}`"))
    }
}

/// `<id>` in a project's scope, `<project>/<id>` in the overseer's.
fn project_and_id(arg: &str, scope: &Scope, what: &str, overseer_form: &str) -> Result<(String, String), PinError> {
    match (scope, arg.split_once('/')) {
        (Scope::Project(p), None) => Ok((p.clone(), item_id(arg, what)?)),
        (Scope::Overseer, Some((p, id))) => Ok((item_id(p, "project")?, item_id(id, what)?)),
        (Scope::Project(_), Some(_)) => bad(format!("`{what}:<id>` names a {what} of this project")),
        (Scope::Overseer, None) => bad(format!("in the overseer's scope use `{overseer_form}`")),
    }
}

/// A path inside a workspace: relative, `/`-separated (backslashes are accepted and converted), no `..`,
/// no drive letters, no control characters, at most 500 characters.
pub fn check_workspace_path(path: &str) -> Result<String, PinError> {
    let p = path.trim().replace('\\', "/");
    if p.is_empty() || p.chars().count() > 500 {
        return bad("a file path is 1-500 characters");
    }
    if p.chars().any(char::is_control) {
        return bad("the file path contains control characters");
    }
    if p.starts_with('/') || p.as_bytes().get(1) == Some(&b':') {
        return bad("the file path must be relative to the project's workspace");
    }
    let mut parts = Vec::new();
    for seg in p.split('/') {
        match seg {
            "" | "." => {}
            ".." => return bad("the file path may not contain `..`"),
            s => parts.push(s),
        }
    }
    if parts.is_empty() {
        return bad("the file path is empty");
    }
    Ok(parts.join("/"))
}

/// A Forge hash route (`/projects/p?msg=42`, `/runs/r?exec=e&msg=7`, `/overseer?msg=3`).
fn parse_link(route: &str, scope: &Scope) -> Result<Parsed, PinError> {
    let (path, query) = route.split_once('?').unwrap_or((route, ""));
    let q = |name: &str| -> Option<String> {
        query.split('&').filter_map(|p| p.split_once('=')).find(|(k, _)| *k == name).map(|(_, v)| percent_decode(v))
    };
    let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    match segs.as_slice() {
        ["projects", p, rest @ ..] => {
            if let ["pages", page] = rest {
                if let Scope::Project(own) = scope {
                    if own != p {
                        return bad(format!("this link points into project `{p}`; pins of project `{own}` can only point into it"));
                    }
                }
                return Ok(Parsed::Target(PinTarget::Page { project: p.to_string(), page_id: item_id(&percent_decode(page), "page")? }));
            }
            if let ["knowledge"] = rest {
                if let Scope::Project(own) = scope {
                    if own != p {
                        return bad(format!("this link points into project `{p}`; pins of project `{own}` can only point into it"));
                    }
                }
                return match q("note") {
                    Some(n) => Ok(Parsed::Target(PinTarget::Note { project: Some(p.to_string()), note_id: item_id(&n, "note")?, scope: "project".into() })),
                    None => bad("a knowledge link needs `?note=<id>` to name a note"),
                };
            }
            if !rest.is_empty() {
                return bad("this Forge link isn't pinnable (a chat message link is `#/projects/<id>?msg=<n>`)");
            }
            if let Scope::Project(own) = scope {
                if own != p {
                    return bad(format!("this link points into project `{p}`; pins of project `{own}` can only point into it"));
                }
            }
            match q("msg") {
                Some(n) => Ok(Parsed::Target(PinTarget::ChatMessage { chat: p.to_string(), seq: seq(&n)?, ts: None })),
                None => bad("a project link needs `?msg=<n>` to name a chat message"),
            }
        }
        ["knowledge"] => match q("note") {
            Some(n) => Ok(Parsed::Target(PinTarget::Note { project: None, note_id: item_id(&n, "note")?, scope: "global".into() })),
            None => bad("a knowledge link needs `?note=<id>` to name a note"),
        },
        ["overseer"] => {
            if !matches!(scope, Scope::Overseer) {
                return bad("overseer chat messages can only be pinned in the overseer scope");
            }
            match q("msg") {
                Some(n) => Ok(Parsed::Target(PinTarget::ChatMessage { chat: OVERSEER_CHAT.into(), seq: seq(&n)?, ts: None })),
                None => bad("an overseer link needs `?msg=<n>`"),
            }
        }
        ["runs", r] => {
            let run_id = run_id(r)?;
            match (q("exec"), q("msg")) {
                (Some(e), Some(n)) => Ok(Parsed::Target(PinTarget::LogEntry { run_id, exec_id: exec_id(&e)?, seq: seq(&n)?, ts: None })),
                (Some(e), None) => Ok(Parsed::Target(PinTarget::Execution { run_id, exec_id: exec_id(&e)? })),
                (None, None) => Ok(Parsed::Target(PinTarget::Run { run_id })),
                (None, Some(_)) => bad("a log entry link needs `exec=` too"),
            }
        }
        _ => bad("not a pinnable Forge link"),
    }
}

#[cfg(test)]
mod tests;
