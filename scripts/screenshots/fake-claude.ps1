# A stand-in for the Claude Code CLI, used only by scripts/screenshots.ps1 to fill a throwaway
# demo instance with realistic-looking agent runs. It makes no API calls and spends no tokens.
#
# It speaks the part of `claude -p --output-format stream-json` that Forge reads: a `system/init`
# line, assistant messages with text and tool calls, tool results (with short pauses, so the run
# view shows tool-call durations) and a final `result` with `structured_output`. When Forge gives it
# an MCP config it calls the `end_turn` tool there, as a real worker does. The coder makes a small
# commit in its workspace so worktrees have something to merge.
#
# What it answers depends on the prompt: a design review approves at once, a code review asks for
# one fix on its first activation (`review#1`) and approves after that.

$ErrorActionPreference = 'Stop'
$utf8 = New-Object System.Text.UTF8Encoding($false)
[Console]::OutputEncoding = $utf8

if ($args -contains '--version') { [Console]::Out.WriteLine('2.1.0 (Claude Code)'); exit 0 }

# $args is not visible inside a function: copy it.
$argv = @($args)
function Get-Opt([string]$name) {
    for ($i = 0; $i -lt $argv.Count - 1; $i++) { if ($argv[$i] -eq $name) { return [string]$argv[$i + 1] } }
    return $null
}

$session = Get-Opt '--session-id'
if (-not $session) { $session = Get-Opt '--resume' }
if (-not $session -or ((Get-Opt '--resume') -and ($argv -contains '--fork-session'))) { $session = [guid]::NewGuid().ToString() }
$model = Get-Opt '--model'
if (-not $model) { $model = 'claude-sonnet-5-5' }
$mcpConfig = Get-Opt '--mcp-config'
$exec = [string]$env:FORGE_EXECUTION_ID

# The first stdin line is the prompt (a stream-json user message).
$prompt = ''
try {
    $line = [Console]::In.ReadLine()
    if ($line) {
        $msg = $line | ConvertFrom-Json
        $c = $msg.message.content
        if ($c -is [string]) { $prompt = $c } else { $prompt = (@($c) | Where-Object { $_.type -eq 'text' } | ForEach-Object { $_.text }) -join "`n" }
    }
} catch { }

function Out-Event($obj) {
    [Console]::Out.WriteLine(($obj | ConvertTo-Json -Compress -Depth 20))
    [Console]::Out.Flush()
}
$script:toolN = 0
function Invoke-FakeTool([string]$name, $toolInput, [string]$result, [int]$ms) {
    $script:toolN++
    $id = "toolu_demo_$($script:toolN)"
    Out-Event @{ type = 'assistant'; session_id = $session; message = @{ role = 'assistant'; content = @(@{ type = 'tool_use'; id = $id; name = $name; input = $toolInput }) } }
    Start-Sleep -Milliseconds $ms
    Out-Event @{ type = 'user'; session_id = $session; message = @{ role = 'user'; content = @(@{ type = 'tool_result'; tool_use_id = $id; content = $result; is_error = $false }) } }
}
function Out-Text([string]$text) {
    Out-Event @{ type = 'assistant'; session_id = $session; message = @{ role = 'assistant'; content = @(@{ type = 'text'; text = $text }) } }
}

$cwd = (Get-Location).Path
Out-Event @{ type = 'system'; subtype = 'init'; session_id = $session; model = $model; cwd = $cwd; permissionMode = 'acceptEdits'; tools = @('Read', 'Edit', 'Bash') }

$out = [ordered]@{}
$result = 'Done.'
if (-not $exec) {
    # A chat turn (Prime or the overseer, e.g. on a Forge event): acknowledge and end the turn.
    $result = 'Noted.'
    Out-Text $result
} elseif ($prompt -match "designer's latest design") {
    Invoke-FakeTool 'Read' @{ file_path = 'docs/design/feature.md' } '# Design ... (42 lines)' 2100
    Out-Text 'The design covers the states, the API and the tests. Approved.'
    $out.approved = $true; $out.comments = 'Clear and complete; approved.'
    $result = 'Approved.'
} elseif ($prompt -match 'Design this request|Revise your design') {
    Invoke-FakeTool 'Glob' @{ pattern = 'src/**/*.ts' } "src/app.ts`nsrc/api/client.ts`nsrc/pages/settings.ts" 1200
    Invoke-FakeTool 'Read' @{ file_path = 'src/app.ts' } 'export function start() { ... } (88 lines)' 1800
    Invoke-FakeTool 'Write' @{ file_path = 'docs/design/feature.md'; content = '# Design ...' } 'File written.' 1500
    $result = "## Design`n`n* **Data:** a `theme` setting (light, dark, system), stored per user.`n* **UI:** a toggle on the settings page; CSS variables for both palettes.`n* **Tests:** the setting round-trips; the toggle switches the class on <html>."
    Out-Text $result
} elseif ($prompt -match 'Review the current uncommitted changes') {
    Invoke-FakeTool 'Bash' @{ command = 'git diff HEAD~1 --stat'; description = 'Show the change' } " src/app.ts | 12 ++++++++----`n 1 file changed" 2700
    Invoke-FakeTool 'Read' @{ file_path = 'src/app.ts' } 'export function start() { ... } (96 lines)' 1800
    if ($exec -match '#1$') {
        $out.approved = $false; $out.comments = 'Handle the empty input case and add a test for it.'
        $result = 'Not yet: handle the empty input case and add a test for it.'
    } else {
        $out.approved = $true; $out.comments = 'Correct, complete and focused. Approved.'
        $result = 'Approved: correct, complete and focused.'
    }
    Out-Text $result
} elseif ($prompt -match 'decide the single bash command') {
    Invoke-FakeTool 'Glob' @{ pattern = '*' } "README.md`ntest.sh`nsrc" 900
    $out.command = 'bash test.sh'; $result = 'bash test.sh'
} else {
    Invoke-FakeTool 'Grep' @{ pattern = 'export function'; path = 'src' } "src/app.ts:3:export function start()" 1500
    Invoke-FakeTool 'Read' @{ file_path = 'src/app.ts' } 'export function start() { ... } (88 lines)' 2100
    Invoke-FakeTool 'Edit' @{ file_path = 'src/app.ts'; old_string = '...'; new_string = '...' } 'The file was updated.' 1200
    # A small commit, so a worktree has something to merge.
    if (Test-Path (Join-Path $cwd '.git')) {
        # git writes warnings (line endings) to stderr; in Windows PowerShell that is an error under 'Stop'.
        $ErrorActionPreference = 'Continue'
        $branch = (& git rev-parse --abbrev-ref HEAD 2>$null) -replace '[^A-Za-z0-9_-]', '-'
        $f = Join-Path $cwd "changes/$branch.txt"
        New-Item -ItemType Directory -Force (Split-Path $f) | Out-Null
        Add-Content -Path $f -Value "change from $exec" -Encoding utf8
        & git -c core.autocrlf=false add -A 2>&1 | Out-Null
        & git -c user.name=demo -c user.email=demo@example.com commit -q -m "demo: $exec" 2>&1 | Out-Null
        $ErrorActionPreference = 'Stop'
        Invoke-FakeTool 'Bash' @{ command = 'git commit -am "..."'; description = 'Commit the change' } '[branch] 1 file changed' 2400
    }
    $result = 'Implemented the change in src/app.ts and committed it.'
    Out-Text $result
}
# Every output name the built-in pipelines' agent nodes declare, so any node gets its values.
foreach ($k in 'approved', 'primary', 'done') { if (-not $out.Contains($k)) { $out[$k] = $true } }
foreach ($k in 'comments', 'command', 'summary') { if (-not $out.Contains($k)) { $out[$k] = $result } }

if ($mcpConfig -and (Test-Path $mcpConfig)) {
    $cfg = Get-Content -Raw $mcpConfig | ConvertFrom-Json
    # Pipeline agents get `forge-human`; Prime and the overseer their own server: all have end_turn.
    $first = @($cfg.mcpServers.PSObject.Properties)[0]
    $srvName = $(if ($cfg.mcpServers.'forge-human') { 'forge-human' } elseif ($first) { $first.Name } else { '' })
    $srv = $(if ($srvName) { $cfg.mcpServers.$srvName } else { $null })
    if ($srv) {
        $script:toolN++
        $id = "toolu_demo_$($script:toolN)"
        $targs = @{ status = 'done'; summary = $result }
        Out-Event @{ type = 'assistant'; session_id = $session; message = @{ role = 'assistant'; content = @(@{ type = 'tool_use'; id = $id; name = "mcp__${srvName}__end_turn"; input = $targs }) } }
        $body = @{ jsonrpc = '2.0'; id = 1; method = 'tools/call'; params = @{ name = 'end_turn'; arguments = $targs } } | ConvertTo-Json -Compress -Depth 10
        $text = 'ok'
        try {
            $r = Invoke-RestMethod -Uri $srv.url -Method Post -Headers @{ Authorization = $srv.headers.Authorization } -ContentType 'application/json' -Body $body -UseBasicParsing
            $text = ($r.result.content | ForEach-Object { $_.text }) -join ''
        } catch { $text = "end_turn failed: $_" }
        Out-Event @{ type = 'user'; session_id = $session; message = @{ role = 'user'; content = @(@{ type = 'tool_result'; tool_use_id = $id; content = $text; is_error = $false }) } }
    }
}

# `total_cost_usd` is the session's running total: keep it per session (FORGE_DEMO_STATE is set by
# the screenshot script to a folder in its own data dir).
# Multiples of 1/32 are exact in binary, so the per-turn differences Forge computes stay clean.
$cost = (Get-Random -Minimum 2 -Maximum 10) / 32.0
if ($env:FORGE_DEMO_STATE) {
    $f = Join-Path $env:FORGE_DEMO_STATE "$session.cost"
    $inv = [cultureinfo]::InvariantCulture
    if (Test-Path $f) { $cost += [double]::Parse((Get-Content -Raw $f).Trim(), $inv) }
    New-Item -ItemType Directory -Force $env:FORGE_DEMO_STATE | Out-Null
    Set-Content -Path $f -Value $cost.ToString($inv)
}
Out-Event @{ type = 'result'; subtype = 'success'; is_error = $false; session_id = $session; num_turns = ($script:toolN + 1); total_cost_usd = $cost; result = $result; structured_output = $out; usage = @{ input_tokens = 1200; output_tokens = 350; cache_read_input_tokens = 18000; cache_creation_input_tokens = 0 } }
# Forge closes stdin after the result; wait for that, then exit.
try { while ($null -ne [Console]::In.ReadLine()) { } } catch { }
