<#
    List / kill only OUR kernel processes on the .22 box (ASCII only: no BOM, PS 5.1 reads as ANSI).

    Why not `taskkill /IM chrome.exe`: the box may have a real Chrome open, and killing all of
    them is collateral damage. Our kernels are identifiable by their user-data-dir: every Space
    launches with `--user-data-dir=...\agent-browser\profiles\<space>`, so we match on that.

    Usage:
        powershell -NoProfile -ExecutionPolicy Bypass -File scripts\kill-kernels.ps1
        powershell ... -File scripts\kill-kernels.ps1 -ListOnly
        powershell ... -File scripts\kill-kernels.ps1 -Spaces accept-s1,accept-s2
        (with -Spaces only those spaces' kernels are touched: other warm Spaces are left alone)
#>
[CmdletBinding()]
param(
    [switch]$ListOnly,
    [string[]]$Spaces = @()
)

$profileHint = 'agent-browser\profiles'
$spaceFilters = @($Spaces | Where-Object { $_ })
$inScope = {
    param([string]$CommandLine)
    if (-not $CommandLine) { return $false }
    if (-not $CommandLine.Contains($profileHint)) { return $false }
    if ($spaceFilters.Count -eq 0) { return $true }
    foreach ($s in $spaceFilters) {
        if ($CommandLine.Contains('profiles\' + $s)) { return $true }
    }
    return $false
}

$targets = @()
foreach ($name in @('chrome.exe', 'msedge.exe')) {
    $procs = Get-CimInstance Win32_Process -Filter ("Name='{0}'" -f $name) -ErrorAction SilentlyContinue
    foreach ($p in @($procs)) {
        if (& $inScope ([string]$p.CommandLine)) { $targets += $p }
    }
}
# our own CLI (a stuck `serve` / acceptance child would hold the exe and break scp)
$cli = Get-CimInstance Win32_Process -Filter "Name='agent-browser.exe'" -ErrorAction SilentlyContinue
foreach ($p in @($cli)) { $targets += $p }

if ($targets.Count -eq 0) {
    Write-Output "KERNELS=none"
    exit 0
}

foreach ($p in $targets) {
    $cl = [string]$p.CommandLine
    $dir = ''
    $m = [regex]::Match($cl, '--user-data-dir=("?)([^"]+)\1')
    if ($m.Success) { $dir = $m.Groups[2].Value }
    if (-not $dir) {
        $m2 = [regex]::Match($cl, '--type=([a-z-]+)')
        if ($m2.Success) { $dir = 'child:' + $m2.Groups[1].Value }
    }
    if ($ListOnly) {
        Write-Output ("FOUND pid={0} name={1} dir={2}" -f $p.ProcessId, $p.Name, $dir)
    } else {
        try {
            Stop-Process -Id $p.ProcessId -Force -ErrorAction Stop
            Write-Output ("KILLED pid={0} name={1} dir={2}" -f $p.ProcessId, $p.Name, $dir)
        } catch {
            Write-Output ("SKIPPED pid={0} name={1} reason={2}" -f $p.ProcessId, $p.Name, $_.Exception.Message)
        }
    }
}
Write-Output ("TOTAL={0}" -f $targets.Count)
