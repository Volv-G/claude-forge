#Requires -Version 5.1
<#
.SYNOPSIS
    Install the Claude Forge backend as the Windows service 'ClaudeForge' (NSSM),
    running under a dedicated, unprivileged local account.

.DESCRIPTION
    * Builds and stages forge.exe, the UI and claude.exe in
      %ProgramData%\ClaudeForge\app (deploy\build.ps1) unless -SkipBuild.
    * Creates/updates the local standard user (default name `forge`, see FORGE_SERVICE_ACCOUNT; hidden from the sign-in
      screen) with a random password that is only handed to the service
      manager - nobody needs to know it.
    * Data (users, sessions, runs) lives in %ProgramData%\ClaudeForge\data,
      readable only by SYSTEM, Administrators and the service account. Users
      from an earlier data dir are migrated. Manage users from the UI, or with
      `forge user ...` in an elevated shell.
    * Grants the service account Modify on the workspace folder (and read on
      the pipeline/component folders) - nothing else in your profile.
    * Claude auth for agent nodes, stored only in the service's environment:
        token  - `claude setup-token` (your Claude subscription). Only for your
                 own use: if other people will run agents here, use an API key.
        apikey - an Anthropic API key (pay as you go).
      Re-running reuses the existing secret unless -ResetClaudeAuth.
    * Installs the service: `forge serve --require-auth` on 127.0.0.1; IIS is
      the public listener (deploy\setup-iis.ps1).
    * Sets up self-deploy (deploy\install-self-deploy.ps1): Prime can redeploy
      Forge through a SYSTEM scheduled task the service account may only trigger.

    Must run as Administrator.
#>
param(
    [string]$Workspace,
    [string]$DataDir,
    [string]$ServiceAccount,
    [ValidateSet("", "token", "apikey")]
    [string]$ClaudeAuth = "",
    [switch]$ResetClaudeAuth,
    [switch]$SkipBuild,
    # Optional: CARGO_TARGET_DIR of the self-deploy build (e.g. D:\forge-cache\target-deploy).
    # Default: %USERPROFILE%\forge-target-deploy of the service account.
    [string]$DeployTargetDir,
    # Optional: path to nssm.exe. Default: nssm.exe on PATH, then tools\nssm.exe, then a download from nssm.cc.
    [string]$NssmPath,
    # Skip installing the local dictation engine (whisper.cpp) into the data dir (speech folder, bin subfolder).
    [switch]$NoSpeechEngine
)

. "$PSScriptRoot\_common.ps1"
Refresh-Path
Assert-Admin

$root = Get-ForgeRoot
$settings = Get-ForgeSettings
$legacyDataDir = $settings["FORGE_DATA_DIR"]
if (-not $Workspace) { $Workspace = $settings["FORGE_WORKSPACE"] }
if (-not $DataDir) { $DataDir = Join-Path $env:ProgramData "ClaudeForge\data" }
if (-not $ServiceAccount) { $ServiceAccount = $settings["FORGE_SERVICE_ACCOUNT"] }
$port = $settings["FORGE_PORT"]
$serviceName = Get-ServiceName
$install = Get-InstallDir
$forge = Join-Path $install "forge.exe"
$claudeExe = Join-Path $install "claude.exe"
$nssm = Find-Nssm $NssmPath

if (-not (Test-Path $Workspace)) { Write-Error "Workspace '$Workspace' does not exist."; exit 1 }

if (-not $SkipBuild) { & (Join-Path $PSScriptRoot "build.ps1") }
if (-not (Test-Path $forge)) { Write-Error "$forge not found - run deploy\build.ps1."; exit 1 }
# The service process (nssm) runs as the service account: run it from the
# install dir, not from the checkout in your profile.
$installedNssm = Join-Path $install "nssm.exe"
if (-not (Test-Path $installedNssm) -or ((Get-Item $nssm).Length -ne (Get-Item $installedNssm).Length)) {
    $svcRunning = (Get-Service $serviceName -ErrorAction SilentlyContinue).Status -eq "Running"
    if (-not $svcRunning) { Copy-Item $nssm $installedNssm -Force }
}
if (Test-Path $installedNssm) { $nssm = $installedNssm }

# ---- Service account -----------------------------------------------------------
function New-RandomPassword {
    $chars = [char[]]"ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789!#%+-=?@_"
    $bytes = New-Object byte[] 40
    [Security.Cryptography.RandomNumberGenerator]::Create().GetBytes($bytes)
    return -join ($bytes | ForEach-Object { $chars[$_ % $chars.Length] })
}
$accountPassword = New-RandomPassword
$securePassword = ConvertTo-SecureString $accountPassword -AsPlainText -Force
$existingUser = Get-LocalUser -Name $ServiceAccount -ErrorAction SilentlyContinue
if ($existingUser) {
    Write-Host "Resetting the password of local user '$ServiceAccount'..." -ForegroundColor DarkGray
    Set-LocalUser -Name $ServiceAccount -Password $securePassword -PasswordNeverExpires $true
    Enable-LocalUser -Name $ServiceAccount
} else {
    Write-Host "Creating local user '$ServiceAccount'..." -ForegroundColor Cyan
    New-LocalUser -Name $ServiceAccount -Password $securePassword -PasswordNeverExpires `
        -UserMayNotChangePassword -AccountNeverExpires `
        -FullName "Claude Forge service" -Description "Runs the Claude Forge service and its agents" | Out-Null
}
# Member of Users (not Administrators); hidden from the sign-in screen.
$usersGroup = Get-LocalGroup -SID "S-1-5-32-545"
if (-not (Get-LocalGroupMember -Group $usersGroup -Member $ServiceAccount -ErrorAction SilentlyContinue)) {
    Add-LocalGroupMember -Group $usersGroup -Member $ServiceAccount
}
$adminsGroup = Get-LocalGroup -SID "S-1-5-32-544"
if (Get-LocalGroupMember -Group $adminsGroup -Member $ServiceAccount -ErrorAction SilentlyContinue) {
    Write-Error "'$ServiceAccount' is an Administrator - refusing to run agents with admin rights."; exit 1
}
$hideKey = "HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon\SpecialAccounts\UserList"
New-Item -Path $hideKey -Force | Out-Null
Set-ItemProperty -Path $hideKey -Name $ServiceAccount -Value 0 -Type DWord

# ---- Data dir (private) ---------------------------------------------------------
New-Item -ItemType Directory -Force -Path $DataDir | Out-Null
$usersFile = Join-Path $DataDir "users.json"
if (-not (Test-Path $usersFile) -and $legacyDataDir -and ($legacyDataDir -ne $DataDir) -and (Test-Path (Join-Path $legacyDataDir "users.json"))) {
    Write-Host "Migrating users from $legacyDataDir..." -ForegroundColor Cyan
    Copy-Item (Join-Path $legacyDataDir "users.json") $usersFile
}
# Protected ACL on the folder only, then make everything inside inherit it.
# (Applying inheritable grants to files with /T leaves them with an empty ACL.)
$null = & icacls "$DataDir" /inheritance:r /grant:r "*S-1-5-18:(OI)(CI)F" "*S-1-5-32-544:(OI)(CI)F" "${ServiceAccount}:(OI)(CI)M" /C /Q
if (Get-ChildItem $DataDir -Force) { $null = & icacls "$DataDir\*" /reset /T /C /Q }
New-Item -ItemType Directory -Force -Path (Join-Path $DataDir "logs") | Out-Null
# ---- Local dictation engine (optional; deploy\speech-engine.json, docs/speech.md) ----
if (-not $NoSpeechEngine) {
    try {
        & (Join-Path $PSScriptRoot "install-speech-engine.ps1") -DataDir $DataDir
        $speechBin = Join-Path $DataDir "speech\bin"
        if (Test-Path $speechBin) {
            # The service account may run the engine but not change it.
            $null = & icacls "$speechBin" /inheritance:r /grant:r "*S-1-5-18:(OI)(CI)F" "*S-1-5-32-544:(OI)(CI)F" "${ServiceAccount}:(OI)(CI)RX" /C /Q
        }
    } catch { Write-Warning "Speech engine not installed: $_ (dictation stays off; rerun deploy\install-speech-engine.ps1)" }
}

$usersOut = & $forge user list --data-dir $DataDir
if ($usersOut -match "no users") {
    Write-Host "No users yet - create the first admin account." -ForegroundColor Yellow
    $admin = Read-Host "Admin username"
    $created = $false
    for ($try = 1; $try -le 3 -and -not $created; $try++) {
        & $forge user add $admin --role admin --data-dir $DataDir
        $created = ($LASTEXITCODE -eq 0)
    }
    if (-not $created) { Write-Error "Creating the admin user failed."; exit 1 }
} else {
    Write-Host "Users:" -ForegroundColor DarkGray
    $usersOut | ForEach-Object { Write-Host "  $_" -ForegroundColor DarkGray }
}

# ---- File access for the service account ----------------------------------------
Write-Host "Granting '$ServiceAccount' Modify on $Workspace (may take a moment)..." -ForegroundColor Cyan
$null = & icacls "$Workspace" /grant "${ServiceAccount}:(OI)(CI)M" /C /Q
$pipelines = @(); $components = @()
foreach ($d in @((Join-Path $root "pipelines"), (Join-Path $root "examples\pipelines"))) {
    if (Test-Path $d) { $pipelines += @("--pipelines", $d); $null = & icacls "$d" /grant "${ServiceAccount}:(OI)(CI)RX" /C /Q }
}
foreach ($d in @((Join-Path $root "components"), (Join-Path $root "examples\components"))) {
    if (Test-Path $d) { $components += @("--components", $d); $null = & icacls "$d" /grant "${ServiceAccount}:(OI)(CI)RX" /C /Q }
}

# ---- Claude auth -----------------------------------------------------------------
$authVars = @{}
if ((Get-Service $serviceName -ErrorAction SilentlyContinue) -and -not $ResetClaudeAuth -and -not $ClaudeAuth) {
    $old = $ErrorActionPreference; $ErrorActionPreference = "Continue"
    $existingEnv = & $nssm get $serviceName AppEnvironmentExtra 2>$null
    $ErrorActionPreference = $old
    foreach ($line in $existingEnv) {
        $l = "$line".Trim([char]0, ' ')
        foreach ($k in @("CLAUDE_CODE_OAUTH_TOKEN", "ANTHROPIC_API_KEY")) {
            if ($l.StartsWith("$k=") -and $l.Length -gt $k.Length + 1) { $authVars[$k] = $l.Substring($k.Length + 1) }
        }
    }
    if ($authVars.Count) { Write-Host "Reusing the existing Claude auth ($($authVars.Keys -join ', '))." -ForegroundColor DarkGray }
}
if (-not $authVars.Count) {
    if (-not $ClaudeAuth) {
        Write-Host ""
        Write-Host "How should agent nodes authenticate to Claude?" -ForegroundColor Cyan
        Write-Host "  [1] Claude subscription token (claude setup-token) - only for your own use"
        Write-Host "  [2] Anthropic API key - required if other people will run agents here"
        Write-Host "  [3] Skip - agent nodes will fail until configured (rerun with -ResetClaudeAuth)"
        $choice = Read-Host "Choice"
        $ClaudeAuth = switch ($choice) { "1" { "token" } "2" { "apikey" } default { "" } }
    }
    if ($ClaudeAuth -eq "token") {
        $run = Read-Host "Run 'claude setup-token' now in this window? [Y/n]"
        if ($run -ne "n") {
            Write-Host "Follow the prompts; copy the token it prints at the end." -ForegroundColor Yellow
            & $claudeExe setup-token
        }
        $tok = Read-Host -AsSecureString "Paste the token"
        $authVars["CLAUDE_CODE_OAUTH_TOKEN"] = [Runtime.InteropServices.Marshal]::PtrToStringAuto(
            [Runtime.InteropServices.Marshal]::SecureStringToBSTR($tok)).Trim()
    } elseif ($ClaudeAuth -eq "apikey") {
        $key = Read-Host -AsSecureString "Anthropic API key"
        $authVars["ANTHROPIC_API_KEY"] = [Runtime.InteropServices.Marshal]::PtrToStringAuto(
            [Runtime.InteropServices.Marshal]::SecureStringToBSTR($key)).Trim()
    }
}

# Keep session folders granted with deploygrant-sessions.ps1.
$sessionDirArgs = @()
if (Get-Service $serviceName -ErrorAction SilentlyContinue) {
    foreach ($d in (Get-ServiceSessionDirs $nssm $serviceName)) { $sessionDirArgs += @("--sessions-dir", $d) }
}

$svcArgs = @(
    "serve",
    "--host", "127.0.0.1",
    "--port", $port,
    "--require-auth",
    "--data-dir", $DataDir,
    "--workspace", $Workspace,
    "--workspace-root", $Workspace,
    "--ui-dir", (Join-Path $install "ui"),
    "--claude-bin", $claudeExe
) + $pipelines + $components + $sessionDirArgs
if ($authVars.ContainsKey("ANTHROPIC_API_KEY")) { $svcArgs += "--keep-api-key" }
# Let Prime redeploy Forge (needs the one-time setup in deploy\install-self-deploy.ps1, run below).
$svcArgs += "--self-deploy"
if ($DeployTargetDir) { $svcArgs += @("--deploy-target-dir", $DeployTargetDir) }

$envPairs = @(
    "RUST_LOG=info",
    "NO_COLOR=1",
    # Repos in the workspace are owned by you, not the service account; let git
    # (run by tasks and agents) use them without 'dubious ownership' errors.
    "GIT_CONFIG_COUNT=1",
    "GIT_CONFIG_KEY_0=safe.directory",
    "GIT_CONFIG_VALUE_0=*"
)
foreach ($k in $authVars.Keys) { if ($authVars[$k]) { $envPairs += "$k=$($authVars[$k])" } }

# ---- Install or update in place ----------------------------------------------------
# (Removing and re-creating fails while anything - e.g. an open Services
# console - holds a handle: the old entry lingers "marked for deletion".)
function Quote-Arg([string]$a) {
    if ($a -match '[\s"]') { return '"' + $a.Replace('"', '\"') + '"' } else { return $a }
}
$old = $ErrorActionPreference; $ErrorActionPreference = "Continue"
if (Get-Service $serviceName -ErrorAction SilentlyContinue) {
    Write-Host "Updating service '$serviceName' (runs as .\$ServiceAccount)..." -ForegroundColor Cyan
    & $nssm stop $serviceName 2>&1 | Out-Null
    & $nssm set $serviceName Application $forge 2>&1 | Out-Null
} else {
    Write-Host "Installing service '$serviceName' (runs as .\$ServiceAccount)..." -ForegroundColor Cyan
    & $nssm install $serviceName $forge 2>&1 | Out-Null
}
$ErrorActionPreference = $old
if ($LASTEXITCODE -ne 0) {
    Write-Error "Could not install/update the service (exit $LASTEXITCODE). If it is 'marked for deletion', close any Services (services.msc) window and rerun."
    exit 1
}
# Make sure the service host is the nssm.exe in the install dir.
$null = & sc.exe config $serviceName binPath= "`"$nssm`""
& $nssm set $serviceName AppParameters (($svcArgs | ForEach-Object { Quote-Arg "$_" }) -join " ") | Out-Null
& $nssm set $serviceName AppDirectory $Workspace | Out-Null
& $nssm set $serviceName DisplayName "Claude Forge" | Out-Null
& $nssm set $serviceName Description "Claude Forge agentic pipeline harness (behind IIS)" | Out-Null
& $nssm set $serviceName Start SERVICE_AUTO_START | Out-Null
& $nssm set $serviceName AppStdout (Join-Path $DataDir "logs\service.log") | Out-Null
& $nssm set $serviceName AppStderr (Join-Path $DataDir "logs\service.log") | Out-Null
& $nssm set $serviceName AppRotateFiles 1 | Out-Null
& $nssm set $serviceName AppRotateBytes 5242880 | Out-Null
& $nssm set $serviceName AppStopMethodConsole 5000 | Out-Null
& $nssm set $serviceName AppEnvironmentExtra @envPairs | Out-Null
# NSSM grants the account "Log on as a service".
& $nssm set $serviceName ObjectName ".\$ServiceAccount" $accountPassword | Out-Null
if ($LASTEXITCODE -ne 0) { Write-Error "Setting the service logon failed."; exit 1 }
$accountPassword = $null

Write-Settings @{ FORGE_WORKSPACE = $Workspace; FORGE_DATA_DIR = $DataDir; FORGE_SERVICE_ACCOUNT = $ServiceAccount }

# Self-deploy: staging folder, privileged apply script + scheduled task (the
# service arguments, including --self-deploy, are set above).
& (Join-Path $PSScriptRoot "install-self-deploy.ps1") -ServiceAccount $ServiceAccount -SkipService

Write-Host "Starting service..." -ForegroundColor Cyan
& $nssm start $serviceName | Out-Null
Start-Sleep -Seconds 3
Get-Service $serviceName | Format-Table -AutoSize
try {
    $health = Invoke-RestMethod -Uri "http://127.0.0.1:$port/api/health" -TimeoutSec 10
    Write-Host "Service healthy: version $($health.version), auth enabled: $($health.auth_enabled), claude: $($health.claude_bin)" -ForegroundColor Green
} catch {
    Write-Warning "Health check failed: $_. See $DataDir\logs\service.log"
}
$publicHost = $settings["FORGE_PUBLIC_HOST"]
if ($publicHost) { Write-Host "Open https://$publicHost$($settings["FORGE_URL_PREFIX"])/" -ForegroundColor Green }
