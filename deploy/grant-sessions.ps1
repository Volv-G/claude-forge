#Requires -Version 5.1
<#
.SYNOPSIS
    Let the Claude Forge service read ONE Claude Code session folder, so projects can
    continue sessions by id instead of uploading the .jsonl. Must run as Administrator.

.DESCRIPTION
    * Folder must be a directory under some user's .claude\projects (for example
      C:\Users\you\.claude\projects\C--Users-you-GitHub-repo). The whole .claude
      folder or the projects root is refused.
    * Grants the service account (default: 'forge') READ-ONLY access to exactly that
      folder (icacls (OI)(CI)RX). Nothing else is changed. Reading a nested folder
      also needs "traverse" on the parents; Windows grants that by default to
      "Bypass traverse checking", so no ACL changes are made above the folder.
    * Adds the folder to the service's --sessions-dir arguments via NSSM (idempotent,
      other arguments are kept) and restarts the service.
    * -Remove takes the folder out of the arguments and removes the grant.

    WARNING: anything running as the service account (Prime, workers, agents) can
    read every transcript in that folder - they contain your prompts, file contents
    and tool output. Grant only folders you are happy to expose that way.

.EXAMPLE
    .\grant-sessions.ps1 -Folder C:\Users\me\.claude\projects\C--Users-me-GitHub-repo
#>
param(
    [Parameter(Mandatory = $true)]
    [string]$Folder,
    [string]$ServiceAccount,
    [switch]$Remove
)

. "$PSScriptRoot\_common.ps1"
Refresh-Path
Assert-Admin

$settings = Get-ForgeSettings
if (-not $ServiceAccount) { $ServiceAccount = $settings["FORGE_SERVICE_ACCOUNT"] }
if (-not $ServiceAccount) { $ServiceAccount = "forge" }
$serviceName = Get-ServiceName
$install = Get-InstallDir

if (-not (Test-Path -LiteralPath $Folder -PathType Container)) {
    Write-Error "'$Folder' is not an existing directory."; exit 1
}
$full = (Resolve-Path -LiteralPath $Folder).ProviderPath.TrimEnd('\')
# Must be a folder INSIDE <something>\.claude\projects (not .claude, not projects itself).
if (-not (Test-SessionFolderPath $full)) {
    Write-Error "'$full' is not a session folder: it must be a directory inside a user's .claude\projects (e.g. C:\Users\you\.claude\projects\<folder>). Granting .claude or the projects root is refused."
    exit 1
}
if (-not (Get-LocalUser -Name $ServiceAccount -ErrorAction SilentlyContinue)) {
    Write-Error "Local user '$ServiceAccount' does not exist - run deploy\install-service.ps1 first."; exit 1
}
if (-not (Get-Service $serviceName -ErrorAction SilentlyContinue)) {
    Write-Error "Service '$serviceName' is not installed - run deploy\install-service.ps1 first."; exit 1
}
$nssm = Join-Path $install "nssm.exe"
if (-not (Test-Path $nssm)) { $nssm = Find-Nssm }

function Quote-Arg([string]$a) {
    if ($a -match '[\s"]') { return '"' + $a.Replace('"', '\"') + '"' } else { return $a }
}

$old = $ErrorActionPreference; $ErrorActionPreference = "Continue"
$params = ((& $nssm get $serviceName AppParameters 2>$null) | Out-String).Replace([string][char]0, "").Trim()
$ErrorActionPreference = $old
# Drop every existing occurrence of this folder (case-insensitive), keep all other arguments.
$pattern = '\s*--sessions-dir\s+(?:"(?<q>(?:[^"\\]|\\.)*)"|(?<u>\S+))'
$kept = [regex]::Replace($params, $pattern, {
    param($m)
    $v = if ($m.Groups["q"].Success) { $m.Groups["q"].Value } else { $m.Groups["u"].Value }
    if ($v.TrimEnd('\') -ieq $full) { "" } else { $m.Value }
})
$wasListed = ($kept -ne $params)

if ($Remove) {
    $null = & icacls "$full" /remove:g "$ServiceAccount" /C /Q
    Write-Host "Removed the read grant of '$ServiceAccount' on $full" -ForegroundColor Green
    $newParams = $kept
} else {
    Write-Warning "Anything running as '$ServiceAccount' (Prime, workers, agents) will be able to READ every session transcript in $full."
    $null = & icacls "$full" /grant "${ServiceAccount}:(OI)(CI)RX" /C /Q
    if ($LASTEXITCODE -ne 0) { Write-Error "icacls failed (exit $LASTEXITCODE)."; exit 1 }
    Write-Host "Granted '$ServiceAccount' read-only access to $full" -ForegroundColor Green
    $newParams = "$kept --sessions-dir $(Quote-Arg $full)"
}

if ($newParams -eq $params) {
    Write-Host "The service arguments already are up to date; not restarting." -ForegroundColor DarkGray
    return
}
& $nssm set $serviceName AppParameters $newParams | Out-Null
Write-Warning "Restarting $serviceName now: running work is interrupted."
$old = $ErrorActionPreference; $ErrorActionPreference = "Continue"
& $nssm restart $serviceName 2>&1 | Out-Null
$ErrorActionPreference = $old
Start-Sleep -Seconds 4
Write-Host "Session folders now readable by the service:" -ForegroundColor Cyan
(Get-ServiceSessionDirs $nssm $serviceName) | ForEach-Object { Write-Host "  $_" }
