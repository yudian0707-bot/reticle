<#
    S5 验收脚本 —— 逐条断言 PLAN.md 的 S5 四条判据。

    用法（.22 上，经 schtasks /IT 的交互会话启动；本机用 scripts/accept-22.sh s5 触发）：
        powershell -NoProfile -ExecutionPolicy Bypass -File scripts\accept-s5.ps1
        可选：-Exe <path> -Gui <path> -Chrome <path> -LocalPort <port>

    判据：
      1. GUI 画面延迟 < 500 ms（页面画一个毫秒时钟，从推流帧里解码反推渲染时刻）
      2. GUI 里手动输入能到达页面（/api/typing 与键盘事件两条路径）
      3. 审批弹窗出现时 agent 调用阻塞，拒绝后返回明确错误码（5）
      4. 关闭窗口不杀 Space 进程，重开可恢复视图（同一个内核 pid = 不重启）

    注意：窗口一律开在 .22 的交互会话里；本脚本不碰用户主机。
#>
[CmdletBinding()]
param(
    [string]$Exe = '',
    [string]$Gui = '',
    [string]$Chrome = 'C:\Program Files\Google\Chrome\Application\chrome.exe',
    [int]$LocalPort = $(if ($env:AB_PORT_S5) { [int]$env:AB_PORT_S5 } elseif ($env:AB_LOCAL_PORT) { [int]$env:AB_LOCAL_PORT } else { 18096 }),
    [int]$GuiPort = $(if ($env:AB_GUI_PORT) { [int]$env:AB_GUI_PORT } else { 18105 })
)

# 数据根：与 CLI/内核用同一套规则（AGENT_BROWSER_HOME 覆盖），否则会去读另一个部署的
# Space 状态文件，验收结论就是错的。
$abHome = if ($env:AGENT_BROWSER_HOME) { $env:AGENT_BROWSER_HOME } else { Join-Path $env:LOCALAPPDATA 'agent-browser' }

$ErrorActionPreference = 'Continue'
$script:Failures = 0
Add-Type -AssemblyName System.Drawing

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
if (-not $Gui) { $Gui = Join-Path $repoRoot 'target\release\agent-browser-gui.exe' }
foreach ($p in @($Exe, $Gui)) { if (-not (Test-Path $p)) { throw "找不到: $p" } }
if (-not (Test-Path $Chrome)) { throw "找不到内核: $Chrome" }

$tmp = Join-Path $env:TEMP 'ab-s5'
New-Item -ItemType Directory -Force $tmp | Out-Null

Write-Host ""
Write-Host "agent-browser S5 验收" -ForegroundColor Cyan
Write-Host "  cli   : $Exe"
Write-Host "  gui   : $Gui"
Write-Host "  kernel: $Chrome"
Write-Host "  ports : local=$LocalPort gui=$GuiPort"
Write-Host ""

# --- 工具函数 ---------------------------------------------------------------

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

function Get-Api {
    param([string]$Path)
    try { return (Invoke-WebRequest -UseBasicParsing "http://127.0.0.1:$GuiPort$Path" -TimeoutSec 5).Content } catch { return $null }
}

function Post-Api {
    param([string]$Path, $Body)
    try {
        return (Invoke-WebRequest -UseBasicParsing -Method POST "http://127.0.0.1:$GuiPort$Path" `
            -ContentType 'application/json' -Body ($Body | ConvertTo-Json -Compress) -TimeoutSec 8).Content
    } catch { return $null }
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

# 启动 GUI（窗口在交互会话里），等到 /api/state 可用
function Start-Gui {
    param([string]$SpaceName)
    $log = Join-Path $tmp "gui-$SpaceName.out"
    $err = Join-Path $tmp "gui-$SpaceName.err"
    $argLine = '--space=' + $SpaceName + ' --chrome="' + $Chrome + '" --port=' + $GuiPort
    $proc = Start-Process $Gui -ArgumentList $argLine -PassThru -RedirectStandardOutput $log -RedirectStandardError $err
    for ($i = 0; $i -lt 80; $i++) {
        Start-Sleep -Milliseconds 500
        if ($proc.HasExited) { break }
        if (Get-Api '/api/state') { return $proc }
    }
    return $proc
}

function Stop-Gui {
    param($Proc)
    if ($Proc -and -not $Proc.HasExited) {
        Stop-Process -Id $Proc.Id -Force -ErrorAction SilentlyContinue
        $Proc.WaitForExit(5000) | Out-Null
    }
    Get-Process agent-browser-gui -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
    Start-Sleep -Milliseconds 600
}

# 从一帧 JPEG 里按 12 个方块的中位亮度还原时间戳低 12 位
function Read-Clock {
    param([byte[]]$Jpeg)
    if (-not $Jpeg -or $Jpeg.Length -lt 1000) { return $null }
    $ms = New-Object System.IO.MemoryStream(,$Jpeg)
    $img = [System.Drawing.Image]::FromStream($ms)
    $bmp = New-Object System.Drawing.Bitmap($img)
    try {
        $value = 0
        $cw = $bmp.Width / 12.0
        for ($i = 0; $i -lt 12; $i++) {
            $x = [int](($i + 0.5) * $cw)
            $y = [int]($bmp.Height * 0.5)
            $c = $bmp.GetPixel($x, $y)
            $lum = 0.299 * $c.R + 0.587 * $c.G + 0.114 * $c.B
            if ($lum -gt 110) { $value = $value -bor (1 -shl $i) }
        }
        return $value
    } finally {
        $bmp.Dispose(); $img.Dispose(); $ms.Dispose()
    }
}

# 延迟 = (收到帧的本地时刻 - 页面渲染时刻)，只比较同一毫秒纪元（4096 ms 回绕）
function Measure-Latency {
    param([int]$Samples = 15)
    $out = @()
    for ($i = 0; $i -lt $Samples; $i++) {
        Start-Sleep -Milliseconds 120
        try {
            $resp = Invoke-WebRequest -UseBasicParsing "http://127.0.0.1:$GuiPort/api/frame.jpg" -TimeoutSec 5
            $recv = [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()
            $low = Read-Clock -Jpeg $resp.Content
            if ($null -eq $low) { continue }
            $diff = ($recv -band 0xFFF) - $low
            if ($diff -lt -2048) { $diff += 4096 }
            if ($diff -gt 2048) { $diff -= 4096 }
            if ($diff -ge 0 -and $diff -lt 5000) { $out += $diff }
        } catch { }
    }
    return $out
}

$spaces = @('s5gui')
foreach ($n in $spaces) { Invoke-Ab @('--chrome', $Chrome, 'space', 'close', $n, '--purge') | Out-Null }

# 本地确定性站点（输入/审批/时钟页）
$ts = Start-Process $Exe -ArgumentList @('testserver', '--port', "$LocalPort") -PassThru -WindowStyle Hidden
for ($i = 0; $i -lt 40; $i++) { if (Test-Port $LocalPort) { break }; Start-Sleep -Milliseconds 200 }
if (-not (Test-Port $LocalPort)) { throw "本地测试站点没起来（端口 $LocalPort）" }

$stateFile = Join-Path $abHome 'spaces\s5gui.json'

# ===========================================================================
# 判据 1：画面延迟 < 500 ms
# ===========================================================================

Invoke-Ab @('--chrome', $Chrome, '--headless', '--space', 's5gui', 'space', 'new', 's5gui') | Out-Null
Invoke-Ab @('--chrome', $Chrome, '--space', 's5gui', 'open', "http://127.0.0.1:$LocalPort/clock") | Out-Null
$gui1 = Start-Gui -SpaceName 's5gui'
$state = (Get-Api '/api/state') | ConvertFrom-Json
$framesBefore = [int]$state.frames
$lat = Measure-Latency -Samples 20
$stateAfter = (Get-Api '/api/state') | ConvertFrom-Json
$framesDelta = if ($stateAfter) { [int]$stateAfter.frames - $framesBefore } else { 0 }
$sorted = @($lat | Sort-Object)
if ($sorted.Count -gt 0) {
    $p50 = $sorted[[int]([Math]::Floor($sorted.Count * 0.5))]
    $p95 = $sorted[[Math]::Min($sorted.Count - 1, [int]([Math]::Floor($sorted.Count * 0.95)))]
    $max = $sorted[-1]
} else { $p50 = -1; $p95 = -1; $max = -1 }
$latOk = ($sorted.Count -ge 5) -and ($p50 -ge 0) -and ($p95 -lt 500)
Write-Result '判据 1: GUI 画面延迟 < 500 ms（页面毫秒时钟 vs 收到帧时刻）' $latOk `
    ("样本 {0} 个：p50={1} ms p95={2} ms max={3} ms（阈值 p95<500）；测量期间新帧 {4} 个；样本=[{5}]" -f `
        $sorted.Count, $p50, $p95, $max, $framesDelta, ($sorted -join ','))

# ===========================================================================
# 判据 2：GUI 里手动输入能到达页面
# ===========================================================================

Invoke-Ab @('--chrome', $Chrome, '--space', 's5gui', 'open', "http://127.0.0.1:$LocalPort/") | Out-Null
Start-Sleep -Milliseconds 700
$stamp = "gui$(Get-Random -Minimum 1000 -Maximum 9999)"
# 定位用户名输入框（页面坐标）
$box = Invoke-Ab @('--chrome', $Chrome, '--space', 's5gui', '--json', 'evaluate',
    "(() => { const el = document.getElementById('username'); if (!el) return null; const r = el.getBoundingClientRect(); return {x: r.left + r.width/2, y: r.top + r.height/2}; })()")
$click = $null
if ($box.Json -and $box.Json.value) {
    $click = Post-Api '/api/click' @{ x = [double]$box.Json.value.x; y = [double]$box.Json.value.y }
}
Start-Sleep -Milliseconds 400
$focus = Invoke-Ab @('--chrome', $Chrome, '--space', 's5gui', '--json', 'evaluate', "document.activeElement && document.activeElement.id")

# 路径一：GUI 的 /api/typing（Input.insertText）—— 模拟在 GUI 里打字
$typing = Post-Api '/api/typing' @{ text = $stamp }
Start-Sleep -Milliseconds 300
$value = Invoke-Ab @('--chrome', $Chrome, '--space', 's5gui', '--json', 'evaluate', "document.getElementById('username').value")
$typingOk = $value.Json -and ([string]$value.Json.value -eq $stamp)

# 路径二：真实键盘事件（Input.dispatchKeyEvent），先清空再输入 'Z'
Invoke-Ab @('--chrome', $Chrome, '--space', 's5gui', '--json', 'evaluate', "(() => { const el = document.getElementById('username'); el.value=''; el.focus(); return true; })()") | Out-Null
$null = Post-Api '/api/input' @{ type = 'key'; event = 'keyDown'; key = 'Z'; code = 'KeyZ'; windowsVirtualKeyCode = 90; nativeVirtualKeyCode = 90; text = 'Z' }
$null = Post-Api '/api/input' @{ type = 'key'; event = 'keyUp'; key = 'Z'; code = 'KeyZ'; windowsVirtualKeyCode = 90; nativeVirtualKeyCode = 90 }
Start-Sleep -Milliseconds 300
$value2 = Invoke-Ab @('--chrome', $Chrome, '--space', 's5gui', '--json', 'evaluate', "document.getElementById('username').value")
$keyOk = $value2.Json -and ([string]$value2.Json.value -eq 'Z')

$clickOk = ($null -ne $click)
$inputOk = $clickOk -and $typingOk -and $keyOk
Write-Result '判据 2: GUI 里手动输入能到达页面（鼠标点击 + 键盘事件 + /api/typing）' $inputOk `
    ("点击坐标=({0},{1}) 送达={2} 焦点='{3}'；typing 写入='{4}'（期望 '{5}'）；键盘事件写入='{6}'（期望 Z）" -f `
        [int]$box.Json.value.x, [int]$box.Json.value.y, $clickOk, $focus.Json.value, `
        $value.Json.value, $stamp, $value2.Json.value)

# ===========================================================================
# 判据 3：审批弹窗出现时 agent 阻塞，拒绝后返回明确错误码
# ===========================================================================

Invoke-Ab @('--chrome', $Chrome, '--space', 's5gui', 'open', "http://127.0.0.1:$LocalPort/danger") | Out-Null
Start-Sleep -Milliseconds 500

$jobStart = [System.Diagnostics.Stopwatch]::StartNew()
# 用 Process 显式收 stdout/stderr/退出码：`& $exe` 在 Job 里丢 stderr，失败时看不到原因。
$job = Start-Job -ScriptBlock {
    param($exe, $chrome, $space)
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $exe
    $psi.Arguments = '--chrome "' + $chrome + '" --json --space ' + $space + ' --approve gui click "#danger-submit"'
    $psi.UseShellExecute = $false
    $psi.CreateNoWindow = $true
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.StandardOutputEncoding = [System.Text.Encoding]::UTF8
    $psi.StandardErrorEncoding = [System.Text.Encoding]::UTF8
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    $proc = [System.Diagnostics.Process]::Start($psi)
    $out = $proc.StandardOutput.ReadToEnd()
    $err = $proc.StandardError.ReadToEnd()
    $proc.WaitForExit()
    $code = $proc.ExitCode
    $proc.Dispose()
    [pscustomobject]@{ ElapsedMs = $sw.ElapsedMilliseconds; Code = $code; Output = $out; Err = $err }
} -ArgumentList $Exe, $Chrome, 's5gui'

# 等弹窗：服务端收到请求 + 前端画出来（approval_shown）
$seen = $null
$pendingId = $null
for ($i = 0; $i -lt 60; $i++) {
    Start-Sleep -Milliseconds 300
    $ap = Get-Api '/api/state'
    if ($ap) {
        $obj = $ap | ConvertFrom-Json
        if ($obj.approval_shown) { $seen = $obj.approval_shown }
    }
    if ($seen) { break }
}
$pend = Get-Api '/api/approvals'
if ($pend) {
    $pobj = $pend | ConvertFrom-Json
    if ($pobj.pending -and $pobj.pending.Count -gt 0) { $pendingId = $pobj.pending[0].id }
}
$blockedWhilePending = ($job.State -eq 'Running')
$blockedElapsed = $null

$denyResp = $null
$denyAtMs = 0
if ($pendingId) {
    $denyAtMs = $jobStart.ElapsedMilliseconds
    $denyResp = Post-Api '/api/approval' @{ id = $pendingId; approved = $false }
}
$done = $job | Wait-Job -Timeout 40
$jobOut = @($job | Receive-Job)
$job | Remove-Job -Force
$denyJson = $null
$agentElapsed = -1
$agentCode = -1
$agentErr = ''
foreach ($item in $jobOut) {
    if ($item -and $item.PSObject.Properties['ElapsedMs']) {
        $agentElapsed = [int]$item.ElapsedMs
        $agentCode = [int]$item.Code
        $agentErr = [string]$item.Err
        foreach ($line in ([string]$item.Output -split "`n")) {
            $line = $line.Trim()
            if ($line.StartsWith('{')) { try { $denyJson = $line | ConvertFrom-Json } catch {} }
        }
    }
}
Write-Host ("       [debug] agent elapsed={0} ms code={1} stderr={2}" -f $agentElapsed, $agentCode, ($agentErr -replace "`n", ' / ')) -ForegroundColor DarkGray
# 「阻塞」的确定证据：agent 的返回时间不早于「人点拒绝」的时刻（允许 300 ms 轮询间隔误差）
$blockedEvidence = ($agentElapsed -ge ($denyAtMs - 300)) -and ($denyAtMs -gt 0)
$denyCode = if ($denyJson) { $denyJson.exit_code } else { $agentCode }
$denyKind = if ($denyJson) { $denyJson.kind } else { '?' }
$approvalOk = ($null -ne $seen) -and ($null -ne $pendingId) -and $blockedWhilePending -and $blockedEvidence -and `
    ($denyResp -ne $null) -and ($denyCode -eq 5) -and ($denyKind -eq 'blocked')
Write-Result '判据 3: 审批弹窗出现时 agent 阻塞，拒绝后返回明确错误码（5/blocked）' $approvalOk `
    ("弹窗已显示={0} 待审批 id={1} 等待期间 agent 仍在运行={2} agent 耗时={3} ms（拒绝发生在 {8} ms）阻塞成立=({4}) 拒绝响应={5} agent 退出码={6} kind={7}" -f `
        $seen, $pendingId, $blockedWhilePending, $agentElapsed, $blockedEvidence, `
        $(if ($denyResp) { 'ok' } else { 'null' }), $denyCode, $denyKind, $denyAtMs)

# 再验证「批准」路径：动作真的执行（页面跳到 /submit）
Invoke-Ab @('--chrome', $Chrome, '--space', 's5gui', 'open', "http://127.0.0.1:$LocalPort/danger") | Out-Null
Start-Sleep -Milliseconds 400
$job2 = Start-Job -ScriptBlock {
    param($exe, $chrome, $space)
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    $out = & $exe --chrome $chrome --json --space $space --approve gui click '#danger-submit' 2>$null
    [pscustomobject]@{ ElapsedMs = $sw.ElapsedMilliseconds; Output = ($out | Out-String) }
} -ArgumentList $Exe, $Chrome, 's5gui'
$id2 = $null
for ($i = 0; $i -lt 40; $i++) {
    Start-Sleep -Milliseconds 300
    $pend2 = Get-Api '/api/approvals'
    if ($pend2) {
        $o2 = $pend2 | ConvertFrom-Json
        if ($o2.pending -and $o2.pending.Count -gt 0) { $id2 = $o2.pending[0].id; break }
    }
}
$approveResp = $null
if ($id2) { $approveResp = Post-Api '/api/approval' @{ id = $id2; approved = $true } }
$job2 | Wait-Job -Timeout 40 | Out-Null
$job2 | Receive-Job | Out-Null
$job2 | Remove-Job -Force
Start-Sleep -Seconds 1
$afterUrl = Invoke-Ab @('--chrome', $Chrome, '--space', 's5gui', '--json', 'url')
$approvedOk = ($null -ne $id2) -and ($null -ne $approveResp) -and ([string]$afterUrl.Json.url).Contains('/submit')
Write-Result '附加 1: 批准后动作真的执行（页面跳到 /submit）' $approvedOk `
    ("批准响应={0} 之后 URL={1}" -f $(if ($approveResp) { 'ok' } else { 'null' }), $afterUrl.Json.url)

# ===========================================================================
# 判据 4：关闭窗口不杀 Space 进程，重开可恢复视图
# ===========================================================================

$before = Invoke-Ab @('--json', '--chrome', $Chrome, 'space', 'list')
$pidBefore = $null
$portBefore = $null
if ($before.Json) {
    $row = @($before.Json.spaces | Where-Object { $_.name -eq 's5gui' })[0]
    if ($row) { $pidBefore = [int]$row.pid; $portBefore = [int]$row.port }
}
$guiPid = if ($gui1) { $gui1.Id } else { 0 }
Stop-Gui -Proc $gui1
Start-Sleep -Seconds 2
$pidAliveAfterClose = if ($pidBefore) { [bool](Get-Process -Id $pidBefore -ErrorAction SilentlyContinue) } else { $false }
$devtoolsAlive = Test-Port $portBefore

# 重开：应复用同一个内核（pid 不变），并且画面重新有帧
Invoke-Ab @('--chrome', $Chrome, '--space', 's5gui', 'open', "http://127.0.0.1:$LocalPort/clock") | Out-Null
$gui2 = Start-Gui -SpaceName 's5gui'
$state2 = (Get-Api '/api/state') | ConvertFrom-Json
$frames2a = if ($state2) { [int]$state2.frames } else { 0 }
Start-Sleep -Seconds 2
$state2b = (Get-Api '/api/state') | ConvertFrom-Json
$frames2b = if ($state2b) { [int]$state2b.frames } else { 0 }
$after = Invoke-Ab @('--json', '--chrome', $Chrome, 'space', 'list')
$pidAfter = $null
if ($after.Json) {
    $row2 = @($after.Json.spaces | Where-Object { $_.name -eq 's5gui' })[0]
    if ($row2) { $pidAfter = [int]$row2.pid }
}
$reopenOk = ($pidBefore -gt 0) -and ($pidBefore -eq $pidAfter) -and $pidAliveAfterClose -and `
    $devtoolsAlive -and ($frames2b -gt $frames2a) -and ($state2b.url -like '*clock*')
Write-Result '判据 4: 关闭 GUI 不杀 Space 进程，重开恢复视图（同一内核 pid）' $reopenOk `
    ("关闭前 pid={0} port={1}；关闭 GUI 后进程还在={2} 端口还在={3}；重开后 pid={4} 帧 {5}->{6} url={7}" -f `
        $pidBefore, $portBefore, $pidAliveAfterClose, $devtoolsAlive, $pidAfter, $frames2a, $frames2b, $state2b.url)

# --- 收尾 -------------------------------------------------------------------

Stop-Gui -Proc $gui2
Invoke-Ab @('--chrome', $Chrome, 'space', 'close', 's5gui') | Out-Null
if ($ts -and -not $ts.HasExited) { Stop-Process -Id $ts.Id -Force -ErrorAction SilentlyContinue }

Write-Host ""
if ($script:Failures -eq 0) {
    Write-Host "验收结果：S5 四条判据全部通过" -ForegroundColor Green
    exit 0
} else {
    Write-Host ("验收结果：{0} 条失败" -f $script:Failures) -ForegroundColor Red
    exit 1
}
