//! Claude Code runtime: runs `claude -p` with stream-json input and output.
//!
//! * The prompt and any follow-up messages are written to stdin as stream-json
//!   user messages; stdin is closed once every message has been answered, which
//!   ends the process.
//! * New sessions get a pre-assigned `--session-id` so the UI can show it
//!   immediately; `resume` continues an existing session (optionally forked).
//! * Declared outputs are requested through `--json-schema`; the validated
//!   object arrives as `structured_output` on the `result` event.

use super::usage_limit;
use super::{AgentError, AgentIo, AgentMessage, AgentRequest, AgentResult, AgentRuntime, PromptImage};
use crate::model::LogBody;
use crate::process;
use crate::types::usage_limit::{LimitScope, UsageLimit};
use chrono::{DateTime, Utc};
use chrono_tz::Tz;
use futures::future::BoxFuture;
use futures::FutureExt;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

pub struct ClaudeCodeRuntime {
    bin: PathBuf,
    strip_api_key: bool,
    /// How long the process may live on after the final `result` event before the turn is
    /// ended and its process tree killed (a background shell keeps Claude Code alive).
    exit_grace: std::time::Duration,
}

/// Default grace period after the final `result` event; `FORGE_RESULT_EXIT_GRACE_SECS` overrides it.
const DEFAULT_EXIT_GRACE: std::time::Duration = std::time::Duration::from_secs(10);

/// Environment variables set by a parent Claude Code session that must not
/// leak into child sessions (they would make the child think it is nested).
fn is_parent_session_var(key: &str) -> bool {
    const KEEP_PREFIXES: &[&str] = &["CLAUDE_CODE_USE_", "CLAUDE_CODE_SKIP_"];
    const KEEP: &[&str] = &["CLAUDE_CODE_GIT_BASH_PATH", "CLAUDE_CODE_OAUTH_TOKEN", "CLAUDE_CODE_MAX_OUTPUT_TOKENS"];
    let k = key.to_ascii_uppercase();
    if KEEP.contains(&k.as_str()) || KEEP_PREFIXES.iter().any(|p| k.starts_with(p)) {
        return false;
    }
    k == "CLAUDECODE" || k == "CLAUDE_PID" || k == "CLAUDE_EFFORT" || k.starts_with("CLAUDE_AGENT_SDK") || k.starts_with("CLAUDE_CODE_")
}

impl ClaudeCodeRuntime {
    pub fn new(bin: PathBuf, strip_api_key: bool) -> Self {
        let exit_grace = std::env::var("FORGE_RESULT_EXIT_GRACE_SECS")
            .ok()
            .and_then(|v| v.trim().parse::<f64>().ok())
            .filter(|s| s.is_finite() && *s >= 0.0)
            .map(std::time::Duration::from_secs_f64)
            .unwrap_or(DEFAULT_EXIT_GRACE);
        ClaudeCodeRuntime { bin, strip_api_key, exit_grace }
    }

    /// Set the grace period after the final `result` event (see `exit_grace`).
    pub fn with_exit_grace(mut self, grace: std::time::Duration) -> Self {
        self.exit_grace = grace;
        self
    }

    pub fn bin(&self) -> &Path {
        &self.bin
    }

    /// Find the Claude Code binary: explicit path, `FORGE_CLAUDE_BIN`, `PATH`,
    /// `~/.local/bin`, then the newest VS Code / Cursor extension bundle.
    pub fn detect(explicit: Option<PathBuf>) -> Option<PathBuf> {
        if let Some(p) = explicit {
            return Some(p);
        }
        if let Ok(p) = std::env::var("FORGE_CLAUDE_BIN") {
            return Some(PathBuf::from(p));
        }
        if let Some(p) = process::which("claude") {
            return Some(p);
        }
        let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from)?;
        let exe = if cfg!(windows) { "claude.exe" } else { "claude" };
        let local = home.join(".local").join("bin").join(exe);
        if local.is_file() {
            return Some(local);
        }
        let mut best: Option<(Vec<u64>, PathBuf)> = None;
        for ext_root in [".vscode", ".vscode-insiders", ".cursor", ".windsurf"] {
            let Ok(entries) = std::fs::read_dir(home.join(ext_root).join("extensions")) else { continue };
            for e in entries.flatten() {
                let name = e.file_name().to_string_lossy().to_string();
                let Some(rest) = name.strip_prefix("anthropic.claude-code-") else { continue };
                let candidate = e.path().join("resources").join("native-binary").join(exe);
                if !candidate.is_file() {
                    continue;
                }
                let version: Vec<u64> = rest.split(['-', '.']).map_while(|p| p.parse().ok()).collect();
                if best.as_ref().is_none_or(|(v, _)| version > *v) {
                    best = Some((version, candidate));
                }
            }
        }
        best.map(|(_, p)| p)
    }

    fn build_args(req: &AgentRequest, new_session_id: Option<&str>, prompt_file: Option<&Path>) -> Vec<String> {
        let mut args: Vec<String> = ["-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        match (&req.resume, new_session_id) {
            (Some(id), _) => {
                args.extend(["--resume".into(), id.clone()]);
                if req.fork {
                    args.push("--fork-session".into());
                }
            }
            (None, Some(id)) => args.extend(["--session-id".into(), id.to_string()]),
            (None, None) => {}
        }
        let mut opt = |flag: &str, v: &Option<String>| {
            if let Some(v) = v.as_ref().filter(|v| !v.trim().is_empty()) {
                args.push(flag.into());
                args.push(v.clone());
            }
        };
        opt("--model", &req.model);
        opt("--effort", &req.effort);
        opt("--permission-mode", &req.permission_mode);
        opt("--name", &req.session_name);
        for d in &req.add_dirs {
            args.extend(["--add-dir".into(), d.display().to_string()]);
        }
        if let Some(f) = prompt_file {
            args.extend(["--append-system-prompt-file".into(), f.display().to_string()]);
        }
        if !req.allowed_tools.is_empty() {
            args.push("--allowedTools".into());
            args.push(req.allowed_tools.join(","));
        }
        if !req.disallowed_tools.is_empty() {
            args.push("--disallowedTools".into());
            args.push(req.disallowed_tools.join(","));
        }
        if let Some(n) = req.max_turns {
            args.extend(["--max-turns".into(), n.to_string()]);
        }
        if let Some(b) = req.max_budget_usd {
            args.extend(["--max-budget-usd".into(), b.to_string()]);
        }
        if let Some(schema) = &req.output_schema {
            args.extend(["--json-schema".into(), schema.to_string()]);
        }
        // Nobody can answer an interactive permission prompt in headless mode:
        // deny anything that would prompt (the permission mode and allowed
        // tools still decide everything else) instead of stalling the node.
        if !req.extra_args.iter().any(|a| a.starts_with("--permission-prompts")) {
            args.extend(["--permission-prompts".into(), "none".into()]);
        }
        args.extend(req.extra_args.iter().cloned());
        args
    }
}

/// Windows rejects command lines over 32,767 chars (os error 206); stay below.
const MAX_COMMAND_LINE: usize = 30_000;

/// Fail clearly (naming the biggest argument's flag) if the command line would
/// be too long to spawn.
fn check_command_line(bin: &Path, args: &[String]) -> Result<(), String> {
    let total: usize = bin.as_os_str().len() + args.iter().map(|a| a.len() + 3).sum::<usize>();
    if total <= MAX_COMMAND_LINE {
        return Ok(());
    }
    let (i, big) = args.iter().enumerate().max_by_key(|(_, a)| a.len()).unwrap();
    let name = if i > 0 { args[i - 1].as_str() } else { big.as_str() };
    let name: String = name.chars().take(40).collect();
    Err(format!(
        "command line too long ({total} chars, limit {MAX_COMMAND_LINE}); largest argument is the value of `{name}` ({} chars)",
        big.len()
    ))
}

/// A system-prompt file that is removed when dropped (session end, error, cancel).
struct PromptFile(PathBuf);

impl PromptFile {
    /// Writes `text` as UTF-8 (no BOM) to a unique file under `dir`.
    fn create(dir: &Path, text: &str) -> std::io::Result<PromptFile> {
        std::fs::create_dir_all(dir)?;
        let path = dir.join(format!("forge-system-prompt-{}.md", uuid::Uuid::new_v4()));
        std::fs::write(&path, text.as_bytes())?;
        Ok(PromptFile(path))
    }
}

impl Drop for PromptFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// A stream-json user message; with images, the content is the text followed
/// by each image, introduced by its label so the text's `[image-1]` resolves.
fn user_message_with_images(text: &str, images: &[PromptImage]) -> String {
    if images.is_empty() {
        return json!({"type": "user", "message": {"role": "user", "content": text}}).to_string();
    }
    let mut content = vec![json!({"type": "text", "text": text})];
    for img in images {
        content.push(json!({"type": "text", "text": format!("[{}]:", img.label)}));
        content.push(json!({"type": "image", "source": {"type": "base64", "media_type": img.media_type, "data": img.data}}));
    }
    json!({"type": "user", "message": {"role": "user", "content": content}}).to_string()
}

/// The context size a model call implies: its input tokens, cached ones included.
pub(crate) fn context_tokens_of(usage: Option<&Value>) -> Option<u64> {
    let u = usage?;
    let get = |k: &str| u.get(k).and_then(Value::as_u64);
    let total = get("input_tokens").unwrap_or(0) + get("cache_read_input_tokens").unwrap_or(0) + get("cache_creation_input_tokens").unwrap_or(0);
    (total > 0).then_some(total)
}

fn truncate(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n… [truncated {} bytes]", &s[..end], s.len() - end)
}

fn tool_result_text(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(items) => items
            .iter()
            .map(|i| match i.get("type").and_then(Value::as_str) {
                Some("text") => i.get("text").and_then(Value::as_str).unwrap_or("").to_string(),
                Some(other) => format!("[{other}]"),
                None => i.to_string(),
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

impl AgentRuntime for ClaudeCodeRuntime {
    fn name(&self) -> &'static str {
        super::DEFAULT_RUNTIME
    }

    fn describe(&self) -> String {
        self.bin.display().to_string()
    }

    fn run<'a>(&'a self, req: AgentRequest, io: AgentIo) -> BoxFuture<'a, Result<AgentResult, AgentError>> {
        async move {
            let AgentIo { sink, mut input, cancel } = io;
            let new_session_id = req.resume.is_none().then(|| uuid::Uuid::new_v4().to_string());
            // The system prompt can be huge: pass it as a file, not an argument.
            let prompt_file = match req.system_prompt.as_ref().filter(|p| !p.trim().is_empty()) {
                Some(text) => Some(
                    PromptFile::create(&std::env::temp_dir().join("forge-prompts"), text)
                        .map_err(|e| AgentError::Failed(format!("failed to write system prompt file: {e}")))?,
                ),
                None => None,
            };
            let args = Self::build_args(&req, new_session_id.as_deref(), prompt_file.as_ref().map(|f| f.0.as_path()));
            check_command_line(&self.bin, &args).map_err(AgentError::Failed)?;

            let mut cmd = process::command(&self.bin);
            cmd.args(&args)
                .current_dir(&req.cwd)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            for (k, _) in std::env::vars_os() {
                let key = k.to_string_lossy();
                if is_parent_session_var(&key) || (self.strip_api_key && key.eq_ignore_ascii_case("ANTHROPIC_API_KEY")) {
                    cmd.env_remove(&k);
                }
            }
            for (k, v) in &req.env {
                cmd.env(k, v);
            }

            let mut shown_args = args.clone();
            if let Some(i) = shown_args.iter().position(|a| a == "--json-schema") {
                if let Some(s) = shown_args.get_mut(i + 1) {
                    *s = "<schema>".into();
                }
            }
            sink.log(LogBody::System {
                text: format!("$ {} {}", self.bin.display(), process::display_command_line(&shown_args)),
            });

            let (mut child, group) = process::spawn(&mut cmd)
                .map_err(|e| AgentError::Failed(format!("failed to start {}: {e}", self.bin.display())))?;
            let pid = child.id();
            sink.update_agent(|a| {
                a.pid = pid;
                a.accepts_input = true;
                a.cwd = Some(req.cwd.display().to_string());
                if let Some(id) = &new_session_id {
                    a.session_id = Some(id.clone());
                } else {
                    a.session_id = req.resume.clone();
                }
                a.model = req.model.clone().or(a.model.take());
                a.effort = req.effort.clone();
                a.permission_mode = req.permission_mode.clone();
            });

            let mut stdin = child.stdin.take();
            let stdout = child.stdout.take().expect("piped stdout");
            let stderr = child.stderr.take().expect("piped stderr");

            let stderr_tail: Arc<Mutex<VecDeque<String>>> = Arc::new(Mutex::new(VecDeque::new()));
            let stderr_task = {
                let tail = stderr_tail.clone();
                let sink = sink.clone();
                tokio::spawn(crate::process::pump_lines(stderr, move |text| {
                    let line = text.trim_end().to_string();
                    if line.is_empty() {
                        return;
                    }
                    sink.log(LogBody::Stderr { text: line.clone() });
                    let mut t = tail.lock().unwrap();
                    t.push_back(line);
                    if t.len() > 20 {
                        t.pop_front();
                    }
                }))
            };

            if let Some(w) = stdin.as_mut() {
                let line = user_message_with_images(&req.prompt, &req.images) + "\n";
                if let Err(e) = w.write_all(line.as_bytes()).await {
                    group.kill().await;
                    return Err(AgentError::Failed(format!("failed to send prompt: {e}")));
                }
                let _ = w.flush().await;
                sink.log(LogBody::UserMessage { text: req.prompt.clone(), author: None, images: vec![], files: vec![], context: None, steer: false });
            }

            let mut reader = BufReader::new(stdout);
            let mut buf = Vec::new();
            let mut last_result: Option<AgentResult> = None;
            let mut last_context: Option<u64> = None;
            let mut costs = super::ResultCosts::default();
            let mut session_id = new_session_id.clone().or(req.resume.clone());
            let mut input_open = true;
            let mut watch = LimitWatch::default();
            // The usage limit the last result amounts to, if any.
            let mut limit: Option<UsageLimit> = None;
            let local = crate::util::time::local_tz();
            // Background shell commands the stream reported, and when the process must have exited by.
            let mut background: Vec<String> = Vec::new();
            let mut exit_deadline: Option<tokio::time::Instant> = None;

            loop {
                // NB: `buf` is only cleared after a complete line was consumed:
                // `read_until` keeps partial data in `buf` when another select
                // branch wins, so clearing at the top would drop bytes.
                tokio::select! {
                    _ = cancel.cancelled() => {
                        sink.log(LogBody::System { text: "cancelling agent session".into() });
                        group.kill().await;
                        let _ = child.wait().await;
                        sink.update_agent(|a| a.accepts_input = false);
                        return Err(AgentError::Cancelled);
                    }
                    _ = tokio::time::sleep_until(exit_deadline.unwrap_or_else(tokio::time::Instant::now)), if exit_deadline.is_some() => {
                        // The turn is over but the process lives on: a background command it started keeps it
                        // alive. Stop the tree and finish the turn with its result.
                        let named = if background.is_empty() {
                            String::new()
                        } else {
                            format!(" ({})", background.join("; "))
                        };
                        sink.log(LogBody::System {
                            text: format!(
                                "the agent process was still running {}s after its final result, probably because of background commands{named}; they were stopped and the turn ends with its result",
                                self.exit_grace.as_secs_f64()
                            ),
                        });
                        group.kill().await;
                        break;
                    }
                    msg = input.recv(), if input_open && stdin.is_some() => {
                        match msg {
                            Some(msg) => {
                                if let Some(w) = stdin.as_mut() {
                                    let line = user_message_with_images(&msg.text, &msg.images) + "\n";
                                    if w.write_all(line.as_bytes()).await.is_ok() {
                                        let _ = w.flush().await;
                                        sink.log(LogBody::UserMessage { text: msg.text, author: None, images: vec![], files: vec![], context: None, steer: true });
                                    } else {
                                        sink.log(LogBody::System { text: "could not deliver message: session input is closed".into() });
                                    }
                                }
                            }
                            None => input_open = false,
                        }
                    }
                    read = reader.read_until(b'\n', &mut buf) => {
                        match read {
                            Ok(0) | Err(_) => break,
                            Ok(_) => {}
                        }
                        if buf.last() != Some(&b'\n') {
                            // EOF without trailing newline is handled by the next read returning 0.
                            continue;
                        }
                        let line = String::from_utf8_lossy(&buf).trim().to_string();
                        buf.clear();
                        if line.is_empty() { continue; }
                        sink.raw(&line);
                        let Ok(ev) = serde_json::from_str::<Value>(&line) else {
                            sink.log(LogBody::Stdout { text: line });
                            continue;
                        };
                        if let Some(id) = ev.get("session_id").and_then(Value::as_str) {
                            if session_id.as_deref() != Some(id) {
                                session_id = Some(id.to_string());
                                let id = id.to_string();
                                sink.update_agent(|a| a.session_id = Some(id));
                            }
                        }
                        if let Some(warning) = watch.observe(&ev, Utc::now(), local) {
                            sink.log(LogBody::System { text: warning });
                        }
                        match ev.get("type").and_then(Value::as_str) {
                            Some("system") => {
                                if ev.get("subtype").and_then(Value::as_str) == Some("init") {
                                    let model = ev.get("model").and_then(Value::as_str).map(String::from);
                                    let cwd = ev.get("cwd").and_then(Value::as_str).map(String::from);
                                    let pm = ev.get("permissionMode").and_then(Value::as_str).map(String::from);
                                    sink.log(LogBody::AgentInit {
                                        session_id: session_id.clone().unwrap_or_default(),
                                        model: model.clone(),
                                        cwd: cwd.clone(),
                                    });
                                    sink.update_agent(|a| {
                                        a.model = model.or(a.model.take());
                                        a.cwd = cwd.or(a.cwd.take());
                                        a.permission_mode = pm.or(a.permission_mode.take());
                                    });
                                } else if let Some(sub) = ev.get("subtype").and_then(Value::as_str) {
                                    if sub == "compact_boundary" {
                                        sink.log(LogBody::System { text: "context compacted".into() });
                                    }
                                }
                            }
                            Some("assistant") => {
                                if let Some(t) = context_tokens_of(ev.pointer("/message/usage")) {
                                    last_context = Some(t);
                                }
                                // A message the CLI made up (e.g. the usage-limit text) is not the agent's.
                                let synthetic = ev.pointer("/message/model").and_then(Value::as_str) == Some("<synthetic>");
                                let blocks = ev.pointer("/message/content").and_then(Value::as_array).cloned().unwrap_or_default();
                                for b in blocks {
                                    match b.get("type").and_then(Value::as_str) {
                                        Some("text") => {
                                            let t = b.get("text").and_then(Value::as_str).unwrap_or("");
                                            if !t.trim().is_empty() {
                                                sink.log(if synthetic { LogBody::System { text: t.to_string() } } else { LogBody::AgentText { text: t.to_string() } });
                                            }
                                        }
                                        Some("thinking") => {
                                            let t = b.get("thinking").and_then(Value::as_str).unwrap_or("");
                                            if !t.trim().is_empty() {
                                                sink.log(LogBody::AgentThinking { text: t.to_string() });
                                            }
                                        }
                                        Some("tool_use") | Some("server_tool_use") => {
                                            if b.pointer("/input/run_in_background").and_then(Value::as_bool) == Some(true) {
                                                let what = b
                                                    .pointer("/input/description")
                                                    .or_else(|| b.pointer("/input/command"))
                                                    .and_then(Value::as_str)
                                                    .unwrap_or("background command");
                                                background.push(truncate(what, 120));
                                            }
                                            sink.log(LogBody::ToolUse {
                                                id: b.get("id").and_then(Value::as_str).unwrap_or("").to_string(),
                                                name: b.get("name").and_then(Value::as_str).unwrap_or("").to_string(),
                                                input: b.get("input").cloned().unwrap_or(Value::Null),
                                            });
                                        }
                                        _ => {}
                                    }
                                }
                            }
                            Some("user") => {
                                if let Some(blocks) = ev.pointer("/message/content").and_then(Value::as_array) {
                                    for b in blocks {
                                        if b.get("type").and_then(Value::as_str) == Some("tool_result") {
                                            sink.log(LogBody::ToolResult {
                                                tool_use_id: b.get("tool_use_id").and_then(Value::as_str).unwrap_or("").to_string(),
                                                content: truncate(&tool_result_text(b.get("content").unwrap_or(&Value::Null)), 16_000),
                                                is_error: b.get("is_error").and_then(Value::as_bool).unwrap_or(false),
                                            });
                                        }
                                    }
                                }
                            }
                            Some("result") => {
                                let cumulative = ev.get("total_cost_usd").and_then(Value::as_f64).unwrap_or(0.0);
                                // Only a continued session carries over its earlier total (a fork starts anew).
                                let continued = req.resume.is_some() && !req.fork && session_id == req.resume;
                                let turn_cost = costs.record(if continued { req.prior_cost_usd } else { 0.0 }, cumulative);
                                let mut r = AgentResult {
                                    session_id: session_id.clone(),
                                    subtype: ev.get("subtype").and_then(Value::as_str).unwrap_or("unknown").to_string(),
                                    is_error: ev.get("is_error").and_then(Value::as_bool).unwrap_or(false),
                                    result: ev.get("result").and_then(Value::as_str).map(String::from),
                                    structured_output: ev.get("structured_output").cloned().filter(|v| !v.is_null()),
                                    cost_usd: turn_cost,
                                    cumulative_cost_usd: cumulative,
                                    num_turns: ev.get("num_turns").and_then(Value::as_u64).unwrap_or(0) as u32,
                                    usage: None,
                                    context_tokens: last_context,
                                    permission_denials: permission_denials_of(&ev),
                                };
                                r.usage = crate::types::usage::Usage::from_result_event(&ev, last_context.take());
                                // A limit reads like an ordinary (successful) result: tell it apart. The
                                // line comes first, so a sink can tell the result that follows is no answer.
                                limit = watch.verdict(r.result.as_deref(), Utc::now(), local);
                                watch = LimitWatch::default();
                                if let Some(l) = &limit {
                                    sink.log(LogBody::System { text: l.log_line() });
                                }
                                sink.log(LogBody::AgentResult {
                                    subtype: r.subtype.clone(),
                                    is_error: r.is_error,
                                    num_turns: r.num_turns,
                                    cost_usd: r.cost_usd,
                                    cumulative_cost_usd: Some(cumulative),
                                    result: r.result.clone(),
                                    structured_output: r.structured_output.clone(),
                                    turn: None,
                                    usage: r.usage.clone(),
                                });
                                let (cost, turns) = (r.cost_usd, r.num_turns);
                                sink.update_agent(|a| {
                                    // Accumulates over the attempts (reprompts) of one execution.
                                    a.cost_usd += cost;
                                    a.num_turns = turns;
                                });
                                last_result = Some(r);
                                exit_deadline = Some(tokio::time::Instant::now() + self.exit_grace);
                                // The turn is over. Close stdin so the session ends.
                                // Claude Code folds follow-ups sent mid-turn into the
                                // running turn (so results != messages), and still
                                // answers anything it already read before exiting.
                                //
                                // Close the input channel first so senders learn the
                                // session no longer accepts messages (their `send`
                                // fails and they can queue it elsewhere), then flush
                                // what was sent before that point: it is written
                                // before stdin closes, so Claude Code still answers it.
                                input.close();
                                let late = drain_input(&mut input);
                                if let Some(w) = stdin.as_mut() {
                                    for msg in late {
                                        let line = user_message_with_images(&msg.text, &msg.images) + "\n";
                                        if w.write_all(line.as_bytes()).await.is_ok() {
                                            sink.log(LogBody::UserMessage { text: msg.text, author: None, images: vec![], files: vec![], context: None, steer: true });
                                        } else {
                                            sink.log(LogBody::System { text: "could not deliver message: session input is closed".into() });
                                        }
                                    }
                                    let _ = w.flush().await;
                                }
                                if stdin.take().is_some() {
                                    sink.update_agent(|a| a.accepts_input = false);
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }

            let status = child.wait().await.ok();
            group.reap().await;
            let _ = stderr_task.await;
            sink.update_agent(|a| {
                a.accepts_input = false;
                a.pid = None;
            });
            match last_result {
                // The cost of everything this process reported, not only of the last result.
                Some(mut r) => {
                    r.cost_usd = costs.total;
                    match limit {
                        Some(limit) => Err(AgentError::UsageLimit { limit, partial: Some(Box::new(r)) }),
                        None => Ok(r),
                    }
                }
                None => {
                    let tail: Vec<String> = stderr_tail.lock().unwrap().iter().cloned().collect();
                    Err(classify_failure(format!(
                        "agent exited ({}) without a result{}",
                        status.map(|s| s.to_string()).unwrap_or_else(|| "unknown status".into()),
                        if tail.is_empty() { String::new() } else { format!(":\n{}", tail.join("\n")) }
                    )))
                }
            }
        }
        .boxed()
    }
}


/// Collects the usage-limit signals of one session while its stream is read
/// (docs/design/usage-limits.md, section 4.4). Pure, so it is tested with recorded lines.
#[derive(Default)]
struct LimitWatch {
    /// A `rate_limit_event` with status `rejected`: the best source (exact time and scope).
    event: Option<UsageLimit>,
    /// A synthetic assistant message (`model: "<synthetic>"` or `error: "rate_limit"`) that reads as a limit.
    synthetic: Option<UsageLimit>,
}

impl LimitWatch {
    /// Look at one stream-json event. Returns a line to log, if any (a warning before the limit).
    fn observe(&mut self, ev: &Value, now: DateTime<Utc>, local: Tz) -> Option<String> {
        match ev.get("type").and_then(Value::as_str) {
            Some("rate_limit_event") => {
                let info = ev.get("rate_limit_info")?;
                let scope = LimitScope::from_rate_limit_type(info.get("rateLimitType").and_then(Value::as_str).unwrap_or(""));
                match info.get("status").and_then(Value::as_str) {
                    Some("rejected") => {
                        let resets_at = info.get("resetsAt").and_then(Value::as_i64).and_then(usage_limit::from_unix).and_then(|t| usage_limit::sane_reset(t, now));
                        self.event = Some(UsageLimit { scope, resets_at, tz: None, message: format!("Claude {} limit reached", scope.label()) });
                        None
                    }
                    Some("allowed_warning") => Some(format!("approaching the Claude {} limit", scope.label())),
                    _ => None,
                }
            }
            Some("assistant") => {
                let synthetic = ev.pointer("/message/model").and_then(Value::as_str) == Some("<synthetic>") || ev.get("error").and_then(Value::as_str) == Some("rate_limit");
                if synthetic {
                    let text: Vec<&str> = ev
                        .pointer("/message/content")
                        .and_then(Value::as_array)
                        .map(|blocks| blocks.iter().filter_map(|b| b.get("text").and_then(Value::as_str)).collect())
                        .unwrap_or_default();
                    if let Some(l) = usage_limit::parse_limit_text(&text.join("\n"), now, local) {
                        self.synthetic = Some(l);
                    }
                }
                None
            }
            _ => None,
        }
    }

    /// At a `result` event: is the session's end a usage limit?
    fn verdict(&self, result_text: Option<&str>, now: DateTime<Utc>, local: Tz) -> Option<UsageLimit> {
        let text = result_text.and_then(|t| usage_limit::parse_limit_text(t, now, local)).or_else(|| self.synthetic.clone());
        match (text, &self.event) {
            (Some(mut t), Some(e)) => {
                t.scope = e.scope;
                if e.resets_at.is_some() {
                    t.resets_at = e.resets_at;
                }
                Some(t)
            }
            (Some(t), None) => Some(t),
            (None, Some(e)) => Some(e.clone()),
            (None, None) => None,
        }
    }
}

/// A failure of the process: a resumed session that does not exist and a usage limit (older CLI
/// versions print it and exit) are told apart by what Claude Code printed.
fn classify_failure(msg: String) -> AgentError {
    let (now, local) = (Utc::now(), crate::util::time::local_tz());
    if let Some(limit) = msg.lines().find_map(|l| usage_limit::parse_limit_text(l, now, local)) {
        return AgentError::UsageLimit { limit, partial: None };
    }
    let m = msg.to_ascii_lowercase();
    if m.contains("no conversation found") || m.contains("session not found") {
        AgentError::MissingSession(msg)
    } else {
        AgentError::Failed(msg)
    }
}

/// Messages already sent into a (closed) input channel but not yet read.
fn drain_input(input: &mut tokio::sync::mpsc::UnboundedReceiver<AgentMessage>) -> Vec<AgentMessage> {
    let mut out = Vec::new();
    while let Ok(m) = input.try_recv() {
        out.push(m);
    }
    out
}

/// `permission_denials` of a result event as `Tool: detail` lines.
fn permission_denials_of(ev: &Value) -> Vec<String> {
    let Some(list) = ev.get("permission_denials").and_then(Value::as_array) else { return Vec::new() };
    list.iter()
        .map(|d| {
            let tool = d.get("tool_name").and_then(Value::as_str).unwrap_or("tool");
            let input = d.get("tool_input").map(|i| i.get("command").or_else(|| i.get("file_path")).and_then(Value::as_str).map(String::from).unwrap_or_else(|| i.to_string())).unwrap_or_default();
            format!("{tool}: {}", truncate(&input, 160))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_session_is_told_apart_from_other_failures() {
        assert!(matches!(classify_failure("agent exited (exit code: 1) without a result:\nError: No conversation found with session ID: x".into()), AgentError::MissingSession(_)));
        assert!(matches!(classify_failure("Session not found".into()), AgentError::MissingSession(_)));
        assert!(matches!(classify_failure("agent exited (exit code: 1) without a result".into()), AgentError::Failed(_)));
    }

    #[test]
    fn a_usage_limit_on_stderr_is_told_apart() {
        let e = classify_failure("agent exited (exit code: 1) without a result:\nClaude AI usage limit reached|1796602800".into());
        assert!(matches!(e, AgentError::UsageLimit { partial: None, ref limit } if limit.scope == LimitScope::Other), "{e:?}");
        let e = classify_failure("agent exited (exit code: 1) without a result:\nI've hit your 5-hour limit before".into());
        assert!(matches!(e, AgentError::Failed(_)));
    }

    /// Feeds recorded stream-json lines to a watch and returns its verdict at the result.
    fn watch_lines(lines: &[&str]) -> (Option<UsageLimit>, Vec<String>) {
        let now = DateTime::parse_from_rfc3339("2026-12-06T18:00:00Z").unwrap().with_timezone(&Utc);
        let mut w = LimitWatch::default();
        let mut logged = Vec::new();
        let mut verdict = None;
        for l in lines {
            let ev: Value = serde_json::from_str(l).unwrap();
            if ev["type"] == "result" {
                verdict = w.verdict(ev["result"].as_str(), now, chrono_tz::UTC);
            } else if let Some(line) = w.observe(&ev, now, chrono_tz::UTC) {
                logged.push(line);
            }
        }
        (verdict, logged)
    }

    #[test]
    fn reads_permission_denials_of_a_result_event() {
        let ev: Value = serde_json::from_str(r#"{"type":"result","permission_denials":[{"tool_name":"Bash","tool_use_id":"t1","tool_input":{"command":"mkdir out"}},{"tool_name":"Write","tool_input":{"file_path":"a.rs"}}]}"#).unwrap();
        assert_eq!(permission_denials_of(&ev), vec!["Bash: mkdir out".to_string(), "Write: a.rs".to_string()]);
        assert!(permission_denials_of(&serde_json::json!({"type":"result"})).is_empty());
    }

    const LIMIT_RESULT: &str = r#"{"type":"result","subtype":"success","is_error":false,"num_turns":1,"total_cost_usd":0,"session_id":"s1","result":"You've hit your 5-hour limit · resets 1pm (America/Los_Angeles)"}"#;
    const SYNTHETIC: &str = r#"{"type":"assistant","session_id":"s1","message":{"model":"<synthetic>","role":"assistant","content":[{"type":"text","text":"You've hit your 5-hour limit · resets 1pm (America/Los_Angeles)"}]},"error":"rate_limit"}"#;
    const REJECTED: &str = r#"{"type":"rate_limit_event","session_id":"s1","rate_limit_info":{"status":"rejected","resetsAt":1796602800,"rateLimitType":"seven_day_opus"}}"#;
    const WARNING: &str = r#"{"type":"rate_limit_event","session_id":"s1","rate_limit_info":{"status":"allowed_warning","resetsAt":1796602800,"rateLimitType":"five_hour"}}"#;
    const ORDINARY: &str = r#"{"type":"result","subtype":"success","is_error":false,"num_turns":3,"total_cost_usd":0.2,"session_id":"s1","result":"Done. Note that the 5-hour limit reached its threshold yesterday; you've hit your limit only when the banner says so."}"#;

    #[test]
    fn limit_watch_reads_the_signals_of_a_stream() {
        let reset_text = DateTime::parse_from_rfc3339("2026-12-06T21:00:00Z").unwrap().with_timezone(&Utc);
        let reset_event = DateTime::from_timestamp(1796602800, 0).unwrap();
        // The event and the text: time and scope come from the event.
        let (v, _) = watch_lines(&[REJECTED, SYNTHETIC, LIMIT_RESULT]);
        let v = v.unwrap();
        assert_eq!((v.scope, v.resets_at), (LimitScope::WeeklyOpus, Some(reset_event)));
        assert!(v.message.starts_with("You've hit your 5-hour limit"));
        // The result text only.
        let (v, _) = watch_lines(&[LIMIT_RESULT]);
        let v = v.unwrap();
        assert_eq!((v.scope, v.resets_at, v.tz.as_deref()), (LimitScope::FiveHour, Some(reset_text), Some("America/Los_Angeles")));
        // The synthetic assistant message, with an empty result.
        let empty = r#"{"type":"result","subtype":"success","is_error":false,"num_turns":1,"total_cost_usd":0,"session_id":"s1","result":""}"#;
        let (v, _) = watch_lines(&[SYNTHETIC, empty]);
        assert_eq!(v.unwrap().resets_at, Some(reset_text));
        // A rejected event alone counts too.
        let (v, _) = watch_lines(&[REJECTED, empty]);
        assert_eq!(v.unwrap().scope, LimitScope::WeeklyOpus);
        // A warning only logs a line.
        let (v, logged) = watch_lines(&[WARNING, ORDINARY]);
        assert!(v.is_none());
        assert_eq!(logged, ["approaching the Claude 5-hour limit"]);
        // An ordinary result that talks about limits is no limit.
        assert!(watch_lines(&[ORDINARY]).0.is_none());
    }

    #[test]
    fn closed_input_rejects_senders_but_keeps_buffered_messages() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<AgentMessage>();
        tx.send("before".to_string().into()).unwrap();
        rx.close();
        assert!(tx.send("after".to_string().into()).is_err());
        let got = drain_input(&mut rx);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].text, "before");
        assert!(drain_input(&mut rx).is_empty());
    }

    #[test]
    fn parent_session_vars() {
        assert!(is_parent_session_var("CLAUDECODE"));
        assert!(is_parent_session_var("CLAUDE_CODE_SESSION_ID"));
        assert!(is_parent_session_var("CLAUDE_CODE_MESSAGING_SOCKET"));
        assert!(!is_parent_session_var("CLAUDE_CODE_USE_VERTEX"));
        assert!(!is_parent_session_var("CLAUDE_CODE_GIT_BASH_PATH"));
        assert!(!is_parent_session_var("ANTHROPIC_VERTEX_PROJECT_ID"));
    }

    #[test]
    fn args_for_new_and_resumed_sessions() {
        let req = AgentRequest {
            model: Some("sonnet".into()),
            allowed_tools: vec!["Read".into(), "Bash(git *)".into()],
            output_schema: Some(json!({"type": "object"})),
            add_dirs: vec![PathBuf::from("C:/data/projects/demo/attachments")],
            ..Default::default()
        };
        let a = ClaudeCodeRuntime::build_args(&req, Some("abc"), Some(Path::new("/tmp/p.md")));
        assert!(a.windows(2).any(|w| w == ["--session-id", "abc"]));
        assert!(a.windows(2).any(|w| w == ["--allowedTools", "Read,Bash(git *)"]));
        assert!(a.contains(&"--json-schema".to_string()));
        assert!(a.windows(2).any(|w| w == ["--add-dir", "C:/data/projects/demo/attachments"]));
        assert!(a.windows(2).any(|w| w == ["--append-system-prompt-file", "/tmp/p.md"]));
        assert!(!a.contains(&"--append-system-prompt".to_string()));
        let req = AgentRequest { resume: Some("s1".into()), fork: true, ..Default::default() };
        let a = ClaudeCodeRuntime::build_args(&req, None, None);
        assert!(!a.contains(&"--append-system-prompt-file".to_string()));
        assert!(a.windows(3).any(|w| w == ["--resume", "s1", "--fork-session"]));
    }

    #[test]
    fn huge_system_prompt_goes_to_file_and_is_cleaned_up() {
        let dir = std::env::temp_dir().join(format!("forge-test-{}", uuid::Uuid::new_v4()));
        let text = "é".repeat(60_000); // > 100 KB
        let pf = PromptFile::create(&dir, &text).unwrap();
        let bytes = std::fs::read(&pf.0).unwrap();
        assert!(bytes.len() > 100_000);
        assert!(!bytes.starts_with(&[0xEF, 0xBB, 0xBF]));
        assert_eq!(String::from_utf8(bytes).unwrap(), text);
        let req = AgentRequest { system_prompt: Some(text), ..Default::default() };
        let a = ClaudeCodeRuntime::build_args(&req, Some("abc"), Some(&pf.0));
        assert!(a.iter().map(|s| s.len()).sum::<usize>() < 1_000);
        check_command_line(Path::new("claude.exe"), &a).unwrap();
        let path = pf.0.clone();
        drop(pf);
        assert!(!path.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn overlong_command_line_is_rejected_naming_the_argument() {
        let args = vec!["--allowedTools".to_string(), "x".repeat(40_000)];
        let e = check_command_line(Path::new("claude.exe"), &args).unwrap_err();
        assert!(e.contains("--allowedTools"), "{e}");
    }

    #[test]
    fn user_message_json_shape() {
        // Plain text keeps the simple string content.
        let v: Value = serde_json::from_str(&user_message_with_images("hello", &[])).unwrap();
        assert_eq!(v["type"], "user");
        assert_eq!(v["message"], json!({"role": "user", "content": "hello"}));
        // With images: the text, then each image introduced by its label.
        let imgs = vec![
            PromptImage { label: "image-1".into(), media_type: "image/png".into(), data: "AAAA".into() },
            PromptImage { label: "image-2".into(), media_type: "image/jpeg".into(), data: "BBBB".into() },
        ];
        let v: Value = serde_json::from_str(&user_message_with_images("see [image-1] and [image-2]", &imgs)).unwrap();
        assert_eq!(v["message"]["role"], "user");
        assert_eq!(
            v["message"]["content"],
            json!([
                {"type": "text", "text": "see [image-1] and [image-2]"},
                {"type": "text", "text": "[image-1]:"},
                {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "AAAA"}},
                {"type": "text", "text": "[image-2]:"},
                {"type": "image", "source": {"type": "base64", "media_type": "image/jpeg", "data": "BBBB"}},
            ])
        );
        // One line (stream-json is newline-delimited).
        assert!(!user_message_with_images("a\nb", &imgs).contains('\n'));
    }

}
