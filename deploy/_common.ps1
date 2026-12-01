# Shared helpers for the Claude Forge deployment scripts.
$ErrorActionPreference = "Stop"

function Get-ForgeRoot {
    return (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
}

function Refresh-Path {
    $machine = [Environment]::GetEnvironmentVariable("Path", "Machine")
    $user = [Environment]::GetEnvironmentVariable("Path", "User")
    $env:Path = "$machine;$user;$env:USERPROFILE\.cargo\bin"
}

function Test-Admin {
    $current = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
    return $current.IsInRole([Security.Principal.WindowsBuiltinRole]::Administrator)
}

function Assert-Admin {
    if (-not (Test-Admin)) {
        Write-Error "This script must run as Administrator."
        exit 1
    }
}

# Where the service binary + UI are installed (separate from the checkout so
# rebuilding never fights a running service for forge.exe).
function Get-InstallDir { return (Join-Path $env:ProgramData "ClaudeForge\app") }
function Get-ServiceName { return "ClaudeForge" }

function Get-SettingsFile { return (Join-Path (Get-ForgeRoot) "forge.env") }

# Parse <root>/forge.env (KEY=VALUE per line, # = comment). Holds deployment
# settings only - no secrets (users live in <data-dir>/users.json).
function Read-Settings {
    $path = Get-SettingsFile
    $map = @{}
    if (-not (Test-Path $path)) { return $map }
    foreach ($raw in (Get-Content -LiteralPath $path -Encoding UTF8)) {
        $line = $raw.Trim()
        if (-not $line -or $line.StartsWith("#")) { continue }
        $eq = $line.IndexOf("=")
        if ($eq -lt 1) { continue }
        $map[$line.Substring(0, $eq).Trim()] = $line.Substring($eq + 1).Trim().Trim('"')
    }
    return $map
}

function Write-Settings([hashtable]$updates) {
    $existing = Read-Settings
    foreach ($key in $updates.Keys) { $existing[$key] = $updates[$key] }
    $lines = @("# Claude Forge deployment settings (written by deploy/*.ps1).")
    foreach ($key in ($existing.Keys | Sort-Object)) { $lines += "$key=$($existing[$key])" }
    [IO.File]::WriteAllLines((Get-SettingsFile), $lines, (New-Object Text.UTF8Encoding($false)))
}

# Settings with defaults applied.
function Get-ForgeSettings {
    $s = Read-Settings
    $profileDir = $env:USERPROFILE
    $defaults = @{
        FORGE_PORT       = "7300"
        FORGE_URL_PREFIX = "/forge"
        FORGE_DATA_DIR   = (Join-Path $env:ProgramData "ClaudeForge\data")
        FORGE_WORKSPACE  = (Join-Path $profileDir "GitHub")
        FORGE_SERVICE_ACCOUNT = "forge"
    }
    foreach ($k in $defaults.Keys) { if (-not $s[$k]) { $s[$k] = $defaults[$k] } }
    return $s
}

function Find-Nssm {
    $root = Get-ForgeRoot
    $local = Join-Path $root "tools\nssm.exe"
    if (Test-Path $local) { return $local }
    # Reuse the copy ExampleApp already downloaded, if present.
    $exampleapp = Join-Path $env:USERPROFILE "GitHub\ExampleApp\tools\nssm.exe"
    if (Test-Path $exampleapp) {
        New-Item -ItemType Directory -Force -Path (Split-Path $local) | Out-Null
        Copy-Item $exampleapp $local
        return $local
    }
    Write-Host "Downloading NSSM..." -ForegroundColor Cyan
    $tools = Split-Path $local
    New-Item -ItemType Directory -Force -Path $tools | Out-Null
    $zip = Join-Path $tools "nssm.zip"
    Invoke-WebRequest -Uri "https://nssm.cc/release/nssm-2.24.zip" -OutFile $zip -UseBasicParsing
    Expand-Archive -Path $zip -DestinationPath $tools -Force
    $extracted = Get-ChildItem -Path $tools -Directory -Filter "nssm-*" | Select-Object -First 1
    Copy-Item (Join-Path $extracted.FullName "win64\nssm.exe") $local -Force
    Remove-Item $zip -ErrorAction SilentlyContinue
    Remove-Item $extracted.FullName -Recurse -Force -ErrorAction SilentlyContinue
    return $local
}

# Run a native command, failing the script on a non-zero exit code.
function Invoke-Checked([string]$what, [scriptblock]$block) {
    & $block
    if ($LASTEXITCODE -ne 0) { throw "$what failed (exit code $LASTEXITCODE)." }
}

# The Claude Code CLI to ship with the service: PATH, ~/.local/bin, then the
# newest VS Code / Cursor extension bundle.
function Find-ClaudeExe {
    $cmd = Get-Command claude -ErrorAction SilentlyContinue
    if ($cmd -and $cmd.Source -like "*.exe") { return $cmd.Source }
    $local = Join-Path $env:USERPROFILE ".local\bin\claude.exe"
    if (Test-Path $local) { return $local }
    $best = $null; $bestVer = $null
    foreach ($ext in @(".vscode", ".vscode-insiders", ".cursor", ".windsurf")) {
        $dir = Join-Path $env:USERPROFILE "$ext\extensions"
        if (-not (Test-Path $dir)) { continue }
        foreach ($d in Get-ChildItem $dir -Directory -Filter "anthropic.claude-code-*") {
            $exe = Join-Path $d.FullName "resources\native-binary\claude.exe"
            if (-not (Test-Path $exe)) { continue }
            $m = [regex]::Match($d.Name, '(\d+)\.(\d+)\.(\d+)')
            if (-not $m.Success) { continue }
            $ver = [version]"$($m.Groups[1]).$($m.Groups[2]).$($m.Groups[3])"
            if (-not $bestVer -or $ver -gt $bestVer) { $best = $exe; $bestVer = $ver }
        }
    }
    return $best
}

# Is $path a folder INSIDE some <...>\.claude\projects (not .claude or projects itself)?
function Test-SessionFolderPath([string]$path) {
    return ($path.TrimEnd('\') -match '\\\.claude\\projects\\[^\\]+')
}

# The --sessions-dir folders in the service's current arguments (empty if none / no service).
function Get-ServiceSessionDirs([string]$nssm, [string]$serviceName) {
    $old = $ErrorActionPreference; $ErrorActionPreference = "Continue"
    $params = ((& $nssm get $serviceName AppParameters 2>$null) | Out-String).Replace([string][char]0, "").Trim()
    $ErrorActionPreference = $old
    $dirs = @()
    foreach ($m in [regex]::Matches($params, '--sessions-dir\s+(?:"((?:[^"\\]|\\.)*)"|(\S+))')) {
        if ($m.Groups[1].Success) { $dirs += $m.Groups[1].Value.Replace('\"', '"') } else { $dirs += $m.Groups[2].Value }
    }
    return $dirs
}
