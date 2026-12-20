# accept-s7.ps1 - 跨源 iframe / OOPIF 支持验收（S7）
#
# 判据（docs/ref-egolite.md 第六节第 2 条）：
#  1. 每个 frame 单独注入同一份脚本，结果带 frameId；子 frame 内容出现在快照里
#  2. 拿不到内容的 frame 显式写 `frame=unreachable`，closed shadow root 写
#     `shadow_root [mode=closed, unreachable]`，不许静默丢
#  3. 跨源 iframe 里的按钮能真的点到（ref 投递到对应 frame，mode=frame）
#  4. 快照行数不为 0，且页面里的每个 <iframe> 都有一行（不丢）
$ErrorActionPreference = 'Continue'
$ProgressPreference = 'SilentlyContinue'
[Console]::OutputEncoding = New-Object System.Text.UTF8Encoding $false
$OutputEncoding = [System.Text.Encoding]::UTF8

$HomeDir = 'C:\Users\worker\ab-dev-home'
$Exe     = 'C:\Users\worker\projects\agent-browser-dev\target\release\agent-browser.exe'
$Space   = 'accept-s7'
$Port    = 18213

$env:AGENT_BROWSER_HOME = $HomeDir
Remove-Item Env:AGENT_BROWSER_DIRECT -ErrorAction SilentlyContinue

$pass = 0
$fail = 0
function Report([string]$name, [bool]$ok, [string]$detail) {
    if ($ok) { $script:pass++; Write-Output ("[PASS] {0} | {1}" -f $name, $detail) }
    else     { $script:fail++; Write-Output ("[FAIL] {0} | {1}" -f $name, $detail) }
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
    $url = "http://127.0.0.1:$Port/frames"
    $open = & $Exe --space $Space --json open $url 2>$null | ConvertFrom-Json
    if (-not $open.ok) { Write-Output ("[FAIL] open 失败: " + ($open | ConvertTo-Json -Compress)); exit 1 }

    $text = (& $Exe --space $Space snapshot --format text 2>$null) -join "`n"
    $jsonText = (& $Exe --space $Space snapshot --format json 2>$null) -join "`n"
    $json = $jsonText | ConvertFrom-Json

    $lines = @($text -split "`n" | Where-Object { $_.Trim().Length -gt 0 })
    Report '1 快照行数不为 0' ($lines.Count -gt 0) ("lines={0}" -f $lines.Count)

    # --- 1/2：子 frame 内容 + frameId ---
    $iframeLines = @($lines | Where-Object { $_ -match '^\s*iframe ' })
    $reachable = @($iframeLines | Where-Object { $_ -match 'frame=(?!unreachable)[0-9A-Fa-f]{8}' })
    $unreachable = @($iframeLines | Where-Object { $_ -match 'frame=unreachable' })
    Report '2a 每个 iframe 都有一行（不静默丢）' ($iframeLines.Count -eq 3) ("iframe 行={0}（页面里 3 个 iframe）" -f $iframeLines.Count)
    Report '1a 跨源/OOPIF 子 frame 内容进快照' ($reachable.Count -ge 2) ("带 frameId 的 iframe 行={0}" -f $reachable.Count)
    Report '2b 拿不到内容的 frame 显式降级' ($unreachable.Count -ge 1) ("frame=unreachable 行={0}" -f $unreachable.Count)
    Report '2c closed shadow root 显式降级' ($text -match 'shadow_root \[mode=closed, unreachable\]') ("包含 shadow_root [mode=closed, unreachable]")

    # --- 1：ref 带 frameId，子 frame 节点真的在结构里 ---
    $innerBtn = @($json.nodes | Where-Object { $_.sel -eq '#inner-btn' -and $_.ref -gt 0 })
    $frameInfo = @($json.frames | Where-Object { $_.reachable -eq $true })
    Report '1b 子 frame 节点带 ref 进结构' ($innerBtn.Count -ge 1) ("#inner-btn 节点={0}，ref={1}" -f $innerBtn.Count, (($innerBtn | ForEach-Object { $_.ref }) -join ','))
    Report '1c frames 摘要含 frameId' ($frameInfo.Count -ge 2 -and ($frameInfo | Where-Object { $_.frameId -match '^[0-9A-Fa-f]{16,}$' }).Count -eq $frameInfo.Count) ("reachable frames={0}" -f $frameInfo.Count)

    # 子 frame 节点按 iframe 行缩进（父行 depth+1）
    $idxIframe = [Array]::FindIndex($lines, [Predicate[string]]{ param($l) $l -match '^\s*iframe .*frame=(?!unreachable)' })
    $childIndented = $false
    if ($idxIframe -ge 0 -and $idxIframe + 1 -lt $lines.Count) {
        $childIndented = $lines[$idxIframe + 1] -match '^\s{2,}\S'
    }
    Report '1d 子 frame 节点缩进在 iframe 行下面' $childIndented ("iframe 行后一行缩进={0}" -f $childIndented)

    # --- 3：跨源 iframe 里真的点中按钮 ---
    $btn = $innerBtn | Select-Object -First 1
    $click = & $Exe --space $Space --json click $btn.ref 2>$null | ConvertFrom-Json
    Report '3a 跨源 iframe 内点击成功' ([bool]$click.ok -and $click.mode -eq 'frame') ("ok={0} mode={1} tag={2}" -f $click.ok, $click.mode, $click.tag)

    Start-Sleep -Milliseconds 800
    $after = (& $Exe --space $Space snapshot --format text 2>$null) -join "`n"
    Report '3b 点击真的在子 frame 里生效（postMessage 回到父页）' ($after -match 'inner-clicked') '父页 #inner-result 变成 inner-clicked'

    # --- 4：点错 frame 的 ref 要能识别（不误点） ---
    $stale = & $Exe --space $Space --json click 999999 2>$null | ConvertFrom-Json
    Report '4 不存在的 ref 明确报错' (-not $stale.ok) ("ok={0} kind={1}" -f $stale.ok, $stale.kind)
} finally {
    & $Exe --direct space close $Space --purge 2>$null | Out-Null
    Stop-Process -Id $ts.Id -Force -ErrorAction SilentlyContinue
}

Write-Output ("== 结果: PASS={0} FAIL={1} ==" -f $pass, $fail)
if ($fail -gt 0) { exit 1 }
exit 0
