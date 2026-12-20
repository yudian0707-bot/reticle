# accept-s8.ps1 - click 可点性检查（enabled + 真实 hit target，合并进一次注入）验收
#
# 页面 /clickcheck 的确定性用例：
#   ok-btn      普通可见按钮                        → 成功，mode=mouse
#   covered-btn 中心被覆盖层完全挡住                 → 退出码 4，reason=obscured；不点到遮挡层
#   pe-none     pointer-events:none                  → 退出码 4，reason=obscured
#   hidden-btn  display:none（用 CSS 选择器直接点）   → 退出码 4，reason=not-visible
#   disabled    disabled 按钮                        → 报 disabled 状态，不点
#   partial-btn 上半被覆盖、下半可点                  → 成功（换命中点），不点到遮挡层
$ErrorActionPreference = 'Continue'
$ProgressPreference = 'SilentlyContinue'
[Console]::OutputEncoding = New-Object System.Text.UTF8Encoding $false
$OutputEncoding = [System.Text.Encoding]::UTF8

$HomeDir = 'C:\Users\worker\ab-dev-home'
$Exe     = 'C:\Users\worker\projects\agent-browser-dev\target\release\agent-browser.exe'
$Space   = 'accept-s8'
$Port    = 18214

$env:AGENT_BROWSER_HOME = $HomeDir
Remove-Item Env:AGENT_BROWSER_DIRECT -ErrorAction SilentlyContinue

$pass = 0
$fail = 0
function Report([string]$name, [bool]$ok, [string]$detail) {
    if ($ok) { $script:pass++; Write-Output ("[PASS] {0} | {1}" -f $name, $detail) }
    else     { $script:fail++; Write-Output ("[FAIL] {0} | {1}" -f $name, $detail) }
}

function Run-Cli([string[]]$ArgList) {
    # stderr 里是 tracing 日志，stdout/stderr 里最后一行 `{...}` 才是 CLI 的 JSON 结果。
    $all = & $Exe @ArgList 2>&1 | ForEach-Object { "$_" }
    $code = $LASTEXITCODE
    $jsonLine = @($all | Where-Object { $_ -match '^\s*\{' }) | Select-Object -Last 1
    return @{ Out = [string]$jsonLine; Code = $code; Raw = ($all -join "`n") }
}

if (-not (Test-Path $Exe)) { Write-Output "[FAIL] 找不到 exe: $Exe"; exit 1 }

& $Exe --direct space close $Space --purge 2>$null | Out-Null

$ts = Start-Process -FilePath $Exe -ArgumentList @('testserver', '--port', "$Port") -PassThru -WindowStyle Hidden
$up = $false
for ($i = 0; $i -lt 40; $i++) {
    try { $r = Invoke-RestMethod -Uri ("http://127.0.0.1:{0}/health" -f $Port) -TimeoutSec 2; if ($r) { $up = $true; break } } catch { }
    Start-Sleep -Milliseconds 250
}
if (-not $up) { Write-Output "[FAIL] testserver 没起来"; exit 1 }
Write-Output ("testserver pid={0} port={1}" -f $ts.Id, $Port)

try {
    $open = Run-Cli @('--space', $Space, '--json', 'open', "http://127.0.0.1:$Port/clickcheck")
    if ($open.Code -ne 0) { Write-Output ("[FAIL] open 失败: " + $open.Out); exit 1 }

    $json = (Run-Cli @('--space', $Space, 'snapshot', '--format', 'json')).Out | ConvertFrom-Json
    $nullable = $json.nodes | Where-Object { $_.sel -eq '#ok-btn' } | Select-Object -First 1
    $covered  = $json.nodes | Where-Object { $_.sel -eq '#covered-btn' } | Select-Object -First 1
    $partial  = $json.nodes | Where-Object { $_.sel -eq '#partial-btn' } | Select-Object -First 1
    Report '0 snapshot 里拿到 ok/covered/partial 三个 ref' ($nullable -and $covered -and $partial) ("refs ok={0} covered={1} partial={2}" -f $nullable.ref, $covered.ref, $partial.ref)

    # 1) 普通按钮：真实鼠标点击成功
    $r1 = Run-Cli @('--space', $Space, '--json', 'click', "$($nullable.ref)")
    $j1 = $null; try { $j1 = $r1.Out | ConvertFrom-Json } catch { }
    Report '1 普通按钮点击成功（mode=mouse）' ($r1.Code -eq 0 -and $j1 -and $j1.ok -eq $true -and $j1.mode -eq 'mouse') ("exit={0} out={1}" -f $r1.Code, $r1.Out)

    # 2) 完全被遮挡：退出码 4 + obscured；遮挡层没被点到
    $r2 = Run-Cli @('--space', $Space, '--json', 'click', "$($covered.ref)")
    Report '2a 被遮挡按钮拒绝（退出码 4 + obscured）' ($r2.Code -eq 4 -and $r2.Out -match 'obscured') ("exit={0} out={1}" -f $r2.Code, $r2.Out)

    # 3) pointer-events:none：同样不可命中（CSS 选择器定位，不依赖快照是否露出）
    $r3 = Run-Cli @('--space', $Space, '--json', 'click', '#pe-none')
    Report '3 pointer-events:none 拒绝（退出码 4 + obscured）' ($r3.Code -eq 4 -and $r3.Out -match 'obscured') ("exit={0} out={1}" -f $r3.Code, $r3.Out)

    # 4) display:none（用 CSS 选择器直接点）：not-visible
    $r4 = Run-Cli @('--space', $Space, '--json', 'click', '#hidden-btn')
    Report '4 display:none 拒绝（退出码 4 + not-visible）' ($r4.Code -eq 4 -and $r4.Out -match 'not-visible') ("exit={0} out={1}" -f $r4.Code, $r4.Out)

    # 5) disabled：明确报 disabled 状态，不点
    $r5 = Run-Cli @('--space', $Space, '--json', 'click', '#disabled-btn')
    Report '5 disabled 按钮不点（明确报 disabled）' ($r5.Code -ne 0 -and $r5.Out -match 'disabled') ("exit={0} out={1}" -f $r5.Code, $r5.Out)

    # 6) 半遮挡：换命中点后成功，且没点到遮挡层
    $r6 = Run-Cli @('--space', $Space, '--json', 'click', "$($partial.ref)")
    $j6 = $null; try { $j6 = $r6.Out | ConvertFrom-Json } catch { }
    Report '6 半遮挡按钮换命中点成功' ($r6.Code -eq 0 -and $j6 -and $j6.ok -eq $true) ("exit={0} out={1}" -f $r6.Code, $r6.Out)

    # 7) 页面状态：只有 ok 和 partial 的处理器跑了
    Start-Sleep -Milliseconds 300
    $logR = Run-Cli @('--space', $Space, '--json', 'evaluate', "document.getElementById('log').textContent")
    $log = $null; try { $log = ($logR.Out | ConvertFrom-Json).value } catch { }
    Write-Output ("页面 #log = {0}" -f $log)
    $okLog = ($log -match '(^|\+)ok(\+|$)') -and ($log -match 'partial-clicked') -and ($log -notmatch 'overlay-clicked') -and ($log -notmatch 'covered-clicked') -and ($log -notmatch 'pe-clicked')
    Report '7 该点的点了、该拒的都没点（遮挡层未被误点）' $okLog ("#log={0}" -f $log)
} catch {
    $fail++
    Write-Output ("[FAIL] 脚本异常: {0}" -f $_.Exception.Message)
} finally {
    & $Exe --direct space close $Space --purge 2>$null | Out-Null
    Stop-Process -Id $ts.Id -Force -ErrorAction SilentlyContinue
}

Write-Output ("== 结果: PASS={0} FAIL={1} ==" -f $pass, $fail)
if ($fail -gt 0 -or $pass -eq 0) { exit 1 }
exit 0
