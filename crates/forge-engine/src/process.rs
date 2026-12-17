//! Child-process helpers shared by tasks and agent runtimes.

use std::path::{Path, PathBuf};
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::process::Command;

/// Windows process creation flag: no console window.
#[cfg(windows)]
pub(crate) const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Read a stream line by line (lossy UTF-8) until it ends, calling `on_line` with each line as
/// read, line break included. What to log, keep or cap is the caller's business.
pub async fn pump_lines<R: AsyncRead + Unpin>(reader: R, mut on_line: impl FnMut(String)) {
    let mut reader = BufReader::new(reader);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match reader.read_until(b'\n', &mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(_) => on_line(String::from_utf8_lossy(&buf).to_string()),
        }
    }
}

/// Create a command that won't pop up a console window on Windows and that
/// lives in its own process group on Unix (so the whole tree can be killed).
pub fn command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut cmd = Command::new(program);
    cmd.kill_on_drop(true);
    #[cfg(windows)]
    {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(unix)]
    {
        cmd.process_group(0);
    }
    cmd
}

/// Handle that kills a spawned process together with every descendant.
///
/// * Windows: the process is started suspended, assigned to a Job Object
///   (`KILL_ON_JOB_CLOSE`) and then resumed, so every descendant — including
///   MSYS/Git Bash children whose parent chain `taskkill /T` can't follow —
///   is in the job. Dropping the group closes the job, which also reaps
///   leftovers once the execution ends.
/// * Unix: the process leads its own process group.
pub struct KillGroup {
    #[cfg(windows)]
    job: Option<win::Job>,
    pid: Option<u32>,
}

impl KillGroup {
    /// After the main process exited: kill anything it left running (which
    /// would otherwise keep our stdout/stderr pipes open forever).
    pub async fn reap(&self) {
        #[cfg(windows)]
        if let Some(job) = &self.job {
            job.terminate();
        }
        #[cfg(unix)]
        if let Some(pid) = self.pid {
            let _ = Command::new("kill").args(["-KILL", &format!("-{pid}")]).output().await;
        }
    }

    pub async fn kill(&self) {
        #[cfg(windows)]
        {
            match &self.job {
                Some(job) => job.terminate(),
                None => {
                    if let Some(pid) = self.pid {
                        let _ = command("taskkill").args(["/PID", &pid.to_string(), "/T", "/F"]).output().await;
                    }
                }
            }
        }
        #[cfg(unix)]
        if let Some(pid) = self.pid {
            let group = format!("-{pid}");
            let _ = Command::new("kill").args(["-TERM", &group]).output().await;
            tokio::time::sleep(std::time::Duration::from_millis(1000)).await;
            let _ = Command::new("kill").args(["-KILL", &group]).output().await;
        }
    }
}

/// Extra limits for a child that runs native code we don't control (the speech engine).
/// Enforced on Windows through the Job Object and the priority class; other platforms start the
/// child as with [`spawn`].
#[derive(Debug, Clone, Copy, Default)]
pub struct Limits {
    /// At most this many processes alive in the job, the child included (`1`: it can't start others).
    pub active_processes: Option<u32>,
    /// Memory cap per process, in bytes.
    pub memory_bytes: Option<usize>,
    /// Start at below-normal priority.
    pub below_normal: bool,
}

/// Spawn `cmd` (created with [`command`]) so that its whole tree can be killed.
pub fn spawn(cmd: &mut Command) -> std::io::Result<(tokio::process::Child, KillGroup)> {
    spawn_limited(cmd, Limits::default())
}

/// [`spawn`] with [`Limits`].
pub fn spawn_limited(cmd: &mut Command, limits: Limits) -> std::io::Result<(tokio::process::Child, KillGroup)> {
    #[cfg(windows)]
    {
        const CREATE_SUSPENDED: u32 = 0x0000_0004;
        const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x0000_4000;
        let mut flags = CREATE_NO_WINDOW | CREATE_SUSPENDED;
        if limits.below_normal {
            flags |= BELOW_NORMAL_PRIORITY_CLASS;
        }
        cmd.creation_flags(flags);
        let child = cmd.spawn()?;
        let pid = child.id();
        let job = match (child.raw_handle(), pid) {
            (Some(handle), Some(pid)) => {
                let job = win::Job::new(limits).and_then(|j| j.assign(handle).map(|_| j));
                // Resume even if job setup failed, so the process still runs.
                win::resume_process(pid);
                job.map_err(|e| tracing::warn!("job object setup failed, falling back to taskkill: {e}")).ok()
            }
            _ => None,
        };
        Ok((child, KillGroup { job, pid }))
    }
    #[cfg(not(windows))]
    {
        let _ = limits;
        let child = cmd.spawn()?;
        let pid = child.id();
        Ok((child, KillGroup { pid }))
    }
}

#[cfg(windows)]
mod win {
    use std::ffi::c_void;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD, THREADENTRY32,
    };
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
        TerminateJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_ACTIVE_PROCESS,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOB_OBJECT_LIMIT_PROCESS_MEMORY,
    };
    use windows_sys::Win32::System::Threading::{OpenThread, ResumeThread, THREAD_SUSPEND_RESUME};

    /// Owned job handle (stored as usize so the type is Send + Sync).
    pub struct Job(usize);

    impl Job {
        pub fn new(limits: super::Limits) -> std::io::Result<Job> {
            unsafe {
                let h = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if h.is_null() {
                    return Err(std::io::Error::last_os_error());
                }
                let job = Job(h as usize);
                let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                if let Some(n) = limits.active_processes {
                    info.BasicLimitInformation.LimitFlags |= JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
                    info.BasicLimitInformation.ActiveProcessLimit = n.max(1);
                }
                if let Some(bytes) = limits.memory_bytes {
                    info.BasicLimitInformation.LimitFlags |= JOB_OBJECT_LIMIT_PROCESS_MEMORY;
                    info.ProcessMemoryLimit = bytes;
                }
                let ok = SetInformationJobObject(
                    job.handle(),
                    JobObjectExtendedLimitInformation,
                    &info as *const _ as *const c_void,
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                );
                if ok == 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(job)
            }
        }

        fn handle(&self) -> HANDLE {
            self.0 as HANDLE
        }

        pub fn assign(&self, process: std::os::windows::io::RawHandle) -> std::io::Result<()> {
            unsafe {
                if AssignProcessToJobObject(self.handle(), process as HANDLE) == 0 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            Ok(())
        }

        pub fn terminate(&self) {
            unsafe {
                TerminateJobObject(self.handle(), 1);
            }
        }
    }

    impl Drop for Job {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.handle());
            }
        }
    }

    /// Resume every thread of a process started with CREATE_SUSPENDED.
    pub fn resume_process(pid: u32) {
        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
            if snap == INVALID_HANDLE_VALUE {
                return;
            }
            let mut entry: THREADENTRY32 = std::mem::zeroed();
            entry.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
            let mut ok = Thread32First(snap, &mut entry);
            while ok != 0 {
                if entry.th32OwnerProcessID == pid {
                    let t = OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID);
                    if !t.is_null() {
                        ResumeThread(t);
                        CloseHandle(t);
                    }
                }
                ok = Thread32Next(snap, &mut entry);
            }
            CloseHandle(snap);
        }
    }
}

/// Look a program up on PATH (with PATHEXT handling on Windows).
pub fn which(program: &str) -> Option<PathBuf> {
    let p = Path::new(program);
    if p.components().count() > 1 {
        return p.exists().then(|| p.to_path_buf());
    }
    let path = std::env::var_os("PATH")?;
    #[cfg(windows)]
    let exts: Vec<String> = std::env::var("PATHEXT")
        .unwrap_or_else(|_| ".EXE;.CMD;.BAT;.COM".into())
        .split(';')
        .map(|s| s.to_ascii_lowercase())
        .collect();
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(program);
        #[cfg(windows)]
        {
            if candidate.extension().is_some() && candidate.is_file() {
                return Some(candidate);
            }
            for ext in &exts {
                let c = dir.join(format!("{program}{ext}"));
                if c.is_file() {
                    return Some(c);
                }
            }
        }
        #[cfg(not(windows))]
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Resolve the shell argv prefix for a task `script`.
pub fn shell_prefix(shell: Option<&serde_json::Value>) -> Result<Vec<String>, String> {
    use serde_json::Value;
    let name = match shell {
        None => {
            if cfg!(windows) {
                "powershell".to_string()
            } else {
                "sh".to_string()
            }
        }
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(items)) => {
            return items
                .iter()
                .map(|v| v.as_str().map(String::from).ok_or_else(|| "shell array must contain strings".to_string()))
                .collect()
        }
        Some(other) => return Err(format!("invalid shell: {other}")),
    };
    Ok(match name.as_str() {
        "powershell" => vec!["powershell".into(), "-NoProfile".into(), "-NonInteractive".into(), "-Command".into()],
        "pwsh" => vec!["pwsh".into(), "-NoProfile".into(), "-NonInteractive".into(), "-Command".into()],
        "cmd" => vec!["cmd".into(), "/C".into()],
        "bash" => vec![bash_path(), "-c".into()],
        "sh" => vec![if cfg!(windows) { bash_path() } else { "sh".into() }, "-c".into()],
        "python" => vec!["python".into(), "-c".into()],
        "node" => vec!["node".into(), "-e".into()],
        other => vec![other.to_string(), "-c".into()],
    })
}

/// On Windows prefer Git Bash over `C:\Windows\System32\bash.exe` (WSL).
fn bash_path() -> String {
    #[cfg(windows)]
    {
        if let Ok(p) = std::env::var("CLAUDE_CODE_GIT_BASH_PATH") {
            if Path::new(&p).is_file() {
                return p;
            }
        }
        for c in [r"C:\Program Files\Git\bin\bash.exe", r"C:\Program Files (x86)\Git\bin\bash.exe"] {
            if Path::new(c).is_file() {
                return c.to_string();
            }
        }
        if let Some(git) = which("git") {
            // <git>/cmd/git.exe -> <git>/bin/bash.exe
            if let Some(root) = git.parent().and_then(|p| p.parent()) {
                let b = root.join("bin").join("bash.exe");
                if b.is_file() {
                    return b.to_string_lossy().into_owned();
                }
            }
        }
    }
    "bash".to_string()
}

/// Quote an argv for display.
pub fn display_command_line(argv: &[String]) -> String {
    argv.iter()
        .map(|a| {
            if a.is_empty() || a.chars().any(|c| c.is_whitespace() || c == '"' || c == '\'') {
                format!("\"{}\"", a.replace('"', "\\\""))
            } else {
                a.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn pump_lines_hands_over_each_line_as_read() {
        let data: &[u8] = b"one\r\ntwo\n\xff bad utf8\nlast without newline";
        let mut lines = Vec::new();
        pump_lines(data, |l| lines.push(l)).await;
        assert_eq!(lines, vec!["one\r\n", "two\n", "\u{fffd} bad utf8\n", "last without newline"]);
        let mut none = Vec::new();
        pump_lines(&b""[..], |l| none.push(l)).await;
        assert!(none.is_empty());
    }

    #[tokio::test]
    async fn spawn_limited_runs_a_plain_child() {
        let mut cmd = if cfg!(windows) {
            let mut c = command("cmd");
            c.args(["/C", "echo limited"]);
            c
        } else {
            let mut c = command("sh");
            c.args(["-c", "echo limited"]);
            c
        };
        cmd.stdout(std::process::Stdio::piped());
        let limits = Limits { active_processes: Some(1), memory_bytes: Some(512 * 1024 * 1024), below_normal: true };
        let (child, _group) = spawn_limited(&mut cmd, limits).unwrap();
        let out = child.wait_with_output().await.unwrap();
        assert!(String::from_utf8_lossy(&out.stdout).contains("limited"));
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn active_process_limit_stops_the_child_from_starting_another_program() {
        let mut cmd = command("cmd");
        cmd.args(["/C", "echo outer & cmd /C echo inner_ran"]);
        cmd.stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null());
        let limits = Limits { active_processes: Some(1), ..Limits::default() };
        let (child, _group) = spawn_limited(&mut cmd, limits).unwrap();
        let out = child.wait_with_output().await.unwrap();
        let text = String::from_utf8_lossy(&out.stdout).to_string();
        assert!(text.contains("outer"), "{text}");
        assert!(!text.contains("inner_ran"), "a second process started: {text}");
    }
}
