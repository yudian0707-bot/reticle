<#
    S6 验收脚本 —— PLAN.md 的「最终验收判据」。

    用法（.22 上，经 schtasks /IT 的交互会话启动；本机用 scripts/accept-22.sh s6 触发）：
        powershell -NoProfile -ExecutionPolicy Bypass -File scripts\accept-s6.ps1
        可选：-Exe <path> -Chrome <path> -LocalPort <port>

    判据：
      1. P95 动作往返 < 800 ms（本地站点，`bench` 在进程内打点）
      2. snapshot P95 < 400 ms（中等页面：本地 SPA 夹具）
      3. 冷启动到可 open < 3 s（purge → space new → open 全程墙钟）
      4. 100 次任务稳定性：预期结果命中率 ≥ 98%，无僵尸进程 / 端口泄漏
      5. 单 Space 内存 < 800 MB
      6. 结构化日志：--log-json 的日志文件每行都是合法 JSON
      7. doctor 自检：无 fail 项
      8. 文档：README.md + docs/protocol.md 已就位

    说明：`cargo clippy` 无 warning 是主机侧门禁（.22 没有 Rust 工具链），
    结果写进 reports/S6.md；本脚本只覆盖运行期判据。
#>
[CmdletBinding()]
param(
    [string]$Exe = '',
    [string]$Chrome = 'C:\Program Files\Google\Chrome\Application\chrome.exe',
    [int]$LocalPort = $(if ($env:AB_PORT_S6) { [int]$env:AB_PORT_S6 } elseif ($env:AB_LOCAL_PORT) { [int]$env:AB_LOCAL_PORT } else { 18095 })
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
if (-not (Test-Path $Chrome)) { throw "找不到内核: $Chrome" }

$tmp = Join-Path $env:TEMP 'ab-s6'
New-Item -ItemType Directory -Force $tmp | Out-Null

Write-Host ""
Write-Host "agent-browser S6 最终验收" -ForegroundColor Cyan
Write-Host "  exe   : $Exe"
Write-Host "  kernel: $Chrome"
Write-Host "  local : http://127.0.0.1:$LocalPort"
Write-Host ""

function Invoke-Ab {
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
        if ($line.StartsWith('{')) { try { $json = $line | ConvertFrom-Json } catch {} }
    }
    return [pscustomobject]@{ Code = $code; Out = $out.Trim(); Err = $err.Trim(); Json = $json }
}

function Test-Port {
    param([int]$Port)
    $c = New-Object System.Net.Sockets.TcpClient
    try {
        $iar = $c.BeginConnect('127.0.0.1', $Port, $null, $null)
        if (-not $iar.AsyncWaitHandle.WaitOne(600)) { return $false }
        $c.EndConnect($iar); return $true
    } catch { return $false } finally { $c.Close() }
}

function Get-SpaceRow {
    $list = Invoke-Ab @('--json', '--chrome', $Chrome, 'space', 'list')
    if ($list.Json) { return @($list.Json.spaces | Where-Object { $_.name -eq 's6' })[0] }
    return $null
}

function Get-TreeWorkingSetMb {
    param([int]$RootPid)
    $all = Get-CimInstance Win32_Process
    $seen = @{}
    $queue = New-Object System.Collections.Queue
    if ($RootPid -gt 0) { $queue.Enqueue($RootPid) }
    $bytes = 0L
    while ($queue.Count -gt 0) {
        $procid = [int]$queue.Dequeue()
        if ($seen.ContainsKey($procid)) { continue }
        $seen[$procid] = $true
        $proc = $all | Where-Object { $_.ProcessId -eq $procid } | Select-Object -First 1
        if ($proc) { $bytes += [int64]$proc.WorkingSetSize }
        foreach ($child in ($all | Where-Object { $_.ParentProcessId -eq $procid })) {
            $queue.Enqueue([int]$child.ProcessId)
        }
    }
    return [math]::Round($bytes / 1MB, 1)
}

# --- 准备 -------------------------------------------------------------------

Invoke-Ab @('--chrome', $Chrome, 'space', 'close', 's6', '--purge') | Out-Null

$ts = Start-Process $Exe -ArgumentList @('testserver', '--port', "$LocalPort") -PassThru -WindowStyle Hidden
for ($i = 0; $i -lt 40; $i++) { if (Test-Port $LocalPort) { break }; Start-Sleep -Milliseconds 200 }
if (-not (Test-Port $LocalPort)) { throw "本地测试站点没起来（端口 $LocalPort）" }

$localUrl = "http://127.0.0.1:$LocalPort/"
$mediumUrl = "http://127.0.0.1:$LocalPort/medium"

# --- 判据 3：冷启动 < 3 s ----------------------------------------------------

$cold = @()
for ($i = 0; $i -lt 3; $i++) {
    Invoke-Ab @('--chrome', $Chrome, 'space', 'close', 's6', '--purge') | Out-Null
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    $new = Invoke-Ab @('--chrome', $Chrome, '--headless', '--json', 'space', 'new', 's6')
    $open = Invoke-Ab @('--chrome', $Chrome, '--space', 's6', '--json', 'open', $localUrl)
    $sw.Stop()
    $cold += [pscustomobject]@{
        Ms   = [int]$sw.ElapsedMilliseconds
        Ok   = ($new.Code -eq 0) -and ($open.Code -eq 0)
        Url  = if ($open.Json) { [string]$open.Json.url } else { '' }
    }
}
$coldOk = @($cold | Where-Object { -not $_.Ok }).Count -eq 0
$coldMax = ($cold | Measure-Object Ms -Maximum).Maximum
Write-Result '判据 3: 冷启动到可 open < 3 s（purge → space new → open）' ($coldOk -and $coldMax -lt 3000) `
    ("3 次：{0} ms / {1} ms / {2} ms（max={3}，阈值 3000）" -f $cold[0].Ms, $cold[1].Ms, $cold[2].Ms, $coldMax)

# --- 判据 1 / 2：动作往返与 snapshot P95 -------------------------------------

Invoke-Ab @('--chrome', $Chrome, '--space', 's6', '--json', 'open', $localUrl) | Out-Null
$benchActions = Invoke-Ab @('--chrome', $Chrome, '--space', 's6', '--json', 'bench', '--iterations', '40', '--url', $localUrl)
$ops = if ($benchActions.Json) { $benchActions.Json.ops } else { $null }
$actionP95 = 0
$actionNames = @('click', 'type', 'press', 'scroll', 'evaluate')
$actionDetail = @()
if ($ops) {
    foreach ($name in $actionNames) {
        $p95 = [int]$ops.$name.p95_ms
        $actionDetail += ("{0}=p50 {1}/p95 {2}/max {3}" -f $name, $ops.$name.p50_ms, $ops.$name.p95_ms, $ops.$name.max_ms)
        if ($p95 -gt $actionP95) { $actionP95 = $p95 }
    }
}
Write-Result '判据 1: P95 动作往返 < 800 ms（本地站点，进程内打点）' ($benchActions.Code -eq 0 -and $actionP95 -lt 800) `
    ("40 轮；最差 P95={0} ms（阈值 800）；{1}" -f $actionP95, ($actionDetail -join ' | '))

$benchSnap = Invoke-Ab @('--chrome', $Chrome, '--space', 's6', '--json', 'bench', '--iterations', '40', '--url', $mediumUrl, '--target', 'input#q')
$snapP95 = if ($benchSnap.Json -and $benchSnap.Json.ops) { [int]$benchSnap.Json.ops.snapshot.p95_ms } else { -1 }
$snapStats = if ($benchSnap.Json -and $benchSnap.Json.ops) { $benchSnap.Json.ops.snapshot } else { $null }
$snapCount = Invoke-Ab @('--chrome', $Chrome, '--space', 's6', '--json', 'snapshot', '--format', 'json')
$nodes = if ($snapCount.Json -and $snapCount.Json.stats) { [int]$snapCount.Json.stats.refs } else { -1 }
Write-Result '判据 2: snapshot P95 < 400 ms（中等页面：本地 /medium，约 200 个可交互节点）' ($benchSnap.Code -eq 0 -and $snapP95 -ge 0 -and $snapP95 -lt 400) `
    ("40 轮；p50={0} p95={1} max={2} ms（阈值 400）；该页 refs={3}" -f `
        $(if ($snapStats) { $snapStats.p50_ms } else { 'n/a' }), $snapP95, `
        $(if ($snapStats) { $snapStats.max_ms } else { 'n/a' }), $nodes)

# --- 判据 4：100 次任务稳定性（含失败注入） ----------------------------------

Invoke-Ab @('--chrome', $Chrome, '--space', 's6', '--json', 'open', $localUrl) | Out-Null
$row = Get-SpaceRow
$pidBefore = if ($row) { [int]$row.pid } else { 0 }
$portBefore = if ($row) { [int]$row.port } else { 0 }
$stateFile = Join-Path $abHome 'spaces\s6.json'
$stateCountBefore = @(Get-ChildItem (Split-Path $stateFile) -Filter 's6.json' -ErrorAction SilentlyContinue).Count
$cliBefore = @(Get-CimInstance Win32_Process -Filter "Name='agent-browser.exe'" | Where-Object { $_.CommandLine -and $_.CommandLine -like '*--space s6*' }).Count

$tasks = @()
# 75 个应当成功的任务
for ($i = 0; $i -lt 15; $i++) { $tasks += @{ Args = @('--chrome', $Chrome, '--space', 's6', 'open', $localUrl); Expect = 0; Kind = 'open' } }
for ($i = 0; $i -lt 15; $i++) { $tasks += @{ Args = @('--chrome', $Chrome, '--space', 's6', 'snapshot', '--format', 'text'); Expect = 0; Kind = 'snapshot' } }
for ($i = 0; $i -lt 15; $i++) { $tasks += @{ Args = @('--chrome', $Chrome, '--space', 's6', 'evaluate', '1+1'); Expect = 0; Kind = 'evaluate' } }
for ($i = 0; $i -lt 10; $i++) { $tasks += @{ Args = @('--chrome', $Chrome, '--space', 's6', 'click', 'input#username'); Expect = 0; Kind = 'click' } }
for ($i = 0; $i -lt 10; $i++) { $tasks += @{ Args = @('--chrome', $Chrome, '--space', 's6', 'type', 'input#username', 'soak'); Expect = 0; Kind = 'type' } }
for ($i = 0; $i -lt 5; $i++) { $tasks += @{ Args = @('--chrome', $Chrome, '--space', 's6', 'press', 'Tab'); Expect = 0; Kind = 'press' } }
for ($i = 0; $i -lt 5; $i++) { $tasks += @{ Args = @('--chrome', $Chrome, '--space', 's6', 'scroll', 'down'); Expect = 0; Kind = 'scroll' } }
# 15 个注入失败（预期退出码必须命中）
for ($i = 0; $i -lt 5; $i++) { $tasks += @{ Args = @('--chrome', $Chrome, '--space', 's6', 'click', '#definitely-not-there'); Expect = 4; Kind = 'fail-missing' } }
for ($i = 0; $i -lt 5; $i++) { $tasks += @{ Args = @('--chrome', $Chrome, '--headless', '--allow-domain', '127.0.0.1', 'open', 'https://example.com/'); Expect = 5; Kind = 'fail-allowlist' } }
# 10 个恢复任务（失败后继续可用）
for ($i = 0; $i -lt 10; $i++) { $tasks += @{ Args = @('--chrome', $Chrome, '--space', 's6', 'evaluate', 'document.title.length'); Expect = 0; Kind = 'recover' } }
for ($i = 0; $i -lt 5; $i++) { $tasks += @{ Args = @('--chrome', $Chrome, '--space', 's6', 'evaluate', 'location.href.length'); Expect = 0; Kind = 'recover' } }

$results = @()
$sw = [System.Diagnostics.Stopwatch]::StartNew()
foreach ($task in $tasks) {
    $r = Invoke-Ab $task.Args
    $results += [pscustomobject]@{ Kind = $task.Kind; Expect = $task.Expect; Got = $r.Code; Ok = ($r.Code -eq $task.Expect) }
}
$sw.Stop()
# 危险点击需要先打开 /danger 页，否则会先报 4；这里单独验证一次
Invoke-Ab @('--chrome', $Chrome, '--space', 's6', 'open', "http://127.0.0.1:$LocalPort/danger") | Out-Null
$danger = Invoke-Ab @('--chrome', $Chrome, '--space', 's6', '--json', 'click', '#danger-submit')
$results += [pscustomobject]@{ Kind = 'fail-danger'; Expect = 5; Got = $danger.Code; Ok = ($danger.Code -eq 5) }
Invoke-Ab @('--chrome', $Chrome, '--space', 's6', 'open', $localUrl) | Out-Null

$okCount = @($results | Where-Object { $_.Ok }).Count
$total = $results.Count
$rate = [math]::Round(100.0 * $okCount / $total, 1)
$badKinds = @($results | Where-Object { -not $_.Ok } | ForEach-Object { "{0}: got {1} want {2}" -f $_.Kind, $_.Got, $_.Expect }) -join '; '

Start-Sleep -Seconds 1
$rowAfter = Get-SpaceRow
$pidAfter = if ($rowAfter) { [int]$rowAfter.pid } else { 0 }
$portAfter = if ($rowAfter) { [int]$rowAfter.port } else { 0 }
$cliAfter = @(Get-CimInstance Win32_Process -Filter "Name='agent-browser.exe'" | Where-Object { $_.CommandLine -and $_.CommandLine -like '*--space s6*' }).Count
$stateCountAfter = @(Get-ChildItem (Split-Path $stateFile) -Filter 's6.json' -ErrorAction SilentlyContinue).Count
$noLeak = ($pidAfter -eq $pidBefore) -and ($portAfter -eq $portBefore) -and ($cliAfter -eq 0) -and `
    ($stateCountAfter -eq $stateCountBefore)
Write-Result '判据 4: 100 次任务稳定性 ≥ 98%，无僵尸进程 / 端口泄漏' ($rate -ge 98 -and $noLeak) `
    ("{0}/{1} 命中 = {2}%（阈值 98%，耗时 {3}s）；内核 pid {4}->{5} port {6}->{7}；残留 CLI {8}->{9}；状态文件 {10}->{11}{12}" -f `
        $okCount, $total, $rate, [int]$sw.Elapsed.TotalSeconds, $pidBefore, $pidAfter, $portBefore, $portAfter, `
        $cliBefore, $cliAfter, $stateCountBefore, $stateCountAfter, $(if ($badKinds) { "；未命中: $badKinds" } else { '' }))

# --- 判据 5：单 Space 内存 < 800 MB ------------------------------------------

Invoke-Ab @('--chrome', $Chrome, '--space', 's6', 'open', $localUrl) | Out-Null
Start-Sleep -Seconds 3
$memMb = Get-TreeWorkingSetMb -RootPid $pidAfter
Write-Result '判据 5: 单 Space 内存 < 800 MB' ($memMb -gt 0 -and $memMb -lt 800) `
    ("整棵进程树 WorkingSet = {0} MB（pid={1}，阈值 800）" -f $memMb, $pidAfter)

# --- 判据 6：结构化日志（JSON Lines） ----------------------------------------

$logsDir = Join-Path $abHome 'logs'
$logOk = $false
$logDetail = '未找到日志文件'
$latest = Get-ChildItem $logsDir -Filter 'agent-browser.log*' -ErrorAction SilentlyContinue |
    Sort-Object LastWriteTime -Descending | Select-Object -First 1
$linesBefore = 0
if ($latest) { $linesBefore = @(Get-Content $latest.FullName -ErrorAction SilentlyContinue).Count }
$jsonRun = Invoke-Ab @('--chrome', $Chrome, '--space', 's6', '--log-json', '--json', 'evaluate', '1+2')
if ($jsonRun.Code -eq 0) {
    $latest = Get-ChildItem $logsDir -Filter 'agent-browser.log*' -ErrorAction SilentlyContinue |
        Sort-Object LastWriteTime -Descending | Select-Object -First 1
    if ($latest) {
        # 只取本次运行新增的行：同一文件里可能还有之前非 JSON 模式的旧日志。
        $all = @(Get-Content $latest.FullName -ErrorAction SilentlyContinue)
        $tail = if ($all.Count -gt $linesBefore) { $all[$linesBefore..($all.Count - 1)] } else { @() }
        $parsed = 0
        $bad = 0
        foreach ($line in $tail) {
            if (-not $line.Trim()) { continue }
            try { $null = $line | ConvertFrom-Json; $parsed++ } catch { $bad++ }
        }
        $logOk = ($parsed -ge 5) -and ($bad -eq 0)
        $logDetail = ("{0}：最近 {1} 行中合法 JSON {2} 行，非法 {3} 行" -f $latest.Name, $tail.Count, $parsed, $bad)
    }
}
Write-Result '判据 6: --log-json 写出结构化日志（每行合法 JSON）' $logOk $logDetail

# --- 判据 7：doctor 自检无 fail ---------------------------------------------

$doctor = Invoke-Ab @('--chrome', $Chrome, '--json', 'doctor')
$failItems = @()
if ($doctor.Json -and $doctor.Json.checks) {
    $failItems = @($doctor.Json.checks | Where-Object { $_.status -eq 'fail' })
}
$checks = if ($doctor.Json -and $doctor.Json.checks) { $doctor.Json.checks.Count } else { 0 }
Write-Result '判据 7: doctor 自检无 fail 项' ($doctor.Code -ne 3 -and $failItems.Count -eq 0) `
    ("checks={0} fail={1}{2}" -f $checks, $failItems.Count, $(if ($failItems.Count) { '：' + (($failItems | ForEach-Object { $_.name }) -join ', ') } else { '' }))

# --- 判据 8：文档 ------------------------------------------------------------

$readme = Join-Path $repoRoot 'README.md'
$protocol = Join-Path $repoRoot 'docs\protocol.md'
$docsOk = (Test-Path $readme) -and ((Get-Item $readme).Length -gt 2000) -and `
    (Test-Path $protocol) -and ((Get-Item $protocol).Length -gt 3000) -and `
    (Select-String -LiteralPath $protocol -Pattern 'cdp_raw' -Quiet) -and `
    (Select-String -LiteralPath $protocol -Pattern 'exit_code' -Quiet)
Write-Result '判据 8: README + docs/protocol.md 就位且包含工具契约' $docsOk `
    ("README={0}B protocol={1}B" -f `
        $(if (Test-Path $readme) { (Get-Item $readme).Length } else { 0 }), `
        $(if (Test-Path $protocol) { (Get-Item $protocol).Length } else { 0 }))

# --- 收尾 -------------------------------------------------------------------

Invoke-Ab @('--chrome', $Chrome, 'space', 'close', 's6') | Out-Null
if ($ts -and -not $ts.HasExited) { Stop-Process -Id $ts.Id -Force -ErrorAction SilentlyContinue }

Write-Host ""
if ($script:Failures -eq 0) {
    Write-Host "验收结果：S6 最终验收判据全部通过" -ForegroundColor Green
    exit 0
} else {
    Write-Host ("验收结果：{0} 条失败" -f $script:Failures) -ForegroundColor Red
    exit 1
}
