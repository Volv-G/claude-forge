<#
.SYNOPSIS
  Regenerates the README screenshots in docs/images/ from a throwaway demo instance of Forge.

.DESCRIPTION
  1. Creates a new folder under $HOME (forge-screenshots-<time>) for the data dir, temp files and
     the browser profiles, and maps it to a free drive letter with `subst` so the paths shown in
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
  4. Captures the screens through the demo Forge's screenshot route (POST /api/projects/{id}/screenshots,
     docs/screenshots.md): headless Microsoft Edge or Chrome, element crops by CSS selector.
  5. Stops exactly the processes it started (by PID), removes the drive mapping and deletes the
     folders it created (unless -Keep).

  Never point it at a Forge you rely on: it starts its own instance and refuses a port in use.
  Check every image before you commit it (no private names, paths, hosts or secrets).

.EXAMPLE
  cargo build -p forge-app; cd ui; npm run build; cd ..
  powershell -ExecutionPolicy Bypass -File scripts\screenshots.ps1
#>
param(
    # Port of the throwaway instance; must be free.
    [int]$Port = 7391,
    # The forge binary (default: target\debug or target\release under CARGO_TARGET_DIR or .\target).
    [string]$Forge,
    # Where the PNGs go.
    [string]$OutDir,
    # Microsoft Edge or Chrome for the demo Forge's screenshots (forge serve --browser); default: found on the machine.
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
        if ($Browser) { $argList += @('--browser', $Browser) }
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
# Captures: the demo Forge's screenshot route (docs/screenshots.md) renders each screen in headless
# Edge or Chrome; this script only names the route, the viewport and the crop.
# ---------------------------------------------------------------------------------------------
# A screenshot of `route` (a `#/...` path of the demo Forge) into <OutDir>\<name>.png. `$opts` are the
# screenshot options (width, height, scale, wait_for, settle_ms, actions, hide, crop, max_height).
function Save-Shot([string]$name, [string]$route, [hashtable]$opts = @{}, [int]$tries = 2) {
    if ($Only -and ($Only -notcontains $name)) { return }
    $body = @{ route = $route; width = 1600; height = 1000; settle_ms = 1500; title = $name }
    foreach ($k in $opts.Keys) { $body[$k] = $opts[$k] }
    $json = $body | ConvertTo-Json -Depth 10 -Compress
    $file = Join-Path $OutDir "$name.png"
    for ($i = 1; ; $i++) {
        try {
            $r = Invoke-WebRequest "$script:base/api/projects/$script:shotProject/screenshots" -Method Post -UseBasicParsing -TimeoutSec 120 `
                -Headers @{ Accept = 'image/png' } -ContentType 'application/json' -Body ([System.Text.Encoding]::UTF8.GetBytes($json))
            break
        } catch {
            $detail = $_.ErrorDetails.Message
            if ($i -ge $tries) { throw "screenshot $name failed: $($_.Exception.Message) $detail" }
            Write-Warning "screenshot $name failed ($detail), trying again"
            Start-Sleep -Seconds 2
        }
    }
    [System.IO.File]::WriteAllBytes($file, $r.Content)
    $kb = [math]::Round((Get-Item $file).Length / 1KB)
    $meta = $r.Headers['X-Forge-Shot'] | ConvertFrom-Json
    $blocked = if ($meta.blocked) { " (blocked: $($meta.blocked -join ', '))" } else { '' }
    Write-Host ("  {0,-22} {1,5} KB{2}" -f "$name.png", $kb, $blocked)
    if ($kb -ge 400) { Write-Warning "$name.png is $kb KB (keep it under 400 KB)" }
}
# A run graph readable at README width (about 880 px): the side pane hidden (the graph refits to the
# wider canvas, at most at zoom 1), device scale 2, cropped to the given nodes (pipeline node ids)
# and the wires between them. Keep crops to a few nodes: a whole pipeline is too wide to read.
function Save-GraphShot([string]$name, [string]$route, [string[]]$nodes, [int]$width = 3000) {
    $sel = ($nodes | ForEach-Object { ".react-flow__node[data-id=`"$_`"]" }) -join ', '
    Save-Shot $name $route @{ width = $width; height = 1100; scale = 2; wait_for = '.react-flow__node'; settle_ms = 2500
        hide = @('.side-pane', '.panel-resizer'); crop = @{ selector = $sel; padding = 40 } }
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
    $script:shotProject = $pid_
    Write-Host "capturing into $OutDir"

    # The project page: the open question first (then minimized, which the UI remembers), the
    # page itself, then the panel's sections from a tall viewport (the panel scrolls on its own).
    $proj = "#/projects/$pid_"
    # Every capture is a fresh browser: the question dialog (minimized state lives in localStorage) is
    # minimized again where it shows.
    $min = @{ click = '.q-dialog button[title^="Minimize"]'; optional = $true }
    Save-Shot 'question' $proj @{ wait_for = '.q-dialog'; settle_ms = 2500; crop = '.q-dialog' }
    Save-Shot 'overview' $proj @{ wait_for = '.q-dialog'; settle_ms = 2500; actions = @($min) }
    $tall = @{ height = 3400; wait_for = '.q-dialog'; settle_ms = 2500; actions = @($min) }
    Save-Shot 'roles' $proj ($tall + @{ crop = @{ selector = '.pdetail-section'; text = 'Roles' } })
    Save-Shot 'pins' $proj ($tall + @{ crop = '.pins-section' })
    Save-Shot 'triggers' $proj ($tall + @{ crop = @{ selector = '.pdetail-section'; text = 'Triggers' } })
    Save-Shot 'models' $proj ($tall + @{ crop = @{ selector = '.pdetail-section'; text = 'Models' } })
    # Prime's chat with the screenshot entry the seeding wrote (README: screenshots and app previews).
    Save-Shot 'screenshot-entry' $proj @{ height = 1100; wait_for = '.q-dialog'; settle_ms = 2500; actions = @($min, @{ scroll_into_view = '.chat-shot' })
        crop = @{ selector = '.chat-shot'; padding = 12 } }

    # Runs: graphs at 1:1, cropped to the nodes that tell the story (readable at README width), the
    # details pane of a task node, an agent's transcript.
    Save-GraphShot 'run-graph' "#/runs/$($ci.id)" @('build', 'test', 'retry', 'attempt')
    Save-Shot 'node-details' "#/runs/$($ci.id)?exec=test%232" @{ height = 1100; wait_for = '.react-flow__node'; settle_ms = 2500; crop = '.side-pane'; max_height = 800 }
    Save-GraphShot 'dev-loop-run' "#/runs/$($dev.id)" @('code', 'build', 'review', 'build_red', 'tests') 3400
    # The logs request can wait behind the page's event streams; Save-Shot tries again on failure.
    Save-Shot 'agent-transcript' "#/runs/$($dev.id)?exec=code%232" @{ height = 1500; wait_for = '.side-pane'; settle_ms = 4000
        actions = @(@{ scroll_into_view = '.side-pane *'; text = 'Transcript' }); crop = '.side-pane' }
    Save-GraphShot 'feature-run' "#/runs/$($feat.id)" @('design', 'design_ok', 'need_human', 'approve')

    $backlog = "#/projects/$pid_/backlogs/release-0-2"
    Save-Shot 'backlog-list' $backlog @{ height = 860; wait_for = '.bl-tab'; settle_ms = 2000; actions = @($min) }
    Save-Shot 'backlog-graph' $backlog @{ height = 860; wait_for = '.bl-tab'; settle_ms = 2500; actions = @($min, @{ click = 'button'; text = 'Graph' }) }

    Save-Shot 'page' "#/projects/$pid_/pages/release-status" @{ height = 640; wait_for = 'iframe'; settle_ms = 4000; actions = @($min) }
    Save-Shot 'knowledge' "#/projects/$pid_/knowledge" @{ height = 480; wait_for = 'main'; settle_ms = 2500; actions = @($min) }
    Save-Shot 'improvements' "#/projects/$pid_/improvements?report=r-demo-1" @{ height = 900; wait_for = 'main'; settle_ms = 2500; actions = @($min) }
    Save-Shot 'overseer' '#/overseer' @{ height = 640; wait_for = 'main'; settle_ms = 2500; actions = @($min) }
}
# ---------------------------------------------------------------------------------------------
# Main
# ---------------------------------------------------------------------------------------------
New-Item -ItemType Directory -Force $OutDir | Out-Null

if ($CaptureOnly) {
    # Capture from an instance kept with -Keep (it must be one this script seeded).
    if (Test-PortFree $Port) { throw "nothing listens on port ${Port}: start one with -Keep first" }
    Invoke-Capture 'demo-app'
    return
}

$forgeExe = Find-Forge
if (-not (Test-Path (Join-Path $repo 'ui\dist\index.html'))) { throw 'ui\dist is missing: run npm run build in ui\' }
if (-not (Test-PortFree $Port)) { throw "port ${Port} is in use: pick another -Port" }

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

    # A screenshot Prime "took": a REST capture of the Triggers section (the open question minimized),
    # shown in its transcript below.
    $script:shotProject = $pid_
    $shotResp = Invoke-Api POST "$P/screenshots" @{ route = "#/projects/$pid_"; height = 3400; wait_for = '.q-dialog'; settle_ms = 2500
        actions = @(@{ click = '.q-dialog button[title^="Minimize"]'; optional = $true })
        crop = @{ selector = '.pdetail-section'; text = 'Triggers' }; title = 'The triggers of demo-app' }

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
        (New-Entry (& $s $t3 -7) 'agent_text' @{ text = 'These triggers run without you: nightly CI, failed runs come to me, pushed branches get a review:' }),
        (New-Entry (& $s $t3 -6) 'screenshot' @{ shot = $shotResp.shot; url = $shotResp.url }),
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
