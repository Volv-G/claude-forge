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

    * -AllProjects [-User <name>] [-Yes] grants the WHOLE <profile>\.claude\projects
      folder of that user (default: the current user) instead of one folder:
      read-only and inheritable, so future session folders are covered too, with one
      --sessions-dir entry for the projects root. Only that exact folder is accepted
      (never .claude or the profile). Asks for confirmation (y/N) unless -Yes.
      -Remove reverses it. Per-folder entries are kept (redundant but harmless).

    PREFER A TEMPORARY GRANT: this script is for a *permanent* read-only session folder (an administrator's decision).
    For a one-off, an agent or you can ask for read access to the folder (access grants, approved on the desktop,
    expires by itself, no service restart): docs/design/access-grants.md, docs/access-grants.md.

    WARNING: anything running as the service account (Prime, workers, agents) can
    read every transcript in that folder - they contain your prompts, file contents
    and tool output. Grant only folders you are happy to expose that way.

.EXAMPLE
    .\grant-sessions.ps1 -Folder C:\Users\me\.claude\projects\C--Users-me-GitHub-repo
.EXAMPLE
    .\grant-sessions.ps1 -AllProjects -User me
#>
param(
    [Parameter(Mandatory = $true, ParameterSetName = "Folder")]
    [string]$Folder,
    [Parameter(Mandatory = $true, ParameterSetName = "All")]
    [switch]$AllProjects,
    [Parameter(ParameterSetName = "All")]
    [string]$User,
    [Parameter(ParameterSetName = "All")]
    [switch]$Yes,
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

if ($AllProjects) {
    if ($User) {
        if ($User -notmatch '^[^\\/:*?"<>|]+$' -or $User -eq '.' -or $User -eq '..') { Write-Error "Invalid -User '$User'."; exit 1 }
        $profileDir = Join-Path (Split-Path $env:USERPROFILE -Parent) $User
    } else {
        $profileDir = $env:USERPROFILE
    }
    $root = Join-Path $profileDir ".claude\projects"
    if (-not (Test-Path -LiteralPath $root -PathType Container)) {
        Write-Error "'$root' does not exist (no Claude Code projects folder for that user)."; exit 1
    }
    $full = (Resolve-Path -LiteralPath $root).ProviderPath.TrimEnd('\')
    if ($full -notmatch '\\\.claude\\projects$') { Write-Error "'$full' is not a .claude\projects folder."; exit 1 }
    if (-not $Remove -and -not $Yes) {
        Write-Warning "EVERY agent running as '$ServiceAccount' (Prime, the overseer, workers with bypassPermissions) will be able to READ ALL Claude Code transcripts in $full - including anything sensitive that ever appeared in any session (prompts, file contents, tool output, secrets)."
        $answer = Read-Host "Grant read access to the whole projects folder? (y/N)"
        if ($answer -notmatch '^(y|yes)$') { Write-Host "Aborted; nothing changed."; exit 1 }
    }
} else {
    if (-not (Test-Path -LiteralPath $Folder -PathType Container)) {
        Write-Error "'$Folder' is not an existing directory."; exit 1
    }
    $full = (Resolve-Path -LiteralPath $Folder).ProviderPath.TrimEnd('\')
    # Must be a folder INSIDE <something>\.claude\projects (not .claude, not projects itself).
    if (-not (Test-SessionFolderPath $full)) {
        Write-Error "'$full' is not a session folder: it must be a directory inside a user's .claude\projects (e.g. C:\Users\you\.claude\projects\<folder>). Granting .claude or the projects root is refused (use -AllProjects for the projects root)."
        exit 1
    }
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
    if (-not $AllProjects) { Write-Warning "Anything running as '$ServiceAccount' (Prime, workers, agents) will be able to READ every session transcript in $full." }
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
