#Requires -Version 5.1
<#
.SYNOPSIS
    Apply a staged Claude Forge build. Runs as SYSTEM from the Scheduled Task
    'ClaudeForge Deploy'; the unprivileged service account can only trigger it.

.DESCRIPTION
    Installed (copied) by deploy\install-self-deploy.ps1 into
    %ProgramData%\ClaudeForge\app\self-deploy\, where the service account has
    read+execute only. Nothing from the staging folder is ever EXECUTED here:
    files are validated, hash-checked and COPIED.

    1. single-instance lock
    2. read staging\manifest.json {commit, built_at, requested_by_project, files[{path, sha256}]}
       - only 'forge.exe' and files under 'ui\' are allowed
       - no absolute paths, drive letters, '..', links/reparse points
       - every file is copied to a private work folder and its sha256 verified THERE
         (so the service account cannot swap a file after the check)
    3. wait a few seconds (the Prime turn that triggered us can finish its message)
    4. stop the service (nssm), back up app\forge.exe + app\ui to app\prev
       (one previous version), copy the verified files in, start the service
    5. health-check /api/health for up to 60 s; the reported commit must equal the manifest's
    6. on any failure after the stop: restore app\prev, restart -> status 'rolled_back'
    7. always: write data\deploy\last.json, append data\deploy\deploy.log, clear staging

    It never touches claude.exe, nssm.exe or the data folder (except data\deploy).
#>
param(
    [int]$DelaySeconds = 8,
    [Parameter(Mandatory = $true)][int]$Port,
    [string]$ServiceName = "ClaudeForge"
)

$ErrorActionPreference = "Stop"

# ---- Paths (derived from where this script is installed: <base>\app\self-deploy) ----
$install = Split-Path -Parent $PSScriptRoot            # <base>\app
$base = Split-Path -Parent $install                    # <base>
$staging = Join-Path $base "staging"
$deployDir = Join-Path $base "data\deploy"
$lastJson = Join-Path $deployDir "last.json"
$logFile = Join-Path $deployDir "deploy.log"
$prev = Join-Path $install "prev"
$work = Join-Path $PSScriptRoot "work"                 # private (service account cannot write here)
$nssm = Join-Path $install "nssm.exe"
$healthUrl = "http://127.0.0.1:$Port/api/health"

# The service account has Modify on data\deploy, so SYSTEM must never write there
# directly (a junction/hard link planted by it would redirect the write). Logs and
# the result are written to a folder only SYSTEM can write (logs\ next to this
# script) and PUBLISHED into data\deploy at the end, after checking for links.
$secureDir = Join-Path $PSScriptRoot "logs"
New-Item -ItemType Directory -Force -Path $secureDir | Out-Null
$secureLog = Join-Path $secureDir "deploy.log"
$secureLast = Join-Path $secureDir "last.json"

function Write-Log([string]$msg) {
    $line = "[{0}] {1}" -f (Get-Date).ToUniversalTime().ToString("yyyy-MM-dd HH:mm:ss"), $msg
    Add-Content -LiteralPath $secureLog -Value $line -Encoding UTF8
    Write-Host $line
}

function Test-Reparse([string]$path) {
    $attr = [IO.File]::GetAttributes($path)
    return [bool]($attr -band [IO.FileAttributes]::ReparsePoint)
}

# Copy a SYSTEM-written file into data\deploy. Refuses if data\deploy is a link;
# an existing target is deleted first (deleting a link removes the link, not what
# it points to) and the copy never overwrites, so nothing is written through a link.
function Publish-File([string]$from, [string]$to) {
    if (-not (Test-Path -LiteralPath $deployDir)) { New-Item -ItemType Directory -Force -Path $deployDir | Out-Null }
    if (Test-Reparse $deployDir) { Write-Log "data\deploy is a link/reparse point; not publishing $to"; return }
    if (Test-Path -LiteralPath $to) { [IO.File]::Delete($to) }
    [IO.File]::Copy($from, $to, $false)
}

# ---- Single instance ---------------------------------------------------------------
$mutex = New-Object System.Threading.Mutex($false, "Global\ClaudeForgeDeploy")
if (-not $mutex.WaitOne(0)) {
    Write-Log "another deploy is already running; exiting"
    exit 3
}

# ---- Helpers -----------------------------------------------------------------------
# Delete a folder's contents WITHOUT following links: links are removed, never entered.
function Clear-Folder([string]$dir) {
    if (-not (Test-Path -LiteralPath $dir)) { return }
    foreach ($e in [IO.Directory]::GetFileSystemEntries($dir)) {
        $attr = [IO.File]::GetAttributes($e)
        $isDir = [bool]($attr -band [IO.FileAttributes]::Directory)
        if ($attr -band [IO.FileAttributes]::ReparsePoint) {
            if ($isDir) { [IO.Directory]::Delete($e) } else { [IO.File]::Delete($e) }
        } elseif ($isDir) {
            Clear-Folder $e
            [IO.Directory]::Delete($e)
        } else {
            [IO.File]::SetAttributes($e, [IO.FileAttributes]::Normal)
            [IO.File]::Delete($e)
        }
    }
}

function Remove-Folder([string]$dir) {
    if (-not (Test-Path -LiteralPath $dir)) { return }
    Clear-Folder $dir
    [IO.Directory]::Delete($dir)
}

# Validate a manifest path; return it normalised (backslashes). Mirrors
# forge_app::deploy_stage::validate_path in the Rust code.
function Test-ManifestPath([string]$p) {
    $n = $p.Replace("/", "\")
    if ([string]::IsNullOrEmpty($n) -or $n.StartsWith("\") -or $n.Contains(":")) { throw "absolute or drive path not allowed: '$p'" }
    $parts = $n.Split("\")
    foreach ($part in $parts) {
        if ($part -eq "" -or $part -eq "." -or $part -eq ".." -or $part.EndsWith(".") -or $part.EndsWith(" ") -or $part -match '[<>"|?*]') {
            throw "invalid path component in '$p'"
        }
    }
    $allowed = ($n -ceq "forge.exe") -or (($parts[0] -ceq "ui") -and $parts.Count -ge 2)
    if (-not $allowed) { throw "'$p' is not allowed: only forge.exe and files under ui\ can be deployed" }
    return $n
}

function Invoke-Nssm([string[]]$nssmArgs) {
    $old = $ErrorActionPreference; $ErrorActionPreference = "Continue"
    try { $out = & $nssm @nssmArgs 2>&1 | Out-String } finally { $ErrorActionPreference = $old }
    return $out
}

function Stop-ForgeService {
    Write-Log "stopping $ServiceName"
    Invoke-Nssm @("stop", $ServiceName) | Out-Null
    $svc = Get-Service $ServiceName
    $svc.WaitForStatus("Stopped", [TimeSpan]::FromSeconds(40))
}

function Start-ForgeService {
    Write-Log "starting $ServiceName"
    Invoke-Nssm @("start", $ServiceName) | Out-Null
}

# The commit the running server reports, or $null if it does not answer.
function Get-HealthCommit {
    try { return (Invoke-RestMethod -Uri $healthUrl -TimeoutSec 3).commit } catch { return $null }
}

# Wait up to $seconds for the server; with $expected, the reported commit must match.
function Wait-Healthy([string]$expected, [int]$seconds) {
    $deadline = (Get-Date).AddSeconds($seconds)
    $seen = $null
    while ((Get-Date) -lt $deadline) {
        $seen = Get-HealthCommit
        if ($null -ne $seen -and (-not $expected -or $seen -eq $expected)) { return $true }
        Start-Sleep -Seconds 2
    }
    if ($expected -and $seen) { throw "health check: server reports commit '$seen', expected '$expected'" }
    throw "health check: the server did not answer on $healthUrl within $seconds s"
}

function Copy-File([string]$from, [string]$to) {
    New-Item -ItemType Directory -Force -Path (Split-Path -Parent $to) | Out-Null
    # forge.exe may stay locked for a moment after the service stopped
    for ($i = 1; $i -le 10; $i++) {
        try { Copy-Item -LiteralPath $from -Destination $to -Force; return } catch { if ($i -eq 10) { throw }; Start-Sleep -Seconds 1 }
    }
}

# ---- State reported in last.json -----------------------------------------------------
$started = (Get-Date).ToUniversalTime()
$status = "failed"
$errorText = $null
$commit = "unknown"
$requestedBy = $null
$previousCommit = Get-HealthCommit
$stopped = $false
$backedUp = $false

try {
    Write-Log "deploy started (running commit: $previousCommit)"

    # ---- 1. Read and validate the manifest -----------------------------------------
    if (-not (Test-Path -LiteralPath $staging)) { throw "staging folder $staging does not exist" }
    if (Test-Reparse $staging) { throw "staging folder is a link; refusing" }
    $manifestPath = Join-Path $staging "manifest.json"
    if (-not (Test-Path -LiteralPath $manifestPath -PathType Leaf)) { throw "no manifest.json in staging" }
    if (Test-Reparse $manifestPath) { throw "manifest.json is a link; refusing" }
    $manifest = Get-Content -LiteralPath $manifestPath -Raw -Encoding UTF8 | ConvertFrom-Json

    $commit = [string]$manifest.commit
    $requestedBy = [string]$manifest.requested_by_project
    if ($commit -notmatch '^[0-9A-Za-z]{4,64}$') { throw "bad commit in manifest: '$commit'" }
    if ($requestedBy -and $requestedBy -notmatch '^[a-z0-9_-]{1,64}$') { $requestedBy = $null }

    $files = @($manifest.files)
    if ($files.Count -eq 0) { throw "manifest lists no files" }
    $seen = @{}
    $entries = @()
    foreach ($f in $files) {
        $rel = Test-ManifestPath ([string]$f.path)
        if ($seen.ContainsKey($rel.ToLowerInvariant())) { throw "duplicate path '$rel'" }
        $seen[$rel.ToLowerInvariant()] = $true
        $hash = ([string]$f.sha256).ToLowerInvariant()
        if ($hash -notmatch '^[0-9a-f]{64}$') { throw "bad sha256 for '$rel'" }
        $entries += [pscustomobject]@{ Rel = $rel; Sha = $hash }
    }
    if (-not $seen.ContainsKey("forge.exe")) { throw "manifest has no forge.exe" }
    if (-not $seen.ContainsKey("ui\index.html")) { throw "manifest has no ui\index.html" }

    # ---- 2. Copy to the private work folder and verify the COPIES -------------------
    Remove-Folder $work
    New-Item -ItemType Directory -Force -Path $work | Out-Null
    $stagingFull = [IO.Path]::GetFullPath($staging).TrimEnd("\") + "\"
    foreach ($e in $entries) {
        $src = [IO.Path]::GetFullPath((Join-Path $staging $e.Rel))
        if (-not $src.StartsWith($stagingFull, [StringComparison]::OrdinalIgnoreCase)) { throw "'$($e.Rel)' escapes the staging folder" }
        # no link anywhere between staging and the file
        $cur = $src
        while ($cur.Length -gt $stagingFull.Length) {
            if (-not (Test-Path -LiteralPath $cur)) { throw "staged file missing: $($e.Rel)" }
            if (Test-Reparse $cur) { throw "'$($e.Rel)' passes through a link/reparse point; refusing" }
            $cur = Split-Path -Parent $cur
        }
        if ([bool]([IO.File]::GetAttributes($src) -band [IO.FileAttributes]::Directory)) { throw "'$($e.Rel)' is a folder" }
        $dst = Join-Path $work $e.Rel
        Copy-File $src $dst
        $actual = (Get-FileHash -LiteralPath $dst -Algorithm SHA256).Hash.ToLowerInvariant()
        if ($actual -ne $e.Sha) { throw "sha256 mismatch for '$($e.Rel)'" }
    }
    Write-Log "manifest ok: commit $commit, $($entries.Count) files verified"

    # ---- 3. Let the triggering Prime turn finish its message ------------------------
    Start-Sleep -Seconds $DelaySeconds

    # ---- 4. Stop, back up, swap, start ---------------------------------------------
    Stop-ForgeService
    $stopped = $true

    Remove-Folder $prev
    New-Item -ItemType Directory -Force -Path $prev | Out-Null
    if (Test-Path -LiteralPath (Join-Path $install "forge.exe")) { Copy-File (Join-Path $install "forge.exe") (Join-Path $prev "forge.exe") }
    if (Test-Path -LiteralPath (Join-Path $install "ui")) { Copy-Item -LiteralPath (Join-Path $install "ui") -Destination (Join-Path $prev "ui") -Recurse }
    if ($previousCommit) { Set-Content -LiteralPath (Join-Path $prev "commit.txt") -Value $previousCommit -Encoding ASCII }
    $backedUp = $true
    Write-Log "backed up the current version to $prev"

    Remove-Folder (Join-Path $install "ui")
    foreach ($e in $entries) { Copy-File (Join-Path $work $e.Rel) (Join-Path $install $e.Rel) }
    Write-Log "copied the new version"

    Start-ForgeService
    # ---- 5. Health check: must be the new commit -----------------------------------
    Wait-Healthy $commit 60 | Out-Null
    $status = "deployed"
    Write-Log "deployed $commit"
}
catch {
    $errorText = $_.Exception.Message
    Write-Log "ERROR: $errorText"
    # ---- 6. Roll back if the service was already stopped ----------------------------
    if ($stopped) {
        try {
            if ($backedUp) {
                Write-Log "rolling back to the previous version"
                try { Stop-ForgeService } catch { Write-Log "stop during rollback: $($_.Exception.Message)" }
                Remove-Folder (Join-Path $install "ui")
                if (Test-Path -LiteralPath (Join-Path $prev "forge.exe")) { Copy-File (Join-Path $prev "forge.exe") (Join-Path $install "forge.exe") }
                if (Test-Path -LiteralPath (Join-Path $prev "ui")) { Copy-Item -LiteralPath (Join-Path $prev "ui") -Destination (Join-Path $install "ui") -Recurse }
                Start-ForgeService
                Wait-Healthy $previousCommit 60 | Out-Null
                $status = "rolled_back"
            } else {
                # nothing was replaced yet: just bring the service back
                Start-ForgeService
                $status = "failed"
            }
        } catch {
            $errorText = "$errorText (rollback problem: $($_.Exception.Message))"
            Write-Log "rollback problem: $($_.Exception.Message)"
            $status = "failed"
        }
    }
}
finally {
    # ---- 7. Outcome, cleanup ---------------------------------------------------------
    try {
        $result = [ordered]@{
            status               = $status
            commit               = $commit
            previous_commit      = $previousCommit
            requested_by_project = $requestedBy
            started_at           = $started.ToString("yyyy-MM-ddTHH:mm:ssZ")
            finished_at          = (Get-Date).ToUniversalTime().ToString("yyyy-MM-ddTHH:mm:ssZ")
            error                = $errorText
        }
        [IO.File]::WriteAllText($secureLast, ($result | ConvertTo-Json), (New-Object Text.UTF8Encoding($false)))
        Write-Log "result: $status"
        Publish-File $secureLast $lastJson
        Publish-File $secureLog $logFile
    } catch { Write-Host "could not write last.json: $_" }
    try { Remove-Folder $work } catch { }
    try { if ((Test-Path -LiteralPath $staging) -and -not (Test-Reparse $staging)) { Clear-Folder $staging } } catch { Write-Log "could not clear staging: $($_.Exception.Message)" }
    $mutex.ReleaseMutex()
}
if ($status -eq "deployed") { exit 0 } else { exit 1 }
