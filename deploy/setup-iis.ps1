#Requires -Version 5.1
<#
.SYNOPSIS
    Add Claude Forge as an IIS Application (default: Default Web Site/forge)
    that reverse-proxies to the local forge service.

.DESCRIPTION
    Mirrors ExampleApp's setup (scripts/setup-iis.ps1 in the ExampleApp repo):
      * Installs URL Rewrite 2.1 + ARR 3.0 if missing
      * Enables the ARR proxy and disables response buffering (SSE)
      * Creates app pool 'ClaudeForge' (no managed code, long idle timeout)
      * Deploys deploy/iis/web.config (port substituted) to
        %ProgramData%\ClaudeForge\iis, which the IIS worker can read
      * Creates/updates the Application <ParentSite>/<UrlPrefix>
      * Ensures an HTTPS (SNI) binding + cert for the public host, unless one
        already exists (e.g. created by ExampleApp's setup)
      * Saves the settings to forge.env

    Must run as Administrator.

.PARAMETER PublicHost
    Public hostname. Defaults to forge.env, then ExampleApp's secrets.env.
.PARAMETER Thumbprint
    Cert in LocalMachine\My for the host (only needed if no HTTPS binding exists).
.PARAMETER ParentSite
    IIS site to add the application under. Default 'Default Web Site'.
.PARAMETER UrlPrefix
    Application virtual path. Default '/forge'.
.PARAMETER BackendPort
    Port of the forge service on 127.0.0.1. Default 7300.
#>
param(
    [string]$PublicHost,
    [string]$Thumbprint,
    [string]$ParentSite = "Default Web Site",
    [string]$UrlPrefix,
    [int]$BackendPort = 0
)

. "$PSScriptRoot\_common.ps1"
Refresh-Path
Assert-Admin

$settings = Get-ForgeSettings
if (-not $UrlPrefix) { $UrlPrefix = $settings["FORGE_URL_PREFIX"] }
if (-not $BackendPort) { $BackendPort = [int]$settings["FORGE_PORT"] }
if (-not $UrlPrefix.StartsWith("/")) { $UrlPrefix = "/$UrlPrefix" }
$UrlPrefix = $UrlPrefix.TrimEnd("/")
if (-not $UrlPrefix) { Write-Error "UrlPrefix cannot be '/'."; exit 1 }

if (-not $PublicHost) { $PublicHost = $settings["FORGE_PUBLIC_HOST"] }
if (-not $PublicHost) {
    $exampleappSecrets = Join-Path $env:USERPROFILE "GitHub\ExampleApp\secrets.env"
    if (Test-Path $exampleappSecrets) {
        $line = Select-String -Path $exampleappSecrets -Pattern '^ExampleApp_PUBLIC_HOST=(.+)$' | Select-Object -First 1
        if ($line) { $PublicHost = $line.Matches[0].Groups[1].Value.Trim() }
    }
}
if (-not $PublicHost) { $PublicHost = Read-Host "Public hostname (e.g. forge.example.com)" }
if (-not $PublicHost) { Write-Error "PublicHost is required."; exit 1 }

$root = Get-ForgeRoot
$deployedIisDir = Join-Path $env:ProgramData "ClaudeForge\iis"
New-Item -ItemType Directory -Force -Path $deployedIisDir | Out-Null

# ---- IIS + modules -----------------------------------------------------------
$w3svc = Get-Service W3SVC -ErrorAction SilentlyContinue
if (-not $w3svc) { Write-Error "IIS is not installed."; exit 1 }
if ($w3svc.Status -ne "Running") { Start-Service W3SVC }

function Test-MsiInstalled([string]$displayNameLike) {
    foreach ($p in @("HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall",
                     "HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall")) {
        if (-not (Test-Path $p)) { continue }
        $hits = Get-ChildItem $p | ForEach-Object {
            try { Get-ItemProperty $_.PSPath -ErrorAction Stop } catch { $null }
        } | Where-Object { $_ -and $_.DisplayName -and $_.DisplayName -like $displayNameLike }
        if ($hits) { return $true }
    }
    return $false
}

function Install-MsiSilently([string]$url, [string]$name) {
    $tmp = Join-Path $env:TEMP "forge-$([Guid]::NewGuid()).msi"
    Write-Host "Installing $name..." -ForegroundColor Cyan
    Invoke-WebRequest -Uri $url -OutFile $tmp -UseBasicParsing
    $p = Start-Process msiexec.exe -ArgumentList "/i", "`"$tmp`"", "/qn", "/norestart" -Wait -PassThru
    Remove-Item $tmp -ErrorAction SilentlyContinue
    if ($p.ExitCode -ne 0) { throw "$name install failed ($($p.ExitCode))." }
}

if (-not (Test-MsiInstalled "*URL Rewrite*")) {
    Install-MsiSilently "https://download.microsoft.com/download/1/2/8/128E2E22-C1B9-44A4-BE2A-5859ED1D4592/rewrite_amd64_en-US.msi" "URL Rewrite 2.1"
}
if (-not (Test-MsiInstalled "*Application Request Routing*")) {
    Install-MsiSilently "https://download.microsoft.com/download/E/9/8/E9849D6A-020E-47E4-9FD0-A023E99B54EB/requestRouter_amd64.msi" "Application Request Routing 3.0"
}

Import-Module WebAdministration -ErrorAction Stop

# ---- ARR proxy (server-wide; same values ExampleApp sets) ---------------------------
Write-Host "Configuring ARR proxy (enabled, unbuffered)..." -ForegroundColor Cyan
$apphost = 'MACHINE/WEBROOT/APPHOST'
Set-WebConfigurationProperty -PSPath $apphost -Filter "system.webServer/proxy" -Name "enabled" -Value "True"
Set-WebConfigurationProperty -PSPath $apphost -Filter "system.webServer/proxy" -Name "preserveHostHeader" -Value "True"
Set-WebConfigurationProperty -PSPath $apphost -Filter "system.webServer/proxy" -Name "reverseRewriteHostInResponseHeaders" -Value "True"
Set-WebConfigurationProperty -PSPath $apphost -Filter "system.webServer/proxy" -Name "responseBufferLimit" -Value 0

# ---- Parent site ---------------------------------------------------------------
$site = Get-Website -Name $ParentSite -ErrorAction SilentlyContinue
if (-not $site) { Write-Error "Parent site '$ParentSite' does not exist."; exit 1 }
if ($site.State -ne "Started") { Start-Website -Name $ParentSite }

# ---- App pool --------------------------------------------------------------------
$poolName = "ClaudeForge"
if (-not (Test-Path "IIS:\AppPools\$poolName")) {
    Write-Host "Creating app pool '$poolName'..." -ForegroundColor Cyan
    New-WebAppPool -Name $poolName | Out-Null
}
Set-ItemProperty "IIS:\AppPools\$poolName" -Name managedRuntimeVersion -Value ""
Set-ItemProperty "IIS:\AppPools\$poolName" -Name managedPipelineMode -Value Integrated
Set-ItemProperty "IIS:\AppPools\$poolName" -Name autoStart -Value $true
# Recycling would drop live SSE streams.
Set-ItemProperty "IIS:\AppPools\$poolName" -Name processModel.idleTimeout -Value ([TimeSpan]::FromHours(8))

# ---- web.config ------------------------------------------------------------------
Write-Host "Deploying web.config to $deployedIisDir..." -ForegroundColor Cyan
$template = Get-Content -Raw -LiteralPath (Join-Path $root "deploy\iis\web.config")
$config = $template.Replace("__FORGE_PORT__", "$BackendPort")
[IO.File]::WriteAllText((Join-Path $deployedIisDir "web.config"), $config, (New-Object Text.UTF8Encoding($false)))
$null = & icacls "$deployedIisDir" /grant "IIS_IUSRS:(OI)(CI)RX" /grant "IIS APPPOOL\${poolName}:(OI)(CI)RX" /T /C /Q

# ---- Application -----------------------------------------------------------------
$appName = $UrlPrefix.TrimStart("/")
$appPath = "IIS:\Sites\$ParentSite$UrlPrefix"
if (Get-WebApplication -Site $ParentSite -Name $appName -ErrorAction SilentlyContinue) {
    Write-Host "Updating application $ParentSite$UrlPrefix..." -ForegroundColor DarkGray
    Set-ItemProperty $appPath -Name physicalPath -Value $deployedIisDir
    Set-ItemProperty $appPath -Name applicationPool -Value $poolName
} else {
    Write-Host "Creating application $ParentSite$UrlPrefix..." -ForegroundColor Cyan
    New-WebApplication -Site $ParentSite -Name $appName -PhysicalPath $deployedIisDir -ApplicationPool $poolName -Force | Out-Null
}

# ---- HTTPS binding (reuse an existing one, e.g. ExampleApp's) ---------------------------
$https = Get-WebBinding -Name $ParentSite -Protocol "https" -ErrorAction SilentlyContinue | Where-Object {
    $parts = $_.bindingInformation -split ":"
    $parts[1] -eq "443" -and $parts[2] -eq $PublicHost
}
if ($https) {
    Write-Host "HTTPS binding for $PublicHost already exists on '$ParentSite' - leaving it as is." -ForegroundColor DarkGray
} else {
    if (-not $Thumbprint) {
        $now = Get-Date
        $cert = Get-ChildItem Cert:\LocalMachine\My | Where-Object {
            $_.HasPrivateKey -and $_.NotAfter -gt $now -and (
                $_.Subject -match [regex]::Escape($PublicHost) -or
                ($_.DnsNameList -and ($_.DnsNameList.Unicode -contains $PublicHost)))
        } | Sort-Object NotAfter -Descending | Select-Object -First 1
        if (-not $cert) { Write-Error "No valid cert for '$PublicHost' in LocalMachine\My. Pass -Thumbprint."; exit 1 }
        $Thumbprint = $cert.Thumbprint
    }
    Write-Host "Adding HTTPS binding for $PublicHost (cert $Thumbprint)..." -ForegroundColor Cyan
    New-WebBinding -Name $ParentSite -Protocol "https" -Port 443 -IPAddress "*" -HostHeader $PublicHost -SslFlags 1 | Out-Null
    & netsh http delete sslcert "hostnameport=$PublicHost`:443" 2>$null | Out-Null
    $appId = "{" + [Guid]::NewGuid().ToString() + "}"
    & netsh http add sslcert "hostnameport=$PublicHost`:443" "certhash=$Thumbprint" "certstorename=MY" "appid=$appId" | Out-Null
}

Write-Settings @{
    FORGE_PUBLIC_HOST = $PublicHost
    FORGE_URL_PREFIX  = $UrlPrefix
    FORGE_PORT        = "$BackendPort"
}

Write-Host ""
Write-Host "IIS application configured." -ForegroundColor Green
Write-Host "  URL:           https://$PublicHost$UrlPrefix/"
Write-Host "  Physical path: $deployedIisDir"
Write-Host "  Proxies to:    http://127.0.0.1:$BackendPort"
Write-Host "Next: deploy\install-service.ps1" -ForegroundColor Yellow
