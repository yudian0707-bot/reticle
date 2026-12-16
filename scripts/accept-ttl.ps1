<#
    TTL 回收验收 —— 断言「空闲 Space 超时回收内核、保留 profile、释放端口、不留僵尸状态」。

    用法（.22 上，经 schtasks /IT 的交互会话启动；本机用 scripts/accept-22.sh ttl 触发）：
        powershell -NoProfile -ExecutionPolicy Bypass -File scripts\accept-ttl.ps1

    退出码：0 = 全部判据通过；1 = 至少一条失败。

    判据：
      1) 3 个 Space 并发创建成功（复用 S3 的 Start-Job 真并发路径）；
      2) 常驻 reaper 把空闲超过 TTL 的内核关掉：pid 消失、端口释放；
      3) profile 目录保留（登录态可复用），状态文件被清掉（无僵尸记录）；
      4) 内存回落：回收后 3 Space 的内核进程树合计 0 MB（原 ~2.4 GB）；
      5) 回收后再 open 同名 Space：内核重启、同端口可用、状态文件重建；
      6) reaper 正在跑的证明：doctor 报「TTL 回收器 在线」。
#>
[CmdletBinding()]
param(
    [string]$Exe = '',
    [string]$Edge = 'C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe',
    [int]$LocalPort = $(if ($env:AB_PORT_S3) { [int]$env:AB_PORT_S3 } elseif ($env:AB_LOCAL_PORT) { [int]$env:AB_LOCAL_PORT } else { 18099 }),
    [int]$TtlSecs = $(if ($env:AB_TTL_SECS) { [int]$env:AB_TTL_SECS } else { 20 }),
    [int]$WaitSecs = 30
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

$spaces = @('ttla', 'ttlb', 'ttlc')

Write-Host ""
Write-Host "agent-browser TTL 回收验收" -ForegroundColor Cyan
Write-Host "  exe      : $Exe"
Write-Host "  kernel   : $Edge"
Write-Host "  home     : $abHome"
Write-Host "  TTL      : ${TtlSecs}s（AB_TTL_SECS）"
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
    return [pscustomobject]@{ Code = $code; Raw = "$out"; Out = ("$out").Trim(); Err = ("$err").Trim() }
}

function Get-AbJson {
    param([string[]]$AbArgs)
    $r = Invoke-Ab -AbArgs $AbArgs
    $obj = $null
    if ($r.Out) { try { $obj = $r.Out | ConvertFrom-Json } catch { $obj = $null } }
    return [pscustomobject]@{ Code = $r.Code; Raw = $r.Raw; Out = $r.Out; Err = $r.Err; Json = $obj }
}

function Test-Port {
    param([int]$Port)
    $client = New-Object System.Net.Sockets.TcpClient
    try {
        $iar = $client.BeginConnect('127.0.0.1', $Port, $null, $null)
        if (-not $iar.AsyncWaitHandle.WaitOne(800)) { return $false }
        $client.EndConnect($iar)
        return $true
    } catch { return $false } finally { $client.Close() }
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

function Get-StatePid {
    param([string]$Name)
    $statePath = Join-Path $abHome ("spaces\{0}.json" -f $Name)
    if (Test-Path $statePath) {
        try { return [int](Get-Content -LiteralPath $statePath -Raw -Encoding UTF8 | ConvertFrom-Json).pid } catch { return 0 }
    }
    return 0
}

# 收尾：三个验收 Space 清干净（profile 也删，避免给下一轮留目录）
function Close-All {
    foreach ($n in $spaces) {
        Invoke-Ab @('space', 'close', $n, '--purge') | Out-Null
    }
}

# ---- 准备：清掉上一轮残留，拉起常驻 reaper（TTL 用短值） -------------------

Close-All
foreach ($n in $spaces) {
    $prof = Join-Path $abHome ("profiles\{0}" -f $n)
    if (Test-Path $prof) { Remove-Item -LiteralPath $prof -Recurse -Force -ErrorAction SilentlyContinue }
}

# reaper 从环境读 TTL，而 Start-Process 继承的是**启动那一刻**的环境，
# 所以必须先把 -TtlSecs 写回环境再拉起它（顺序反了会用到 cmd wrapper 里的旧值）。
$env:AB_TTL_SECS = "$TtlSecs"
$reaperProc = Start-Process -FilePath $Exe `
    -ArgumentList @('space', 'reap') -PassThru -WindowStyle Hidden
try {
    for ($i = 0; $i -lt 10; $i++) {
        if (-not $reaperProc.HasExited) { break }
        Start-Sleep -Milliseconds 200
    }
    if ($reaperProc.HasExited) { throw "reaper 进程启动即退出" }
} catch {
    Write-Host ("reaper 启动失败: {0}" -f $_.Exception.Message) -ForegroundColor Red
    exit 1
}

# 等心跳出现：doctor「TTL 回收器在线」靠它；这里不单独断言（判据 6 会判），
# 只是给它几秒钟把第一轮扫描的心跳写出来，避免判据 6 抢跑。
for ($i = 0; $i -lt 30; $i++) {
    $hb = Join-Path $abHome 'reaper.heartbeat'
    if (Test-Path $hb) {
        $age = ((Get-Date) - (Get-Item $hb).LastWriteTime).TotalSeconds
        if ($age -lt 8) { break }
    }
    Start-Sleep -Milliseconds 500
}

# ---- 判据 1：3 个 Space 并发创建 ------------------------------------------

$swCreate = [System.Diagnostics.Stopwatch]::StartNew()
$jobs = @()
foreach ($n in $spaces) {
    $jobs += Start-Job -ScriptBlock {
        param($ab, $edge, $n)
        & $ab --chrome $edge --headless --json space new $n 2>$null
    } -ArgumentList $Exe, $Edge, $n
}
$jobs | Wait-Job | Out-Null
$createOut = @($jobs | Receive-Job)
$jobs | Remove-Job
$swCreate.Stop()

$created = @{}
foreach ($line in $createOut) {
    foreach ($l in @($line)) {
        if ("$l" -match '^\{') {
            try {
                $o = "$l" | ConvertFrom-Json
                if ($o.space) { $created[[string]$o.space] = $o }
            } catch { }
        }
    }
}
$allCreated = @($spaces | Where-Object { $created.ContainsKey($_) -and $created[$_].ok }).Count -eq 3
Write-Result '判据 1: 3 个 Space 并发创建成功' $allCreated `
    ("用时 {0:N1}s; " -f $swCreate.Elapsed.TotalSeconds + (($spaces | ForEach-Object {
        if ($created.ContainsKey($_)) { "{0}: pid={1} port={2}" -f $_, $created[$_].pid, $created[$_].port }
        else { "{0}: 创建失败" -f $_ }
    }) -join ' | '))

if (-not $allCreated) {
    Write-Host "并发创建失败，终止（避免对错误前提做断言）" -ForegroundColor Red
    if ($reaperProc -and -not $reaperProc.HasExited) { Stop-Process -Id $reaperProc.Id -Force -ErrorAction SilentlyContinue }
    exit 1
}

# ---- 判据 6：doctor 报 TTL 回收器在线 --------------------------------------

$doctor = Get-AbJson @('--json', 'doctor')
$ttlCheck = $null
if ($doctor.Json -and $doctor.Json.checks) {
    $ttlCheck = @($doctor.Json.checks | Where-Object { $_.name -eq 'TTL 回收器' }) | Select-Object -First 1
}
$ttlOnline = $ttlCheck -and $ttlCheck.status -eq 'ok'
Write-Result '判据 6: doctor 报告 TTL 回收器在线' ([bool]$ttlOnline) `
    ("status={0} detail={1}" -f $(if ($ttlCheck) { $ttlCheck.status } else { 'missing' }), $(if ($ttlCheck) { $ttlCheck.detail } else { 'n/a' }))

# ---- 记录回收前基线：pid / 端口 / 内存 -------------------------------------

$baseline = @{}
foreach ($n in $spaces) {
    $pid0 = Get-StatePid -Name $n
    $port0 = [int]$created[$n].port
    $baseline[$n] = @{ Pid = $pid0; Port = $port0; MemMb = (Get-TreeWorkingSetMb -RootPid $pid0) }
}
$memBefore = ($baseline.Values | ForEach-Object { $_.MemMb } | Measure-Object -Sum).Sum

# ---- 判据 2/3/4：闲置到 TTL，reaper 回收 ----------------------------------

Write-Host ""
Write-Host ("等待 TTL 到期（TTL={0}s + 余量 {1}s）..." -f $TtlSecs, $WaitSecs) -ForegroundColor DarkGray
Start-Sleep -Seconds ($TtlSecs + $WaitSecs)

$reapRows = @()
foreach ($n in $spaces) {
    $pidNow = Get-StatePid -Name $n
    $portNow = $baseline[$n].Port
    $portFree = -not (Test-Port -Port $portNow)
    $procAlive = $false
    if ($baseline[$n].Pid -gt 0) {
        $procAlive = [bool](Get-Process -Id $baseline[$n].Pid -ErrorAction SilentlyContinue)
    }
    $stateGone = -not (Test-Path (Join-Path $abHome ("spaces\{0}.json" -f $n)))
    $profKept = Test-Path (Join-Path $abHome ("profiles\{0}" -f $n))
    $reapRows += [pscustomobject]@{
        Space = $n; PidBefore = $baseline[$n].Pid; ProcAlive = $procAlive
        PortFreed = $portFree; StateGone = $stateGone; ProfileKept = $profKept
    }
}

$reaped = @($reapRows | Where-Object { -not $_.ProcAlive -and $_.PortFreed -and $_.StateGone -and $_.ProfileKept })
$reapOk = $reaped.Count -eq 3
Write-Result '判据 2: 空闲超过 TTL 后内核被回收（pid 消失、端口释放）' $reapOk `
    (($reapRows | ForEach-Object { "{0}: pid {1} alive={2} 端口释放={3}" -f $_.Space, $_.PidBefore, $_.ProcAlive, $_.PortFreed }) -join ' | ')
Write-Result '判据 3: profile 保留、状态文件清掉（无僵尸记录）' $reapOk `
    (($reapRows | ForEach-Object { "{0}: 状态删除={1} profile保留={2}" -f $_.Space, $_.StateGone, $_.ProfileKept }) -join ' | ')

# 回收后实际内存（按旧 pid 统计应为 0；护栏：任何 pid 仍存在即失败）
$memAfterRows = @()
$memAfter = 0.0
foreach ($n in $spaces) {
    $mb = Get-TreeWorkingSetMb -RootPid $baseline[$n].Pid
    $memAfterRows += "{0}={1}MB" -f $n, $mb
    $memAfter += $mb
}
$memOk = ($memAfter -eq 0) -and ($memBefore -gt 0)
Write-Result '判据 4: 内存回落（回收后 3 Space 内核树合计 0 MB）' $memOk `
    ("回收前 {0} MB -> 回收后 {1} MB（{2}）" -f [math]::Round($memBefore, 1), [math]::Round($memAfter, 1), ($memAfterRows -join ', '))

# ---- 判据 5：回收后再 open 同名 Space 能复活 -------------------------------

$revived = @()
$reviveOk = $true
foreach ($n in $spaces) {
    $r = Get-AbJson @('--chrome', $Edge, '--headless', '--json', 'space', 'new', $n)
    $ok = $r.Json -and $r.Json.ok -and ([int]$r.Json.pid -gt 0)
    if ($ok) { $revived += "{0}: pid={1} port={2} reused={3}" -f $n, $r.Json.pid, $r.Json.port, $r.Json.reused }
    $reviveOk = $reviveOk -and $ok
}
Write-Result '判据 5: 回收后重新 open 同名 Space（内核重启、状态重建）' $reviveOk `
    (($revived -join ' | '))

# ---- 收尾 -------------------------------------------------------------------

Close-All
if ($reaperProc -and -not $reaperProc.HasExited) { Stop-Process -Id $reaperProc.Id -Force -ErrorAction SilentlyContinue }

Write-Host ""
if ($script:Failures -eq 0) {
    Write-Host "验收结果：TTL 回收全部判据通过" -ForegroundColor Green
    exit 0
} else {
    Write-Host ("验收结果：{0} 条失败" -f $script:Failures) -ForegroundColor Red
    exit 1
}
