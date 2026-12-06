#Requires -Version 5.1
<#
.SYNOPSIS
    Build the release binary and the UI, and stage them in the install dir.

.DESCRIPTION
    cargo build --release, npm ci + npm run build of the UI and of the VS Code
    extension, then copies forge.exe, ui/dist and the extension
    (extensions/vscode/dist/forge-vscode.vsix, as ui\vscode\forge-vscode.vsix,
    downloadable from the user menu) to %ProgramData%\ClaudeForge\app. If the
    ClaudeForge service is running it is stopped for the copy and started again
    (needs Administrator in that case). Safe to rerun: this is also the "update"
    command.

.PARAMETER SkipUi
    Don't rebuild the UI (reuse ui/dist).

.PARAMETER SkipVscode
    Don't rebuild the VS Code extension (reuse its dist\forge-vscode.vsix if
    there is one; without it Forge offers no extension download).
#>
param([switch]$SkipUi, [switch]$SkipVscode)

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

    if (-not $SkipVscode) {
        Push-Location (Join-Path $root "extensions\vscode")
        try {
            Write-Host "Building the VS Code extension..." -ForegroundColor Cyan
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
# The VS Code extension lives under ui\ (like in a self-deploy); /api/vscode serves it.
$vsix = Join-Path $root "extensions\vscode\dist\forge-vscode.vsix"
if (Test-Path $vsix) {
    New-Item -ItemType Directory -Force -Path (Join-Path $uiTarget "vscode") | Out-Null
    Copy-Item $vsix (Join-Path $uiTarget "vscode\forge-vscode.vsix") -Force
} else {
    Write-Warning "VS Code extension not built ($vsix): Forge will offer no extension download."
}

if ($wasRunning) {
    Start-Service $serviceName
    Write-Host "$serviceName restarted." -ForegroundColor Green
}
Write-Host "Build staged: $install" -ForegroundColor Green
