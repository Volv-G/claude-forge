//! Running a task node: the process, its output capture and its working directory.

use super::*;

pub(super) const MAX_CAPTURE: usize = 1 << 20;

/// Read a stream line by line (lossy UTF-8), logging each line and keeping up
/// to `MAX_CAPTURE` bytes.
pub(super) async fn pump<R: AsyncRead + Unpin>(reader: R, sink: ExecSink, stderr: bool) -> String {
    let mut captured = String::new();
    crate::process::pump_lines(reader, |text| {
        if captured.len() < MAX_CAPTURE {
            captured.push_str(&text);
        }
        let line = text.trim_end_matches(['\r', '\n']).to_string();
        sink.log(if stderr { LogBody::Stderr { text: line } } else { LogBody::Stdout { text: line } });
    })
    .await;
    captured
}

pub(super) fn parse_output_text(text: &str, ty: ValueType) -> Value {
    let trimmed = text.trim_end_matches(['\r', '\n']);
    if ty == ValueType::String {
        return Value::String(trimmed.to_string());
    }
    serde_json::from_str(trimmed.trim()).unwrap_or_else(|_| Value::String(trimmed.to_string()))
}

pub(super) fn env_key(name: &str) -> String {
    name.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_uppercase() } else { '_' }).collect()
}

pub(super) fn resolve_dir(base: &Path, rendered: Option<String>) -> PathBuf {
    match rendered.filter(|s| !s.trim().is_empty()) {
        Some(p) => {
            let p = PathBuf::from(p);
            if p.is_absolute() {
                p
            } else {
                base.join(p)
            }
        }
        None => base.to_path_buf(),
    }
}

pub(super) async fn run_task(ctx: &RunCtx, exec_id: &str, t: &TaskImpl, declared: &[OutputSpec], mut scope: Value, cancel: CancellationToken) -> Outcome {
    let sink = ctx.sink(exec_id);
    let work = ctx.store.work_dir(&ctx.run.id, exec_id);
    let outputs_dir = work.join("outputs");
    if let Err(e) = std::fs::create_dir_all(&outputs_dir) {
        return Outcome::failed(Value::Null, format!("cannot create work dir: {e}"));
    }
    let output_paths: Map<String, Value> = declared
        .iter()
        .map(|o| (o.name.clone(), Value::String(outputs_dir.join(&o.name).display().to_string())))
        .collect();
    set_path(&mut scope, "outputs", Value::Object(output_paths.clone()));
    if let Some(node) = scope.get_mut("node").and_then(Value::as_object_mut) {
        node.insert("workdir".into(), Value::String(work.display().to_string()));
    }

    let render = |s: &str| render_str(s, &scope).map_err(|e| e.to_string());
    let argv: Vec<String> = match (&t.command, &t.script) {
        (Some(cmd), _) => match cmd.iter().map(|a| render(a)).collect::<Result<Vec<_>, _>>() {
            Ok(v) => v,
            Err(e) => return Outcome::failed(Value::Null, e),
        },
        (None, Some(script)) => {
            let script = match render(script) {
                Ok(s) => s,
                Err(e) => return Outcome::failed(Value::Null, e),
            };
            match process::shell_prefix(t.shell.as_ref()) {
                Ok(mut prefix) => {
                    prefix.push(script);
                    prefix
                }
                Err(e) => return Outcome::failed(Value::Null, e),
            }
        }
        (None, None) => return Outcome::failed(Value::Null, "task has no command"),
    };
    if argv.is_empty() || argv[0].is_empty() {
        return Outcome::failed(Value::Null, "empty command");
    }
    let cwd = match t.cwd.as_deref().map(render).transpose() {
        Ok(c) => resolve_dir(&ctx.workspace, c),
        Err(e) => return Outcome::failed(Value::Null, e),
    };

    let _permit = acquire(&ctx.slots.task, &sink, "task").await;

    let program = process::which(&argv[0]).unwrap_or_else(|| PathBuf::from(&argv[0]));
    let mut cmd = process::command(&program);
    cmd.args(&argv[1..]).current_dir(&cwd).stdout(Stdio::piped()).stderr(Stdio::piped());
    cmd.stdin(if t.stdin.is_some() { Stdio::piped() } else { Stdio::null() });
    cmd.env("FORGE_RUN_ID", &ctx.run.id)
        .env("FORGE_EXECUTION_ID", exec_id)
        .env("FORGE_WORKSPACE", &ctx.workspace)
        .env("FORGE_WORKDIR", &work)
        .env("FORGE_OUTPUTS_DIR", &outputs_dir)
        .env("FORGE_DATA_DIR", ctx.store.root());
    // The running binary, so a task can call back into `forge` (e.g. `forge insights aggregate`).
    if let Ok(exe) = std::env::current_exe() {
        cmd.env("FORGE_EXE", exe);
    }
    for (k, v) in &ctx.extra_env {
        cmd.env(k, v);
    }
    for (name, path) in &output_paths {
        cmd.env(format!("FORGE_OUTPUT_{}", env_key(name)), path.as_str().unwrap_or_default());
    }
    if let Some(inputs) = scope.get("inputs").and_then(Value::as_object) {
        for (k, v) in inputs {
            cmd.env(format!("FORGE_INPUT_{}", env_key(k)), forge_pipeline::expr::to_display(v));
        }
    }
    for (k, v) in &t.env {
        match render(v) {
            Ok(v) => {
                cmd.env(k, v);
            }
            Err(e) => return Outcome::failed(Value::Null, format!("env `{k}`: {e}")),
        }
    }

    // Last, so nothing in the pipeline can override it: the projects this run's scope allows.
    cmd.env("FORGE_INSIGHTS_PROJECTS", &ctx.insights_projects);

    let command_line = process::display_command_line(&argv);
    sink.update_task(|ti| {
        ti.command_line = command_line.clone();
        ti.cwd = Some(cwd.display().to_string());
        ti.exit_code = None;
    });
    sink.system(format!("$ {command_line}"));

    let (mut child, group) = match process::spawn(&mut cmd) {
        Ok(c) => c,
        Err(e) => return Outcome::failed(Value::Null, format!("failed to start `{}`: {e}", argv[0])),
    };
    let pid = child.id();
    sink.update_task(|ti| ti.pid = pid);
    if let (Some(input), Some(mut w)) = (t.stdin.as_deref(), child.stdin.take()) {
        match render(input) {
            Ok(text) => {
                tokio::spawn(async move {
                    let _ = w.write_all(text.as_bytes()).await;
                });
            }
            Err(e) => return Outcome::failed(Value::Null, format!("stdin: {e}")),
        }
    }
    let out_task = tokio::spawn(pump(child.stdout.take().unwrap(), sink.clone(), false));
    let err_task = tokio::spawn(pump(child.stderr.take().unwrap(), sink.clone(), true));

    let status = tokio::select! {
        s = child.wait() => s,
        _ = cancel.cancelled() => {
            group.kill().await;
            let _ = child.wait().await;
            out_task.abort();
            err_task.abort();
            sink.update_task(|ti| ti.pid = None);
            return Outcome::cancelled();
        }
    };
    group.reap().await;
    let stdout = out_task.await.unwrap_or_default();
    let stderr = err_task.await.unwrap_or_default();
    let code = status.as_ref().ok().and_then(|s| s.code()).unwrap_or(-1);
    sink.update_task(|ti| {
        ti.exit_code = Some(code);
        ti.pid = None;
    });

    let mut outputs = Map::new();
    outputs.insert("stdout".into(), Value::String(stdout.trim_end().to_string()));
    outputs.insert("stderr".into(), Value::String(stderr.trim_end().to_string()));
    outputs.insert("exit_code".into(), json!(code));
    let mut missing = Vec::new();
    for o in declared {
        if matches!(o.name.as_str(), "stdout" | "stderr" | "exit_code") {
            continue;
        }
        match std::fs::read_to_string(outputs_dir.join(&o.name)) {
            Ok(text) => {
                outputs.insert(o.name.clone(), parse_output_text(&text, o.ty));
            }
            Err(_) if o.optional => {}
            Err(_) => missing.push(o.name.clone()),
        }
    }
    let outputs = Value::Object(outputs);
    if code != 0 && !t.allow_failure {
        return Outcome::failed(outputs, format!("exited with code {code}"));
    }
    if !missing.is_empty() {
        return Outcome::failed(
            outputs,
            format!("output(s) not written: {} (write them to {{{{ outputs.<name> }}}} / $FORGE_OUTPUT_<NAME>)", missing.join(", ")),
        );
    }
    Outcome::ok(outputs)
}
