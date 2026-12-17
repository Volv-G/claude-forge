#Requires -Version 5.1
<#
.SYNOPSIS
    Install the local dictation engine (whisper.cpp `whisper-cli.exe`) into <data-dir>\speech\bin.

.DESCRIPTION
    The pinned version, URL, size and SHA-256 live in deploy\speech-engine.json (docs/speech.md quotes them; a test
    keeps both in step). The zip is downloaded, its size and SHA-256 are checked BEFORE anything is unzipped (a mismatch
    deletes the download and aborts), then only whisper-cli.exe and the DLLs it needs are copied. Forge itself never
    downloads this program: it runs as the service account, so only this script installs it.
    Idempotent: skipped when <bin>\engine-version.txt already holds the pinned version and whisper-cli.exe is there.
    When elevated, also adds an outbound-block firewall rule for whisper-cli.exe (belt and braces; it has no network code).
    Called by install-service.ps1; can also be run alone. Opt out with -NoSpeechEngine (install-service.ps1).
#>
param(
    [string]$DataDir,
    [switch]$Force,
    [switch]$NoFirewallRule,
    # Test/offline use: a local zip instead of the download (still size- and hash-checked).
    [string]$ZipPath
)

. "$PSScriptRoot\_common.ps1"

function Get-SpeechManifest {
    return Get-Content -Raw (Join-Path $PSScriptRoot "speech-engine.json") | ConvertFrom-Json
}

# Does a zip entry name (leaf) belong to the files we install? Patterns come from the manifest.
function Test-SpeechEngineFile([string]$leaf, [string[]]$patterns) {
    foreach ($p in $patterns) { if ($leaf -like $p) { return $true } }
    return $false
}

function Install-SpeechEngine {
    param([string]$DataDir, [switch]$Force, [switch]$NoFirewallRule, [string]$ZipPath)
    $m = Get-SpeechManifest
    $bin = Join-Path $DataDir "speech\bin"
    $exe = Join-Path $bin "whisper-cli.exe"
    $marker = Join-Path $bin "engine-version.txt"
    $installed = $false
    if (-not $Force -and (Test-Path $exe) -and (Test-Path $marker) -and
        ((Get-Content -Raw $marker).Trim() -eq $m.version)) {
        Write-Host "Speech engine $($m.version) already installed in $bin." -ForegroundColor DarkGray
    } else {
        $work = Join-Path ([IO.Path]::GetTempPath()) ("forge-speech-" + [Guid]::NewGuid().ToString("N"))
        New-Item -ItemType Directory -Path $work | Out-Null
        try {
            $zip = Join-Path $work "whisper-bin-x64.zip"
            if ($ZipPath) { Copy-Item $ZipPath $zip } else {
                Write-Host "Downloading whisper.cpp $($m.version) ($([math]::Round($m.size / 1MB, 1)) MB)..." -ForegroundColor Cyan
                [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
                Invoke-WebRequest -Uri $m.url -OutFile $zip -UseBasicParsing
            }
            $actualSize = (Get-Item $zip).Length
            $actualHash = (Get-FileHash $zip -Algorithm SHA256).Hash.ToLowerInvariant()
            if ($actualSize -ne $m.size -or $actualHash -ne $m.sha256.ToLowerInvariant()) {
                Remove-Item $zip -Force
                throw "Speech engine download rejected: expected $($m.size) bytes / SHA-256 $($m.sha256), got $actualSize bytes / $actualHash. Nothing was installed."
            }
            Add-Type -AssemblyName System.IO.Compression.FileSystem
            New-Item -ItemType Directory -Force -Path $bin | Out-Null
            $archive = [IO.Compression.ZipFile]::OpenRead($zip)
            try {
                $entries = @($archive.Entries | Where-Object { $_.Name -and (Test-SpeechEngineFile $_.Name $m.files) })
                # Prefer the Release folder when the zip has several builds.
                $release = @($entries | Where-Object { $_.FullName -match '(^|/)Release/' })
                if ($release.Count) { $entries = $release }
                if (-not ($entries | Where-Object { $_.Name -eq "whisper-cli.exe" })) {
                    throw "whisper-cli.exe is not in the downloaded zip."
                }
                foreach ($e in $entries) {
                    [IO.Compression.ZipFileExtensions]::ExtractToFile($e, (Join-Path $bin $e.Name), $true)
                }
            } finally { $archive.Dispose() }
            # It prints usage to stderr (a terminating error under "Stop" in PowerShell 5.1) and may exit non-zero:
            # only whether it STARTED matters.
            $prevEap = $ErrorActionPreference; $ErrorActionPreference = "Continue"
            try { $null = & $exe --help 2>&1; $started = $? -or ($LASTEXITCODE -ne $null) }
            catch { $started = $false } finally { $ErrorActionPreference = $prevEap }
            if (-not $started) { throw "whisper-cli.exe was installed but does not start." }
            Set-Content -Path $marker -Value $m.version -Encoding ascii
            $installed = $true
            Write-Host "Speech engine $($m.version) installed in $bin." -ForegroundColor Green
        } finally {
            Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue
        }
    }
    if (-not $NoFirewallRule) {
        $name = "Forge speech engine: no network"
        if (-not (Test-Admin)) {
            Write-Host "Not elevated: skipped the firewall rule '$name' (see docs/speech.md)." -ForegroundColor Yellow
        } elseif (-not (Get-NetFirewallRule -DisplayName $name -ErrorAction SilentlyContinue)) {
            New-NetFirewallRule -DisplayName $name -Direction Outbound -Action Block -Program $exe | Out-Null
            Write-Host "Added the outbound-block firewall rule '$name'." -ForegroundColor Green
        }
    }
    return $installed
}

if ($MyInvocation.InvocationName -ne ".") {
    if (-not $DataDir) { $DataDir = (Get-ForgeSettings)["FORGE_DATA_DIR"] }
    if (-not $DataDir) { Write-Error "Give -DataDir."; exit 1 }
    $null = Install-SpeechEngine -DataDir $DataDir -Force:$Force -NoFirewallRule:$NoFirewallRule -ZipPath $ZipPath
}
