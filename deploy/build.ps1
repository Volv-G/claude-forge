#Requires -Version 5.1
<#
.SYNOPSIS
    Build the release binary and the UI, and stage them in the install dir.

.DESCRIPTION
    cargo build --release, npm ci + npm run build, then copies forge.exe and
    ui/dist to %ProgramData%\ClaudeForge\app. If the ClaudeForge service is
    running it is stopped for the copy and started again (needs Administrator
    in that case). Safe to rerun: this is also the "update" command.

.PARAMETER SkipUi
    Don't rebuild the UI (reuse ui/dist).
#>
param([switch]$SkipUi)

. "$PSScriptRoot\_common.ps1"
Refresh-Path

$root = Get-ForgeRoot
$install = Get-InstallDir
$serviceName = Get-ServiceName

Push-Location $root
try {
    # build.rs embeds the commit (+dirty for uncommitted changes) into forge.exe;
    # /api/health and the UI header show it.
    $commit = (& git rev-parse --short HEAD 2>$null)
    if ($commit -and (& git status --porcelain --untracked-files=no 2>$null)) { $commit += "+dirty" }
    Write-Host "Building forge (release), commit: $commit" -ForegroundColor Cyan
    Invoke-Checked "cargo build" { cargo build --release -p forge-app }

    if (-not $SkipUi) {
        Push-Location (Join-Path $root "ui")
        try {
            Write-Host "Building UI..." -ForegroundColor Cyan
            if (-not (Test-Path "node_modules")) { Invoke-Checked "npm ci" { npm ci --no-audit --no-fund } }
            Invoke-Checked "npm run build" { npm run build }
        } finally { Pop-Location }
    }
} finally { Pop-Location }

$svc = Get-Service $serviceName -ErrorAction SilentlyContinue
$wasRunning = $svc -and $svc.Status -eq "Running"
if ($wasRunning) {
    Assert-Admin
    Write-Host "Stopping $serviceName for the update..." -ForegroundColor Yellow
    Stop-Service $serviceName
    (Get-Service $serviceName).WaitForStatus("Stopped", [TimeSpan]::FromSeconds(30))
}

Write-Host "Staging to $install..." -ForegroundColor Cyan
New-Item -ItemType Directory -Force -Path $install | Out-Null
Copy-Item (Join-Path $root "target\release\forge.exe") (Join-Path $install "forge.exe") -Force
# Ship the Claude Code CLI next to forge.exe: the service account can't read
# your profile (where the VS Code extension keeps it).
$claude = Find-ClaudeExe
if ($claude) {
    Copy-Item $claude (Join-Path $install "claude.exe") -Force
    Write-Host "Claude Code CLI: $claude" -ForegroundColor DarkGray
} else {
    Write-Warning "Claude Code CLI not found - agent nodes won't work until claude.exe is in $install."
}
$uiTarget = Join-Path $install "ui"
if (Test-Path $uiTarget) { Remove-Item $uiTarget -Recurse -Force }
Copy-Item (Join-Path $root "ui\dist") $uiTarget -Recurse

if ($wasRunning) {
    Start-Service $serviceName
    Write-Host "$serviceName restarted." -ForegroundColor Green
}
Write-Host "Build staged: $install" -ForegroundColor Green
