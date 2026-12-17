//! Runs the engine program once: optional bytes on stdin (none for whisper-cli, which reads a temp clip file),
//! text from stdout, stderr kept in memory (at most 4 KB) only to pick a short known reason. No output is echoed
//! into an error (docs/design/page-speech-local.md section 3).

use crate::process::{self, KillGroup, Limits};
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const MAX_STDOUT: u64 = 256 * 1024;
const MAX_STDERR: u64 = 4096;

pub struct RunSpec {
    pub program: PathBuf,
    pub args: Vec<String>,
    /// Written to the child's stdin, then dropped.
    pub stdin: Vec<u8>,
    pub timeout: Duration,
    pub limits: Limits,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunError {
    /// The program could not be started.
    Spawn,
    /// Killed after the timeout.
    Timeout,
    /// Exited with a failure; `reason` is one of a few fixed texts.
    Failed {
        code: Option<i32>,
        reason: &'static str,
    },
}

impl std::fmt::Display for RunError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RunError::Spawn => f.write_str("the speech engine could not be started"),
            RunError::Timeout => f.write_str("the speech engine timed out"),
            RunError::Failed {
                code: Some(c),
                reason,
            } => write!(f, "the speech engine failed: {reason} (exit {c})"),
            RunError::Failed { code: None, reason } => {
                write!(f, "the speech engine failed: {reason}")
            }
        }
    }
}

/// Kills the process tree when dropped before the run finished (the request was cancelled).
struct Guard(Option<KillGroup>);

impl Drop for Guard {
    fn drop(&mut self) {
        if let Some(group) = self.0.take() {
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move { group.kill().await });
            }
        }
    }
}

fn reason(stderr: &[u8]) -> &'static str {
    let s = String::from_utf8_lossy(stderr).to_ascii_lowercase();
    if s.contains("failed to load model")
        || s.contains("invalid model")
        || s.contains("bad magic")
        || s.contains("failed to initialize")
    {
        "model file invalid"
    } else if s.contains("out of memory")
        || s.contains("bad_alloc")
        || s.contains("failed to allocate")
    {
        "out of memory"
    } else {
        "engine crashed"
    }
}

/// Run `spec` and return what the program wrote to stdout (lossy UTF-8, at most 256 KB).
pub async fn run(spec: RunSpec) -> Result<String, RunError> {
    let mut cmd = process::command(&spec.program);
    cmd.args(&spec.args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let (mut child, group) =
        process::spawn_limited(&mut cmd, spec.limits).map_err(|_| RunError::Spawn)?;
    let mut guard = Guard(Some(group));
    let stdin = child.stdin.take();
    let mut stdout = child.stdout.take().ok_or(RunError::Spawn)?;
    let mut stderr = child.stderr.take().ok_or(RunError::Spawn)?;
    let data = spec.stdin;

    let work = async {
        let write = async move {
            if let Some(mut si) = stdin {
                // A program that exits early closes the pipe: not an error here, its exit code tells.
                let _ = si.write_all(&data).await;
                let _ = si.shutdown().await;
            }
            drop(data);
        };
        let read_out = async {
            let mut buf = Vec::new();
            let _ = (&mut stdout).take(MAX_STDOUT).read_to_end(&mut buf).await;
            let _ = tokio::io::copy(&mut stdout, &mut tokio::io::sink()).await;
            buf
        };
        let read_err = async {
            let mut buf = Vec::new();
            let _ = (&mut stderr).take(MAX_STDERR).read_to_end(&mut buf).await;
            let _ = tokio::io::copy(&mut stderr, &mut tokio::io::sink()).await;
            buf
        };
        let ((), out, err) = tokio::join!(write, read_out, read_err);
        let status = child.wait().await;
        (out, err, status)
    };

    match tokio::time::timeout(spec.timeout, work).await {
        Err(_) => {
            if let Some(group) = guard.0.take() {
                group.kill().await;
            }
            let _ = child.kill().await;
            Err(RunError::Timeout)
        }
        Ok((out, err, status)) => {
            if let Some(group) = guard.0.take() {
                group.reap().await;
            }
            match status {
                Ok(s) if s.success() => Ok(String::from_utf8_lossy(&out).into_owned()),
                Ok(s) => Err(RunError::Failed {
                    code: s.code(),
                    reason: reason(&err),
                }),
                Err(_) => Err(RunError::Failed {
                    code: None,
                    reason: "engine crashed",
                }),
            }
        }
    }
}
