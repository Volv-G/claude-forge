//! The deployment PowerShell scripts must at least parse (they can't be run in
//! tests: they need Administrator and touch the service).

use std::path::PathBuf;
use std::process::Command;

fn deploy_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("..").join("deploy")
}

fn powershell() -> Option<&'static str> {
    ["powershell", "pwsh"].into_iter().find(|p| Command::new(p).arg("-NoProfile").arg("-Command").arg("exit 0").output().map(|o| o.status.success()).unwrap_or(false))
}

fn parse_errors(ps: &str, script: &PathBuf) -> String {
    let cmd = "$errs = $null; $tokens = $null; \
               [void][System.Management.Automation.Language.Parser]::ParseFile($env:FORGE_PARSE_FILE, [ref]$tokens, [ref]$errs); \
               if ($errs -and $errs.Count -gt 0) { $errs | ForEach-Object { '{0}:{1}: {2}' -f $_.Extent.StartLineNumber, $_.Extent.StartColumnNumber, $_.Message }; exit 1 }";
    let out = Command::new(ps).args(["-NoProfile", "-Command", cmd]).env("FORGE_PARSE_FILE", script).output().expect("run powershell");
    if out.status.success() {
        String::new()
    } else {
        format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr))
    }
}

#[test]
fn deploy_scripts_parse() {
    let Some(ps) = powershell() else {
        eprintln!("PowerShell not available; skipping");
        return;
    };
    let dir = deploy_dir();
    let scripts = ["_common.ps1", "build.ps1", "install-service.ps1", "install-self-deploy.ps1", "uninstall.ps1", "self-deploy/apply-staged.ps1"];
    let mut failures = Vec::new();
    for s in scripts {
        let path = dir.join(s);
        assert!(path.is_file(), "{} is missing", path.display());
        let errs = parse_errors(ps, &path);
        if !errs.is_empty() {
            failures.push(format!("{s}:\n{errs}"));
        }
    }
    assert!(failures.is_empty(), "PowerShell parse errors:\n{}", failures.join("\n"));
}

#[test]
fn apply_script_is_ascii_and_never_executes_staged_files() {
    // Windows PowerShell 5.1 reads BOM-less files as ANSI: keep the privileged script ASCII.
    let text = std::fs::read_to_string(deploy_dir().join("self-deploy").join("apply-staged.ps1")).unwrap();
    assert!(text.is_ascii());
    // No call operator / Start-Process / Invoke-Expression on anything under staging or work.
    for banned in ["Start-Process", "Invoke-Expression", "iex ", "& $staging", "& (Join-Path $staging", "& $work", "& (Join-Path $work"] {
        assert!(!text.contains(banned), "apply-staged.ps1 must not contain `{banned}`");
    }
}
