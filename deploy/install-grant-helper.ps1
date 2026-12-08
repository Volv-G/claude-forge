#Requires -Version 5.1
<#
.SYNOPSIS
    Build and install the Claude Forge grant helper (docs/design/access-grants.md, section 12).
    Run it as YOUR normal user (not elevated), from a clone only you can write:

        git clone --no-checkout <remote> "$env:LOCALAPPDATA\ClaudeForgeGrantHelper\src\<commit>"
        git -C "$env:LOCALAPPDATA\ClaudeForgeGrantHelper\src\<commit>" checkout <commit>
        & "$env:LOCALAPPDATA\ClaudeForgeGrantHelper\src\<commit>\deploy\install-grant-helper.ps1"

    Never run it from the normal checkout (the forge account can write that), and never as the forge account.

.DESCRIPTION
    1. Shows the diff of every build input since the last install and asks to continue.
    2. Checks the clone BEFORE anything of it is compiled or run (a failure stops the install):
       no .cargo\config* anywhere in the clone or above it, no rust-toolchain file, no [patch]/[replace] in the
       root Cargo.toml, every package of `cargo metadata` is one of the two helper crates or from crates.io, and
       git, cargo, rustup and rustc live in folders only you, SYSTEM and Administrators can write.
       (The repository's own .cargo\config.toml, a linker setting, is deleted from YOUR clone after you saw the
       diff; every other cargo config is refused.)
    3. Builds with a scrubbed environment into a fresh folder, installs the binary to
       %LOCALAPPDATA%\Programs\ClaudeForgeGrantHelper, writes the config, asks for the pairing key, registers the
       HKCU Run entry, runs the self-check and starts the helper.
    4. Offers the optional admin step (the boot cleanup task and the event-log source) and the scan for old
       permanent grants of the forge account.

    -CheckOnly -Clone <folder> -MetadataFile <file> runs only the checks of step 2 that depend on the folder and a saved
    `cargo metadata` output (no git, no network, no build, no changes); the tests use it. Exit code 1 and one
    "FAIL: <reason>" line per problem when something is refused. -AncestorLimit <folder> (with -CheckOnly only) stops
    the walk up from the clone at that folder (not inspected), so a test is not affected by the machine it runs on.

    -Uninstall revokes every grant, removes the Run entry, the config, the store and the installed binary, and offers
    to remove the admin step.
#>
param(
    [switch]$CheckOnly,
    [string]$Clone,
    [string]$MetadataFile,
    [string]$AncestorLimit,
    [string]$ServiceAccount = "forge",
    [string]$ForgeUrl = "http://127.0.0.1:7300",
    [string]$ForgeDataDir,
    [string]$ForgeAppDir,
    [switch]$Uninstall
)

$ErrorActionPreference = "Stop"

$CratesIo = "registry+https://github.com/rust-lang/crates.io-index"
$HelperCrates = @{ "forge-grants" = "crates\forge-grants\cargo.toml"; "forge-grant-helper" = "crates\forge-grant-helper\cargo.toml" }

function Normalize-Path([string]$p) {
    return [IO.Path]::GetFullPath(($p -replace '/', '\')).TrimEnd('\').ToLowerInvariant()
}

function Test-CargoConfigIn([string]$dir) {
    $found = @()
    foreach ($n in @("config", "config.toml")) {
        $f = Join-Path (Join-Path $dir ".cargo") $n
        if (Test-Path -LiteralPath $f) { $found += $f }
    }
    return $found
}

# The checks of design 12, step 3, that need only a folder and a saved `cargo metadata` output.
# Returns the list of reasons (empty = fine).
function Test-BuildInputs([string]$CloneDir, [string]$Metadata, [string]$Limit) {
    $fail = New-Object System.Collections.Generic.List[string]
    if (-not (Test-Path -LiteralPath $CloneDir -PathType Container)) { $fail.Add("'$CloneDir' is not a folder."); return $fail }
    $root = Normalize-Path $CloneDir
    $rootToml = Join-Path $CloneDir "Cargo.toml"
    if (-not (Test-Path -LiteralPath $rootToml)) { $fail.Add("'$CloneDir' has no Cargo.toml: not a clone of the repository."); return $fail }
    if (-not (Test-Path -LiteralPath (Join-Path $CloneDir "Cargo.lock"))) { $fail.Add("The clone has no Cargo.lock (the build uses --locked).") }

    # No cargo config and no toolchain file anywhere in the clone (not only at the root). A refusal, not a --config
    # override: other keys of a repo config ([source] replacement, a linker, rustc-wrapper) would still apply.
    $gitDir = Join-Path $CloneDir ".git"
    $stack = New-Object System.Collections.Generic.Stack[string]
    $stack.Push($CloneDir)
    while ($stack.Count -gt 0) {
        $d = $stack.Pop()
        foreach ($e in (Get-ChildItem -LiteralPath $d -Force -ErrorAction SilentlyContinue)) {
            if ($e.PSIsContainer) {
                if ($e.FullName -ieq $gitDir) { continue }
                if ($e.Name -ieq ".cargo") {
                    foreach ($n in @("config", "config.toml")) {
                        $f = Join-Path $e.FullName $n
                        if (Test-Path -LiteralPath $f) { $fail.Add("The clone contains a cargo config: $f") }
                    }
                }
                $stack.Push($e.FullName)
            } elseif ($e.Name -ieq "rust-toolchain" -or $e.Name -ieq "rust-toolchain.toml") {
                $fail.Add("The clone contains a toolchain file: $($e.FullName)")
            }
        }
    }

    # No cargo config in any folder above the clone (cargo reads every ancestor's .cargo\config*).
    $limitFull = $null
    if ($Limit) { $limitFull = Normalize-Path $Limit }
    $up = Split-Path -Parent ([IO.Path]::GetFullPath($CloneDir).TrimEnd('\'))
    while ($up) {
        if ($limitFull -and (Normalize-Path $up) -eq $limitFull) { break }
        foreach ($f in (Test-CargoConfigIn $up)) { $fail.Add("A folder above the clone contains a cargo config: $f") }
        $up = Split-Path -Parent $up
    }

    # No [patch] or [replace] in the root Cargo.toml (also as dotted keys such as patch.crates-io.x = ...).
    $toml = Get-Content -Raw -Encoding UTF8 -LiteralPath $rootToml
    if ($toml -match '(?m)^\s*\[\s*["'']?(patch|replace)["'']?\s*[.\]]' -or $toml -match '(?m)^\s*["'']?(patch|replace)["'']?\s*[.=]') {
        $fail.Add("The root Cargo.toml has a [patch] or [replace] section.")
    }

    # Every package reachable from forge-grant-helper: one of the two helper crates (a path package inside its own
    # folder) or from crates.io. This catches what [patch]/[replace] would do even if written so the text check misses it.
    if (-not (Test-Path -LiteralPath $Metadata)) {
        $fail.Add("The cargo metadata file '$Metadata' does not exist."); return $fail
    }
    try { $meta = Get-Content -Raw -Encoding UTF8 -LiteralPath $Metadata | ConvertFrom-Json }
    catch { $fail.Add("The cargo metadata file is not valid JSON: $($_.Exception.Message)"); return $fail }
    $pk = @{}
    foreach ($p in $meta.packages) { $pk[$p.id] = $p }
    $nodes = @{}
    foreach ($n in $meta.resolve.nodes) { $nodes[$n.id] = $n }
    $start = $null
    foreach ($p in $meta.packages) { if ($p.name -eq "forge-grant-helper" -and $null -eq $p.source) { $start = $p.id } }
    if ($null -eq $start) { $fail.Add("cargo metadata has no path package forge-grant-helper."); return $fail }
    $seen = @{}
    $queue = New-Object System.Collections.Generic.Queue[string]
    $queue.Enqueue($start)
    while ($queue.Count -gt 0) {
        $id = $queue.Dequeue()
        if ($seen.ContainsKey($id)) { continue }
        $seen[$id] = $true
        $p = $pk[$id]
        if ($null -eq $p) { $fail.Add("cargo metadata lists a dependency '$id' without a package entry."); continue }
        if ($null -eq $p.source) {
            $expected = $HelperCrates[[string]$p.name]
            if ($null -eq $expected) {
                $fail.Add("Package '$($p.name)' is a path package that is not one of the two helper crates.")
            } elseif ((Normalize-Path ([string]$p.manifest_path)) -ne (Normalize-Path (Join-Path $CloneDir $expected))) {
                $fail.Add("Package '$($p.name)' has its manifest at '$($p.manifest_path)', not inside the clone's crates folder.")
            }
        } elseif ([string]$p.source -ne $CratesIo) {
            $fail.Add("Package '$($p.name)' $($p.version) comes from '$($p.source)': only crates.io and the two helper crates are allowed.")
        }
        $n = $nodes[$id]
        if ($null -ne $n) {
            $next = @()
            if ($null -ne $n.deps) { $next = @($n.deps | ForEach-Object { $_.pkg }) }
            elseif ($null -ne $n.dependencies) { $next = @($n.dependencies) }
            foreach ($d in $next) { if ($d) { $queue.Enqueue([string]$d) } }
        }
    }
    return $fail
}

if ($CheckOnly) {
    if (-not $Clone -or -not $MetadataFile) { Write-Error "-CheckOnly needs -Clone <folder> and -MetadataFile <file>."; exit 2 }
    $problems = @(Test-BuildInputs $Clone $MetadataFile $AncestorLimit)
    foreach ($p in $problems) { Write-Output "FAIL: $p" }
    if ($problems.Count -gt 0) { exit 1 }
    Write-Output "OK: the build-input checks passed"
    exit 0
}
if ($AncestorLimit) { Write-Error "-AncestorLimit is only for -CheckOnly."; exit 2 }

# ---- the real install ---------------------------------------------------------------------------------------

function Test-Admin {
    $current = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
    return $current.IsInRole([Security.Principal.WindowsBuiltinRole]::Administrator)
}

function Confirm-Yes([string]$question) {
    return ((Read-Host "$question (y/N)") -match '^(y|yes)$')
}

$installRoot = Join-Path $env:LOCALAPPDATA "ClaudeForgeGrantHelper"
$programDir = Join-Path $env:LOCALAPPDATA "Programs\ClaudeForgeGrantHelper"
$helperDir = Join-Path $env:LOCALAPPDATA "ClaudeForge\GrantHelper"
$exe = Join-Path $programDir "forge-grant-helper.exe"

if (Test-Admin) { Write-Error "Run this as your normal user, not elevated (the helper must run as you; the admin step is offered at the end)."; exit 1 }
if ($env:USERNAME -ieq $ServiceAccount) { Write-Error "Run this as the user who approves requests, not as the service account '$ServiceAccount'."; exit 1 }

if ($Uninstall) {
    if (Test-Path -LiteralPath $exe) {
        & $exe uninstall --dir $helperDir
        if ($LASTEXITCODE -ne 0) { Write-Error "The helper's uninstall failed (exit $LASTEXITCODE); nothing was removed."; exit 1 }
        if (Confirm-Yes "Also remove the optional admin step (boot cleanup task, event-log source)? A UAC prompt appears") {
            Start-Process -FilePath $exe -ArgumentList @("admin-setup", "--remove", "--dir", "`"$helperDir`"") -Verb RunAs -Wait
        }
    } else {
        Write-Host "No installed helper found at $exe."
    }
    Remove-ItemProperty -Path "HKCU:\Software\Microsoft\Windows\CurrentVersion\Run" -Name "ClaudeForgeGrantHelper" -ErrorAction SilentlyContinue
    Write-Host "Quit a running helper from its tray icon, then delete $programDir yourself if it is still there." -ForegroundColor Yellow
    exit 0
}

# Where is this clone? It must be a clone under the install root, at a commit, and clean.
$cloneDir = (Resolve-Path (Join-Path $PSScriptRoot "..")).ProviderPath
$srcRoot = Normalize-Path (Join-Path $installRoot "src")
if (-not ((Normalize-Path $cloneDir).StartsWith($srcRoot + "\"))) {
    Write-Error "Run this from a clone under $installRoot\src\<commit> that you made yourself (design 12), not from this folder ($cloneDir)."
    exit 1
}
$git = (Get-Command git -ErrorAction Stop).Source
$commit = (& $git -C $cloneDir rev-parse HEAD).Trim()
if ($commit -notmatch '^[0-9a-f]{40}$') { Write-Error "Can't read the commit of the clone."; exit 1 }
if (& $git -C $cloneDir status --porcelain) { Write-Error "The clone has local changes; use a fresh clone."; exit 1 }

# 1. The diff of every build input since the last install.
$configFile = Join-Path $helperDir "config.json"
$last = $null
if (Test-Path -LiteralPath $configFile) {
    try { $last = (Get-Content -Raw -Encoding UTF8 -LiteralPath $configFile | ConvertFrom-Json).installed_commit } catch { $last = $null }
}
$inputs = @("Cargo.toml", "Cargo.lock", ".cargo", "rust-toolchain", "rust-toolchain.toml", "crates/forge-grants", "crates/forge-grant-helper", "deploy/install-grant-helper.ps1")
if ($last -and $last -match '^[0-9a-f]{40}$' -and ((& $git -C $cloneDir cat-file -t $last 2>$null) -eq "commit")) {
    Write-Host "Build inputs changed since the installed commit ${last}:" -ForegroundColor Cyan
    & $git -C $cloneDir --no-pager diff "$last..$commit" -- @inputs
} else {
    Write-Host "First install (or the last installed commit is unknown): the build inputs in full." -ForegroundColor Cyan
    foreach ($f in (& $git -C $cloneDir ls-files -- @inputs)) {
        Write-Host "=== $f" -ForegroundColor DarkCyan
        Get-Content -LiteralPath (Join-Path $cloneDir $f) | Write-Host
    }
}
if (-not (Confirm-Yes "Install commit $commit with exactly these build inputs?")) { Write-Host "Aborted; nothing changed."; exit 1 }

# The repository's own .cargo\config.toml (the rust-lld linker setting) is the one config this script removes, from
# YOUR clone, after you saw it in the diff. Deleting a config can't add anything; every other config is refused below.
$repoConfig = Join-Path $cloneDir ".cargo\config.toml"
if (Test-Path -LiteralPath $repoConfig) {
    Remove-Item -LiteralPath $repoConfig -Force
    if (-not (Get-ChildItem -LiteralPath (Join-Path $cloneDir ".cargo") -Force)) { Remove-Item -LiteralPath (Join-Path $cloneDir ".cargo") -Force }
    Write-Host "Removed the repository's .cargo\config.toml from your clone." -ForegroundColor DarkGray
}

# 2. The scrubbed environment, then the checks (cargo metadata resolves but compiles nothing).
foreach ($name in @([Environment]::GetEnvironmentVariables("Process").Keys)) {
    if ($name -match '^(CARGO_.*|SCCACHE_.*|RUSTC|RUSTC_WRAPPER|RUSTC_WORKSPACE_WRAPPER|RUSTFLAGS|RUSTDOCFLAGS|RUSTUP_TOOLCHAIN)$') {
        Remove-Item -LiteralPath "Env:$name" -ErrorAction SilentlyContinue
    }
}
$env:CARGO_HOME = Join-Path $env:USERPROFILE ".cargo"
$buildDir = Join-Path $installRoot "build\$commit"
$env:CARGO_TARGET_DIR = $buildDir
New-Item -ItemType Directory -Force -Path $buildDir | Out-Null

$cargo = (Get-Command cargo -ErrorAction Stop).Source
$rustup = (Get-Command rustup -ErrorAction Stop).Source
Push-Location $cloneDir
try {
    $metaFile = Join-Path $buildDir "metadata.json"
    & $cargo +stable metadata --locked --format-version 1 | Out-File -Encoding utf8 -LiteralPath $metaFile
    if ($LASTEXITCODE -ne 0) { Write-Error "cargo metadata failed (exit $LASTEXITCODE)."; exit 1 }
    $problems = @(Test-BuildInputs $cloneDir $metaFile $null)
    $rustc = (& $rustup +stable which rustc).Trim()

    # git, cargo, rustup and rustc must live in folders only you, SYSTEM and Administrators can write.
    $me = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
    $trusted = @($me, "S-1-5-18", "S-1-5-32-544", "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464", "S-1-3-0")
    $writeMask = [int][Security.AccessControl.FileSystemRights]::WriteData -bor [int][Security.AccessControl.FileSystemRights]::AppendData -bor `
        [int][Security.AccessControl.FileSystemRights]::Delete -bor [int][Security.AccessControl.FileSystemRights]::DeleteSubdirectoriesAndFiles -bor `
        [int][Security.AccessControl.FileSystemRights]::ChangePermissions -bor [int][Security.AccessControl.FileSystemRights]::TakeOwnership -bor `
        [int][Security.AccessControl.FileSystemRights]::WriteAttributes -bor [int][Security.AccessControl.FileSystemRights]::WriteExtendedAttributes
    foreach ($tool in @($git, $cargo, $rustup, $rustc)) {
        $folder = Split-Path -Parent $tool
        $acl = Get-Acl -LiteralPath $folder
        $owner = $acl.GetOwner([Security.Principal.SecurityIdentifier]).Value
        if ($trusted -notcontains $owner) { $problems += "The folder of $tool is owned by $owner." }
        foreach ($ace in $acl.Access) {
            if ($ace.AccessControlType -ne "Allow") { continue }
            $sid = $ace.IdentityReference.Translate([Security.Principal.SecurityIdentifier]).Value
            if (($trusted -notcontains $sid) -and (([int]$ace.FileSystemRights -band $writeMask) -ne 0)) {
                $problems += "The folder of $tool can be changed by $($ace.IdentityReference) ($($ace.FileSystemRights))."
            }
        }
    }
    if ($problems.Count -gt 0) {
        foreach ($p in $problems) { Write-Host "FAIL: $p" -ForegroundColor Red }
        Write-Error "Refused: $($problems.Count) problem(s) with the build inputs. Nothing was built or installed."
        exit 1
    }

    # 3. Build.
    & $cargo +stable build --release --locked -p forge-grant-helper
    if ($LASTEXITCODE -ne 0) { Write-Error "The build failed (exit $LASTEXITCODE)."; exit 1 }
} finally { Pop-Location }

# 4. Install. A running helper is asked to quit; nothing is killed by name.
$built = Join-Path $buildDir "release\forge-grant-helper.exe"
if (-not (Test-Path -LiteralPath $built)) { Write-Error "The build did not produce $built."; exit 1 }
$running = @(Get-Process -Name "forge-grant-helper" -ErrorAction SilentlyContinue | Where-Object { $_.Path -ieq $exe })
if ($running.Count -gt 0) { Write-Error "The installed helper is running. Quit it from its tray icon and run this again."; exit 1 }
New-Item -ItemType Directory -Force -Path $programDir | Out-Null
Copy-Item -LiteralPath $built -Destination $exe -Force

if (-not $ForgeDataDir) { $ForgeDataDir = Join-Path $env:ProgramData "ClaudeForge\data" }
if (-not $ForgeAppDir) { $ForgeAppDir = Join-Path $env:ProgramData "ClaudeForge\app" }
$account = if ($ServiceAccount.Contains("\")) { $ServiceAccount } else { "$env:COMPUTERNAME\$ServiceAccount" }
$serviceSid = (New-Object Security.Principal.NTAccount($account)).Translate([Security.Principal.SecurityIdentifier]).Value
$serviceProfile = $null
try { $serviceProfile = (Get-CimInstance Win32_UserProfile -Filter "SID='$serviceSid'" -ErrorAction Stop).LocalPath } catch { $serviceProfile = $null }
if (-not $serviceProfile) { $serviceProfile = Join-Path (Split-Path -Parent $env:USERPROFILE) $ServiceAccount }

$initArgs = @("init", "--dir", $helperDir, "--forge-url", $ForgeUrl, "--grantee-sid", $serviceSid, "--forge-dir", $ForgeDataDir, "--forge-dir", $ForgeAppDir, "--forge-profile", $serviceProfile, "--commit", $commit)
& $exe @initArgs
if ($LASTEXITCODE -ne 0) { Write-Error "Writing the config failed (exit $LASTEXITCODE)."; exit 1 }

$paired = $false
try { $paired = [bool](Get-Content -Raw -Encoding UTF8 -LiteralPath $configFile | ConvertFrom-Json).key } catch { $paired = $false }
if (-not $paired) {
    $secure = Read-Host "Pairing key (Forge: Access grants > Connect the grant helper; empty to pair later)" -AsSecureString
    $plain = [Runtime.InteropServices.Marshal]::PtrToStringAuto([Runtime.InteropServices.Marshal]::SecureStringToBSTR($secure))
    if ($plain) {
        $plain | & $exe pair --dir $helperDir
        if ($LASTEXITCODE -ne 0) { Write-Warning "Pairing failed; pair again from the tray menu." }
    }
}

Set-ItemProperty -Path "HKCU:\Software\Microsoft\Windows\CurrentVersion\Run" -Name "ClaudeForgeGrantHelper" -Value "`"$exe`" run"
& $exe selfcheck --dir $helperDir
if ($LASTEXITCODE -ne 0) { Write-Error "The helper's self-check failed (see above). It will refuse to run until this is fixed."; exit 1 }
Start-Process -FilePath $exe -ArgumentList @("run", "--dir", "`"$helperDir`"")
Write-Host "Installed commit $commit; the helper is running (tray icon)." -ForegroundColor Green

# 5. Optional steps.
if (Confirm-Yes "Offer: register the boot cleanup task and the event-log source (optional admin step; a UAC prompt appears)?") {
    Start-Process -FilePath $exe -ArgumentList @("admin-setup", "--dir", "`"$helperDir`"") -Verb RunAs -Wait
} else {
    Write-Host "Skipped. Later: & `"$exe`" admin-setup --dir `"$helperDir`"   (elevated)"
}
if (Confirm-Yes "Scan for old permanent access of '$ServiceAccount' (Documents, Downloads, OneDrive, .claude) and offer to remove it?") {
    & $exe legacy-scan --dir $helperDir
}
