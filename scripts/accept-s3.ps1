<#
    S3 验收脚本 —— 逐条断言 PLAN.md 里 S3 的四条判据。

    用法（.22 上，经 schtasks /IT 的交互会话启动；本机用 scripts/accept-22.sh s3 触发）：
        powershell -NoProfile -ExecutionPolicy Bypass -File scripts\accept-s3.ps1
        可选：-Exe <path> -Edge <path> -LocalPort <port> -RealSite <base-url>

    退出码：0 = 四条判据全部通过；1 = 至少一条失败。

    判据 3 的口径（照 PLAN.md 原文）：
      * 真实站点登录态走 Plan B：在自有 Space 里登录一次，Cookie 落在 Space 自己的
        profile 里；然后把 cookie 导出/导入到另一个 Space，页面直接是登录态。
      * 「用本地可控站点做确定断言」：本脚本起一个 127.0.0.1 的确定性站点，
        /login 种 HttpOnly cookie、/me 只认这个 cookie，用来证明导入的确实是登录态。
      * Edge 145 的 app-bound 可解性单独用 `cookies probe` 实测并打印，结论写进
        reports/S3.md（解不开是数据，不影响判据 3 —— PLAN.md 已写明此时走 Plan B）。
#>
[CmdletBinding()]
param(
    [string]$Exe = '',
    [string]$Edge = 'C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe',
    [int]$LocalPort = $(if ($env:AB_PORT_S3) { [int]$env:AB_PORT_S3 } elseif ($env:AB_LOCAL_PORT) { [int]$env:AB_LOCAL_PORT } else { 18099 }),
    [string]$RealSite = 'https://quotes.toscrape.com'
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

$workDir = Join-Path $env:TEMP 'ab-s3-accept'
New-Item -ItemType Directory -Force $workDir | Out-Null
$spaces = @('s3a', 's3b', 's3c')

Write-Host ""
Write-Host "agent-browser S3 验收" -ForegroundColor Cyan
Write-Host "  exe      : $Exe"
Write-Host "  kernel   : $Edge"
Write-Host "  local    : http://127.0.0.1:$LocalPort"
Write-Host "  real site: $RealSite"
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

    return [pscustomobject]@{
        Code = $code
        Raw  = "$out"
        Out  = ("$out").Trim()
        Err  = ("$err").Trim()
    }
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

function Close-Spaces {
    foreach ($n in $spaces) {
        Invoke-Ab @('--chrome', $Edge, 'space', 'close', $n, '--purge') | Out-Null
    }
}

function Get-CookieList {
    param([string]$Space)
    $r = Get-AbJson @('--chrome', $Edge, '--json', '--space', $Space, 'cookies', 'list', '--show-values')
    if ($r.Json) { return $r.Json }
    return $null
}

# --- 准备：清场 + 起本地确定性站点 -----------------------------------------

Close-Spaces
$tsProc = Start-Process -FilePath $Exe -ArgumentList @('testserver', '--port', "$LocalPort") -PassThru -WindowStyle Hidden
for ($i = 0; $i -lt 40; $i++) {
    if (Test-Port $LocalPort) { break }
    Start-Sleep -Milliseconds 200
}
if (-not (Test-Port $LocalPort)) { throw "本地确定性站点没起来（端口 $LocalPort）" }

# 三个 Space **同时**创建（Start-Job 真并发），验证端口/pids 不会撞车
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
foreach ($n in $spaces) {
    if (-not $created.ContainsKey($n) -or -not $created[$n].ok) {
        Write-Host ("space new {0} 失败（并发）" -f $n) -ForegroundColor Red
    }
}

$nonces = @{}
foreach ($n in $spaces) { $nonces[$n] = ("{0}-{1}" -f $n, ([guid]::NewGuid().ToString('N').Substring(0, 12))) }

# 三个 Space 同时打开同一站点并种标记 cookie（真并发写，随后交叉校验）
$jobs = @()
foreach ($n in $spaces) {
    $url = "http://127.0.0.1:$LocalPort/set?name=tag_$n&value=$($nonces[$n])"
    $jobs += Start-Job -ScriptBlock {
        param($ab, $edge, $n, $url)
        & $ab --chrome $edge --space $n open $url 2>$null | Out-Null
    } -ArgumentList $Exe, $Edge, $n, $url
}
$jobs | Wait-Job | Out-Null
$jobs | Remove-Job

# --- 判据 2：space list 的 pid / 端口 / 标签数 / 运行时长 -------------------

$list = Get-AbJson @('--chrome', $Edge, '--json', 'space', 'list')
$rows = @()
if ($list.Json -and $list.Json.spaces) { $rows = @($list.Json.spaces | Where-Object { $spaces -contains $_.name }) }
$ports = @($rows | ForEach-Object { [int]$_.port })
$pids = @($rows | ForEach-Object { [int]$_.pid })
$fieldsOk = ($rows.Count -eq 3)
$fieldsOk = $fieldsOk -and (@($rows | Where-Object {
    -not $_.alive -or [int]$_.pid -le 0 -or [int]$_.port -le 0 -or [int]$_.tabs -lt 1
}).Count -eq 0)
$distinctOk = (($ports | Sort-Object -Unique).Count -eq 3) -and (($pids | Sort-Object -Unique).Count -eq 3)
Write-Result '判据 2: space list 显示 pid/端口/标签数/运行时长，且 3 个 Space 的端口、pid 互不相同' ($fieldsOk -and $distinctOk) `
    (("rows={0}; 并发创建 3 个 Space 用时 {1:0.0}s; " -f $rows.Count, $swCreate.Elapsed.TotalSeconds) + (($rows | ForEach-Object { "{0}: pid={1} port={2} tabs={3} uptime={4}" -f $_.name, $_.pid, $_.port, $_.tabs, $_.uptime }) -join ' | '))
Write-Host ""
Write-Host "space list 原始输出:" -ForegroundColor DarkGray
Invoke-Ab @('--chrome', $Edge, 'space', 'list') | ForEach-Object { Write-Host $_.Out }
Write-Host ""

# --- 判据 1：3 Space 同站点并行，cookie 100% 不串 ---------------------------

$ownOk = $true
$bleed = @()
$cookieDump = @{}
foreach ($n in $spaces) {
    $c = Get-CookieList -Space $n
    $cookieDump[$n] = $c
    $values = @()
    if ($c -and $c.cookies) { $values = @($c.cookies | ForEach-Object { [string]$_.value }) }
    if (-not ($values -contains $nonces[$n])) { $ownOk = $false }
    foreach ($other in $spaces) {
        if ($other -ne $n -and ($values -contains $nonces[$other])) {
            $bleed += ("{0} 里出现了 {1} 的标记" -f $n, $other)
        }
    }
}
Write-Result '判据 1: 3 个 Space 并行访问同一站点，各自 cookie 独立（交叉校验 0 串）' ($ownOk -and $bleed.Count -eq 0) `
    ("各自标记都在={0}; 串号={1}" -f $ownOk, $(if ($bleed.Count -eq 0) { '0 条' } else { $bleed -join '; ' }))

# --- 判据 4：3 Space 空闲常驻内存 < 2.5 GB ----------------------------------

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

Start-Sleep -Seconds 3
$memRows = @()
$memTotal = 0.0
foreach ($n in $spaces) {
    $statePath = Join-Path $abHome ("spaces\{0}.json" -f $n)
    $rootPid = 0
    if (Test-Path $statePath) {
        try { $rootPid = [int](Get-Content -LiteralPath $statePath -Raw -Encoding UTF8 | ConvertFrom-Json).pid } catch { $rootPid = 0 }
    }
    $mb = Get-TreeWorkingSetMb -RootPid $rootPid
    $memRows += [pscustomobject]@{ Space = $n; Pid = $rootPid; Mb = $mb }
    $memTotal += $mb
}
# 读不到任何一个 pid 就等于没测到，不能当成 0 MB「通过」（多 HOME 环境下踩过：
# 状态文件读错了目录，三个 Space 全是 0 MB，判据被静默放行）。
$missingPid = @($memRows | Where-Object { $_.Pid -le 0 })
$memOk = ($memTotal -gt 0) -and ($missingPid.Count -eq 0) -and ($memTotal -lt 2500)
Write-Result '判据 4: 3 个 Space 空闲常驻内存 < 2.5 GB' $memOk `
    (("{0} MB 合计（" -f [math]::Round($memTotal, 1)) + (($memRows | ForEach-Object { "{0}={1}MB" -f $_.Space, $_.Mb }) -join ', ') + `
        $(if ($missingPid.Count) { "；未取到 pid: " + (($missingPid | ForEach-Object { $_.Space }) -join ',') } else { '' }) + "）")

# --- 判据 3a：本地确定性站点 —— 登录态导出/导入 -----------------------------

$s3aMe = $null
Invoke-Ab @('--chrome', $Edge, '--space', 's3a', 'open', "http://127.0.0.1:$LocalPort/login?user=alice") | Out-Null
$meA = Get-AbJson @('--chrome', $Edge, '--json', '--space', 's3a', 'evaluate', 'document.body.innerText')
if ($meA.Json) { $s3aMe = [string]$meA.Json.value }

$localExport = Join-Path $workDir 'local-cookies.json'
$exp = Get-AbJson @('--chrome', $Edge, '--json', '--space', 's3a', 'cookies', 'export', '-o', $localExport, '--domain', '127.0.0.1')
$imp = Get-AbJson @('--chrome', $Edge, '--json', '--space', 's3b', 'cookies', 'import', '--from', "file:$localExport")

Invoke-Ab @('--chrome', $Edge, '--space', 's3b', 'open', "http://127.0.0.1:$LocalPort/me") | Out-Null
$meB = Get-AbJson @('--chrome', $Edge, '--json', '--space', 's3b', 'evaluate', 'document.body.innerText')
Invoke-Ab @('--chrome', $Edge, '--space', 's3c', 'open', "http://127.0.0.1:$LocalPort/me") | Out-Null
$meC = Get-AbJson @('--chrome', $Edge, '--json', '--space', 's3c', 'evaluate', 'document.body.innerText')

$loginA = $s3aMe -and $s3aMe.Contains('"user":"alice"')
$loginB = $meB.Json -and ([string]$meB.Json.value).Contains('"user":"alice"')
$notC = $meC.Json -and ([string]$meC.Json.value).Contains('"logged_in":false')
Write-Result '判据 3a: 本地确定性站点上，登录 cookie 导出→导入后另一个 Space 直接是登录态' ($loginA -and $loginB -and $notC) `
    ("A 登录={0}; B /me={1}; C /me={2}; export={3} 条 import写入={4} 回读={5}" -f `
        $loginA, $meB.Json.value, $meC.Json.value, `
        $(if ($exp.Json) { $exp.Json.count } else { 'n/a' }), `
        $(if ($imp.Json) { $imp.Json.injected } else { 'n/a' }), `
        $(if ($imp.Json) { $imp.Json.verified } else { 'n/a' }))

# 登录态持久化：关掉 Space（保留 profile）再起回来，仍然登录
Invoke-Ab @('--chrome', $Edge, 'space', 'close', 's3b') | Out-Null
$restart = Get-AbJson @('--chrome', $Edge, '--headless', '--json', 'space', 'new', 's3b')
Invoke-Ab @('--chrome', $Edge, '--space', 's3b', 'open', "http://127.0.0.1:$LocalPort/me") | Out-Null
$meB2 = Get-AbJson @('--chrome', $Edge, '--json', '--space', 's3b', 'evaluate', 'document.body.innerText')
$persistOk = ($restart.Json -and $restart.Json.ok) -and $meB2.Json -and ([string]$meB2.Json.value).Contains('"user":"alice"')
Write-Result '判据 3b: Space 关闭再启动（保留 profile）后登录态仍在' $persistOk `
    ("/me={0}" -f $(if ($meB2.Json) { $meB2.Json.value } else { 'n/a' }))

# --- 判据 3c：真实站点 —— 在自有 Space 登录一次（Plan B），再导出/导入 -------

$realOk = $false
$realDetail = ''
$siteLogin = $RealSite.TrimEnd('/') + '/login'
$dom = ([uri]$RealSite).Host

Invoke-Ab @('--chrome', $Edge, '--space', 's3a', 'open', $siteLogin) | Out-Null
Invoke-Ab @('--chrome', $Edge, '--space', 's3a', 'type', 'input#username', 'demo') | Out-Null
Invoke-Ab @('--chrome', $Edge, '--space', 's3a', 'type', 'input#password', 'demo') | Out-Null
# 提交控件在不同站点上是 <input type=submit> 或 <button>，按顺序试到成功为止
$clicked = $false
foreach ($sel in @('input[type=submit]', 'button[type=submit]', 'button')) {
    $r = Get-AbJson @('--chrome', $Edge, '--space', 's3a', 'click', $sel)
    if ($r.Code -eq 0) { $clicked = $true; break }
}
$loggedA = $null
for ($i = 0; $i -lt 6; $i++) {
    Start-Sleep -Seconds 1
    $probeLogin = Get-AbJson @('--chrome', $Edge, '--json', '--space', 's3a', 'evaluate', "document.body.innerText.includes('Logout')")
    if ($probeLogin.Json -and $probeLogin.Json.value -eq $true) { $loggedA = $probeLogin; break }
}
if (-not $loggedA) { $loggedA = $probeLogin }

$realExport = Join-Path $workDir 'real-cookies.json'
$realExp = Get-AbJson @('--chrome', $Edge, '--json', '--space', 's3a', 'cookies', 'export', '-o', $realExport, '--domain', $dom)
$realImp = Get-AbJson @('--chrome', $Edge, '--json', '--space', 's3b', 'cookies', 'import', '--from', "file:$realExport")

Invoke-Ab @('--chrome', $Edge, '--space', 's3b', 'open', ($RealSite.TrimEnd('/') + '/')) | Out-Null
$loggedB = Get-AbJson @('--chrome', $Edge, '--json', '--space', 's3b', 'evaluate', "document.body.innerText.includes('Logout')")
Invoke-Ab @('--chrome', $Edge, '--space', 's3c', 'open', ($RealSite.TrimEnd('/') + '/')) | Out-Null
$loggedC = Get-AbJson @('--chrome', $Edge, '--json', '--space', 's3c', 'evaluate', "document.body.innerText.includes('Logout')")

if ($realExp.Json -and $realImp.Json) {
    $realOk = ($loggedA.Json.value -eq $true) -and ($loggedB.Json.value -eq $true) -and ($loggedC.Json.value -eq $false) -and
              ([int]$realExp.Json.count -gt 0) -and ([int]$realImp.Json.verified -gt 0)
}
$realDetail = ("{0}: A 登录={1} 导出={2} 条 → B 导入={3} 回读={4} 条 → B 登录={5} / C 登录={6}" -f `
    $dom, $(if ($loggedA.Json) { $loggedA.Json.value } else { 'n/a' }), `
    $(if ($realExp.Json) { $realExp.Json.count } else { 'n/a' }), `
    $(if ($realImp.Json) { $realImp.Json.injected } else { 'n/a' }), `
    $(if ($realImp.Json) { $realImp.Json.verified } else { 'n/a' }), `
    $(if ($loggedB.Json) { $loggedB.Json.value } else { 'n/a' }), `
    $(if ($loggedC.Json) { $loggedC.Json.value } else { 'n/a' }))
Write-Result '判据 3c: 真实站点在自有 Space 登录一次（Plan B），cookie 导出→导入后另一 Space 直接登录' $realOk $realDetail

# --- 诊断：Edge 145 的 app-bound 可解性（实测，不算判据） --------------------

$probe = Get-AbJson @('--json', 'cookies', 'probe', '--from', 'edge')
if ($probe.Json -and $probe.Json.profiles) {
    $p = @($probe.Json.profiles)[0]
    Write-Host ""
    Write-Host "诊断：Edge cookie 库实测" -ForegroundColor Cyan
    Write-Host ("  行数={0} 方案={1} 解密成功={2} 失败={3} 过期={4} app_bound_key={5} key={6}" -f `
        $p.total, ($p.scheme_counts | ConvertTo-Json -Compress), $p.decrypted, $p.failed, $p.expired, `
        $p.app_bound_key_present, $p.key_source)
    foreach ($f in @($p.failures)) { if ($f) { Write-Host ("  失败样本: {0}" -f $f) } }
    Write-Host ""
}

# --- 收尾 -------------------------------------------------------------------

Close-Spaces
if ($tsProc -and -not $tsProc.HasExited) { Stop-Process -Id $tsProc.Id -Force -ErrorAction SilentlyContinue }

Write-Host ""
if ($script:Failures -eq 0) {
    Write-Host "验收结果：S3 四条判据全部通过" -ForegroundColor Green
    exit 0
} else {
    Write-Host ("验收结果：{0} 条失败" -f $script:Failures) -ForegroundColor Red
    exit 1
}
