#Requires -Version 5.1
<#
.SYNOPSIS
    Remove the ClaudeForge service and (with -Iis) the IIS application + app pool.
    Run data (users, runs) in the data dir is left untouched.
#>
param([switch]$Iis, [string]$ParentSite = "Default Web Site")

. "$PSScriptRoot\_common.ps1"
Assert-Admin

$serviceName = Get-ServiceName
if (Get-Service $serviceName -ErrorAction SilentlyContinue) {
    $nssm = Find-Nssm
    $old = $ErrorActionPreference; $ErrorActionPreference = "Continue"
    try {
        & $nssm stop $serviceName 2>&1 | Out-Null
        & $nssm remove $serviceName confirm 2>&1 | Out-Null
    } finally { $ErrorActionPreference = $old }
    Write-Host "Service removed." -ForegroundColor Green
}

if (Get-ScheduledTask -TaskName "ClaudeForge Deploy" -ErrorAction SilentlyContinue) {
    Unregister-ScheduledTask -TaskName "ClaudeForge Deploy" -Confirm:$false
    Write-Host "Self-deploy task removed." -ForegroundColor Green
}

if ($Iis) {
    Import-Module WebAdministration
    $prefix = (Get-ForgeSettings)["FORGE_URL_PREFIX"].TrimStart("/")
    if (Get-WebApplication -Site $ParentSite -Name $prefix -ErrorAction SilentlyContinue) {
        Remove-WebApplication -Site $ParentSite -Name $prefix
        Write-Host "IIS application /$prefix removed." -ForegroundColor Green
    }
    if (Test-Path "IIS:\AppPools\ClaudeForge") {
        Remove-WebAppPool -Name "ClaudeForge"
        Write-Host "App pool removed." -ForegroundColor Green
    }
}

# The grant helper's optional boot cleanup task and event-log source (docs/access-grants.md). The helper itself runs as
# a normal user: remove it with deploy\install-grant-helper.ps1 -Uninstall (as that user).
if (Get-ScheduledTask -TaskName "ClaudeForge Grant Helper Boot Cleanup" -ErrorAction SilentlyContinue) {
    Unregister-ScheduledTask -TaskName "ClaudeForge Grant Helper Boot Cleanup" -Confirm:$false
    Write-Host "Grant helper boot cleanup task removed." -ForegroundColor Green
}
$grantLog = "HKLM:\SYSTEM\CurrentControlSet\Services\EventLog\Application\ClaudeForge Grant Helper"
if (Test-Path -LiteralPath $grantLog) {
    Remove-Item -LiteralPath $grantLog -Recurse -Force
    Write-Host "Grant helper event-log source removed." -ForegroundColor Green
}
Write-Host "If the grant helper is installed, remove it as the user it runs as: deploy\install-grant-helper.ps1 -Uninstall" -ForegroundColor Yellow
