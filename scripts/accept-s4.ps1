<#
    S4 验收脚本 —— 逐条断言 PLAN.md 的 S4 四条判据。

    用法（.22 上，经 schtasks /IT 的交互会话启动；本机用 scripts/accept-22.sh s4 触发）：
        powershell -NoProfile -ExecutionPolicy Bypass -File scripts\accept-s4.ps1
        可选：-Exe <path> -Edge <path> -LocalPort <port>

    判据：
      1. `mcp --list` 输出 12 个工具，schema 全部通过 jsonschema（`mcp --validate`）
      2. 用 MCP 客户端真跑 HN 首页前 10 条标题，并与独立抓取的 HTML 逐条核对
      3. allowlist 外域名被拒（CLI 退出码 5 + 明确错误；MCP 返回 isError）
      4. skill 装好后按 SKILL.md 的步骤执行任务 3 次，3/3 一次成功
#>
[CmdletBinding()]
param(
    [string]$Exe = '',
    [string]$Edge = 'C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe',
    [int]$LocalPort = $(if ($env:AB_PORT_S4) { [int]$env:AB_PORT_S4 } elseif ($env:AB_LOCAL_PORT) { [int]$env:AB_LOCAL_PORT } else { 18097 })
)

# 数据根：与 CLI/内核用同一套规则（AGENT_BROWSER_HOME 覆盖），否则会去读另一个部署的
# Space 状态文件，验收结论就是错的。
$abHome = if ($env:AGENT_BROWSER_HOME) { $env:AGENT_BROWSER_HOME } else { Join-Path $env:LOCALAPPDATA 'agent-browser' }

$ErrorActionPreference = 'Continue'
$script:Failures = 0

function Write-Result {
    param([string]$Name, [bool]$Ok, [string]$Detail)
    if ($Ok) {
        Write-Host "[PASS] $Name" -ForegroundColor Green
    } else {
        $script:Failures++
        Write-Host "[FAIL] $Name" -ForegroundColor Red
    }
    if ($Detail) { Write-Host "       $Detail" -ForegroundColor DarkGray }
}

$repoRoot = Split-Path -Parent $PSScriptRoot
if (-not $Exe) { $Exe = Join-Path $repoRoot 'target\release\agent-browser.exe' }
if (-not (Test-Path $Exe)) { throw "找不到 agent-browser.exe: $Exe" }
if (-not (Test-Path $Edge)) { throw "找不到 Edge: $Edge" }

$client = Join-Path $repoRoot 'scripts\mcp_client.py'
if (-not (Test-Path $client)) { throw "找不到 MCP 客户端: $client" }
$skill = Join-Path $repoRoot 'skills\agent-browser\SKILL.md'

$py = 'C:\Users\worker\AppData\Local\Programs\Python\Python312\python.exe'
if (-not (Test-Path $py)) {
    $cmd = Get-Command python -ErrorAction SilentlyContinue
    if ($cmd) { $py = $cmd.Source } else { throw "找不到 python（用来跑 MCP 客户端）" }
}

Write-Host ""
Write-Host "agent-browser S4 验收" -ForegroundColor Cyan
Write-Host "  exe   : $Exe"
Write-Host "  kernel: $Edge"
Write-Host "  python: $py"
Write-Host "  local : http://127.0.0.1:$LocalPort"
Write-Host ""

function Invoke-Exe {
    param([string[]]$AbArgs)
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $Exe
    $psi.Arguments = (@($AbArgs | ForEach-Object {
        if ($_ -match '[\s"]') { '"' + ($_ -replace '"', '\"') + '"' } else { $_ }
    }) -join ' ')
    $psi.UseShellExecute = $false
    $psi.CreateNoWindow = $true
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.StandardOutputEncoding = [System.Text.Encoding]::UTF8
    $psi.StandardErrorEncoding = [System.Text.Encoding]::UTF8
    $proc = [System.Diagnostics.Process]::Start($psi)
    $out = $proc.StandardOutput.ReadToEnd()
    $err = $proc.StandardError.ReadToEnd()
    $proc.WaitForExit()
    $code = $proc.ExitCode
    $proc.Dispose()
    $json = $null
    foreach ($line in ($out -split "`n")) {
        $line = $line.Trim()
        if ($line.StartsWith('{')) {
            try { $json = $line | ConvertFrom-Json } catch { }
        }
    }
    return [pscustomobject]@{ Code = $code; Out = $out.Trim(); Err = $err.Trim(); Json = $json }
}

function Invoke-Client {
    param([string[]]$ClientArgs)
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $py
    $psi.Arguments = (@(@('-X', 'utf8', $client) + $ClientArgs | ForEach-Object {
        if ($_ -match '[\s"]') { '"' + ($_ -replace '"', '\"') + '"' } else { $_ }
    }) -join ' ')
    $psi.UseShellExecute = $false
    $psi.CreateNoWindow = $true
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.StandardOutputEncoding = [System.Text.Encoding]::UTF8
    $psi.StandardErrorEncoding = [System.Text.Encoding]::UTF8
    $proc = [System.Diagnostics.Process]::Start($psi)
    $out = $proc.StandardOutput.ReadToEnd()
    $err = $proc.StandardError.ReadToEnd()
    $proc.WaitForExit()
    $code = $proc.ExitCode
    $proc.Dispose()
    $json = $null
    foreach ($line in ($out -split "`n")) {
        $line = $line.Trim()
        if ($line.StartsWith('{')) {
            try { $json = $line | ConvertFrom-Json } catch { }
        }
    }
    return [pscustomobject]@{ Code = $code; Out = $out.Trim(); Err = $err.Trim(); Json = $json }
}

function Test-Port {
    param([int]$Port)
    $c = New-Object System.Net.Sockets.TcpClient
    try {
        $iar = $c.BeginConnect('127.0.0.1', $Port, $null, $null)
        if (-not $iar.AsyncWaitHandle.WaitOne(800)) { return $false }
        $c.EndConnect($iar)
        return $true
    } catch { return $false } finally { $c.Close() }
}

$spaces = @('s4hn', 's4skill', 's4tools', 's4allowlist', 's4parity')
foreach ($n in $spaces) { Invoke-Exe @('--chrome', $Edge, 'space', 'close', $n, '--purge') | Out-Null }

# 本地确定性站点（判据 3 的「允许域名」与工具冒烟用）。
# 共享机器上别的会话可能执行 `taskkill /IM agent-browser.exe` 把测试站点一起杀掉，
# 所以每次用之前都检查一次、必要时重启。
$script:ts = $null
function Start-TestServer {
    if (Test-Port $LocalPort) { return }
    $script:ts = Start-Process $Exe -ArgumentList @('testserver', '--port', "$LocalPort") -PassThru -WindowStyle Hidden
    for ($i = 0; $i -lt 40; $i++) { if (Test-Port $LocalPort) { break }; Start-Sleep -Milliseconds 200 }
    if (-not (Test-Port $LocalPort)) { throw "本地测试站点没起来（端口 $LocalPort）" }
}
Start-TestServer

# --- 判据 1：12 个工具 + jsonschema -----------------------------------------

$list = Invoke-Exe @('--json', 'mcp', '--list')
$expected = @('open', 'snapshot', 'click', 'type', 'press', 'scroll', 'wait_for', 'screenshot', 'evaluate', 'tabs', 'spaces', 'cdp_raw')
$names = @()
if ($list.Json -and $list.Json.tools) { $names = @($list.Json.tools | ForEach-Object { [string]$_.name }) }
$missing = @($expected | Where-Object { $names -notcontains $_ })
$extra = @($names | Where-Object { $expected -notcontains $_ })
$countOk = ($names.Count -eq 12) -and ($missing.Count -eq 0) -and ($extra.Count -eq 0)

$validate = Invoke-Exe @('mcp', '--validate')
$validateOk = ($validate.Code -eq 0) -and $validate.Out.Contains('12/12')
Write-Result '判据 1: mcp --list 输出 12 个工具，schema 全部通过 jsonschema' ($countOk -and $validateOk) `
    ("工具={0} 缺失={1} 多余={2} validate={3}（{4}）" -f $names.Count, ($missing -join ',') , ($extra -join ','), $validate.Code, `
        (($validate.Out -split "`n") | Where-Object { $_ -match '12/12|结果' } | Select-Object -First 1))

# --- 判据 2：MCP 客户端抓 HN 前 10 条标题并核对 ------------------------------

$hn = Invoke-Client @('--exe', $Exe, '--chrome', $Edge, '--space', 's4hn', '--task', 'hn')
$hnOk = $hn.Code -eq 0 -and $hn.Json -and $hn.Json.ok -and $hn.Json.titles.Count -eq 10 -and $hn.Json.titles_match_manual
Write-Result '判据 2: MCP 客户端抓 HN 首页前 10 条标题，与独立抓取的 HTML 逐条一致' $hnOk `
    ("titles={0} 条 与 manual 一致={1} 在 snapshot 中按序出现={2}" -f `
        $(if ($hn.Json) { $hn.Json.titles.Count } else { 0 }), `
        $(if ($hn.Json) { $hn.Json.titles_match_manual } else { 'n/a' }), `
        $(if ($hn.Json) { $hn.Json.titles_in_snapshot_in_order } else { 'n/a' }))
if ($hn.Json -and $hn.Json.titles) {
    Write-Host "       标题（按序）:" -ForegroundColor DarkGray
    $i = 0
    foreach ($t in $hn.Json.titles) { $i++; Write-Host ("         {0,2}. {1}" -f $i, $t) -ForegroundColor DarkGray }
}

# --- 判据 3：allowlist 外域名被拒 -------------------------------------------

$cliBlocked = Invoke-Exe @('--chrome', $Edge, '--headless', '--allow-domain', '127.0.0.1', '--json', 'open', 'https://example.com/')
$cliOk = ($cliBlocked.Code -eq 5) -and (($cliBlocked.Json.kind -eq 'blocked') -or (($cliBlocked.Err + $cliBlocked.Out) -match 'allowlist'))
Start-TestServer
# --local-url 必须跟着 $LocalPort 走（dev 树用 18197）；不传时客户端默认 18097，
# 在多实例环境下会连到另一个部署的测试站点上，判据 3 会假失败。
$mcpBlocked = Invoke-Client @('--exe', $Exe, '--chrome', $Edge, '--space', 's4allowlist', '--local-url', "http://127.0.0.1:$LocalPort", '--task', 'allowlist')
$mcpOk = $mcpBlocked.Code -eq 0 -and $mcpBlocked.Json -and $mcpBlocked.Json.ok
$message = if ($cliBlocked.Json) { [string]$cliBlocked.Json.error } else { $cliBlocked.Err }
Write-Result '判据 3: allowlist 外域名被拒（CLI 退出码 5、MCP isError）' ($cliOk -and $mcpOk) `
    ("CLI code={0} kind={1} msg='{2}'; MCP blocked={3} code={4}" -f `
        $cliBlocked.Code, $(if ($cliBlocked.Json) { $cliBlocked.Json.kind } else { 'n/a' }), $message, `
        $(if ($mcpBlocked.Json) { $mcpBlocked.Json.blocked_is_error } else { 'n/a' }), `
        $(if ($mcpBlocked.Json) { $mcpBlocked.Json.blocked_exit_code } else { 'n/a' }))

# --- 判据 4：skill + 按 SKILL.md 步骤执行 3/3 --------------------------------

$skillOk = (Test-Path $skill) -and ((Get-Item $skill).Length -gt 1000) -and `
    (Select-String -LiteralPath $skill -Pattern 'cdp_raw' -Quiet) -and `
    (Select-String -LiteralPath $skill -Pattern 'approve' -Quiet)
$runs = @()
$baseline = $null
for ($i = 1; $i -le 3; $i++) {
    $r = Invoke-Client @('--exe', $Exe, '--chrome', $Edge, '--space', 's4skill', '--task', 'hn')
    # 判据 4 判的是「按 SKILL.md 的流程能完成任务」；与独立抓取的人工核对属于判据 2，
    # 这里用 flow_ok（MCP 流程本身），避免 HN 的网络抖动把 3/3 判死。
    $flow = if ($r.Json -and $null -ne $r.Json.flow_ok) { [bool]$r.Json.flow_ok } else { [bool]$r.Json.ok }
    $ok = $r.Code -eq 0 -and $r.Json -and $flow -and $r.Json.titles.Count -eq 10
    if ($i -eq 1 -and $r.Json) { $baseline = ($r.Json.titles -join '|') }
    $same = $baseline -and $r.Json -and (($r.Json.titles -join '|') -eq $baseline)
    $runs += [pscustomobject]@{ Round = $i; Ok = $ok; Same = $same; Titles = $(if ($r.Json) { $r.Json.titles.Count } else { 0 }) }
    Write-Host ("       第 {0} 次: ok={1} titles={2}" -f $i, $ok, $runs[-1].Titles) -ForegroundColor DarkGray
    if (-not $ok) { Write-Host ("       失败详情: " + $r.Out.Substring(0, [Math]::Min(600, $r.Out.Length))) -ForegroundColor DarkGray }
}
$passRuns = @($runs | Where-Object { $_.Ok }).Count
Write-Result '判据 4: skill 已安装，按 SKILL.md 步骤执行 3 次全部一次成功（3/3）' ($skillOk -and $passRuns -eq 3) `
    ("skill={0}（{1} 字节）; 成功 {2}/3" -f $skill, $(if (Test-Path $skill) { (Get-Item $skill).Length } else { 0 }), $passRuns)

# --- 附加：工具全覆盖 + CLI/MCP 返回一致 -------------------------------------

$tools = $null
for ($try = 1; $try -le 2; $try++) {
    Start-TestServer
    $tools = Invoke-Client @('--exe', $Exe, '--chrome', $Edge, '--space', 's4tools', '--local-url', "http://127.0.0.1:$LocalPort", '--task', 'tools')
    if ($tools.Code -eq 0 -and $tools.Json -and $tools.Json.ok) { break }
    Start-Sleep -Seconds 1
}
Write-Result '附加 1: 12 个工具在本地站点上逐个可用（含危险动作 --approve 闸门）' ($tools.Code -eq 0 -and $tools.Json.ok) `
    ("typed={0} click={1} wait={2} scroll={3} shot={4}B press={5} danger_blocked={6} approved={7}" -f `
        $tools.Json.typed, $tools.Json.clicked, $tools.Json.waited, $tools.Json.scrolled, `
        $tools.Json.screenshot_bytes, $tools.Json.pressed, $tools.Json.danger_blocked, $tools.Json.danger_approved)

$parity = $null
for ($try = 1; $try -le 2; $try++) {
    Start-TestServer
    $parity = Invoke-Client @('--exe', $Exe, '--chrome', $Edge, '--space', 's4parity', '--local-url', "http://127.0.0.1:$LocalPort", '--task', 'parity')
    if ($parity.Code -eq 0 -and $parity.Json -and $parity.Json.ok) { break }
    Start-Sleep -Seconds 1
}
Write-Result '附加 2: CLI 与 MCP 的参数/返回一致（同一页面同一表达式逐字段相等）' ($parity.Code -eq 0 -and $parity.Json.ok) `
    ("MCP={0} CLI={1} tabs {2}/{3}" -f ($parity.Json.mcp_value | ConvertTo-Json -Compress), ($parity.Json.cli_value | ConvertTo-Json -Compress), $parity.Json.mcp_tabs, $parity.Json.cli_tabs)

# --- 收尾 -------------------------------------------------------------------

foreach ($n in $spaces) { Invoke-Exe @('--chrome', $Edge, 'space', 'close', $n, '--purge') | Out-Null }
if ($script:ts -and -not $script:ts.HasExited) { Stop-Process -Id $script:ts.Id -Force -ErrorAction SilentlyContinue }

Write-Host ""
if ($script:Failures -eq 0) {
    Write-Host "验收结果：S4 四条判据全部通过" -ForegroundColor Green
    exit 0
} else {
    Write-Host ("验收结果：{0} 条失败" -f $script:Failures) -ForegroundColor Red
    exit 1
}
