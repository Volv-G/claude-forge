//! A turn ends with its `result` even when the agent process lives on (a background shell command
//! keeps Claude Code alive): after the grace period the process tree is killed (docs/turns.md).

use forge_engine::model::{AgentInfo, LogBody};
use forge_engine::runtime::claude_code::ClaudeCodeRuntime;
use forge_engine::runtime::{AgentIo, AgentRequest, AgentRuntime, AgentSink};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

#[derive(Default)]
struct Lines(Mutex<Vec<String>>);

impl AgentSink for Lines {
    fn log(&self, body: LogBody) {
        if let LogBody::System { text } = body {
            self.0.lock().unwrap().push(text);
        }
    }
    fn update_agent_with(&self, f: &mut dyn FnMut(&mut AgentInfo)) {
        f(&mut AgentInfo::default());
    }
}

const RESULT: &str = r#"{"type":"result","subtype":"success","is_error":false,"num_turns":1,"total_cost_usd":0,"session_id":"s1","result":"done"}"#;
const BG_TOOL: &str = r#"{"type":"assistant","session_id":"s1","message":{"role":"assistant","content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"sleep 600","description":"long wait","run_in_background":true}}]}}"#;

/// A fake `claude` that prints a background tool call and a result, then keeps running.
fn fake_claude(dir: &std::path::Path) -> std::path::PathBuf {
    if cfg!(windows) {
        let p = dir.join("fake-claude.cmd");
        std::fs::write(
            &p,
            format!(
                "@echo off\r\necho {BG_TOOL}\r\necho {RESULT}\r\nping -n 120 127.0.0.1 >nul\r\n"
            ),
        )
        .unwrap();
        p
    } else {
        let p = dir.join("fake-claude.sh");
        std::fs::write(
            &p,
            format!("#!/bin/sh\necho '{BG_TOOL}'\necho '{RESULT}'\nsleep 120\n"),
        )
        .unwrap();
        unix_exec(&p);
        p
    }
}

#[tokio::test]
async fn a_process_that_outlives_its_result_is_stopped_and_the_turn_finishes() {
    let dir = std::env::temp_dir().join(format!("forge-result-grace-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let rt = ClaudeCodeRuntime::new(fake_claude(&dir), false)
        .with_exit_grace(Duration::from_millis(500));
    let sink = Arc::new(Lines::default());
    let (_tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let io = AgentIo {
        sink: sink.clone(),
        input: rx,
        cancel: CancellationToken::new(),
    };
    let req = AgentRequest {
        prompt: "go".into(),
        cwd: dir.clone(),
        ..Default::default()
    };

    let started = Instant::now();
    let out = tokio::time::timeout(Duration::from_secs(60), rt.run(req, io))
        .await
        .expect("the turn must not hang");
    let _ = std::fs::remove_dir_all(&dir);

    let r = out.expect("the turn finishes with its result");
    assert_eq!(r.result.as_deref(), Some("done"));
    assert!(started.elapsed() < Duration::from_secs(60));
    let lines = sink.0.lock().unwrap().clone();
    let note = lines
        .iter()
        .find(|l| l.contains("background commands"))
        .unwrap_or_else(|| panic!("no note in {lines:?}"));
    assert!(note.contains("long wait"), "{note}");
}

#[cfg(unix)]
fn unix_exec(p: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(not(unix))]
fn unix_exec(_: &std::path::Path) {}
