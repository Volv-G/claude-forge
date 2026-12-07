use anyhow::{bail, Context, Result};
use clap::{Args, Parser, Subcommand};
use forge_engine::{Engine, EngineConfig, EngineError, ExecKind, ExecStatus, LogBody, RunEvent, RunStatus, StartRunRequest};
use serde_json::{Map, Value};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

mod commit;
mod deploy_stage;
mod insights_cmd;

/// The git commit this binary was built from (build.rs).
const COMMIT: &str = env!("FORGE_COMMIT");

#[derive(Parser)]
#[command(name = "forge", version, about = "Claude Forge — an agentic pipeline harness on top of Claude Code")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Start the API server and web UI.
    Serve {
        #[command(flatten)]
        engine: EngineArgs,
        #[arg(long, default_value = "127.0.0.1")]
        host: String,
        #[arg(long, default_value_t = 7300, env = "FORGE_PORT")]
        port: u16,
        /// Directory with the built UI (defaults to ui/dist next to the repo).
        #[arg(long)]
        ui_dir: Option<PathBuf>,
        /// Refuse to start unless users exist (use for any deployment that is
        /// reachable from other machines, e.g. behind IIS).
        #[arg(long, env = "FORGE_REQUIRE_AUTH")]
        require_auth: bool,
        /// Always mark the session cookie Secure (inferred from the proxy otherwise).
        #[arg(long)]
        secure_cookies: bool,
        /// Directory under which non-admins may choose run workspaces (repeatable).
        #[arg(long = "workspace-root")]
        workspace_roots: Vec<PathBuf>,
        /// Minimum role allowed to run pasted (inline) pipelines.
        #[arg(long, default_value = "admin")]
        inline_role: String,
        /// Minimum role to create projects and chat with Prime agents.
        #[arg(long, default_value = "admin")]
        prime_role: String,
        /// Extra folder searched for Claude Code sessions to resume as a
        /// project's Prime (repeatable; e.g. another account's ~/.claude/projects).
        #[arg(long = "sessions-dir")]
        session_dirs: Vec<PathBuf>,
        /// Allow cross-origin requests (UI dev server on another origin).
        #[arg(long)]
        dev_cors: bool,
        /// Let Prime redeploy Forge itself (needs the one-time setup in
        /// docs/self-deploy.md; off by default).
        #[arg(long)]
        self_deploy: bool,
        /// CARGO_TARGET_DIR of the self-deploy build (default: %USERPROFILE%\forge-target-deploy).
        #[arg(long, env = "FORGE_DEPLOY_TARGET_DIR")]
        deploy_target_dir: Option<PathBuf>,
        /// Who decides the model of a turn whose model is `auto`: `rules` (deterministic, default), `claude` (one
        /// haiku call without tools) or `http:<url>` (a local OpenAI-compatible endpoint, e.g. http://127.0.0.1:11434).
        #[arg(long, default_value = "rules", env = "FORGE_MODEL_ADVISOR")]
        model_advisor: String,
        /// How long a turn waits for the advisor in `auto` mode, in seconds (default: none for rules, 3 for http, 20 for claude).
        #[arg(long)]
        model_advisor_timeout: Option<f64>,
        /// Allow an `http:` advisor that is not on this machine (task text is sent to it).
        #[arg(long)]
        model_advisor_allow_remote: bool,
        /// Minutes agent sessions wait after a Claude usage limit whose reset time can't be read.
        #[arg(long, env = "FORGE_USAGE_LIMIT_BACKOFF", default_value_t = 30, value_parser = clap::value_parser!(u64).range(1..=1440))]
        usage_limit_backoff: u64,
        /// Browser for screenshots (Edge or Chrome); default: found on the machine.
        #[arg(long, env = "FORGE_BROWSER")]
        browser: Option<PathBuf>,
        /// Loopback ports for throwaway app instances, `<lo>-<hi>` (at most 1000 ports, from 1024).
        #[arg(long, env = "FORGE_APP_PORTS", default_value = "21000-21999")]
        app_ports: String,
    },
    /// Used by the deploy pipeline: copy a build into the staging folder and write its manifest.
    DeployStage {
        /// Clean checkout the build came from (its commit is recorded).
        #[arg(long)]
        src: PathBuf,
        /// The built forge.exe.
        #[arg(long)]
        exe: PathBuf,
        #[arg(long)]
        staging: PathBuf,
        /// Project that asked for the deploy.
        #[arg(long)]
        project: String,
    },
    /// Manage users (stored in <data-dir>/users.json; a running server picks up changes).
    User {
        #[command(subcommand)]
        action: UserAction,
        #[arg(long, env = "FORGE_DATA_DIR", global = true)]
        data_dir: Option<PathBuf>,
    },
    /// Analyse recorded runs and chats (docs/design/self-improvement.md).
    Insights {
        #[command(subcommand)]
        action: InsightsAction,
        #[arg(long, env = "FORGE_DATA_DIR", global = true)]
        data_dir: Option<PathBuf>,
    },
    /// Run a pipeline in the terminal (no server).
    Run {
        /// Pipeline file, or the name of a pipeline in the library.
        pipeline: String,
        /// Input values: -a name=value (JSON values are parsed, e.g. -a n=3).
        #[arg(short = 'a', long = "arg", value_name = "NAME=VALUE")]
        args: Vec<String>,
        /// Print task output and agent transcripts.
        #[arg(short, long)]
        verbose: bool,
        #[command(flatten)]
        engine: EngineArgs,
    },
    /// Check a pipeline file for errors.
    Validate { file: PathBuf },
}

#[derive(Subcommand)]
enum InsightsAction {
    /// Write the usage report (JSON) of a time window. Reads only. In a pipeline the projects come
    /// from FORGE_INSIGHTS_PROJECTS, set by the engine.
    Aggregate {
        /// Window to look at, like 7d, 12h or 90m (at most 30d).
        #[arg(long, default_value = "7d")]
        since: String,
        /// Write the report here (default: print it).
        #[arg(long)]
        out: Option<PathBuf>,
        /// Comma-separated project ids. Only for an admin running this by hand; refused when FORGE_INSIGHTS_PROJECTS is set.
        #[arg(long)]
        projects: Option<String>,
        /// Also analyse the overseer's chat and project-less runs.
        #[arg(long)]
        include_overseer: bool,
    },
    /// Run the detectors over a report written by `aggregate` and write the candidate findings (JSON).
    Findings {
        /// The usage report.
        #[arg(long)]
        report: PathBuf,
        /// Write the findings here (default: print them).
        #[arg(long)]
        out: Option<PathBuf>,
        /// Also write the clipped report (at most 30 KB) for the analysis agent here.
        #[arg(long)]
        digest_out: Option<PathBuf>,
        /// At most this many findings (the most valuable first).
        #[arg(long, default_value_t = 40)]
        max_findings: usize,
        /// A JSON list of findings from another step (`measure`), put first.
        #[arg(long)]
        extra: Option<PathBuf>,
    },
    /// Measure the applied proposals (before and after) and write the "consider reverting" findings (JSON). In a pipeline the
    /// projects come from FORGE_INSIGHTS_PROJECTS, set by the engine.
    Measure {
        /// Write the findings here (default: print them).
        #[arg(long)]
        out: Option<PathBuf>,
        /// Comma-separated project ids. Only for an admin running this by hand; refused when FORGE_INSIGHTS_PROJECTS is set.
        #[arg(long)]
        projects: Option<String>,
        /// Also measure the proposals of the all-projects scope.
        #[arg(long)]
        include_overseer: bool,
    },
}

#[derive(Subcommand)]
enum UserAction {
    /// List users.
    List,
    /// Add a user (prompts for the password unless --password-stdin).
    Add {
        username: String,
        #[arg(long, default_value = "operator")]
        role: String,
        /// Read the password from stdin (for scripts).
        #[arg(long)]
        password_stdin: bool,
    },
    /// Set a user's password.
    Passwd {
        username: String,
        #[arg(long)]
        password_stdin: bool,
    },
    /// Change a user's role (viewer, operator, admin).
    Role { username: String, role: String },
    /// Disable a user (keeps the account; ends their sessions).
    Disable { username: String },
    /// Re-enable a disabled user.
    Enable { username: String },
    /// Delete a user.
    Remove { username: String },
}

#[derive(Args, Clone)]
struct EngineArgs {
    /// Where runs are stored.
    #[arg(long, env = "FORGE_DATA_DIR")]
    data_dir: Option<PathBuf>,
    /// Pipeline directories (repeatable). Default: ./pipelines and ./examples/pipelines.
    #[arg(long = "pipelines")]
    pipelines: Vec<PathBuf>,
    /// Component directories (repeatable). Default: ./components and ./examples/components.
    #[arg(long = "components")]
    components: Vec<PathBuf>,
    /// Default workspace (working directory) for runs. Default: current directory.
    #[arg(long, short = 'w')]
    workspace: Option<PathBuf>,
    /// Path to the Claude Code CLI (auto-detected otherwise).
    #[arg(long, env = "FORGE_CLAUDE_BIN")]
    claude_bin: Option<PathBuf>,
    #[arg(long, default_value_t = 3)]
    max_agents: usize,
    #[arg(long, default_value_t = 8)]
    max_tasks: usize,
    /// Pass ANTHROPIC_API_KEY through to agents (by default it is removed so
    /// Claude Code uses its own login, e.g. your subscription).
    #[arg(long)]
    keep_api_key: bool,
}

fn home() -> PathBuf {
    std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."))
}

fn existing(dirs: Vec<PathBuf>) -> Vec<PathBuf> {
    dirs.into_iter().filter(|d| d.is_dir()).collect()
}

impl EngineArgs {
    fn config(&self, extra_pipeline_dir: Option<PathBuf>) -> Result<EngineConfig> {
        let cwd = std::env::current_dir()?;
        let mut pipeline_dirs = if self.pipelines.is_empty() {
            existing(vec![cwd.join("pipelines"), cwd.join("examples").join("pipelines")])
        } else {
            self.pipelines.clone()
        };
        if let Some(d) = extra_pipeline_dir {
            pipeline_dirs.push(d);
        }
        let component_dirs = if self.components.is_empty() {
            existing(vec![cwd.join("components"), cwd.join("examples").join("components")])
        } else {
            self.components.clone()
        };
        Ok(EngineConfig {
            data_dir: self.data_dir.clone().unwrap_or_else(|| home().join(".claude-forge")),
            pipeline_dirs,
            component_dirs,
            claude_bin: self.claude_bin.clone(),
            max_parallel_agents: self.max_agents,
            max_parallel_tasks: self.max_tasks,
            strip_api_key: !self.keep_api_key,
            default_workspace: self.workspace.clone().unwrap_or(cwd),
        })
    }
}

fn default_ui_dir() -> Option<PathBuf> {
    let mut candidates = vec![std::env::current_dir().ok()?.join("ui").join("dist")];
    if let Ok(exe) = std::env::current_exe() {
        // target/{debug,release}/forge(.exe) -> repo root
        if let Some(root) = exe.parent().and_then(Path::parent).and_then(Path::parent) {
            candidates.push(root.join("ui").join("dist"));
        }
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("ui"));
        }
    }
    candidates.into_iter().find(|d| d.join("index.html").is_file())
}

/// The VS Code extension to serve: `<ui>/vscode/forge-vscode.vsix` (release layout), else
/// `extensions/vscode/dist/forge-vscode.vsix` of the source checkout (current dir, or the repo of a
/// `target/<profile>/forge` binary). When none exists yet, the checkout's path (or the release path):
/// the server checks on each request, so building the extension later is enough.
fn default_vsix(ui: Option<&Path>) -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = ui.map(forge_server::vscode_api::release_vsix).into_iter().collect();
    let in_repo = |root: &Path| root.join("extensions").join("vscode").join("dist").join(forge_server::vscode_api::VSIX_FILE);
    if let Ok(exe) = std::env::current_exe() {
        if let Some(root) = exe.parent().and_then(Path::parent).and_then(Path::parent) {
            if root.join("extensions").join("vscode").is_dir() {
                candidates.push(in_repo(root));
            }
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        if cwd.join("extensions").join("vscode").is_dir() {
            candidates.push(in_repo(&cwd));
        }
    }
    candidates.iter().find(|p| p.is_file()).or(candidates.last()).cloned()
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .with_target(false)
        .init();
    let cli = Cli::parse();
    match cli.command {
        Command::Insights { action, data_dir } => {
            let data_dir = data_dir.unwrap_or_else(|| home().join(".claude-forge"));
            match action {
                InsightsAction::Aggregate { since, out, projects, include_overseer } => insights_cmd::aggregate_command(&data_dir, &since, out, projects, include_overseer),
                InsightsAction::Findings { report, out, digest_out, max_findings, extra } => insights_cmd::findings_command(&report, out, digest_out, max_findings, extra),
                InsightsAction::Measure { out, projects, include_overseer } => insights_cmd::measure_command(&data_dir, out, projects, include_overseer),
            }
        }
        Command::User { action, data_dir } => user_command(action, data_dir.unwrap_or_else(|| home().join(".claude-forge"))),
        Command::Serve { engine, host, port, ui_dir, require_auth, secure_cookies, workspace_roots, inline_role, prime_role, session_dirs, dev_cors, self_deploy, deploy_target_dir, model_advisor, model_advisor_timeout, model_advisor_allow_remote, usage_limit_backoff, browser, app_ports } => {
            let config = engine.config(None)?;
            for d in &config.pipeline_dirs {
                tracing::info!("pipelines: {}", d.display());
            }
            tracing::info!("data dir: {}", config.data_dir.display());
            let engine = Engine::new(config)?;
            engine.usage_hold().set_backoff(std::time::Duration::from_secs(usage_limit_backoff * 60));
            engine.set_capture_config(forge_engine::screenshot::CaptureConfig { browser: browser.filter(|p| !p.as_os_str().is_empty()), ..Default::default() });
            engine.apps().set_ports(forge_engine::app_instances::PortRange::parse(&app_ports).map_err(anyhow::Error::msg)?);
            let addr: SocketAddr = format!("{host}:{port}").parse().context("invalid host/port")?;
            let ui = ui_dir.or_else(default_ui_dir);
            if ui.is_none() {
                tracing::warn!("UI not built (run `npm run build` in ui/); serving the API only");
            }
            let vsix_path = default_vsix(ui.as_deref());
            let opts = forge_server::ServerOptions {
                ui_dir: ui,
                vsix_path,
                require_auth,
                secure_cookies,
                workspace_roots,
                inline_pipelines_role: inline_role.parse().map_err(anyhow::Error::msg)?,
                prime_role: prime_role.parse().map_err(anyhow::Error::msg)?,
                session_dirs,
                dev_cors,
                commit: COMMIT.to_string(),
                self_deploy,
                staging_dir: None,
                deploy_target_dir: deploy_target_dir.filter(|p| !p.as_os_str().is_empty()),
            };
            let timeout = model_advisor_timeout.filter(|s| *s > 0.0).map(std::time::Duration::from_secs_f64);
            engine.configure_advisor(&model_advisor, timeout, model_advisor_allow_remote)?;
            forge_server::serve(engine, addr, opts).await
        }
        Command::DeployStage { src, exe, staging, project } => {
            let commit = commit::compute(&src);
            let m = deploy_stage::stage(&src, &exe, &staging, &commit, &project)?;
            println!("staged {} ({} files) in {}", m.commit, m.files.len(), staging.display());
            Ok(())
        }
        Command::Validate { file } => {
            let text = std::fs::read_to_string(&file).with_context(|| format!("reading {}", file.display()))?;
            let engine = Engine::new(EngineArgs {
                data_dir: Some(std::env::temp_dir().join("claude-forge-validate")),
                pipelines: vec![],
                components: vec![],
                workspace: None,
                claude_bin: None,
                max_agents: 1,
                max_tasks: 1,
                keep_api_key: false,
            }
            .config(None)?)?;
            let result = engine.validate_text(&text);
            if let Some(e) = result.error {
                bail!("{e}");
            }
            if result.diagnostics.is_empty() {
                println!("ok");
            } else {
                for d in &result.diagnostics {
                    println!("{}: {}", d.path, d.message);
                }
                if result.diagnostics.iter().any(forge_pipeline::validate::is_blocking) {
                    std::process::exit(1);
                }
            }
            Ok(())
        }
        Command::Run { pipeline, args, verbose, engine } => run_headless(pipeline, args, verbose, engine).await,
    }
}

fn parse_args(args: &[String]) -> Result<Map<String, Value>> {
    let mut out = Map::new();
    for a in args {
        let (k, v) = a.split_once('=').with_context(|| format!("expected NAME=VALUE, got `{a}`"))?;
        let value = serde_json::from_str(v).unwrap_or_else(|_| Value::String(v.to_string()));
        out.insert(k.to_string(), value);
    }
    Ok(out)
}

async fn run_headless(pipeline: String, args: Vec<String>, verbose: bool, engine_args: EngineArgs) -> Result<()> {
    let path = PathBuf::from(&pipeline);
    let (req_pipeline, yaml) = if path.is_file() {
        (None, Some(std::fs::read_to_string(&path)?))
    } else {
        (Some(pipeline.clone()), None)
    };
    let config = engine_args.config(None)?;
    let engine = Engine::new(config)?;
    let req = StartRunRequest {
        pipeline: req_pipeline,
        yaml,
        arguments: parse_args(&args)?,
        workspace: engine_args.workspace.as_ref().map(|w| w.display().to_string()),
        label: None,
        project: None,
        worktree: None,
        origin: Some("user".into()),
        trigger: None,
        created_by: std::env::var("USERNAME").or_else(|_| std::env::var("USER")).ok().map(|u| format!("{u} (terminal)")),
        insights_all: false,
        resolved: None,
        resolved_source: None,
        parent: None,
        backlog_item: None,
    };
    let run = match engine.start_run(req) {
        Ok(r) => r,
        Err(EngineError::Invalid { message, diagnostics }) => {
            for d in diagnostics {
                eprintln!("  {}: {}", d.path, d.message);
            }
            bail!("{message}");
        }
        Err(e) => bail!("{e}"),
    };
    println!("run {} ({}) in {}", run.id, run.pipeline_name, run.workspace);
    let (_, _, mut rx) = engine.subscribe(&run.id)?;

    // Ctrl-C cancels the run.
    {
        let engine = engine.clone();
        let id = run.id.clone();
        tokio::spawn(async move {
            if tokio::signal::ctrl_c().await.is_ok() {
                eprintln!("cancelling…");
                let _ = engine.cancel_run(&id, "terminal");
            }
        });
    }

    let mut last: std::collections::HashMap<String, ExecStatus> = Default::default();
    loop {
        let env = match rx.recv().await {
            Ok(e) => e,
            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
            Err(_) => break,
        };
        let ts = chrono::Local::now().format("%H:%M:%S");
        match env.event {
            RunEvent::Execution { execution: e } => {
                if matches!(e.kind, ExecKind::Pipeline) || last.get(&e.id) == Some(&e.status) {
                    continue;
                }
                last.insert(e.id.clone(), e.status);
                let kind = format!("{:?}", e.kind).to_lowercase();
                let extra = match (&e.agent, e.status) {
                    (Some(a), ExecStatus::Succeeded | ExecStatus::Failed) if a.cost_usd > 0.0 => {
                        format!(" · {} turns · ${:.4}", a.num_turns, a.cost_usd)
                    }
                    _ => String::new(),
                };
                let dur = match (e.started_at, e.ended_at) {
                    (Some(s), Some(t)) => format!(" · {:.1}s", (t - s).num_milliseconds() as f64 / 1000.0),
                    _ => String::new(),
                };
                let icon = match e.status {
                    ExecStatus::Pending => continue,
                    ExecStatus::Running => "▶",
                    ExecStatus::Succeeded => "✔",
                    ExecStatus::Failed => "✖",
                    ExecStatus::Skipped => "↷",
                    ExecStatus::Cancelled => "■",
                    ExecStatus::Superseded => "⊘",
                };
                let reason = e.error.clone().or(e.skip_reason.clone()).map(|r| format!(" — {r}")).unwrap_or_default();
                println!("[{ts}] {icon} {} ({kind}) {:?}{dur}{extra}{reason}", e.id, e.status);
            }
            RunEvent::Log { execution_id, entry } if verbose => {
                let line = match entry.body {
                    LogBody::Stdout { text } => text,
                    LogBody::Stderr { text } => format!("! {text}"),
                    LogBody::System { text } => format!("# {text}"),
                    LogBody::AgentText { text } => text,
                    LogBody::ToolUse { name, input, .. } => {
                        let s = input.to_string();
                        format!("→ {name} {}", if s.len() > 160 { format!("{}…", &s[..s.floor_char_boundary(160)]) } else { s })
                    }
                    LogBody::ToolResult { is_error: true, content, .. } => format!("← error: {}", content.lines().next().unwrap_or("")),
                    _ => continue,
                };
                for l in line.lines() {
                    println!("    {execution_id} │ {l}");
                }
            }
            RunEvent::Run { run } if run.status.is_terminal() => {
                let r = engine.get_run(&run.id)?;
                println!("run {:?}{}", r.status, r.error.map(|e| format!(": {e}")).unwrap_or_default());
                if !r.outputs.is_null() && r.outputs.as_object().is_some_and(|m| !m.is_empty()) {
                    println!("{}", serde_json::to_string_pretty(&r.outputs)?);
                }
                std::process::exit(if r.status == RunStatus::Succeeded { 0 } else { 1 });
            }
            _ => {}
        }
    }
    Ok(())
}

fn trim_newline(s: &str) -> String {
    s.trim_end_matches(['\r', '\n']).to_string()
}

fn read_password(from_stdin: bool, confirm: bool) -> Result<String> {
    use std::io::{BufRead, IsTerminal, Write};
    let stdin = std::io::stdin();
    if from_stdin || !stdin.is_terminal() {
        let mut line = String::new();
        stdin.lock().read_line(&mut line)?;
        return Ok(trim_newline(&line));
    }
    let ask = |prompt: &str| -> Result<String> {
        eprint!("{prompt}");
        std::io::stderr().flush()?;
        let pw = read_hidden_line()?;
        eprintln!();
        Ok(pw)
    };
    let pw = ask("Password: ")?;
    if confirm && ask("Confirm password: ")? != pw {
        bail!("passwords do not match");
    }
    Ok(pw)
}

/// Read a line with console echo turned off.
#[cfg(windows)]
fn read_hidden_line() -> Result<String> {
    use std::io::BufRead;
    #[link(name = "kernel32")]
    extern "system" {
        fn GetStdHandle(n: u32) -> *mut core::ffi::c_void;
        fn GetConsoleMode(h: *mut core::ffi::c_void, mode: *mut u32) -> i32;
        fn SetConsoleMode(h: *mut core::ffi::c_void, mode: u32) -> i32;
    }
    const STD_INPUT_HANDLE: u32 = -10i32 as u32;
    const ENABLE_ECHO_INPUT: u32 = 0x0004;
    let mut line = String::new();
    unsafe {
        let h = GetStdHandle(STD_INPUT_HANDLE);
        let mut mode = 0u32;
        let ok = GetConsoleMode(h, &mut mode) != 0;
        if ok {
            SetConsoleMode(h, mode & !ENABLE_ECHO_INPUT);
        }
        let r = std::io::stdin().lock().read_line(&mut line);
        if ok {
            SetConsoleMode(h, mode);
        }
        r?;
    }
    Ok(trim_newline(&line))
}

#[cfg(not(windows))]
fn read_hidden_line() -> Result<String> {
    use std::io::BufRead;
    let _ = std::process::Command::new("stty").arg("-echo").status();
    let mut line = String::new();
    let r = std::io::stdin().lock().read_line(&mut line);
    let _ = std::process::Command::new("stty").arg("echo").status();
    r?;
    Ok(trim_newline(&line))
}

fn user_command(action: UserAction, data_dir: PathBuf) -> Result<()> {
    use forge_server::auth::{Role, UserStore};
    let store = UserStore::open(&data_dir);
    let role = |r: &str| r.parse::<Role>().map_err(anyhow::Error::msg);
    match action {
        UserAction::List => {
            let users = store.list();
            if users.is_empty() {
                println!("no users ({}): authentication is off", store.path().display());
            }
            for u in users {
                println!(
                    "{:<24} {:<9} {}{}",
                    u.username,
                    u.role.to_string(),
                    if u.disabled { "disabled " } else { "" },
                    u.last_login.map(|t| format!("last login {}", t.format("%Y-%m-%d %H:%M"))).unwrap_or_default()
                );
            }
        }
        UserAction::Add { username, role: r, password_stdin } => {
            let r = role(&r)?;
            if store.is_empty() && r != Role::Admin {
                bail!("the first user must be an admin (--role admin)");
            }
            let pw = read_password(password_stdin, true)?;
            let u = store.add(&username, &pw, r).map_err(anyhow::Error::msg)?;
            println!("added {} ({}) to {}", u.username, u.role, store.path().display());
        }
        UserAction::Passwd { username, password_stdin } => {
            let pw = read_password(password_stdin, true)?;
            store.update(&username, None, Some(&pw), None).map_err(anyhow::Error::msg)?;
            println!("password updated for {username}");
        }
        UserAction::Role { username, role: r } => {
            let u = store.update(&username, Some(role(&r)?), None, None).map_err(anyhow::Error::msg)?;
            println!("{} is now {}", u.username, u.role);
        }
        UserAction::Disable { username } => {
            store.update(&username, None, None, Some(true)).map_err(anyhow::Error::msg)?;
            println!("{username} disabled");
        }
        UserAction::Enable { username } => {
            store.update(&username, None, None, Some(false)).map_err(anyhow::Error::msg)?;
            println!("{username} enabled");
        }
        UserAction::Remove { username } => {
            store.remove(&username).map_err(anyhow::Error::msg)?;
            println!("{username} removed");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn deploy_target(args: &[&str]) -> Option<PathBuf> {
        let mut v = vec!["forge", "serve"];
        v.extend_from_slice(args);
        match Cli::try_parse_from(v).unwrap().command {
            Command::Serve { deploy_target_dir, .. } => deploy_target_dir,
            _ => panic!("not serve"),
        }
    }

    #[test]
    fn deploy_target_dir_option_parses() {
        // (the FORGE_DEPLOY_TARGET_DIR env var feeds the same option; not set in this test)
        if std::env::var_os("FORGE_DEPLOY_TARGET_DIR").is_none() {
            assert_eq!(deploy_target(&[]), None);
        }
        assert_eq!(deploy_target(&["--deploy-target-dir", "/forge/cache"]), Some(PathBuf::from("/forge/cache")));
        assert!(Cli::try_parse_from(["forge", "serve", "--deploy-target-dir"]).is_err());
    }
}
