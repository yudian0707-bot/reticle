﻿﻿﻿﻿﻿# accept-serve.ps1 - 常驻 serve 快速通道验收（dev 部署根）
#
# 判据：
#  1. 20 次 title：serve 模式 P50 < 150ms、P95 < 300ms
#  2. 20 次 snapshot --format text：P50 < 400ms
#  3. 同一页面下 serve 与 --direct 的 stdout 一致（title/url/snapshot text/snapshot json/evaluate 各 3 次）
#  4. 杀掉 serve 后 CLI 仍能工作，退出码与直连一致
#  5. Space close 后 serve 不残留 CDP 连接；空闲 TTL 到点释放
#
# 注意：snapshot --format json 的 stats 里带真实耗时（stats.ms / stats.settle.elapsed_ms），
# 任何两次运行都不会逐字节相同（direct vs direct 也一样）。所以第 3 条对 JSON 额外报一个
# 「归一化后」的比较：剔除这些计时字段再比。text/title/url/evaluate 是逐字节直接比。

$ErrorActionPreference = 'Continue'
$ProgressPreference = 'SilentlyContinue'

$HomeDir = 'C:\Users\worker\ab-dev-home'
$Exe     = 'C:\Users\worker\projects\agent-browser-dev\target\release\agent-browser.exe'
$Fixture = 'C:/Users/worker/projects/agent-browser-dev/tests/fixtures/form.html'
$PageUrl = 'file:///' + $Fixture
$Space   = 'serve-acc'
$Port    = 18201
$Port2   = 18202

$env:AGENT_BROWSER_HOME = $HomeDir
Remove-Item Env:AGENT_BROWSER_DIRECT -ErrorAction SilentlyContinue
Remove-Item Env:AB_SERVE_TTL_SECS -ErrorAction SilentlyContinue

$pass = 0
$fail = 0
function Report([string]$name, [bool]$ok, [string]$detail) {
    if ($ok) { $script:pass++; Write-Output ("[PASS] {0} | {1}" -f $name, $detail) }
    else     { $script:fail++; Write-Output ("[FAIL] {0} | {1}" -f $name, $detail) }
}

function Run-Cli {
    param([string[]]$ArgList, [switch]$Direct)
    $argv = @()
    if ($Direct) { $argv += '--direct' }
    $argv += $ArgList
    $out = & $Exe @argv 2>$null
    return @{ Out = ($out -join "`n"); Code = $LASTEXITCODE }
}

function Wait-Health([int]$Port, [int]$Tries = 40) {
    for ($i = 0; $i -lt $Tries; $i++) {
        try {
            $r = Invoke-RestMethod -Uri ("http://127.0.0.1:{0}/health" -f $Port) -TimeoutSec 2
            if ($r.ok) { return $r }
        } catch { }
        Start-Sleep -Milliseconds 250
    }
    return $null
}

function Percentile([double[]]$sorted, [double]$p) {
    if ($sorted.Count -eq 0) { return 0 }
    $idx = [math]::Ceiling($p / 100.0 * $sorted.Count) - 1
    if ($idx -lt 0) { $idx = 0 }
    if ($idx -ge $sorted.Count) { $idx = $sorted.Count - 1 }
    return $sorted[$idx]
}

function Measure-Cmd([string[]]$ArgList, [int]$N = 20, [switch]$Direct) {
    $argv = @()
    if ($Direct) { $argv += '--direct' }
    $argv += $ArgList
    $samples = New-Object System.Collections.Generic.List[double]
    for ($i = 0; $i -lt $N; $i++) {
        $sw = [Diagnostics.Stopwatch]::StartNew()
        & $Exe @argv 2>$null | Out-Null
        $sw.Stop()
        $samples.Add($sw.Elapsed.TotalMilliseconds)
    }
    $arr = $samples.ToArray()
    [Array]::Sort($arr)
    return @{
        P50 = [math]::Round((Percentile $arr 50), 1)
        P95 = [math]::Round((Percentile $arr 95), 1)
        Min = [math]::Round($arr[0], 1)
        Max = [math]::Round($arr[$arr.Count - 1], 1)
    }
}

function Normalize-Json([string]$s) {
    $s = [regex]::Replace($s, '"elapsed_ms":\d+', '"elapsed_ms":0')
    $s = [regex]::Replace($s, '"mutations":\d+', '"mutations":0')
    $s = [regex]::Replace($s, '"ms":\d+', '"ms":0')
    return $s
}

# ---------------------------------------------------------------- 准备
Write-Output "== 环境 =="
Write-Output ("exe={0} home={1} page={2}" -f $Exe, $HomeDir, $PageUrl)
if (-not (Test-Path $Exe)) { Write-Output "[FAIL] 找不到 exe"; exit 1 }

# 清掉上一轮残留（只动本脚本自己的 Space）
& $Exe --direct space close $Space --purge 2>$null | Out-Null
Get-Process agent-browser -ErrorAction SilentlyContinue | Where-Object {
    $_.Id -ne $PID
} | ForEach-Object {
    # 只杀监听本脚本端口的 serve（用命令行精确匹配，不做全局 taskkill）
    $cl = (Get-CimInstance Win32_Process -Filter ("ProcessId={0}" -f $_.Id)).CommandLine
    if ($cl -and ($cl -match ("serve --port {0}" -f $Port) -or $cl -match ("serve --port {0}" -f $Port2))) {
        Stop-Process -Id $_.Id -Force -ErrorAction SilentlyContinue
    }
}

# ---------------------------------------------------------------- 启动 serve
Write-Output "== 启动 serve =="
$serveLog = Join-Path $env:TEMP ("ab-serve-{0}.log" -f $Port)
Remove-Item $serveLog -ErrorAction SilentlyContinue
$serve = Start-Process -FilePath $Exe -ArgumentList @('serve', '--port', "$Port") -PassThru -WindowStyle Hidden -RedirectStandardError $serveLog
$health = Wait-Health $Port
if (-not $health) {
    Write-Output "[FAIL] serve 没起来"
    if (Test-Path $serveLog) { Get-Content $serveLog -Tail 20 }
    exit 1
}
Write-Output ("serve pid={0} port={1}" -f $health.pid, $Port)

# ---------------------------------------------------------------- 打开页面
$openRes = Run-Cli @('--space', $Space, '--json', 'open', $PageUrl)
if ($openRes.Code -ne 0) { Write-Output ("[FAIL] open 失败: " + $openRes.Out); exit 1 }
$null = Run-Cli @('--space', $Space, 'title')   # 预热
$null = Run-Cli @('--space', $Space, 'snapshot', '--format', 'text')

$h = Invoke-RestMethod -Uri ("http://127.0.0.1:{0}/health" -f $Port) -TimeoutSec 3
Write-Output ("预热后 cached_spaces={0}" -f $h.cached_spaces)

# ---------------------------------------------------------------- 1. title 延迟
$t = Measure-Cmd @('--space', $Space, 'title') 20
Report '1a title P50 < 150ms' ($t.P50 -lt 150) ("P50={0}ms P95={1}ms min={2} max={3} (n=20)" -f $t.P50, $t.P95, $t.Min, $t.Max)
Report '1b title P95 < 300ms' ($t.P95 -lt 300) ("P95={0}ms" -f $t.P95)

# ---------------------------------------------------------------- 2. snapshot 延迟
$s = Measure-Cmd @('--space', $Space, 'snapshot', '--format', 'text') 20
Report '2 snapshot-text P50 < 400ms' ($s.P50 -lt 400) ("P50={0}ms P95={1}ms min={2} max={3} (n=20)" -f $s.P50, $s.P95, $s.Min, $s.Max)

# 参照：直连同一批命令
$td = Measure-Cmd @('--space', $Space, 'title') 5 -Direct
$sd = Measure-Cmd @('--space', $Space, 'snapshot', '--format', 'text') 5 -Direct
Write-Output ("[NOTE] 直连参照 title P50={0}ms / snapshot-text P50={1}ms (n=5)" -f $td.P50, $sd.P50)

# ---------------------------------------------------------------- 结构化打点核对
$logFile = Get-ChildItem (Join-Path $HomeDir 'logs') -Filter 'agent-browser.log.*' -ErrorAction SilentlyContinue |
    Sort-Object LastWriteTime -Descending | Select-Object -First 1 -ExpandProperty FullName
if ($logFile -and (Test-Path $logFile)) {
    $recent = Get-Content $logFile -Tail 400 | Where-Object { $_ -match 'evt="cmd"' -and $_ -match 'cmd="(title|snapshot)"' }
    $hit = @($recent | Where-Object { $_ -match 'route=server_hit' }).Count
    $dir = @($recent | Where-Object { $_ -match 'route=direct' }).Count
    Report '0 结构化打点（server_hit / direct / 耗时）' ($hit -ge 20 -and $dir -ge 1) ("日志 {0}：最近 title/snapshot 命中 server_hit={1}，direct={2}" -f (Split-Path $logFile -Leaf), $hit, $dir)
} else {
    Write-Output ("[NOTE] 没找到日志文件 {0}" -f $logFile)
}


# ---------------------------------------------------------------- 3. serve vs direct 字节一致
Write-Output "== 3. serve vs --direct stdout =="
$cases = @(
    @{ Name = 'title';          Args = @('--space', $Space, 'title') },
    @{ Name = 'url';            Args = @('--space', $Space, 'url') },
    @{ Name = 'snapshot-text';  Args = @('--space', $Space, 'snapshot', '--format', 'text') },
    @{ Name = 'snapshot-json';  Args = @('--space', $Space, 'snapshot', '--format', 'json'); Json = $true },
    @{ Name = 'evaluate';       Args = @('--space', $Space, '--json', 'evaluate', "document.title + '|' + location.pathname") }
)
foreach ($c in $cases) {
    $rawSame = $true
    $normSame = $true
    $diffNote = ''
    for ($i = 0; $i -lt 3; $i++) {
        $a = Run-Cli $c.Args
        $b = Run-Cli $c.Args -Direct
        if ($a.Code -ne 0 -or $b.Code -ne 0) { $rawSame = $false; $diffNote = ("exit {0}/{1} {2}" -f $a.Code, $b.Code, $a.Out); break }
        if ($a.Out -cne $b.Out) {
            $rawSame = $false
            if ($c.Json) {
                if ((Normalize-Json $a.Out) -cne (Normalize-Json $b.Out)) { $normSame = $false }
            } else {
                $normSame = $false
            }
            if (-not $diffNote) {
                $la = $a.Out.Length; $lb = $b.Out.Length
                $diffNote = ("len {0}/{1}" -f $la, $lb)
            }
        }
    }
    if ($c.Json) {
        Report ("3 {0} 归一化后逐字节" -f $c.Name) $normSame ("raw={0} {1}" -f $rawSame, $diffNote)
        Write-Output ("[NOTE] {0}: 原始逐字节={1}（stats.ms / stats.settle.* 是每次运行的真实计时）" -f $c.Name, $rawSame)
    } else {
        Report ("3 {0} 逐字节" -f $c.Name) $rawSame ("3 次 {0}" -f $diffNote)
    }
}

# 对照：直连 vs 直连 也不逐字节（证明差异来自计时字段，不是 serve）
$d1 = Run-Cli @('--space', $Space, 'snapshot', '--format', 'json') -Direct
$d2 = Run-Cli @('--space', $Space, 'snapshot', '--format', 'json') -Direct
Write-Output ("[NOTE] 对照 direct-vs-direct snapshot-json 原始逐字节={0}｜归一化后={1}" -f ($d1.Out -ceq $d2.Out), ((Normalize-Json $d1.Out) -ceq (Normalize-Json $d2.Out)))

# 错误路径：serve 与直连的退出码一致
$e1 = Run-Cli @('--space', $Space, 'click', '#__no_such_el__')
$e2 = Run-Cli @('--space', $Space, 'click', '#__no_such_el__') -Direct
Report '3b 错误路径退出码一致' ($e1.Code -eq $e2.Code) ("click 不存在元素：serve={0} direct={1}" -f $e1.Code, $e2.Code)

# ---------------------------------------------------------------- 5a. space close 释放连接
Write-Output "== 5. 生命周期 =="
& $Exe --space $Space --direct space close $Space 2>$null | Out-Null
Start-Sleep -Milliseconds 800
$h = Invoke-RestMethod -Uri ("http://127.0.0.1:{0}/health" -f $Port) -TimeoutSec 3
Report '5a space close 后 cached_spaces=0' ($h.cached_spaces -eq 0) ("cached_spaces={0}" -f $h.cached_spaces)

# ---------------------------------------------------------------- 4. 杀 serve 后回退
Write-Output "== 4. 杀 serve 回退 =="
Stop-Process -Id $serve.Id -Force -ErrorAction SilentlyContinue
Start-Sleep -Milliseconds 600
$fallback = Run-Cli @('--space', $Space, '--json', 'title')
$direct = Run-Cli @('--space', $Space, '--json', 'title') -Direct
Report '4a serve 死后 CLI 仍工作' ($fallback.Code -eq 0) ("exit={0} out={1}" -f $fallback.Code, $fallback.Out)
Report '4b 退出码与直连一致' ($fallback.Code -eq $direct.Code) ("fallback={0} direct={1}" -f $fallback.Code, $direct.Code)

# ---------------------------------------------------------------- 5b. TTL 释放
Write-Output "== 5b. TTL =="
$env:AB_SERVE_TTL_SECS = '6'
$serveLog2 = Join-Path $env:TEMP ("ab-serve-{0}.log" -f $Port2)
Remove-Item $serveLog2 -ErrorAction SilentlyContinue
$serve2 = Start-Process -FilePath $Exe -ArgumentList @('serve', '--port', "$Port2") -PassThru -WindowStyle Hidden -RedirectStandardError $serveLog2
$health2 = Wait-Health $Port2
if (-not $health2) {
    Report '5b TTL serve 启动' $false 'not up'
} else {
    $null = Run-Cli @('--space', $Space, 'open', $PageUrl)
    $null = Run-Cli @('--space', $Space, 'title')
    $before = (Invoke-RestMethod -Uri ("http://127.0.0.1:{0}/health" -f $Port2) -TimeoutSec 3).cached_spaces
    Start-Sleep -Seconds 12
    $after = (Invoke-RestMethod -Uri ("http://127.0.0.1:{0}/health" -f $Port2) -TimeoutSec 3).cached_spaces
    Report '5b 空闲 TTL 释放连接' ($before -ge 1 -and $after -eq 0) ("6s TTL：使用前 cached={0}，空闲 12s 后 cached={1}" -f $before, $after)
    Stop-Process -Id $serve2.Id -Force -ErrorAction SilentlyContinue
}
Remove-Item Env:AB_SERVE_TTL_SECS -ErrorAction SilentlyContinue

# ---------------------------------------------------------------- 收尾
& $Exe --direct space close $Space --purge 2>$null | Out-Null
Get-Process agent-browser -ErrorAction SilentlyContinue | Where-Object { $_.Id -ne $PID } | ForEach-Object {
    $cl = (Get-CimInstance Win32_Process -Filter ("ProcessId={0}" -f $_.Id)).CommandLine
    if ($cl -and ($cl -match ("serve --port {0}" -f $Port) -or $cl -match ("serve --port {0}" -f $Port2))) {
        Stop-Process -Id $_.Id -Force -ErrorAction SilentlyContinue
    }
}

Write-Output ("== 结果: PASS={0} FAIL={1} ==" -f $pass, $fail)
if ($fail -gt 0) { exit 1 }
exit 0
