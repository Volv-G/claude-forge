<#
.SYNOPSIS
  Regenerates the README screenshots in docs/images/ from a throwaway demo instance of Forge.

.DESCRIPTION
  1. Creates a new folder under $HOME (forge-screenshots-<time>) for the data dir, temp files and
     the browser profile, and maps it to a free drive letter with `subst` so the paths shown in
     agent logs are neutral (`W:\data`, `W:\tmp`). The demo git workspace goes to
     <WorkRoot>\demo-app (default C:\work\demo-app, its worktrees next to it), because Forge shows
     the workspace with its real path; both must not exist yet.
  2. Starts `forge serve` from this checkout's build on -Port with that data dir. Agents are played
     by scripts/screenshots/fake-claude.ps1 (passed as --claude-bin): no Claude Code login, no API
     calls, no tokens.
  3. Seeds the project `demo-app` through the REST API (roles, worktrees, pipelines, runs of
     `ci`, `dev-loop` and `feature`, a backlog, a page, triggers, model settings), stops the
     instance, writes what has no REST route as files (Prime's chat transcript, knowledge notes, an
     improvement report, the overseer chat), starts it again and adds the pins.
  4. Captures the screens with headless Microsoft Edge over the DevTools protocol (element crops).
  5. Stops exactly the processes it started (by PID), removes the drive mapping and deletes the
     folders it created (unless -Keep).

  Never point it at a Forge you rely on: it starts its own instance and refuses a port in use.
  Check every image before you commit it (no private names, paths, hosts or secrets).

.EXAMPLE
  cargo build -p forge-app; cd ui; npm run build; cd ..
  powershell -ExecutionPolicy Bypass -File scripts\screenshots.ps1
#>
param(
    # Port of the throwaway instance; the DevTools port of Edge is Port+1. Both must be free.
    [int]$Port = 7391,
    # The forge binary (default: target\debug or target\release under CARGO_TARGET_DIR or .\target).
    [string]$Forge,
    # Where the PNGs go.
    [string]$OutDir,
    # Microsoft Edge (or Chrome).
    [string]$Browser,
    # Where the demo workspace (demo-app) and its worktrees go; shown in the UI, so keep it neutral.
    [string]$WorkRoot = 'C:\work',
    # A downloaded embedding model to use (FORGE_KNOWLEDGE_MODEL_DIR, e.g. <data-dir>\models of a
    # Forge that has one); default: none, so nothing is downloaded and search is full-text only.
    [string]$KnowledgeModelDir,
    # Leave the instance running and the folder in place, also after an error (prints how to stop it).
    [switch]$Keep,
    # Only these screenshots (names without .png); default: all.
    [string[]]$Only,
    # Don't seed: capture again from an instance this script kept with -Keep on -Port.
    [switch]$CaptureOnly
)

$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
if (-not $OutDir) { $OutDir = Join-Path $repo 'docs\images' }
$inv = [cultureinfo]::InvariantCulture
# `-File` passes `-Only a,b` as one string.
$Only = @($Only | ForEach-Object { $_ -split "," } | ForEach-Object { $_.Trim() } | Where-Object { $_ })

# ---------------------------------------------------------------------------------------------
# Tools
# ---------------------------------------------------------------------------------------------
function Find-Forge {
    if ($Forge) { return (Resolve-Path $Forge).Path }
    $roots = @()
    if ($env:CARGO_TARGET_DIR) { $roots += $env:CARGO_TARGET_DIR }
    $roots += (Join-Path $repo 'target')
    foreach ($r in $roots) {
        foreach ($p in 'debug', 'release') {
            $f = Join-Path $r "$p\forge.exe"
            if (Test-Path $f) { return $f }
        }
    }
    throw 'forge.exe not found: build it (cargo build -p forge-app) or pass -Forge'
}
function Find-Browser {
    if ($Browser) { return $Browser }
    foreach ($p in "${env:ProgramFiles(x86)}\Microsoft\Edge\Application\msedge.exe", "$env:ProgramFiles\Microsoft\Edge\Application\msedge.exe",
        "$env:ProgramFiles\Google\Chrome\Application\chrome.exe") {
        if ($p -and (Test-Path $p)) { return $p }
    }
    throw 'Microsoft Edge not found: pass -Browser'
}
function Test-PortFree([int]$p) {
    $l = New-Object System.Net.Sockets.TcpListener([System.Net.IPAddress]::Loopback, $p)
    try { $l.Start(); $l.Stop(); return $true } catch { return $false }
}
function Get-FreeDrive {
    foreach ($d in 'W', 'V', 'U', 'T', 'S', 'R', 'Q', 'P') {
        if (-not (Test-Path "${d}:\")) { return "${d}:" }
    }
    throw 'no free drive letter for subst'
}

$script:base = "http://127.0.0.1:$Port"
function Invoke-Api([string]$method, [string]$path, $body) {
    $p = @{ Uri = "$script:base$path"; Method = $method; Headers = @{ 'X-Forge-Request' = '1' }; UseBasicParsing = $true }
    if ($null -ne $body) {
        $p.ContentType = 'application/json; charset=utf-8'
        $p.Body = [System.Text.Encoding]::UTF8.GetBytes(($body | ConvertTo-Json -Depth 30 -Compress))
    }
    try { return Invoke-RestMethod @p } catch {
        $detail = ''
        if ($_.ErrorDetails) { $detail = $_.ErrorDetails.Message }
        throw "$method $path failed: $($_.Exception.Message) $detail"
    }
}
function Wait-Until([scriptblock]$cond, [int]$seconds, [string]$what) {
    $end = (Get-Date).AddSeconds($seconds)
    while ((Get-Date) -lt $end) {
        try { if (& $cond) { return } } catch { }
        Start-Sleep -Milliseconds 500
    }
    throw "timed out waiting for $what"
}
function Wait-Run([string]$id, [int]$seconds = 300) {
    Wait-Until { (Invoke-Api GET "/api/runs/$id").status -notin @('pending', 'running') } $seconds "run $id"
    return Invoke-Api GET "/api/runs/$id"
}
function Write-Utf8([string]$path, [string]$text) {
    $dir = Split-Path $path
    if (-not (Test-Path $dir)) { New-Item -ItemType Directory -Force $dir | Out-Null }
    [System.IO.File]::WriteAllText($path, $text, (New-Object System.Text.UTF8Encoding($false)))
}

# ---------------------------------------------------------------------------------------------
# The Forge process
# ---------------------------------------------------------------------------------------------
$script:forgePid = $null
function Start-Forge {
    # Environment of the child only: temp files (system prompt files show their path in agent logs)
    # and the fake CLI's state stay on the demo drive.
    $saved = @{}
    $envs = @{ TEMP = "$drive\tmp"; TMP = "$drive\tmp" }
    # No FORGE_* settings of the caller (e.g. when this runs inside a Forge agent: its run ids
    # would reach the demo's agents).
    foreach ($v in Get-ChildItem Env: | Where-Object { $_.Name -like 'FORGE_*' }) { $envs[$v.Name] = $null }
    $envs.FORGE_DEMO_STATE = "$drive\fake-state"
    if ($KnowledgeModelDir) { $envs.FORGE_KNOWLEDGE_MODEL_DIR = $KnowledgeModelDir } else {
        # A folder below a file can't be created, so Forge can't download the model there.
        if (-not (Test-Path "$drive\no-model")) { Write-Utf8 "$drive\no-model" 'no embedding model for the demo' }
        $envs.FORGE_KNOWLEDGE_MODEL_DIR = "$drive\no-model\none"
    }
    foreach ($k in @($envs.Keys)) { $saved[$k] = [Environment]::GetEnvironmentVariable($k); [Environment]::SetEnvironmentVariable($k, $envs[$k]) }
    try {
        $argList = @('serve', '--port', "$Port", '--data-dir', "$drive\data", '-w', $ws, '--claude-bin', "$drive\bin\claude.cmd",
            '--ui-dir', (Join-Path $repo 'ui\dist'), '--pipelines', "$drive\library", '--components', "$drive\library", '--max-agents', '4')
        $p = Start-Process -FilePath $forgeExe -ArgumentList $argList -WorkingDirectory "$drive\" -WindowStyle Hidden -PassThru `
            -RedirectStandardOutput "$drive\forge.out.log" -RedirectStandardError "$drive\forge.err.log"
    } finally {
        foreach ($k in $saved.Keys) { [Environment]::SetEnvironmentVariable($k, $saved[$k]) }
    }
    $script:forgePid = $p.Id
    Write-Host "forge started (PID $($p.Id)) on $script:base"
    Wait-Until { (Invoke-WebRequest "$script:base/api/projects" -UseBasicParsing -TimeoutSec 2).StatusCode -eq 200 } 60 'forge to listen'
}
function Stop-ByPid([int]$procId) {
    if (-not $procId) { return }
    if (Get-Process -Id $procId -ErrorAction SilentlyContinue) {
        & taskkill.exe /PID $procId /T /F | Out-Null
        Wait-Until { -not (Get-Process -Id $procId -ErrorAction SilentlyContinue) } 30 "PID $procId to exit"
    }
}
function Stop-Forge { Stop-ByPid $script:forgePid; $script:forgePid = $null }

# ---------------------------------------------------------------------------------------------
# The browser (DevTools protocol over a WebSocket)
# ---------------------------------------------------------------------------------------------
$script:edgePid = $null
$script:sock = $null
$script:cdpId = 0
function Start-Browser {
    $dbg = $Port + 1
    $argList = @('--headless=new', '--disable-gpu', '--no-first-run', '--no-default-browser-check', '--hide-scrollbars', "--remote-debugging-port=$dbg",
        "--user-data-dir=$script:browserDir", '--window-size=1600,1000', 'about:blank')
    $p = Start-Process -FilePath $browserExe -ArgumentList $argList -PassThru -WindowStyle Hidden
    $script:edgePid = $p.Id
    Write-Host "browser started (PID $($p.Id)), DevTools on $dbg"
    # (Invoke-RestMethod returns a JSON array as one object: ForEach-Object unrolls it.)
    Wait-Until { $script:t = @((Invoke-RestMethod "http://127.0.0.1:$dbg/json/list" -UseBasicParsing) | ForEach-Object { $_ } | Where-Object { $_.type -eq 'page' }); $script:t.Count -gt 0 } 30 'the browser'
    $target = $script:t[0]
    $script:sock = New-Object System.Net.WebSockets.ClientWebSocket
    $script:sock.Options.KeepAliveInterval = [TimeSpan]::FromSeconds(30)
    $script:sock.ConnectAsync([uri]$target.webSocketDebuggerUrl, [Threading.CancellationToken]::None).Wait()
    Send-Cdp 'Page.enable' @{} | Out-Null
    Send-Cdp 'Emulation.setDeviceMetricsOverride' @{ width = 1600; height = 1000; deviceScaleFactor = 1; mobile = $false } | Out-Null
}
function Receive-Cdp {
    $buf = New-Object byte[] 1048576
    $ms = New-Object System.IO.MemoryStream
    do {
        $seg = New-Object System.ArraySegment[byte] -ArgumentList @(, $buf)
        $r = $script:sock.ReceiveAsync($seg, [Threading.CancellationToken]::None).Result
        $ms.Write($buf, 0, $r.Count)
    } while (-not $r.EndOfMessage)
    return [System.Text.Encoding]::UTF8.GetString($ms.ToArray())
}
function Send-Cdp([string]$method, $params) {
    $script:cdpId++
    $id = $script:cdpId
    $json = @{ id = $id; method = $method; params = $params } | ConvertTo-Json -Depth 20 -Compress
    $bytes = [System.Text.Encoding]::UTF8.GetBytes($json)
    $seg = New-Object System.ArraySegment[byte] -ArgumentList @(, $bytes)
    $script:sock.SendAsync($seg, [System.Net.WebSockets.WebSocketMessageType]::Text, $true, [Threading.CancellationToken]::None).Wait()
    while ($true) {
        $msg = Receive-Cdp | ConvertFrom-Json
        if ($msg.id -eq $id) {
            if ($msg.error) { throw "$method failed: $($msg.error.message)" }
            return $msg.result
        }
    }
}
function Invoke-Js([string]$expr) {
    $r = Send-Cdp 'Runtime.evaluate' @{ expression = $expr; returnByValue = $true; awaitPromise = $true }
    if ($r.exceptionDetails) { throw "script failed: $($r.exceptionDetails.text) in: $expr" }
    return $r.result.value
}
function Open-Page([string]$hash, [string]$waitFor, [int]$height = 1000, [int]$settleMs = 1500, [int]$width = 1600) {
    Send-Cdp 'Emulation.setDeviceMetricsOverride' @{ width = $width; height = $height; deviceScaleFactor = 1; mobile = $false } | Out-Null
    # Via about:blank: a hash-only change would not reload the app (state and injected styles would stay).
    Send-Cdp 'Page.navigate' @{ url = 'about:blank' } | Out-Null
    Start-Sleep -Milliseconds 200
    Send-Cdp 'Page.navigate' @{ url = "$script:base/$hash" } | Out-Null
    $sel = $waitFor.Replace("'", "\'")
    Wait-Until { Invoke-Js "!!document.querySelector('$sel')" } 30 "'$waitFor' on $hash"
    Start-Sleep -Milliseconds $settleMs
}
# A run graph readable at README width (about 880 px): hides the side pane (the graph refits to the
# wider canvas, at most at zoom 1), renders at device scale 2 and crops to the given nodes (pipeline
# node ids; `*` = all, for finding a crop) and the wires between them. Open the page with a viewport
# wide enough for zoom 1. Keep crops to a few nodes: a whole pipeline is too wide to read.
function Save-GraphShot([string]$name, [string[]]$nodes, [int]$pad = 40) {
    if ($Only -and ($Only -notcontains $name)) { return }
    Invoke-Js "(() => { const s = document.createElement('style'); s.textContent = '.side-pane, .panel-resizer { display: none !important; }'; document.head.appendChild(s); return true; })()" | Out-Null
    $vp = Invoke-Js '[innerWidth, innerHeight]'
    Send-Cdp 'Emulation.setDeviceMetricsOverride' @{ width = $vp[0]; height = $vp[1]; deviceScaleFactor = 2; mobile = $false } | Out-Null
    Start-Sleep -Milliseconds 1500
    $ids = ($nodes | ForEach-Object { "'$_'" }) -join ','
    $missing = Invoke-Js "(() => { const miss = []; const want = [$ids]; if (want[0] === '*') { for (const e of document.querySelectorAll('.react-flow__node')) e.setAttribute('data-shot', '$name'); return ''; } for (const id of want) { const e = document.querySelector('.react-flow__node[data-id=""' + id + '""]'); if (e) e.setAttribute('data-shot', '$name'); else miss.push(id); } return miss.join(','); })()"
    if ($missing) { throw "no graph node(s) $missing for $name" }
    Save-Shot $name "[data-shot=$name]" $pad
    Send-Cdp 'Emulation.setDeviceMetricsOverride' @{ width = $vp[0]; height = $vp[1]; deviceScaleFactor = 1; mobile = $false } | Out-Null
}
# Marks the first element matching `selector` whose text starts with `text` as data-shot=<name>, for Save-Shot.
function Set-Mark([string]$name, [string]$selector, [string]$text) {
    $t = $text.Replace("'", "\'")
    $ok = Invoke-Js "(() => { const e = [...document.querySelectorAll('$selector')].find(e => e.textContent.trim().startsWith('$t')); if (!e) return false; e.setAttribute('data-shot', '$name'); return true; })()"
    if (-not $ok) { throw "no '$selector' starting with '$text'" }
}
# A screenshot of the viewport, or of the box around the elements matching `selector` (plus `pad`).
function Save-Shot([string]$name, [string]$selector, [int]$pad = 0, [int]$maxHeight = 0) {
    if ($Only -and ($Only -notcontains $name)) { return }
    $params = @{ format = 'png'; captureBeyondViewport = $true }
    if ($selector) {
        $sel = $selector.Replace("'", "\'")
        $box = Invoke-Js "(() => { const els = [...document.querySelectorAll('$sel')]; if (!els.length) return null; let x1=1e9,y1=1e9,x2=0,y2=0; for (const e of els) { const r = e.getBoundingClientRect(); x1=Math.min(x1,r.left); y1=Math.min(y1,r.top+scrollY); x2=Math.max(x2,r.right); y2=Math.max(y2,r.bottom+scrollY); } return [x1,y1,x2,y2]; })()"
        if (-not $box) { throw "nothing matches '$selector' for $name" }
        $x = [math]::Max(0, $box[0] - $pad); $y = [math]::Max(0, $box[1] - $pad)
        $h = $box[3] - $box[1] + 2 * $pad
        if ($maxHeight -gt 0) { $h = [math]::Min($h, $maxHeight) }
        $params.clip = @{ x = $x; y = $y; width = ($box[2] - $box[0] + 2 * $pad); height = $h; scale = 1 }
    }
    $r = Send-Cdp 'Page.captureScreenshot' $params
    $file = Join-Path $OutDir "$name.png"
    [System.IO.File]::WriteAllBytes($file, [Convert]::FromBase64String($r.data))
    $kb = [math]::Round((Get-Item $file).Length / 1KB)
    Write-Host ("  {0,-22} {1,5} KB" -f "$name.png", $kb)
    if ($kb -ge 400) { Write-Warning "$name.png is $kb KB (keep it under 400 KB)" }
}
function Stop-Browser {
    if ($script:sock) { try { Send-Cdp 'Browser.close' @{} | Out-Null } catch { } ; $script:sock = $null }
    Start-Sleep -Milliseconds 800
    Stop-ByPid $script:edgePid
    $script:edgePid = $null
}

# ---------------------------------------------------------------------------------------------
# Demo content
# ---------------------------------------------------------------------------------------------
function New-DemoWorkspace([string]$ws) {
    New-Item -ItemType Directory -Force "$ws\src", "$ws\docs" | Out-Null
    Write-Utf8 "$ws\README.md" "# demo-app`n`nA small sample web app.`n"
    Write-Utf8 "$ws\src\app.ts" "export function start() {`n  console.log('demo-app');`n}`n"
    Write-Utf8 "$ws\test.sh" "#!/usr/bin/env bash`necho 'running 12 tests'`nsleep 1`necho '12 passed'`n"
    Write-Utf8 "$ws\build.sh" "#!/usr/bin/env bash`necho 'tsc -p .'`nsleep 1`necho 'built dist/app.js'`n"
    Write-Utf8 "$ws\.gitignore" "dist/`n"
    Push-Location $ws
    $ErrorActionPreference = 'Continue'   # git's warnings on stderr are not errors
    try {
        & git init -q -b main 2>$null
        if ($LASTEXITCODE -ne 0) { & git init -q; & git checkout -q -b main }
        & git -c core.autocrlf=false add -A 2>&1 | Out-Null
        & git -c user.name=demo -c user.email=demo@example.com commit -q -m 'initial commit'
    } finally { Pop-Location }
}

$ciYaml = @'
name: ci
description: Install, lint, build and test, with one retry for a flaky test (task-only, no agents)
inputs:
  - { name: target, type: integer, default: 2, description: "Attempt on which the flaky test passes" }
nodes:
  install:
    task: { shell: bash, script: "echo 'npm ci'; sleep 1; echo 'added 161 packages'" }
  lint:
    task: { shell: bash, script: "echo 'eslint src'; sleep 1; echo '0 problems'" }
    inputs: { after: install.exit_code }
  build:
    task:
      shell: bash
      script: |
        bash build.sh
        printf 'dist/app.js' > "$FORGE_OUTPUT_ARTIFACT"
    inputs: { after: install.exit_code }
    outputs: [{ name: artifact, type: string }]
  attempt:
    any: { max_activations: 3 }
    inputs: { start: build.artifact, again: retry.stdout }
  test:
    if:
      shell: bash
      script: |
        echo "running tests (attempt {{ inputs.n }})"; sleep 1
        if [ {{ inputs.n }} -ge {{ inputs.target }} ]; then echo true; else echo false; fi > "$FORGE_OUTPUT_PRIMARY"
    inputs: { n: attempt.count, target: pipeline.target, lint: lint.exit_code }
    outputs: [{ name: primary, type: boolean }]
  retry:
    task: { shell: bash, script: "echo 'one flaky test; retrying'" }
    inputs: { enabled: test.negative }
  summary:
    task: { shell: bash, script: "echo 'tests passed on attempt {{ inputs.n }}; artifact {{ inputs.a }}'" }
    inputs: { enabled: test.primary, n: attempt.count, a: build.artifact }
output_values:
  summary: summary.stdout
'@

$previewYaml = @'
name: preview
description: Build and deploy a preview (task-only demo)
nodes:
  build:
    task: { shell: bash, script: "bash build.sh" }
  deploy:
    task: { shell: bash, script: "echo 'uploading dist/ to the preview slot'; sleep 1; echo 'preview ready'" }
    inputs: { after: build.exit_code }
'@

$e2eYaml = @'
name: e2e
description: End-to-end tests against the preview (task-only demo; fails once on purpose)
nodes:
  e2e:
    task: { shell: bash, script: "echo 'running 8 browser tests'; sleep 1; echo 'sign-in.spec: timeout waiting for #submit' >&2; exit 1" }
'@

$notesYaml = @'
name: release-notes
description: Collect the merged changes into release notes (task-only demo)
nodes:
  notes:
    task: { shell: bash, script: "git log --oneline -n 10" }
'@

$pageSource = @'
import { useForgeState, emit, Button } from "forge";

export default function Page() {
  const items = useForgeState<{ title: string; status: string }[]>("items", []);
  const votes = useForgeState<number>("votes", 0);
  const color = (s: string) => (s === "done" ? "#16a34a" : s === "blocked" ? "#dc2626" : "#d97706");
  return (
    <div style={{ fontFamily: "system-ui, sans-serif", padding: 24, maxWidth: 640 }}>
      <h2 style={{ marginTop: 0 }}>Release 0.2</h2>
      <p style={{ color: "#555" }}>Live status of the release backlog; Prime updates this page as items finish.</p>
      <ul style={{ listStyle: "none", padding: 0 }}>
        {items.map((it, i) => (
          <li key={i} style={{ display: "flex", justifyContent: "space-between", padding: "8px 12px", borderBottom: "1px solid #eee" }}>
            <span>{it.title}</span>
            <b style={{ color: color(it.status) }}>{it.status}</b>
          </li>
        ))}
      </ul>
      <p>{votes} people want the release this week.</p>
      <Button event="vote" data={{ when: "this week" }}>Ship it this week</Button>{" "}
      <Button event="hold" data={{}}>Hold the release</Button>
    </div>
  );
}
'@

function New-Note([string]$id, [string]$title, [string[]]$tags, [string[]]$files, [string]$body, [string]$when) {
    $t = ($tags | ForEach-Object { $_ }) -join ', '
    $f = ($files | ForEach-Object { "    - $_" }) -join "`n"
    return @"
---
id: $id
title: $title
kind: project
tags: [$t]
author:
  kind: agent
  name: investigator
refs:
  files:
$f
status: active
created_at: $when
updated_at: $when
---

$body
"@
}

# One chat transcript entry (a LogEntry line of chat.jsonl).
function New-Entry([datetime]$ts, [string]$kind, [hashtable]$fields) {
    $e = [ordered]@{ seq = 0; ts = $ts.ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ss.fffZ', $inv); kind = $kind }
    foreach ($k in $fields.Keys) { $e[$k] = $fields[$k] }
    return $e
}
# Merges `entries` into a transcript (by time; renumbered). Of the existing entries it keeps only
# Forge's notices (the fake CLI's own chat turns go) and drops those whose text matches `drop`.
function Write-Transcript([string]$path, $entries, [string]$drop) {
    $all = @()
    if (Test-Path $path) {
        foreach ($l in [System.IO.File]::ReadAllLines($path)) {
            if (-not $l.Trim()) { continue }
            $e = $l | ConvertFrom-Json
            if ($e.kind -ne 'notice' -or ($drop -and ([string]$e.text) -match $drop)) { continue }
            $all += $e
        }
    }
    $all += $entries
    $sorted = $all | Sort-Object { [datetime]::Parse([string]$_.ts, $inv).ToUniversalTime() }
    $n = 0
    $lines = foreach ($e in $sorted) { $n++; $e.seq = $n; ($e | ConvertTo-Json -Depth 20 -Compress) }
    Write-Utf8 $path (($lines -join "`n") + "`n")
}

# ---------------------------------------------------------------------------------------------
# The screenshots (runs are found by their labels, so -CaptureOnly works on a kept instance)
# ---------------------------------------------------------------------------------------------
function Find-Run([string]$project, [string]$label) {
    $runs = @((Invoke-Api GET "/api/runs?project=$project") | ForEach-Object { $_ })
    $r = $runs | Where-Object { $_.label -eq $label } | Select-Object -First 1
    if (-not $r) { throw "no run labelled '$label'" }
    return Invoke-Api GET "/api/runs/$($r.id)"
}
function Invoke-Capture([string]$pid_) {
    $ci = Find-Run $pid_ 'ci on main'
    $dev = Find-Run $pid_ 'sign-in validation'
    $feat = Find-Run $pid_ 'dark mode'
    Start-Browser
    Write-Host "capturing into $OutDir"

    # The project page: the open question first (then minimized, which the UI remembers), the
    # page itself, then the panel's sections from a tall viewport (the panel scrolls on its own).
    Open-Page "#/projects/$pid_" '.q-dialog' 1000 2500
    Save-Shot 'question' '.q-dialog'
    Invoke-Js "[...document.querySelectorAll('.q-dialog button')].find(b => b.textContent.includes('Minimize')).click(); true" | Out-Null
    Start-Sleep -Milliseconds 800
    Save-Shot 'overview'
    Open-Page "#/projects/$pid_" '.pdetail-section' 3400 2500
    Set-Mark 'roles' '.pdetail-section' 'Roles'
    Save-Shot 'roles' '[data-shot=roles]'
    Save-Shot 'pins' '.pins-section'
    Set-Mark 'triggers' '.pdetail-section' 'Triggers'
    Save-Shot 'triggers' '[data-shot=triggers]'
    Set-Mark 'models' '.pdetail-section' 'Models'
    Save-Shot 'models' '[data-shot=models]'

    # Runs: graphs at 1:1, cropped to the nodes that tell the story (readable at README width), the
    # details pane of a task node, an agent's transcript.
    Open-Page "#/runs/$($ci.id)" '.react-flow__node' 1100 2500 3000
    Save-GraphShot 'run-graph' @('build', 'test', 'retry', 'attempt')
    Open-Page "#/runs/$($ci.id)?exec=test%232" '.react-flow__node' 1100 2500
    Save-Shot 'node-details' '.side-pane' 0 800
    Open-Page "#/runs/$($dev.id)" '.react-flow__node' 1100 2500 3400
    Save-GraphShot 'dev-loop-run' @('code', 'build', 'review', 'build_red', 'tests')
    if (-not $Only -or $Only -contains 'agent-transcript') {
        Open-Page "#/runs/$($dev.id)?exec=code%232" '.react-flow__node' 1500 2500
        # The logs request can wait behind the page's event streams (browsers allow 6 connections per
        # host); reload once if the transcript doesn't arrive.
        $loaded = "(() => { const p = document.querySelector('.side-pane'); return !!p && p.textContent.includes('end_turn') && !p.textContent.includes('loading'); })()"
        try { Wait-Until { Invoke-Js $loaded } 15 'the transcript' } catch {
            Send-Cdp 'Page.reload' @{ ignoreCache = $true } | Out-Null
            Wait-Until { Invoke-Js $loaded } 30 'the transcript (after a reload)'
        }
        Invoke-Js "(() => { const h = [...document.querySelectorAll('.side-pane *')].find(e => e.children.length <= 2 && e.textContent.trim().startsWith('Transcript')); h.scrollIntoView({ block: 'start' }); return true; })()" | Out-Null
        Start-Sleep -Milliseconds 800
        Save-Shot 'agent-transcript' '.side-pane'
    }
    Open-Page "#/runs/$($feat.id)" '.react-flow__node' 1100 2500 3000
    Save-GraphShot 'feature-run' @('design', 'design_ok', 'need_human', 'approve')

    Open-Page "#/projects/$pid_/backlogs/release-0-2" '.backlog-view, main' 860 2000
    Save-Shot 'backlog-list'
    Invoke-Js "[...document.querySelectorAll('button')].find(b => b.textContent.trim() === 'Graph').click(); true" | Out-Null
    Start-Sleep -Milliseconds 2500
    Save-Shot 'backlog-graph'

    Open-Page "#/projects/$pid_/pages/release-status" 'iframe' 640 4000
    Save-Shot 'page'
    Open-Page "#/projects/$pid_/knowledge" 'main' 480 2500
    Save-Shot 'knowledge'
    Open-Page "#/projects/$pid_/improvements?report=r-demo-1" 'main' 900 2500
    Save-Shot 'improvements'
    Open-Page '#/overseer' 'main' 640 2500
    Save-Shot 'overseer'
    Stop-Browser
}
# ---------------------------------------------------------------------------------------------
# Main
# ---------------------------------------------------------------------------------------------
$browserExe = Find-Browser
New-Item -ItemType Directory -Force $OutDir | Out-Null

if ($CaptureOnly) {
    # Capture from an instance kept with -Keep (it must be one this script seeded).
    if (Test-PortFree $Port) { throw "nothing listens on port ${Port}: start one with -Keep first" }
    if (-not (Test-PortFree ($Port + 1))) { throw "port $($Port + 1) is in use" }
    $tmp = Join-Path $HOME ('forge-screenshots-capture-' + (Get-Date -Format 'yyyyMMdd-HHmmss'))
    New-Item -ItemType Directory $tmp | Out-Null
    $script:browserDir = "$tmp\browser"
    try { Invoke-Capture 'demo-app' } finally {
        Stop-Browser
        if (Test-Path $tmp) { Remove-Item -Recurse -Force $tmp }
    }
    return
}

$forgeExe = Find-Forge
if (-not (Test-Path (Join-Path $repo 'ui\dist\index.html'))) { throw 'ui\dist is missing: run npm run build in ui\' }
foreach ($p in $Port, ($Port + 1)) { if (-not (Test-PortFree $p)) { throw "port ${p} is in use: pick another -Port" } }

$ws = Join-Path $WorkRoot 'demo-app'
$wt = Join-Path $WorkRoot 'demo-app-worktrees'
foreach ($d in $ws, $wt) { if (Test-Path $d) { throw "$d exists: remove it or pass another -WorkRoot" } }
$createdWorkRoot = -not (Test-Path $WorkRoot)
$root = Join-Path $HOME ('forge-screenshots-' + (Get-Date -Format 'yyyyMMdd-HHmmss'))
New-Item -ItemType Directory $root | Out-Null
$drive = Get-FreeDrive
& subst.exe $drive $root
if ($LASTEXITCODE -ne 0) { throw "subst $drive failed" }
Write-Host "demo folder $root mapped to $drive"
$script:browserDir = "$drive\browser"

try {
    New-Item -ItemType Directory -Force "$drive\bin", "$drive\tmp", "$drive\library", "$drive\data" | Out-Null
    Copy-Item (Join-Path $PSScriptRoot 'screenshots\fake-claude.ps1') "$drive\bin\fake-claude.ps1"
    Copy-Item (Join-Path $PSScriptRoot 'screenshots\fake-claude.cmd') "$drive\bin\claude.cmd"
    New-DemoWorkspace $ws

    Start-Forge

    # --- the project, its roles and settings ---------------------------------------------------
    $proj = Invoke-Api POST '/api/projects' @{ name = 'demo-app'; description = 'A small sample web app'; workspace = $ws }
    $pid_ = $proj.id
    $P = "/api/projects/$pid_"
    foreach ($r in @(@('coder', 'coder', 'Your area: src/ and its tests.'), @('reviewer', 'reviewer', ''), @('designer', 'designer', ''), @('design-reviewer', 'design-reviewer', ''))) {
        $b = @{ name = $r[0]; type = $r[1] }
        if ($r[2]) { $b.role = $r[2] }
        Invoke-Api POST "$P/roles" $b | Out-Null
    }
    Invoke-Api PATCH $P @{ git_identity = @{ name = 'demo'; email = 'demo@example.com' }; worktrees_dir = $wt
        models = @{ selection = 'auto'; type_defaults = @{ reviewer = @{ model = 'sonnet'; effort = 'medium' }; designer = @{ model = 'opus'; effort = 'high' } } } } | Out-Null
    Invoke-Api PATCH "$P/roles/coder" @{ model = 'auto' } | Out-Null

    $pdir = "$drive\data\projects\$pid_"
    Write-Utf8 "$pdir\pipelines\ci.yaml" $ciYaml
    Write-Utf8 "$pdir\pipelines\preview.yaml" $previewYaml
    Write-Utf8 "$pdir\pipelines\e2e.yaml" $e2eYaml
    Write-Utf8 "$pdir\pipelines\release-notes.yaml" $notesYaml

    # --- runs ------------------------------------------------------------------------------------
    $t0 = Get-Date
    $ci = Invoke-Api POST '/api/runs' @{ project = $pid_; pipeline = 'ci'; label = 'ci on main'; arguments = @{} }
    $ciRun = Wait-Run $ci.id
    Write-Host "ci: $($ciRun.status)"

    $t1 = Get-Date
    $devTask = 'Sign-in form: validate the email and password fields before submitting'
    $dev = Invoke-Api POST '/api/runs' @{ project = $pid_; pipeline = 'dev-loop'; label = 'sign-in validation'
        arguments = @{ task = $devTask; test_command = 'bash test.sh'; build_command = 'bash build.sh' } }
    $devRun = Wait-Run $dev.id 600
    Write-Host "dev-loop: $($devRun.status)"

    $t2 = Get-Date
    $feat = Invoke-Api POST '/api/runs' @{ project = $pid_; pipeline = 'feature'; label = 'dark mode'
        arguments = @{ request = 'Dark mode: a light/dark/system theme setting on the settings page'; doc_path = 'docs/design/dark-mode.md'; test_command = 'bash test.sh' } }
    $featRun = Wait-Run $feat.id 900
    Write-Host "feature: $($featRun.status)"

    # --- worktrees: one role, several workers in parallel ----------------------------------------
    Invoke-Api POST "$P/worktrees" @{ worker = 'coder'; name = 'checkout'; labels = @('cart', 'payments') } | Out-Null
    Invoke-Api POST "$P/worktrees" @{ worker = 'coder'; name = 'search'; labels = @('search') } | Out-Null
    Invoke-Api PATCH "$P/roles/coder" @{ labels = @('ui', 'forms') } | Out-Null

    # --- a backlog ---------------------------------------------------------------------------
    $t3 = Get-Date
    $dl = { param($task) @{ task = $task; test_command = 'bash test.sh'; build_command = 'bash build.sh' } }
    Invoke-Api POST "$P/backlogs" @{ id = 'release-0-2'; title = 'Release 0.2'; brief = 'Sign-in, API client and settings, then a preview, end-to-end tests and release notes.'
        settings = @{ max_concurrency = 2; merge = 'on_success'; on_failure = 'ask' } } | Out-Null
    Invoke-Api POST "$P/backlogs/release-0-2/items" @{ items = @(
            @{ id = 'signin'; title = 'Sign-in form'; pipeline = 'dev-loop'; arguments = (& $dl 'Sign-in form with validation'); place = @{ new_worktree = @{ role = 'coder'; name = 'signin' } } },
            @{ id = 'api'; title = 'API client'; pipeline = 'dev-loop'; arguments = (& $dl 'Typed API client for /api/items'); place = @{ new_worktree = @{ role = 'coder'; name = 'api' } } },
            @{ id = 'settings'; title = 'Settings page'; pipeline = 'dev-loop'; arguments = (& $dl 'Settings page using the API client'); deps = @('api'); place = @{ new_worktree = @{ role = 'coder'; name = 'settings' } } },
            @{ id = 'preview'; title = 'Preview deploy'; pipeline = 'preview'; deps = @('signin', 'settings') },
            @{ id = 'e2e'; title = 'End-to-end tests'; pipeline = 'e2e'; deps = @('preview') },
            @{ id = 'notes'; title = 'Release notes'; pipeline = 'release-notes'; deps = @('e2e') }
        ) } | Out-Null
    Wait-Until { (Invoke-Api GET "$P/backlogs/release-0-2").items.e2e.status -eq 'waiting_for_human' } 900 'the backlog to reach e2e'
    Write-Host 'backlog: e2e waits for a decision'

    # --- pins, a page, triggers --------------------------------------------------------------
    Invoke-Api POST "$P/pages" @{ id = 'release-status'; title = 'Release 0.2 status'; source = $pageSource } | Out-Null
    Invoke-Api PATCH "$P/pages/release-status/state" @{ ops = @(
            @{ op = 'set'; path = 'items'; value = @(@{ title = 'Sign-in form'; status = 'done' }, @{ title = 'API client'; status = 'done' }, @{ title = 'Settings page'; status = 'done' },
                    @{ title = 'Preview deploy'; status = 'done' }, @{ title = 'End-to-end tests'; status = 'blocked' }, @{ title = 'Release notes'; status = 'waiting' }) },
            @{ op = 'set'; path = 'votes'; value = 3 }) } | Out-Null
    Invoke-Api POST "$P/triggers" @{ name = 'Nightly CI'; source = @{ kind = 'schedule'; cron = '0 3 * * *'; timezone = 'UTC' }; target = @{ kind = 'run'; pipeline = 'ci' } } | Out-Null
    Invoke-Api POST "$P/triggers" @{ name = 'Look into failures'; source = @{ kind = 'event'; type = 'run.failed' }; target = @{ kind = 'prime'; message = 'Run {{ event.data.run_id }} failed: {{ event.data.error }}' } } | Out-Null
    Invoke-Api POST "$P/triggers" @{ name = 'Review pushed branches'; source = @{ kind = 'webhook' }; target = @{ kind = 'run'; pipeline = 'dev-loop'; worktree = 'coder/checkout'; arguments = @{ task = 'Review {{ body.ref }}' } } } | Out-Null

    # --- what has no REST route: transcripts, notes, a report (written while Forge is stopped) --
    # First let Prime and the overseer finish what the events above started (no turn is cut off).
    Start-Sleep -Seconds 35   # the overseer gets events in 30 s batches
    Wait-Until { $o = Invoke-Api GET '/api/overseer'; $c = Invoke-Api GET "$P/chat"; -not $o.status.busy -and $o.status.queued -eq 0 -and -not $c.status.busy -and $c.status.queued -eq 0 } 300 'Prime and the overseer to be idle'
    Stop-Forge

    $doneAt = Get-Date
    $s = { param([datetime]$t, [int]$sec) $t.AddSeconds($sec) }
    $chat = @(
        (New-Entry (& $s $t0 -20) 'user_message' @{ text = 'Run CI on main, then add validation to the sign-in form and design dark mode before you build it.'; author = 'local' }),
        (New-Entry (& $s $t0 -14) 'agent_text' @{ text = 'Starting `ci` on main first so we have a green baseline.' }),
        (New-Entry (& $s $t0 -12) 'tool_use' @{ id = 'p1'; name = 'mcp__forge__start_run'; input = @{ pipeline = 'ci'; label = 'ci on main' } }),
        (New-Entry (& $s $t0 -11) 'tool_result' @{ tool_use_id = 'p1'; content = "{`"run_id`":`"$($ci.id)`"}"; is_error = $false }),
        (New-Entry (& $s $t0 -10) 'run_started' @{ run_id = $ci.id; pipeline = 'ci'; label = 'ci on main' }),
        (New-Entry (& $s $t1 -6) 'agent_text' @{ text = 'CI is green (one flaky test passed on the 2nd attempt; I pinned the run as the baseline). Now `dev-loop` for the sign-in form: the coder writes, the reviewer and the build check in parallel, then the tests run, until all agree.' }),
        (New-Entry (& $s $t1 -4) 'tool_use' @{ id = 'p2'; name = 'mcp__forge__start_run'; input = @{ pipeline = 'dev-loop'; label = 'sign-in validation'; arguments = @{ task = $devTask; test_command = 'bash test.sh'; build_command = 'bash build.sh' } } }),
        (New-Entry (& $s $t1 -3) 'tool_result' @{ tool_use_id = 'p2'; content = "{`"run_id`":`"$($dev.id)`"}"; is_error = $false }),
        (New-Entry (& $s $t1 -2) 'run_started' @{ run_id = $dev.id; pipeline = 'dev-loop'; label = 'sign-in validation' }),
        (New-Entry (& $s $t2 -6) 'agent_text' @{ text = "The sign-in form is done in 2 rounds: the reviewer asked for the empty-input case, the coder fixed it, build and tests are green. Starting ``feature`` for dark mode (design-loop, then dev-loop)." }),
        (New-Entry (& $s $t2 -2) 'run_started' @{ run_id = $feat.id; pipeline = 'feature'; label = 'dark mode' }),
        (New-Entry (& $s $t3 -20) 'user_message' @{ text = 'Great. Plan release 0.2: sign-in, API client, settings page, a preview deploy, e2e tests and release notes.'; author = 'local' }),
        (New-Entry (& $s $t3 -8) 'agent_text' @{ text = "Dark mode is designed (approved in round 1) and built. I created the backlog **Release 0.2** with six items:`n`n1. Sign-in form, API client, then Settings page (each in its own worktree, merged on success)`n2. Preview deploy (after both), then End-to-end tests and Release notes`n`nAt most two run at a time. I'll report when it is done." }),
        (New-Entry (& $s $doneAt -5) 'notice' @{ text = 'backlog Release 0.2: End-to-end tests failed; waiting for your decision'; level = 'warning' })
    )
    Write-Transcript "$pdir\chat.jsonl" $chat 'added role'

    $iso = $t0.ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ', $inv)
    $notes = @{
        'worktree-merge'   = (New-Note 'worktree-merge' 'How does a worktree get merged back?' @('git', 'worktrees') @('docs/worktrees.md') "Rebase onto the base, then fast-forward. A merge is refused while runs are active or the tree is dirty; rebase conflicts are reported with the files." $iso)
        'test-command'     = (New-Note 'test-command' 'Which command runs the full test suite?' @('tests') @('test.sh') "``bash test.sh`` runs all 12 tests (about a second). There is no separate e2e step locally; e2e runs against the preview." $iso)
        'flaky-login-test' = (New-Note 'flaky-login-test' 'Why does the sign-in test fail now and then?' @('tests', 'flaky') @('src/app.ts') "It waits for ``#submit`` with a fixed 2 s timeout; on a busy machine the first attempt can time out. ci retries once." $iso)
        'api-client'       = (New-Note 'api-client' 'Where does the API client live and how are errors typed?' @('api') @('src/api/client.ts') "``src/api/client.ts`` wraps fetch; every call returns ``Result<T, ApiError>``, never throws." $iso)
    }
    foreach ($k in $notes.Keys) { Write-Utf8 "$pdir\knowledge\notes\$k.md" $notes[$k] }

    $now = (Get-Date).ToUniversalTime()
    $fmt = { param([datetime]$d) $d.ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ', $inv) }
    $report = [ordered]@{
        id = 'r-demo-1'; scope = $pid_; window = @((& $fmt $now.AddDays(-7)), (& $fmt $now)); run_id = $ci.id; created_at = (& $fmt $now); cost_usd = 0.42
        headline = @{ spend_usd = 12.6; turns = 184; runs = 23 }
        findings = @(
            @{ rank = 1; title = 'The reviewer re-reads the same files every round'; kind = 'repeated_reads'; evidence = @('dev-loop/review: 41 reads of 9 files over 6 runs'); metrics = @{ reads = 41 }; savings = @{ usd_per_week = 1.8; minutes_per_week = 12; basis = 'reads x average tokens' }; confidence = 0.8; explanation = 'Each round starts by reading the whole diff and the touched files again.' },
            @{ rank = 2; title = 'Tests run twice per round'; kind = 'slow_tests'; evidence = @('coder runs bash test.sh before the pipeline does'); metrics = @{ runs = 14 }; savings = @{ usd_per_week = 0.6; minutes_per_week = 20; basis = 'wall time of the duplicate runs' }; confidence = 0.7; explanation = 'The coder ignores "do not run the full suite".' }
        )
        proposals = @(
            @{ id = 'P1'; finding = 1; project = $pid_; title = 'Reviewer: read only the diff, then what it touches'; rationale = 'Cuts most repeated reads.'; change = @{ kind = 'role_extras'; role = 'reviewer'; extras = 'Start from git diff; read a file only if the diff does not show enough.' }; risk = 'low'; expected = @{ subject = "$pid_/reviewer"; metric = 'cost_usd'; direction = 'down'; estimate = '-20%' }; status = 'proposed'; captured = @{ kind = 'role_extras'; extras = '' } },
            @{ id = 'P2'; finding = 2; project = $pid_; title = 'Coder: no full test runs'; rationale = 'The pipeline runs them right after.'; change = @{ kind = 'role_extras'; role = 'coder'; extras = 'Your area: src/ and its tests. Never run bash test.sh yourself.' }; risk = 'low'; expected = @{ subject = "$pid_/coder"; metric = 'wall_ms'; direction = 'down'; estimate = '-15%' }; status = 'proposed'; captured = @{ kind = 'role_extras'; extras = 'Your area: src/ and its tests.' } }
        )
    }
    Write-Utf8 "$pdir\improvements\r-demo-1.json" ($report | ConvertTo-Json -Depth 20)
    Write-Utf8 "$pdir\improvements\index.json" (ConvertTo-Json -Depth 5 @(@{ id = 'r-demo-1'; created_at = (& $fmt $now); findings = 2; proposals = 2; open = 2 }))

    $ov = @(
        (New-Entry $t3 'user_message' @{ text = 'How are my projects doing?'; author = 'local' }),
        (New-Entry (& $s $t3 6) 'agent_text' @{ text = "**demo-app**: CI green, the sign-in form and dark mode are done. The backlog *Release 0.2* has four of six items merged; the end-to-end tests failed on a timeout and wait for your decision (retry or skip). Nothing else needs you." })
    )
    # The overseer reacted to the runs (the fake CLI only acknowledges): replace its transcript.
    Remove-Item -Force "$drive\data\overseer\overseer.jsonl" -ErrorAction SilentlyContinue
    Write-Transcript "$drive\data\overseer\overseer.jsonl" $ov

    Start-Forge
    # A pin on a chat message, now that the transcript has its final numbering.
    $entries = (Invoke-Api GET "$P/chat").entries
    $msg = ($entries | Where-Object { $_.kind -eq 'user_message' } | Select-Object -Last 1).seq
    Invoke-Api POST "$P/pins" @{ ref = "run:$($ci.id)"; title = 'Last green CI run'; note = 'Baseline for release 0.2' } | Out-Null
    Invoke-Api POST "$P/pins" @{ ref = "$script:base/#/projects/$pid_`?msg=$msg"; title = 'Scope of release 0.2' } | Out-Null
    Invoke-Api POST "$P/pins" @{ ref = 'https://github.com/example/demo-app/pull/42'; title = 'PR #42: API client'; labels = @('review') } | Out-Null
    Invoke-Api POST "$P/pins" @{ ref = 'page:release-status'; title = 'Release status page' } | Out-Null
    Invoke-Api POST "$P/pins" @{ ref = 'file:src/app.ts#L1-L3'; title = 'Entry point' } | Out-Null

    # --- capture -----------------------------------------------------------------------------
    Invoke-Capture 'demo-app'
} finally {
    Stop-Browser
    if ($Keep) {
        Write-Host "kept: $script:base (forge PID $script:forgePid), folder $root on $drive"
        Write-Host "stop it with: taskkill /PID $script:forgePid /T /F; subst $drive /D; Remove-Item -Recurse -Force '$root', '$ws', '$wt'"
    } else {
        Stop-Forge
        & subst.exe $drive /D | Out-Null
        # Only the folders this script created.
        if ((Split-Path -Leaf $root) -like 'forge-screenshots-*' -and (Test-Path $root)) { Remove-Item -Recurse -Force $root }
        foreach ($d in $ws, $wt) { if (Test-Path $d) { Remove-Item -Recurse -Force $d } }
        if ($createdWorkRoot -and (Test-Path $WorkRoot) -and -not (Get-ChildItem -Force $WorkRoot)) { Remove-Item -Force $WorkRoot }
    }
}
