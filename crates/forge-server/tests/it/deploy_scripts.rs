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
    let scripts = ["_common.ps1", "build.ps1", "install-service.ps1", "install-self-deploy.ps1", "grant-sessions.ps1", "install-grant-helper.ps1", "uninstall.ps1", "self-deploy/apply-staged.ps1"];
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
fn grant_sessions_regexes() {
    let Some(ps) = powershell() else {
        eprintln!("PowerShell not available; skipping");
        return;
    };
    // Run the real helpers from _common.ps1 and the --sessions-dir pattern from grant-sessions.ps1.
    let script = r#"
. $env:FORGE_COMMON
$bad = @()
foreach ($p in @('C:\Users\a\.claude\projects\X', 'C:\Users\a\.claude\projects\X\sub', 'C:\Users\a\.claude\projects\X\')) {
    if (-not (Test-SessionFolderPath $p)) { $bad += "should accept $p" }
}
foreach ($p in @('C:\Users\a\.claude', 'C:\Users\a\.claude\projects', 'C:\Users\a\.claude\projects\', 'C:\Users\a\Documents')) {
    if (Test-SessionFolderPath $p) { $bad += "should refuse $p" }
}
$text = Get-Content -Raw $env:FORGE_GRANT
$m = [regex]::Match($text, '\$pattern = ''([^'']+)''')
if (-not $m.Success) { $bad += 'pattern not found' } else {
    $re = $m.Groups[1].Value
    $params = 'serve --sessions-dir "C:\a b\x" --port 1 --sessions-dir C:\c\d'
    $found = [regex]::Matches($params, $re)
    if ($found.Count -ne 2) { $bad += "pattern found $($found.Count)" }
    if ([regex]::Replace($params, $re, '') -ne 'serve --port 1') { $bad += 'replace result wrong' }
}
if ($bad) { $bad; exit 1 }
"#;
    let dir = deploy_dir();
    let out = Command::new(ps)
        .args(["-NoProfile", "-Command", script])
        .env("FORGE_COMMON", dir.join("_common.ps1"))
        .env("FORGE_GRANT", dir.join("grant-sessions.ps1"))
        .output()
        .expect("run powershell");
    assert!(out.status.success(), "{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
}

#[test]
fn grant_sessions_all_projects_switch() {
    let text = std::fs::read_to_string(deploy_dir().join("grant-sessions.ps1")).unwrap();
    for needle in ["[switch]$AllProjects", "[string]$User", "[switch]$Yes", "Read-Host", "(OI)(CI)RX", "--sessions-dir", "READ ALL Claude Code transcripts"] {
        assert!(text.contains(needle), "grant-sessions.ps1 lacks {needle}");
    }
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
