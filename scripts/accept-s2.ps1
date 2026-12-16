<#
    S2 验收脚本 —— 逐条断言 PLAN.md 里 S2 的四条判据（外加三条行为附加项）。

    用法（.22 上，经 schtasks /IT 的交互会话启动；本机用 scripts/accept-22.sh s2 触发）：
        powershell -NoProfile -ExecutionPolicy Bypass -File scripts\accept-s2.ps1
        可选：-Exe <path>  -Space <name>  -Budget 0.15

    退出码：0 = 四条判据（含附加项）全部通过；1 = 至少一条失败。

    判据 1 的两个口径（必须一起看，别只挑好看的那个）：
      * 「literal」= PLAN.md 字面：快照 token 数（chars/4）≤ 原始 outerHTML 的**字符数** × 15%
        ⇒ 等价于 快照字符数 / outerHTML 字符数 ≤ 60%
      * 「strict」= token vs token：快照字符数 / outerHTML 字符数 ≤ 15%
    判据按 literal 判（那是 PLAN.md 与任务书上的原文），strict 一并打印出来做对照。
#>
[CmdletBinding()]
param(
    [string]$Exe = '',
    [string]$Space = 'accept-s2',
    [double]$Budget = 0.15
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

$spaFixture = Join-Path $repoRoot 'tests\fixtures\spa.html'
$formFixture = Join-Path $repoRoot 'tests\fixtures\form.html'
$annotationsPath = Join-Path $repoRoot 'tests\fixtures\s2-annotations.json'
foreach ($p in @($spaFixture, $formFixture, $annotationsPath)) {
    if (-not (Test-Path $p)) { throw "夹具不存在: $p" }
}

$stateFile = Join-Path $abHome ("spaces\{0}.json" -f $Space)
$profileHint = 'agent-browser\profiles'

Write-Host ""
Write-Host "agent-browser S2 验收" -ForegroundColor Cyan
Write-Host "  exe    : $Exe"
Write-Host "  space  : $Space"
Write-Host "  budget : $Budget（literal 口径：快照 chars/4 <= outerHTML chars * budget）"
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

    # Raw 不做 trim：判据 1 要按「实际输出长度」算，trim 会偷偷改掉测量值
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

function Get-SpaceState {
    if (-not (Test-Path $stateFile)) { return $null }
    try { return (Get-Content -LiteralPath $stateFile -Raw -Encoding UTF8 | ConvertFrom-Json) } catch { return $null }
}

function Test-Devtools {
    param([int]$Port)
    if ($Port -le 0) { return $false }
    $client = New-Object System.Net.Sockets.TcpClient
    try {
        $iar = $client.BeginConnect('127.0.0.1', $Port, $null, $null)
        if (-not $iar.AsyncWaitHandle.WaitOne(1200)) { return $false }
        $client.EndConnect($iar)
        return $true
    } catch { return $false } finally { $client.Close() }
}

function Stop-SpaceKernel {
    param([int]$Port)
    $killed = @()
    $state = Get-SpaceState
    if ($state -and $state.pid) {
        Stop-Process -Id $state.pid -Force -ErrorAction SilentlyContinue
        $killed += [int]$state.pid
    }
    Start-Sleep -Milliseconds 600
    if (Test-Devtools -Port $Port) {
        $procs = @(Get-CimInstance Win32_Process -Filter "Name='chrome.exe' OR Name='msedge.exe'" |
            Where-Object { $_.CommandLine -and $_.CommandLine -like "*$profileHint*" })
        foreach ($p in $procs) {
            Stop-Process -Id $p.ProcessId -Force -ErrorAction SilentlyContinue
            $killed += [int]$p.ProcessId
        }
        Start-Sleep -Milliseconds 600
    }
    return $killed
}

function Squash {
    param([string]$s)
    if ($null -eq $s) { return '' }
    return ($s -replace '[\s\u00a0\u200b-\u200f]+', ' ').Trim()
}

# --- 基准站点 + 人工标注 ----------------------------------------------------

$annotations = Get-Content -LiteralPath $annotationsPath -Raw -Encoding UTF8 | ConvertFrom-Json
$sites = @(
    @{ name = 'example';    url = 'https://example.com/' },
    @{ name = 'hackernews'; url = 'https://news.ycombinator.com/' },
    @{ name = 'wikipedia';  url = 'https://zh.wikipedia.org/wiki/Wikipedia:%E9%A6%96%E9%A1%B5' },
    @{ name = 'bing';       url = 'https://www.bing.com/search?q=agent+browser+automation' },
    @{ name = 'github';     url = 'https://github.com/login' }
)

# 采一次页面：比例里用到的「html 长度 / 文本长度 / stats」必须来自**同一次快照**。
#
# 现在的口径（换内核后改的，理由见 reports/S2.md 第 12 节）：文本长度取 JSON 自带的
# `text` 字段（引擎在同一次 snapshot 里同时给出 text 与 stats.totalChars），
# 这样 `text == totalChars` 是「同一次采集的自洽性」断言。
# 再单独跑一次 `--format text` 只用来做**信息性**对照（它和前一次 JSON 是两次采集，
# 像 bing 这种 live tile 页面两次之间本来就可能变，拿它当判据会随页面抖动误判）。
function Get-PageSnapshot {
    # `-MinRefs`：页面「还没渲染出主体结构」时的重试门槛。实测 github 登录页在连续
    # 快速加载（判据 1 刚跑完 5 个站点、判据 2 立刻重开）偶尔只采到 3 个可交互元素
    # （正常 15-20），隔一会儿再开就恢复——是页面自身未稳定，不是引擎漏采。
    # 低于门槛时重新 open 再采，最多重试 $Retries 次；**断言本身不放宽**。
    param([string]$Url, [int]$MinRefs = 0, [int]$Retries = 0, [int]$RetryDelayMs = 1500)
    $attempt = 0
    while ($true) {
    $open = Invoke-Ab @('open', $Url, '--space', $Space)
    Start-Sleep -Milliseconds 300
    $j = Get-AbJson @('snapshot', '--space', $Space, '--format', 'json')
    if ($MinRefs -gt 0 -and $j.Json -and $j.Json.stats) {
        $refs = [int]$j.Json.stats.refs
        if ($refs -lt $MinRefs -and $attempt -lt $Retries) {
            $attempt++
            Write-Host ("      [retry] {0}: refs={1} < {2}，{3}ms 后重开重采（第 {4}/{5} 次）" -f $Url, $refs, $MinRefs, $RetryDelayMs, $attempt, $Retries) -ForegroundColor DarkYellow
            Start-Sleep -Milliseconds $RetryDelayMs
            continue
        }
    }
    break
    }
    $t = Invoke-Ab @('snapshot', '--space', $Space, '--format', 'text')
    $textFromJson = ''
    if ($j.Json -and $null -ne $j.Json.text) { $textFromJson = [string]$j.Json.text }
    return [pscustomobject]@{
        OpenCode      = $open.Code
        Code          = $j.Code
        Json          = $j.Json
        Raw           = $j.Raw
        Err           = ($j.Err + ' ' + $t.Err).Trim()
        TextLen       = $textFromJson.Length
        TextRaw       = $textFromJson
        TextCallLen   = $t.Raw.Length
        TextCallSame  = ($t.Raw -eq $textFromJson)
        Settle        = $(if ($j.Json -and $j.Json.stats -and $j.Json.stats.settle) { $j.Json.stats.settle } else { $null })
        Retries       = $attempt
    }
}

# --- 判据 1：体积压缩比 -----------------------------------------------------

Write-Host "--- 判据 1：5 个基准站点的体积比 ---" -ForegroundColor Cyan
$volumeRows = @()
$volumeOk = $true
foreach ($site in $sites) {
    $json = Get-PageSnapshot -Url $site.url
    if (-not $json.Json -or -not $json.Json.stats) {
        $volumeOk = $false
        $volumeRows += ("{0}: 采集失败 open={1} snap={2} err={3}" -f $site.name, $json.OpenCode, $json.Code, $json.Err)
        continue
    }
    $htmlChars = [int]$json.Json.stats.html
    $textChars = [int]$json.TextLen
    $statChars = [int]$json.Json.stats.totalChars
    $tokSnapshot = $textChars / 4.0
    $literal = if ($htmlChars -gt 0) { $tokSnapshot / $htmlChars } else { 1.0 }
    $strict = if ($htmlChars -gt 0) { $textChars / $htmlChars } else { 1.0 }
    $ok = ($literal -le $Budget) -and ($textChars -eq $statChars) -and ($json.OpenCode -eq 0)
    if (-not $ok) { $volumeOk = $false }
    $settleText = if ($json.Settle) { ('稳定={0}/{1}ms/' -f $json.Settle.stable, $json.Settle.elapsed_ms) } else { '稳定=?' }
    $volumeRows += ("{0}: html={1} chars={2} literal={3:P2} strict={4:P2} emitted={5} refs={6} ms={7} truncated={8} stats一致={9} {10}text命令一致={11} => {12}" -f `
        $site.name, $htmlChars, $textChars, $literal, $strict, $json.Json.stats.emitted, $json.Json.stats.refs, $json.Json.stats.ms, $json.Json.stats.truncated, ($textChars -eq $statChars), $settleText, $json.TextCallSame, $(if ($ok) { 'PASS' } else { 'FAIL' }))
}
Write-Result '判据 1: 5 个站点快照文本 token(chars/4) <= outerHTML 长度 * 15%' $volumeOk ($volumeRows -join "`n       ")

# --- 判据 2：关键元素召回率 -------------------------------------------------

Write-Host "--- 判据 2：人工标注的关键可交互元素召回率 ---" -ForegroundColor Cyan
$recallOk = $true
$recallRows = @()
foreach ($site in $sites) {
    $ann = $annotations.sites.($site.name)
    if (-not $ann) { $recallOk = $false; $recallRows += ("{0}: 没有标注" -f $site.name); continue }
    # 期望结构量 = 标注条数（页面至少要能装下这些元素）；低于它就当作「还没渲染完」重采。
    # 只在标注数 >= 10 时启用：标注集小于 10 的站点（example.com 全页只有 1 个 <a>）
    # 本身就是「可交互元素很少」的页面，refs 小于标注数是常态，重试纯属浪费。
    $minRefs = if (@($ann).Count -ge 10) { @($ann).Count } else { 0 }
    $snap = Get-PageSnapshot -Url $site.url -MinRefs $minRefs -Retries 2
    if (-not $snap.Json) {
        $recallOk = $false
        $recallRows += ("{0}: 采集失败 snap={1} err={2}" -f $site.name, $snap.Code, $snap.Err)
        continue
    }
    $nodes = @($snap.Json.nodes)
    $total = @($ann).Count
    $hit = 0
    $miss = @()
    foreach ($a in $ann) {
        $wantRole = [string]$a.role
        # 可选的 `roles`：同一控件在不同版式下会拿到不同的（但都正确的）ARIA 角色，
        # 例如 bing 的搜索框有时是 <input type=search>（searchbox）、有时是
        # <textarea>（textbox）—— searchbox 本来就是 ARIA 里 textbox 的子类。
        # 标注里显式列出可选角色，等于把「这是什么控件」写准，不是放宽召回率。
        $wantRoles = @($wantRole)
        if ($a.roles) { $wantRoles = @($a.roles | ForEach-Object { [string]$_ }) }
        $wantName = Squash ([string]$a.name)
        $mode = if ($a.match) { [string]$a.match } else { 'exact' }
        $found = $false
        foreach ($n in $nodes) {
            if ($wantRoles -notcontains ([string]$n.role)) { continue }
            $haveName = Squash ([string]$n.name)
            if ($mode -eq 'contains') {
                if ($haveName.ToLower().Contains($wantName.ToLower())) { $found = $true; break }
            } else {
                if ($haveName.ToLower() -eq $wantName.ToLower()) { $found = $true; break }
            }
        }
        if ($found) { $hit++ } else { $miss += ("{0} ""{1}""({2})" -f ($wantRoles -join '|'), $wantName, $mode) }
    }
    $rate = if ($total -gt 0) { $hit / [double]$total } else { 0 }
    $pageRefs = [int]$snap.Json.stats.refs
    # 「每站点 >=10 个标注」这条：如果页面本身就没有 10 个可交互元素（example.com
    # 只有一个 <a>），标注集只能等于该站全集，这时按『标注数不足』判失败没有意义，
    # 但仍用同一公式（hits/total）算召回率，并打出 NOTE 说明豁免理由。
    $enoughAnnotations = ($total -ge 10)
    $pageTooSmall = ($pageRefs -lt 10)
    $exempt = (-not $enoughAnnotations) -and $pageTooSmall
    $ok = ($rate -ge 0.95) -and ($enoughAnnotations -or $exempt)
    if (-not $ok) { $recallOk = $false }
    $line = ("{0}: 命中 {1}/{2} = {3:P1}（页面可交互元素 {4} 个）=> {5}" -f $site.name, $hit, $total, $rate, $pageRefs, $(if ($ok) { 'PASS' } else { 'FAIL' }))
    if ($exempt) { $line += ("  [NOTE] 该页只有 {0} 个可交互元素，标注集已等于全集，10 条下限豁免" -f $pageRefs) }
    if ($miss.Count -gt 0) { $line += ("  未命中: " + ($miss -join ' | ')) }
    $recallRows += $line
}
Write-Result '判据 2: 每站点 >=10 个必须出现的关键元素，召回率 >= 95%' $recallOk ($recallRows -join "`n       ")

# --- 判据 3：连续两次 snapshot 的 ref 稳定性 --------------------------------

Write-Host "--- 判据 3：连续两次 snapshot，ref 与元素一一对应（不漂移） ---" -ForegroundColor Cyan
# 判什么、不判什么（换内核 Edge→Chrome 后重写过的口径，理由见 reports/S2.md 第 12 节）：
#   判 = ref 与**元素身份**的一一对应：每个快照里 ref 无重复（bijection）、
#        没有指向已脱离文档的死 ref、同一文档内 epoch 不变（没有整表重编号）、
#        且两次快照里都存在的 ref 仍然指向**同一个元素**。
#   不判 = 元素**内容**是否逐字节相同。动态页（bing 的 live tile / 轮播、HN 的
#        分数与时间、github 的验证码）本来就在变，元素内容变化不是「ref 漂移」。
#        这类变化照旧打印出来，但不作为判据 —— 之前拿「元素签名里含 outerHTML
#        长度 + innerText 片段」的整表相等去判，等于要求动态页不许更新。
$identityProbe = (Get-Content -LiteralPath (Join-Path $PSScriptRoot 'probe-ref-identity.js') -Raw).Trim()
$contentProbe = (Get-Content -LiteralPath (Join-Path $PSScriptRoot 'probe-stability.js') -Raw).Trim()

function ConvertFrom-RefMap {
    param([string]$Map)
    $table = @{}
    foreach ($pair in ([string]$Map).Split(',')) {
        if (-not $pair) { continue }
        $i = $pair.IndexOf(':')
        if ($i -gt 0) { $table[$pair.Substring(0, $i)] = $pair.Substring($i + 1) }
    }
    return $table
}

$stableOk = $true
$stableRows = @()
foreach ($site in $sites) {
    $open = Invoke-Ab @('open', $site.url, '--space', $Space)
    Start-Sleep -Milliseconds 300
    # 顺序很重要：先 snapshot（引擎是 snapshot / click 时才注入的），再读 ref 表。
    $s1 = Get-AbJson @('snapshot', '--space', $Space, '--format', 'json')
    $t1 = Invoke-Ab @('snapshot', '--space', $Space, '--format', 'text')
    $p1 = Get-AbJson @('evaluate', $identityProbe, '--space', $Space, '--json')
    $c1 = Get-AbJson @('evaluate', $contentProbe, '--space', $Space, '--json')
    $s2 = Get-AbJson @('snapshot', '--space', $Space, '--format', 'json')
    $t2 = Invoke-Ab @('snapshot', '--space', $Space, '--format', 'text')
    $p2 = Get-AbJson @('evaluate', $identityProbe, '--space', $Space, '--json')
    $c2 = Get-AbJson @('evaluate', $contentProbe, '--space', $Space, '--json')

    $ok = $true
    $notes = @()
    # 采集失败要能看懂：把每一次调用的退出码和非空的一方（stdout/stderr）都打出来，
    # 否则只会看到一句「采集失败 s1=null」，查不出是引擎没注入还是内核掉了。
    $bad = @()
    foreach ($pair in @(
        @{ n = 's1(snapshot json)'; r = $s1 }, @{ n = 't1(snapshot text)'; r = $t1 },
        @{ n = 'p1(identity)'; r = $p1 }, @{ n = 's2(snapshot json)'; r = $s2 },
        @{ n = 't2(snapshot text)'; r = $t2 }, @{ n = 'p2(identity)'; r = $p2 })) {
        $r = $pair.r
        $empty = (-not $r.Out)
        if ($r.Code -ne 0 -or $empty) {
            $msg = if ($r.Err) { $r.Err } else { $r.Out }
            $msg = ($msg -replace "`r?`n", ' / ')
            if ($msg.Length -gt 400) { $msg = $msg.Substring($msg.Length - 400) }
            $bad += ("{0} code={1}{2} :: {3}" -f $pair.n, $r.Code, $(if ($empty) { ' stdout空' } else { '' }), $msg)
        }
    }
    if (-not $s1.Json -or -not $s2.Json -or -not $p1.Json -or -not $p2.Json -or -not $p1.Json.value -or -not $p2.Json.value) {
        $ok = $false
        $notes += ("采集失败: " + ($bad -join ' || '))
    }
    else {
        $v1 = $p1.Json.value
        $v2 = $p2.Json.value
        $distinct = ([int]$v1.distinct -eq [int]$v1.refs) -and ([int]$v2.distinct -eq [int]$v2.refs)
        $noDup = ([int]$v1.dup -eq 0) -and ([int]$v2.dup -eq 0)
        $noDead = ([int]$v1.dead -eq 0) -and ([int]$v2.dead -eq 0)
        $sameDoc = ([string]$v1.docId -eq [string]$v2.docId)
        $sameEpoch = ([int]$v1.epoch -eq [int]$v2.epoch)
        # 快照要和引擎自己算的 ref 表对上 —— 但**不能要求数量相等**：snapshot 与随后的
        # 探针是两次独立的 JS 执行，动态页（bing 搜索页在加载尾部还会追加元素）中间会长元素。
        # 正确的自洽性断言：「快照里出现过的每个 ref，探针的 ref 表里都必须有」。
        # 探针多出来的（比快照新的元素）不算漂移，但快照有、探针没有 = 看的不是一回事。
        # 实测（S2 §13）：bing 的数量会 73→75 抖动，数量相等会稳定误判。
        $snapRefs1 = @($s1.Json.nodes | Where-Object { $_.ref } | ForEach-Object { [string]$_.ref })
        $snapRefs2 = @($s2.Json.nodes | Where-Object { $_.ref } | ForEach-Object { [string]$_.ref })
        $mapIds1 = @(([string]$v1.map).Split(',') | Where-Object { $_ } | ForEach-Object { $_.Split(':')[0] })
        $mapIds2 = @(([string]$v2.map).Split(',') | Where-Object { $_ } | ForEach-Object { $_.Split(':')[0] })
        $agree1 = ($snapRefs1.Count -eq [int]$s1.Json.stats.refs) -and
                  (@($snapRefs1 | Where-Object { $mapIds1 -notcontains $_ }).Count -eq 0)
        $agree2 = ($snapRefs2.Count -eq [int]$s2.Json.stats.refs) -and
                  (@($snapRefs2 | Where-Object { $mapIds2 -notcontains $_ }).Count -eq 0)
        # 交集里的每个 ref 必须仍然指向同一个元素（身份令牌相同）
        $m1 = ConvertFrom-RefMap ([string]$v1.map)
        $m2 = ConvertFrom-RefMap ([string]$v2.map)
        $common = @($m1.Keys | Where-Object { $m2.ContainsKey($_) })
        $moved = @($common | Where-Object { $m1[$_] -ne $m2[$_] })
        $identityOk = ($moved.Count -eq 0)
        $textSame = ($t1.Raw -eq $t2.Raw)
        # 内容侧的变化（只记录，不判）：签名整表里有多少条 ref 的内容变了
        $contentChanged = -1
        if ($c1.Json -and $c2.Json -and $c1.Json.value -and $c2.Json.value) {
            $sig1 = ConvertFrom-RefMap ([string]$c1.Json.value.map)
            $sig2 = ConvertFrom-RefMap ([string]$c2.Json.value.map)
            $contentChanged = @($sig1.Keys | Where-Object { $sig2.ContainsKey($_) -and $sig1[$_] -ne $sig2[$_] }).Count
        }
        $ok = $distinct -and $noDup -and $noDead -and $sameDoc -and $sameEpoch -and $agree1 -and $agree2 -and $identityOk
        $notes += ("refs={0}->{1} distinct={2}/{3} dup={4}/{5} dead={6}/{7} docId稳定={8} epoch={9}->{10} 共有ref={11} 换元素={12} 统计一致={13}" -f `
            $v1.refs, $v2.refs, $v1.distinct, $v2.distinct, $v1.dup, $v2.dup, $v1.dead, $v2.dead, $sameDoc, $v1.epoch, $v2.epoch, $common.Count, $moved.Count, ($agree1 -and $agree2))
        # 旧口径（元素内容签名整表相等）照旧算出来并打印：它是「有没有内容抖动」的观察，
        # 不是判据。留着是为了让复核者能自己判断「这次变绿是不是换口径换来的」。
        $sigMapSame = $false
        if ($c1.Json -and $c2.Json -and $c1.Json.value -and $c2.Json.value) {
            $sigMapSame = ([string]$c1.Json.value.map -eq [string]$c2.Json.value.map)
        }
        $notes += ("内容侧: 签名变化的ref={0} 旧口径签名整表相等={1} 文本逐字节相同={2}{3}" -f $contentChanged, $sigMapSame, $textSame, $(if ($textSame) { '' } else { ('（输出长度 {0} vs {1}，页面自身在变，不作判据）' -f $t1.Raw.Length, $t2.Raw.Length) }))
        if (-not $identityOk) { $notes += ("漂移 ref: " + (($moved | Select-Object -First 10) -join ',')) }
    }
    if (-not $ok) { $stableOk = $false }
    $stableRows += ("{0}: {1} => {2}" -f $site.name, ($notes -join ' '), $(if ($ok) { 'PASS' } else { 'FAIL' }))
}
Write-Result '判据 3: 同一页面连续两次 snapshot，ref 与元素一一对应（不漂移）' $stableOk ($stableRows -join "`n       ")

# --- 判据 4：SPA 路由切换后旧 ref 失效 + 明确报错 ---------------------------

Write-Host "--- 判据 4：SPA 路由切换后旧 ref 必须失效并报明确错误 ---" -ForegroundColor Cyan

$spaOpen = Invoke-Ab @('open', $spaFixture, '--space', $Space)
Start-Sleep -Milliseconds 500
$snap1 = Get-AbJson @('snapshot', '--space', $Space, '--format', 'json')
$clicks0 = Get-AbJson @('evaluate', 'JSON.stringify(window.__clicks)', '--space', $Space, '--json')

$homeSubmitRef = $null
$navRef = $null
if ($snap1.Json) {
    foreach ($n in @($snap1.Json.nodes)) {
        if ([string]$n.role -eq 'button' -and (Squash ([string]$n.name)) -eq '提交' -and -not $homeSubmitRef) {
            $homeSubmitRef = [string]$n.ref
        }
        if ([string]$n.role -eq 'link' -and (Squash ([string]$n.name)) -eq '设置' -and -not $navRef) {
            $navRef = [string]$n.ref
        }
    }
}

$spaOk = $true
$spaNotes = @()
if (-not $homeSubmitRef -or -not $navRef) {
    $spaOk = $false
    $spaNotes += ("夹具快照里没找到「提交」按钮或「设置」链接（submitRef=$homeSubmitRef navRef=$navRef）")
} else {
    # 1) 用 ref 点「设置」→ 走真 SPA 路由（pushState，无整页加载）
    $navClick = Invoke-Ab @('click', $navRef, '--space', $Space)
    Start-Sleep -Milliseconds 300
    $hash = Get-AbJson @('evaluate', 'String(location.hash)', '--space', $Space, '--json')
    $route = Get-AbJson @('evaluate', "document.getElementById('route').textContent", '--space', $Space, '--json')
    $spaNotes += ("路由切换: click 退出码={0} hash='{1}' 页面标记='{2}'" -f $navClick.Code, $hash.Json.value, $route.Json.value)

    # 2) 用**旧 ref** 点（页面里同名按钮仍然连在 DOM 上，只是被 hidden 了）
    $staleClick = Invoke-Ab @('click', $homeSubmitRef, '--space', $Space)
    $afterStale = Get-AbJson @('evaluate', 'JSON.stringify(window.__clicks)', '--space', $Space, '--json')
    $staleMsg = ($staleClick.Err + ' ' + $staleClick.Out)
    $reportsStale = $staleMsg.ToLower().Contains('stale')
    $noMisclick = ([string]$afterStale.Json.value -eq '{"home":0,"settings":0}')
    $spaNotes += ("旧 ref @{0} 点击: 退出码={1}（期望 4）报 stale={2} 点击计数 {3} -> {4}（期望不变）" -f `
        $homeSubmitRef, $staleClick.Code, $reportsStale, $clicks0.Json.value, $afterStale.Json.value)

    # 3) 重新拍快照 → 新 ref 能正常操作新视图
    $snap2 = Get-AbJson @('snapshot', '--space', $Space, '--format', 'json')
    $newSubmitRef = $null
    if ($snap2.Json) {
        foreach ($n in @($snap2.Json.nodes)) {
            if ([string]$n.role -eq 'button' -and (Squash ([string]$n.name)) -eq '提交') { $newSubmitRef = [string]$n.ref }
        }
    }
    $newClick = if ($newSubmitRef) { Invoke-Ab @('click', $newSubmitRef, '--space', $Space) } else { $null }
    $afterNew = Get-AbJson @('evaluate', 'JSON.stringify(window.__clicks)', '--space', $Space, '--json')
    $refChanged = if ($newSubmitRef) { ([string]$newSubmitRef -ne [string]$homeSubmitRef) } else { $false }
    $spaNotes += ("重拍后新 ref=@{0}（与旧 ref @{1} 不同={2}）点击退出码={3} 点击计数={4}（期望 settings=1）" -f `
        $newSubmitRef, $homeSubmitRef, $refChanged, $(if ($newClick) { $newClick.Code } else { 'n/a' }), $afterNew.Json.value)

    $spaOk = ($navClick.Code -eq 0) -and ([string]$hash.Json.value -eq '#/settings') -and
             ($staleClick.Code -eq 4) -and $reportsStale -and $noMisclick -and
             $refChanged -and $newClick -and ($newClick.Code -eq 0) -and
             ([string]$afterNew.Json.value -eq '{"home":0,"settings":1}')
}
Write-Result '判据 4: SPA 路由切换后旧 ref 失效、报明确错误、不误点' $spaOk ($spaNotes -join "`n       ")

# --- 附加项：差分 / 跨文档旧 ref / unchanged --------------------------------

Write-Host "--- 附加项：动作后差分 + unchanged + 跨文档旧 ref ---" -ForegroundColor Cyan

# A) 无变化时两连拍必须明确回 unchanged
$d0 = Invoke-Ab @('open', $formFixture, '--space', $Space)
$d1 = Invoke-Ab @('snapshot', '--space', $Space, '--format', 'text')
$d2 = Invoke-Ab @('snapshot', '--space', $Space, '--format', 'text', '--diff')
$d3 = Invoke-Ab @('snapshot', '--space', $Space, '--format', 'text', '--diff')
$unchangedOk = ($d3.Out -eq 'unchanged') -and ($d2.Out -eq 'unchanged')
Write-Result '附加 1: 无变化时差分明确回 unchanged' $unchangedOk `
    ("差分两次输出: '{0}' / '{1}'（期望都是 unchanged）" -f $d2.Out, $d3.Out)

# B) 动作之后只回传变化部分
$nameRef = $null
$snapForm = Get-AbJson @('snapshot', '--space', $Space, '--format', 'json')
if ($snapForm.Json) {
    foreach ($n in @($snapForm.Json.nodes)) { if ([string]$n.role -eq 'textbox' -and [string]$n.sel -eq '#name') { $nameRef = [string]$n.ref } }
}
$typeDiff = if ($nameRef) { Invoke-Ab @('type', $nameRef, 'alma', '--space', $Space, '--diff') } else { $null }
$typeDiffOk = $typeDiff -and ($typeDiff.Code -eq 0) -and $typeDiff.Out.StartsWith('diff:') -and ($typeDiff.Out.Contains('~1')) -and ($typeDiff.Out.Contains('textbox')) -and (-not ($typeDiff.Out.Trim() -eq 'unchanged'))
Write-Result '附加 2: type 后 --diff 只回传变化部分' $typeDiffOk `
    ("ref=@{0} 退出码={1} 输出='{2}'" -f $nameRef, $(if ($typeDiff) { $typeDiff.Code } else { 'n/a' }), $(if ($typeDiff) { ($typeDiff.Out -replace "`n", ' / ') } else { '' }))

# C) 整页导航（换文档）之后用旧 ref：ref 号跨文档不复用 ⇒ 必须明确报错且不产生任何点击
$null = Invoke-Ab @('open', $formFixture, '--space', $Space)
Start-Sleep -Milliseconds 400
$snapA = Get-AbJson @('snapshot', '--space', $Space, '--format', 'json')
$oldRef = $null
if ($snapA.Json) {
    foreach ($n in @($snapA.Json.nodes)) { if ([string]$n.sel -eq '#name') { $oldRef = [string]$n.ref } }
}
# 整页重新加载 = 全新 document
$null = Invoke-Ab @('open', $formFixture, '--space', $Space)
Start-Sleep -Milliseconds 400
$snapB = Get-AbJson @('snapshot', '--space', $Space, '--format', 'json')
$hasOld = Get-AbJson @('evaluate', ("window.__abRefs.has(" + $oldRef + ")"), '--space', $Space, '--json')
$statsB = Get-AbJson @('evaluate', 'JSON.stringify(window.__ab.stats())', '--space', $Space, '--json')
$crossClick = if ($oldRef) { Invoke-Ab @('click', $oldRef, '--space', $Space) } else { $null }
$crossMsg = if ($crossClick) { ($crossClick.Err + ' ' + $crossClick.Out) } else { '' }
$outText = Get-AbJson @('evaluate', "document.querySelector('#out').textContent", '--space', $Space, '--json')
$docA = if ($snapA.Json) { [string]$snapA.Json.doc_id } else { '?' }
$docB = if ($snapB.Json) { [string]$snapB.Json.doc_id } else { '?' }
$noAlias = ($hasOld.Json.value -eq $false)
$crossOk = $crossClick -and ($crossClick.Code -eq 4) -and $crossMsg.ToLower().Contains('ref @' + $oldRef) -and
           $noAlias -and ($docA -ne $docB) -and ([string]$outText.Json.value -eq '')
Write-Result '附加 3: 换文档后旧 ref 明确报错、ref 号不复用（不误点新文档同号元素）' $crossOk `
    ("旧 ref=@{0}（docA={1}）→ 重载后 docB={2}；新文档里 has(旧ref)={3}；stats={4}；点击退出码={5} 输出='{6}'；#out='{7}'" -f `
        $oldRef, $docA, $docB, $hasOld.Json.value, $statsB.Json.value, $(if ($crossClick) { $crossClick.Code } else { 'n/a' }), ($crossMsg -replace "`n", ' / '), $outText.Json.value)

# D) --scope viewport：只回视口内的元素，并显式告知视口外还有内容
$null = Invoke-Ab @('open', 'https://news.ycombinator.com/', '--space', $Space)
Start-Sleep -Milliseconds 600
$full = Get-AbJson @('snapshot', '--space', $Space, '--format', 'json', '--scope', 'page')
$view = Get-AbJson @('snapshot', '--space', $Space, '--format', 'json', '--scope', 'viewport')
$viewText = Invoke-Ab @('snapshot', '--space', $Space, '--format', 'text', '--scope', 'viewport')
$fullRefs = if ($full.Json) { [int]$full.Json.stats.refs } else { -1 }
$viewRefs = if ($view.Json) { [int]$view.Json.stats.refs } else { -1 }
$scopeOk = ($fullRefs -gt 0) -and ($viewRefs -ge 0) -and ($viewRefs -lt $fullRefs) -and $viewText.Out.Contains('视口外')
Write-Result '附加 4: --scope viewport 只看视口并显式提示视口外还有内容' $scopeOk `
    ("page refs={0} / viewport refs={1} / 文本含视口外提示={2}" -f $fullRefs, $viewRefs, $viewText.Out.Contains('视口外'))

# E) 页面稳定判定：readyState=complete 不等于「首屏水合完了」。
#    静态页必须判「稳定=是」；永远在动的页面（busy.html，每 60ms 增删节点）必须
#    撞总上限并以 capped=true 显式告知，而不是假装稳住了或者无限期吊住。
$busyFixture = Join-Path $repoRoot 'tests\fixtures\busy.html'
if (-not (Test-Path $busyFixture)) { throw "夹具不存在: $busyFixture" }
$busyOpen = Get-AbJson @('open', $busyFixture, '--space', $Space, '--json')
$busySnap = Get-AbJson @('snapshot', '--space', $Space, '--format', 'json')
$quietOpen = Get-AbJson @('open', $formFixture, '--space', $Space, '--json')
$quietSnap = Get-AbJson @('snapshot', '--space', $Space, '--format', 'json')
$busyStable = if ($busyOpen.Json -and $busyOpen.Json.settle) { [bool]$busyOpen.Json.settle.stable } else { $null }
$busyCapped = if ($busyOpen.Json -and $busyOpen.Json.settle) { [bool]$busyOpen.Json.settle.capped } else { $null }
$busySnapCapped = if ($busySnap.Json -and $busySnap.Json.stats -and $busySnap.Json.stats.settle) { [bool]$busySnap.Json.stats.settle.capped } else { $null }
$quietStable = if ($quietOpen.Json -and $quietOpen.Json.settle) { [bool]$quietOpen.Json.settle.stable } else { $null }
$quietSnapStable = if ($quietSnap.Json -and $quietSnap.Json.stats -and $quietSnap.Json.stats.settle) { [bool]$quietSnap.Json.stats.settle.stable } else { $null }
$quietNotices = if ($quietOpen.Json -and $quietOpen.Json.notices) { @($quietOpen.Json.notices.messages).Count } else { -1 }
$settleOk = (
    ($busyStable -eq $false) -and ($busyCapped -eq $true) -and ($busySnapCapped -eq $true) -and
    ($quietStable -eq $true) -and ($quietSnapStable -eq $true) -and ($quietNotices -eq 0) -and
    ($busyOpen.Code -eq 0) -and ($quietOpen.Code -eq 0))
Write-Result '附加 5: 页面稳定判定（静态页判稳定、永远在动的页撞上限并显式告知）' $settleOk `
    ("busy: open稳定={0} capped={1}（等待 {2}ms，变动 {3} 次）/ snapshot settled.capped={4} ｜ form: open稳定={5} / snapshot settled.stable={6} / notices={7}（期望 busy=False/True/True，form=True/True/0）" -f `
        $busyStable, $busyCapped, `
        $(if ($busyOpen.Json -and $busyOpen.Json.settle) { $busyOpen.Json.settle.elapsed_ms } else { '?' }), `
        $(if ($busyOpen.Json -and $busyOpen.Json.settle) { $busyOpen.Json.settle.mutations } else { '?' }), `
        $busySnapCapped, $quietStable, $quietSnapStable, $quietNotices)

# --- 收尾 -------------------------------------------------------------------

$final = Get-SpaceState
if ($final -and $final.pid) {
    Write-Host ""
    Write-Host "收尾：关闭验收 Space 的内核 pid=$($final.pid)" -ForegroundColor DarkGray
    [void](Stop-SpaceKernel -Port ([int]$final.port))
}

Write-Host ""
if ($script:Failures -eq 0) {
    Write-Host "验收结果：S2 四条判据（含 4 条附加项）全部通过" -ForegroundColor Green
    exit 0
} else {
    Write-Host ("验收结果：{0} 条失败" -f $script:Failures) -ForegroundColor Red
    exit 1
}
