<#
    S1 验收脚本 —— 逐条断言 docs/spec-s0-s1.md 里的 5 条判据。

    用法：
        powershell -NoProfile -ExecutionPolicy Bypass -File scripts\accept-s1.ps1
        可选：-Exe <agent-browser.exe 路径>  -Space <space 名>

    退出码：0 = 5 条判据全部通过；1 = 至少一条失败。

    说明：
      * 用一个独立 Space（默认 accept-s1）跑，不碰 default；
      * 所有 CLI 调用都用 Start-Process 把 stdout/stderr 重定向到临时文件，
        避免 PowerShell 5.1 的原生命令引号/编码坑，也不会因管道继承而挂住；
      * 进程计数只统计命令行里带 agent-browser\profiles 的 chrome 进程，
        不会把用户自己的 Chrome 算进来。
#>

[CmdletBinding()]
param(
    [string]$Exe = '',
    [string]$Space = 'accept-s1'
)

# 数据根：与 CLI/内核用同一套规则（AGENT_BROWSER_HOME 覆盖），否则会去读另一个部署的
# Space 状态文件，验收结论就是错的。
$abHome = if ($env:AGENT_BROWSER_HOME) { $env:AGENT_BROWSER_HOME } else { Join-Path $env:LOCALAPPDATA 'agent-browser' }

$ErrorActionPreference = 'Continue'
$script:Failures = 0
$script:Lines = New-Object System.Collections.ArrayList

function Write-Result {
    param([string]$Name, [bool]$Ok, [string]$Detail)
    if ($Ok) {
        Write-Host "[PASS] $Name" -ForegroundColor Green
    } else {
        $script:Failures++
        Write-Host "[FAIL] $Name" -ForegroundColor Red
    }
    if ($Detail) { Write-Host "       $Detail" -ForegroundColor DarkGray }
    $state = if ($Ok) { 'PASS' } else { 'FAIL' }
    [void]$script:Lines.Add("[$state] $Name")
    if ($Detail) { [void]$script:Lines.Add("        $Detail") }
}

# --- 环境准备 ---------------------------------------------------------------

$repoRoot = Split-Path -Parent $PSScriptRoot
if (-not $Exe) {
    $release = Join-Path $repoRoot 'target\release\agent-browser.exe'
    $debug = Join-Path $repoRoot 'target\debug\agent-browser.exe'
    if (Test-Path $release) { $Exe = $release } elseif (Test-Path $debug) { $Exe = $debug } else { throw "找不到 agent-browser.exe，请先 cargo build --release" }
}
if (-not (Test-Path $Exe)) { throw "可执行文件不存在: $Exe" }

$fixture = Join-Path $repoRoot 'tests\fixtures\form.html'
if (-not (Test-Path $fixture)) { throw "夹具不存在: $fixture" }

$stateFile = Join-Path $abHome ("spaces\{0}.json" -f $Space)
# profile 提示必须跟着数据根走（AGENT_BROWSER_HOME）：主树是
# %LOCALAPPDATA%\agent-browser\profiles，dev 树是 ab-dev-home\profiles。
# 写死的话在隔离环境匹配不到任何内核进程，判据 5 的计数全为 0。
$profileHint = Join-Path $abHome 'profiles'

Write-Host ""
Write-Host "agent-browser S1 验收" -ForegroundColor Cyan
Write-Host "  exe    : $Exe"
Write-Host "  space  : $Space"
Write-Host "  fixture: $fixture"
Write-Host ""

# 单次 CLI 调用：返回 @{ Code; Out; Err }
#
# 这里刻意不用 Start-Process -Wait：PowerShell 的 -Wait 会连**子孙进程**一起等，
# 而 agent-browser 的浏览器内核本来就设计成 CLI 退出后继续存活，用 -Wait 会永远挂住。
# 直接用 System.Diagnostics.Process 只等我们自己这个进程。
function Invoke-Ab {
    # 注意：这里必须用普通的 [string[]] 位置参数。
    # 用 ValueFromRemainingArguments 会把 "a","b","c" 折叠成单个字符串，参数全废。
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

    return [pscustomobject]@{
        Code = $code
        Out  = ("$out").Trim()
        Err  = ("$err").Trim()
    }
}

function Get-AbJson {
    param([string[]]$AbArgs)
    $r = Invoke-Ab -AbArgs $AbArgs
    $obj = $null
    if ($r.Out) {
        try { $obj = $r.Out | ConvertFrom-Json } catch { $obj = $null }
    }
    return [pscustomobject]@{ Code = $r.Code; Out = $r.Out; Err = $r.Err; Json = $obj }
}

# 只统计属于本工具 Space 的内核进程（命令行里带我们的 profile 路径）
function Get-KernelProcessCount {
    param([string]$SpaceName = $Space)
    # 只数**本次验收 Space** 的进程：共享机器上别的会话会常驻自己的 Space，
    # 把别人的内核算进来会让「无堆积」永远不成立（S3 期间实测到过）。
    $needle = "$profileHint\$SpaceName"
    return @(Get-CimInstance Win32_Process -Filter "Name='chrome.exe' OR Name='msedge.exe'" |
        Where-Object { $_.CommandLine -and $_.CommandLine -like "*$needle*" }).Count
}

# 内核**主进程**（命令行里没有 --type= 的那条）：每个 Space 应当恒为 1 个。
# 这项比总数更能说明「有没有真的堆内核」——渲染器/工具进程是按需起停的，主进程不是。
function Get-KernelBrowserPids {
    param([string]$SpaceName = $Space)
    $needle = "$profileHint\$SpaceName"
    $procs = @(Get-CimInstance Win32_Process -Filter "Name='chrome.exe' OR Name='msedge.exe'" |
        Where-Object {
            $_.CommandLine -and $_.CommandLine -like "*$needle*" -and
            $_.CommandLine -notlike "*--type=*"
        })
    return @($procs | ForEach-Object { [int]$_.ProcessId } | Sort-Object)
}

function Get-KernelBrowserCount {
    param([string]$SpaceName = $Space)
    return @(Get-KernelBrowserPids -SpaceName $SpaceName).Count
}

# 还赖着没退出的 CLI 进程（一次 open 应当干干净净地退出，不留后台 CLI）。
function Get-CliProcessCount {
    param([string]$SpaceName = $Space)
    $needle = "--space $SpaceName"
    return @(Get-CimInstance Win32_Process -Filter "Name='agent-browser.exe'" |
        Where-Object { $_.CommandLine -and $_.CommandLine -like "*$needle*" }).Count
}

# 在给定窗口里连续采样内核进程数，返回 min/max 与主进程峰值。
#
# 为什么必须采样窗口而不是「跑前抓一次、跑后抓一次」：Edge 自己的渲染器与工具服务
# 是**按需起停**的，空闲状态下同一内核的进程数实测会在 12~18 之间来回摆动
# （diag4 实测：完全不打任何命令，20 秒内依次 14/14/16/16/16/12/13/13/15/18）。
# 拿两个瞬时点相减，测到的是这个噪声，而不是「有没有堆积」。
# 因此这里采一个窗口，用**同一内核的实测摆幅**当噪声带（自校准），
# 判据是「跑完之后不超过 基线峰值 + 噪声带」——真的每次 open 漏一个进程会远远超出去。
function Measure-KernelWindow {
    param([int]$Samples = 12, [int]$IntervalMs = 1000, [string]$SpaceName = $Space)
    $totals = @()
    $browsers = @()
    for ($i = 0; $i -lt $Samples; $i++) {
        $totals += Get-KernelProcessCount -SpaceName $SpaceName
        $browsers += Get-KernelBrowserCount -SpaceName $SpaceName
        if ($i -lt ($Samples - 1)) { Start-Sleep -Milliseconds $IntervalMs }
    }
    return [pscustomobject]@{
        Min        = ($totals | Measure-Object -Minimum).Minimum
        Max        = ($totals | Measure-Object -Maximum).Maximum
        BrowserMax = ($browsers | Measure-Object -Maximum).Maximum
        Samples    = ($totals -join ',')
    }
}

# 失败详情里带上 stderr：否则日志只有「输出=''」，没法判断卡在哪一步。
function ErrNote {
    param($Result)
    if ($Result -and $Result.Err) { return " 错误='$($Result.Err)'" }
    return ''
}

function Get-SpaceState {
    if (-not (Test-Path $stateFile)) { return $null }
    try { return (Get-Content -LiteralPath $stateFile -Raw -Encoding UTF8 | ConvertFrom-Json) } catch { return $null }
}

function Test-Devtools {
    param([int]$Port)
    if ($Port -le 0) { return $false }
    # 用裸 TCP 探测：Invoke-WebRequest 会读系统代理设置，localhost 也可能被代理劫持而误判
    $client = New-Object System.Net.Sockets.TcpClient
    try {
        $iar = $client.BeginConnect('127.0.0.1', $Port, $null, $null)
        if (-not $iar.AsyncWaitHandle.WaitOne(1200)) { return $false }
        $client.EndConnect($iar)
        return $true
    } catch {
        return $false
    } finally {
        $client.Close()
    }
}

# 强杀本 Space 的内核（含其进程树）——模拟「关掉内核进程」
function Stop-SpaceKernel {
    param([int]$Port)
    $killed = @()

    $state = Get-SpaceState
    if ($state -and $state.pid) {
        Stop-Process -Id $state.pid -Force -ErrorAction SilentlyContinue
        $killed += [int]$state.pid
    }
    Start-Sleep -Milliseconds 700

    if (Test-Devtools -Port $Port) {
        $procs = @(Get-CimInstance Win32_Process -Filter "Name='chrome.exe' OR Name='msedge.exe'" |
            Where-Object { $_.CommandLine -and $_.CommandLine -like "*$profileHint*" })
        foreach ($p in $procs) {
            Stop-Process -Id $p.ProcessId -Force -ErrorAction SilentlyContinue
            $killed += [int]$p.ProcessId
        }
        Start-Sleep -Milliseconds 700
    }
    return $killed
}

# --- 判据 1：open example.com -> title 含 Example Domain ---------------------

$r1a = Invoke-Ab 'open', 'https://example.com', '--space', $Space
$r1b = Get-AbJson @('title', '--space', $Space, '--json')
$title1 = ''
if ($r1b.Json) { $title1 = [string]$r1b.Json.title }
Write-Result '判据 1: open https://example.com 后 title 返回 Example Domain' `
    ($r1a.Code -eq 0 -and $r1b.Code -eq 0 -and $title1 -match 'Example Domain') `
    ("open 退出码=$($r1a.Code) 输出='$($r1a.Out)' 错误='$($r1a.Err)' / title 退出码=$($r1b.Code) 输出='$($r1b.Out)'")

# --- 判据 2：本地表单页 snapshot 里能拿到两个 input 的 ref -------------------

$r2a = Invoke-Ab 'open', $fixture, '--space', $Space
$r2b = Get-AbJson @('snapshot', '--space', $Space, '--format', 'json')
$snap = $r2b.Json
$textboxRefs = @()
$buttonRefs = @()
if ($snap) {
    $textboxRefs = @($snap.refs | Where-Object { $_.role -eq 'textbox' })
    $buttonRefs = @($snap.refs | Where-Object { $_.role -eq 'button' })
}
$refDump = ''
if ($snap) {
    $refDump = (@($snap.refs | ForEach-Object { "[$($_.ref)]$($_.role)" }) -join ' ')
}
Write-Result '判据 2: 表单页 snapshot 能拿到两个 input 的 ref' `
    ($r2a.Code -eq 0 -and $r2b.Code -eq 0 -and $textboxRefs.Count -eq 2 -and $buttonRefs.Count -ge 1) `
    ("open 退出码=$($r2a.Code) 输出='$($r2a.Out)' 错误='$($r2a.Err)' / snapshot 退出码=$($r2b.Code) / textbox=$($textboxRefs.Count) button=$($buttonRefs.Count) / refs: $refDump")

# --- 判据 3：填 name/email + 点按钮 -> 页面显示 submitted:alma:a@b.c ---------

$nameRef = $null
$emailRef = $null
$btnRef = $null
if ($snap) {
    $n = @($snap.refs | Where-Object { $_.sel -eq '#name' })
    $e = @($snap.refs | Where-Object { $_.sel -eq '#email' })
    $b = @($snap.refs | Where-Object { $_.sel -eq '#go' })
    if ($n.Count -gt 0) { $nameRef = [string]$n[0].ref }
    if ($e.Count -gt 0) { $emailRef = [string]$e[0].ref }
    if ($b.Count -gt 0) { $btnRef = [string]$b[0].ref }
}

$r3 = 'ref 未取到'
$observed = ''
if ($nameRef -and $emailRef -and $btnRef) {
    $r3a = Invoke-Ab 'type', $nameRef, 'alma', '--space', $Space
    $r3b = Invoke-Ab 'type', $emailRef, 'a@b.c', '--space', $Space
    $r3c = Invoke-Ab 'click', $btnRef, '--space', $Space
    $r3d = Invoke-Ab 'evaluate', "document.querySelector('#out').textContent", '--space', $Space
    $observed = "type#name=$($r3a.Code)$(ErrNote $r3a) type#email=$($r3b.Code)$(ErrNote $r3b) " +
        "click=$($r3c.Code)$(ErrNote $r3c) evaluate=$($r3d.Code) 页面值='$($r3d.Out)'"
    $ok3 = ($r3a.Code -eq 0 -and $r3b.Code -eq 0 -and $r3c.Code -eq 0 -and $r3d.Code -eq 0 -and $r3d.Out -eq 'submitted:alma:a@b.c')
    Write-Result '判据 3: 填 name/email + 点按钮 后页面返回 submitted:alma:a@b.c' $ok3 `
        ("refs name=$nameRef email=$emailRef button=$btnRef / $observed")
} else {
    Write-Result '判据 3: 填 name/email + 点按钮 后页面返回 submitted:alma:a@b.c' $false `
        ("无法定位输入框/按钮的 ref（$observed snapshot 退出码=$($r2b.Code)$(ErrNote $r2b) refs: $refDump）")
}

# --- 判据 4：杀掉内核 -> 下一条命令自动重启并成功 ----------------------------

$stateBefore = Get-SpaceState
$oldPid = 0
$oldPort = 0
$oldWs = ''
if ($stateBefore) {
    $oldPid = [int]$stateBefore.pid
    $oldPort = [int]$stateBefore.port
    $oldWs = [string]$stateBefore.ws_url
}
$killed = @(Stop-SpaceKernel -Port $oldPort)
$stillUp = $false
if ($oldPort -gt 0) { $stillUp = Test-Devtools -Port $oldPort }

$r4 = Get-AbJson @('title', '--space', $Space, '--json')
$stateAfter = Get-SpaceState
$newPid = 0
$newPort = 0
$newWs = ''
if ($stateAfter) {
    $newPid = [int]$stateAfter.pid
    $newPort = [int]$stateAfter.port
    $newWs = [string]$stateAfter.ws_url
}
# 重启后可操作性再确认一次：重新打开页面并取标题
$r4b = Invoke-Ab 'open', 'https://example.com', '--space', $Space
$r4c = Get-AbJson @('title', '--space', $Space, '--json')
$title4 = ''
if ($r4c.Json) { $title4 = [string]$r4c.Json.title }

$ok4 = ($r4.Code -eq 0 -and -not $stillUp -and $newPid -gt 0 -and ($newPid -ne $oldPid -or $newWs -ne $oldWs) -and $r4b.Code -eq 0 -and $title4 -match 'Example Domain')
Write-Result '判据 4: 杀掉内核后下一条命令能自动重启内核并成功' $ok4 `
    ("杀 ${oldPid}（端口 $oldPort，重启前端口仍响应=$stillUp，被杀进程集合=[$($killed -join ',')]）-> title 退出码=$($r4.Code) 输出='$($r4.Out)'，新 pid=$newPid 新端口=$newPort（$($stateBefore.last_used_at_ms) -> $($stateAfter.last_used_at_ms)）/ 重启后 open 退出码=$($r4b.Code) title='$title4'")

# --- 判据 5：连续 20 次 open，进程数不增长、端口不泄漏 ----------------------

$statePre = Get-SpaceState
$prePort = 0
if ($statePre) { $prePort = [int]$statePre.port }
$stateFileCountBefore = @(Get-ChildItem -Path (Split-Path -Parent $stateFile) -Filter "$Space.json" -File -ErrorAction SilentlyContinue).Count

$cliBefore = Get-CliProcessCount
$base = Measure-KernelWindow
$mainPidsBefore = Get-KernelBrowserPids
# 噪声带：Edge 自己的渲染器/工具服务在空闲时就会起停（本机实测同一内核 12~18 徘徊），
# 所以「进程总数」只能用来兜住**粗粒度**的堆积。取本次实测摆幅，并给 8 的下限
# （低于这个量级的差异是它自己的服务在换班，不是我们漏了什么）。
$noise = [Math]::Max(8, [int]$base.Max - [int]$base.Min)

$loopFail = 0
$sw = [System.Diagnostics.Stopwatch]::StartNew()
for ($i = 1; $i -le 20; $i++) {
    $ri = Invoke-Ab 'open', 'https://example.com', '--space', $Space
    if ($ri.Code -ne 0) { $loopFail++ }
}
$sw.Stop()

$after = Measure-KernelWindow
$mainPidsAfter = Get-KernelBrowserPids
$cliAfter = Get-CliProcessCount

$statePost = Get-SpaceState
$postPort = 0
if ($statePost) { $postPort = [int]$statePost.port }
$stateFileCountAfter = @(Get-ChildItem -Path (Split-Path -Parent $stateFile) -Filter "$Space.json" -File -ErrorAction SilentlyContinue).Count

# 判据（先看确定性信号，再看总量噪声）：
#   a) 20 次 open 零失败；
#   b) 内核主进程恒为 1，且**全程是同一个 pid**（每跑一次就多一个内核 / 内核被反复重启都会破坏它）；
#   c) 没有 CLI 进程赖着不退（挂死或泄漏都会留下 agent-browser.exe）；
#   d) 端口与 Space 状态文件数不变；
#   e) 进程总数峰值不超过「基线峰值 + 噪声带」。
$sameMain = (($mainPidsBefore -join ',') -eq ($mainPidsAfter -join ','))
$ok5 = ($loopFail -eq 0 -and
        $base.BrowserMax -eq 1 -and $after.BrowserMax -eq 1 -and $sameMain -and
        $after.Max -le ($base.Max + $noise) -and
        $cliAfter -eq 0 -and
        $postPort -eq $prePort -and $stateFileCountAfter -eq $stateFileCountBefore)
Write-Result '判据 5: 连续 20 次 open 无进程堆积、无端口泄漏' $ok5 `
    ("20 次失败数=$loopFail 耗时=$([int]$sw.Elapsed.TotalSeconds)s / 内核进程数基线(min-max)=$($base.Min)-$($base.Max) 跑完后(min-max)=$($after.Min)-$($after.Max)（噪声带=$noise 上限=$($base.Max + $noise)）/ 内核主进程 pid [$($mainPidsBefore -join ',')] -> [$($mainPidsAfter -join ',')] / 残留 CLI 进程 $cliBefore -> $cliAfter / 端口 $prePort -> $postPort / 状态文件数 $stateFileCountBefore -> $stateFileCountAfter / 采样 基线[$($base.Samples)] 跑后[$($after.Samples)]")

# --- 收尾：把本次验收的 Space 内核关掉，不留后台进程 ------------------------

$final = Get-SpaceState
if ($final -and $final.pid) {
    Write-Host ""
    Write-Host "收尾：关闭验收 Space 的内核 pid=$($final.pid)" -ForegroundColor DarkGray
    [void](Stop-SpaceKernel -Port ([int]$final.port))
}

Write-Host ""
if ($script:Failures -eq 0) {
    Write-Host "验收结果：5 条判据全部通过" -ForegroundColor Green
    exit 0
} else {
    Write-Host ("验收结果：{0} 条判据失败" -f $script:Failures) -ForegroundColor Red
    exit 1
}
