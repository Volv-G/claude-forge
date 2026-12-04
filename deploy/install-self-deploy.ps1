#Requires -Version 5.1
<#
.SYNOPSIS
    One-time (idempotent) setup that lets Prime redeploy Claude Forge itself.
    Must run as Administrator. See docs/self-deploy.md.

.DESCRIPTION
    * creates %ProgramData%\ClaudeForge\staging (service account: Modify) - where
      the unprivileged build drops forge.exe + ui + manifest.json
    * copies deploy\self-deploy\apply-staged.ps1 into
      %ProgramData%\ClaudeForge\app\self-deploy\ - SYSTEM/Administrators full
      control, the service account READ+EXECUTE ONLY (it must not be able to
      change anything SYSTEM executes)
    * registers the Scheduled Task 'ClaudeForge Deploy': runs that script as
      SYSTEM (highest privileges), on demand only (no trigger)
    * lets the service account RUN that task (and only that): read+execute in
      the task's security descriptor
    * adds `--self-deploy` to the service arguments and restarts the service
      (skip with -SkipService; install-service.ps1 does that itself)

    Re-run it after changing deploy\self-deploy\apply-staged.ps1 (the self-deploy
    cannot update its own privileged script - by design).
#>
param(
    [string]$ServiceAccount,
    # Don't touch the service (install-service.ps1 passes its own arguments and starts it).
    [switch]$SkipService,
    # Optional: CARGO_TARGET_DIR of the self-deploy build (adds --deploy-target-dir to the service arguments).
    [string]$DeployTargetDir
)

. "$PSScriptRoot\_common.ps1"
Refresh-Path
Assert-Admin

$settings = Get-ForgeSettings
if (-not $ServiceAccount) { $ServiceAccount = $settings["FORGE_SERVICE_ACCOUNT"] }
$serviceName = Get-ServiceName
$install = Get-InstallDir
$base = Split-Path -Parent $install                     # %ProgramData%\ClaudeForge
$staging = Join-Path $base "staging"
$sdDir = Join-Path $install "self-deploy"
$sdScript = Join-Path $sdDir "apply-staged.ps1"
$taskName = "ClaudeForge Deploy"

if (-not (Get-LocalUser -Name $ServiceAccount -ErrorAction SilentlyContinue)) {
    Write-Error "Local user '$ServiceAccount' does not exist - run deploy\install-service.ps1 first."
    exit 1
}
$adminsGroup = Get-LocalGroup -SID "S-1-5-32-544"
if (Get-LocalGroupMember -Group $adminsGroup -Member $ServiceAccount -ErrorAction SilentlyContinue) {
    Write-Error "'$ServiceAccount' is an Administrator - refusing to set up self-deploy for it."
    exit 1
}
$accountSid = (New-Object Security.Principal.NTAccount("$env:COMPUTERNAME\$ServiceAccount")).Translate([Security.Principal.SecurityIdentifier]).Value

# ---- 1. Staging folder: the service account may write here -----------------------
New-Item -ItemType Directory -Force -Path $staging | Out-Null
$null = & icacls "$staging" /inheritance:r /grant:r "*S-1-5-18:(OI)(CI)F" "*S-1-5-32-544:(OI)(CI)F" "*${accountSid}:(OI)(CI)M" /C /Q
Write-Host "Staging folder: $staging" -ForegroundColor Green

# ---- 2. The privileged script: the service account may only read/execute ---------
New-Item -ItemType Directory -Force -Path $sdDir | Out-Null
$null = & icacls "$sdDir" /inheritance:r /grant:r "*S-1-5-18:(OI)(CI)F" "*S-1-5-32-544:(OI)(CI)F" "*${accountSid}:(OI)(CI)RX" /C /Q
Copy-Item (Join-Path $PSScriptRoot "self-deploy\apply-staged.ps1") $sdScript -Force
$null = & icacls "$sdScript" /reset /Q
Write-Host "Apply script:   $sdScript" -ForegroundColor Green
# The service account must not be able to replace the installed binary or the folders above the script.
$appAcl = (& icacls "$install") -split "`n"
if (@($appAcl | Where-Object { $_ -match [regex]::Escape($ServiceAccount) -and $_ -match '\((F|M|W)\)' }).Count -gt 0) {
    Write-Warning "'$ServiceAccount' appears to have write access to $install - it should only have read access there."
}

# ---- 3. The scheduled task (SYSTEM, on demand only) ---------------------------------
$action = New-ScheduledTaskAction -Execute "powershell.exe" -Argument "-NoProfile -ExecutionPolicy Bypass -File `"$sdScript`" -Port $($settings["FORGE_PORT"])"
$principal = New-ScheduledTaskPrincipal -UserId "SYSTEM" -LogonType ServiceAccount -RunLevel Highest
$taskSettings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries `
    -MultipleInstances IgnoreNew -ExecutionTimeLimit (New-TimeSpan -Minutes 30)
Register-ScheduledTask -TaskName $taskName -Action $action -Principal $principal -Settings $taskSettings `
    -Description "Applies a staged Claude Forge build (see docs/self-deploy.md). Triggered on demand by the service account." -Force | Out-Null
Write-Host "Scheduled task: '$taskName' (SYSTEM, on demand)" -ForegroundColor Green

# ---- 4. Let the service account run (only) that task ---------------------------------
# Task Scheduler security descriptor via the Schedule.Service COM API: keep the
# default ACEs, replace any ACE of the service account with read+execute.
$scheduler = New-Object -ComObject Schedule.Service
$scheduler.Connect()
$task = $scheduler.GetFolder("\").GetTask($taskName)
$DACL_SECURITY_INFORMATION = 4
$sddl = $task.GetSecurityDescriptor($DACL_SECURITY_INFORMATION)
$sddl = [regex]::Replace($sddl, "\([A-Z]*;[A-Z]*;[A-Z]*;;;" + [regex]::Escape($accountSid) + "\)", "")
$head = [regex]::Match($sddl, "^D:[A-Z]*").Value
if (-not $head) { throw "Unexpected security descriptor: $sddl" }
$sddl = $head + "(A;;FRFX;;;$accountSid)" + $sddl.Substring($head.Length)
$task.SetSecurityDescriptor($sddl, 0)
Write-Host "'$ServiceAccount' may run the task (read+execute only)." -ForegroundColor Green

# ---- 5. Service argument + restart -------------------------------------------------------
if ($SkipService) { return }
$nssm = Join-Path $install "nssm.exe"
if (-not (Test-Path $nssm)) { $nssm = Find-Nssm }
if (-not (Get-Service $serviceName -ErrorAction SilentlyContinue)) {
    Write-Warning "Service '$serviceName' is not installed; run deploy\install-service.ps1 (it includes --self-deploy)."
    return
}
$old = $ErrorActionPreference; $ErrorActionPreference = "Continue"
$params = ((& $nssm get $serviceName AppParameters 2>$null) | Out-String).Replace([string][char]0, "").Trim()
$ErrorActionPreference = $old
if ($params -notmatch "(^|\s)--self-deploy(\s|$)") {
    Write-Host "Adding --self-deploy to the service arguments..." -ForegroundColor Cyan
    & $nssm set $serviceName AppParameters "$params --self-deploy" | Out-Null
    Write-Warning "Restarting $serviceName now: running work is interrupted."
    $ErrorActionPreference = "Continue"
    & $nssm restart $serviceName 2>&1 | Out-Null
    $ErrorActionPreference = $old
    Start-Sleep -Seconds 4
} else {
    Write-Host "The service already runs with --self-deploy." -ForegroundColor DarkGray
}
if ($DeployTargetDir -and $params -notmatch "--deploy-target-dir") {
    Write-Host "Adding --deploy-target-dir to the service arguments..." -ForegroundColor Cyan
    $cur = ((& $nssm get $serviceName AppParameters 2>$null) | Out-String).Replace([string][char]0, "").Trim()
    & $nssm set $serviceName AppParameters "$cur --deploy-target-dir `"$DeployTargetDir`"" | Out-Null
    Write-Warning "Restarting $serviceName now: running work is interrupted."
    & $nssm restart $serviceName 2>&1 | Out-Null
    Start-Sleep -Seconds 4
}
try {
    $health = Invoke-RestMethod -Uri "http://127.0.0.1:$($settings["FORGE_PORT"])/api/health" -TimeoutSec 10
    Write-Host "Forge is up: commit $($health.commit), self-deploy: $($health.self_deploy)" -ForegroundColor Green
} catch {
    Write-Warning "Health check failed: $_"
}
