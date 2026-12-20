<#
    List / kill only OUR kernel and CLI processes on the .22 box (ASCII only: no BOM, PS 5.1 reads as ANSI).

    Why not `taskkill /IM chrome.exe` / `taskkill /IM agent-browser.exe`: the box is shared.
    Another session may run its own kernels and CLI, or have a real Chrome open; killing by
    image name is collateral damage.

    How we identify ours:
      * kernels: command line carries `--user-data-dir=<ProfileRoot>\profiles\<space>`;
      * CLI:     its executable path is under `-CliRoot`.
    Both are scoped to this deployment (its own AGENT_BROWSER_HOME and deploy root), so two
    deployments on one machine never touch each other.

    Usage:
        powershell -NoProfile -ExecutionPolicy Bypass -File scripts\kill-kernels.ps1 -ListOnly
        powershell ... -File scripts\kill-kernels.ps1 -ProfileRoot C:\Users\worker\ab-dev-home
        powershell ... -File scripts\kill-kernels.ps1 -ProfileRoot ... -CliRoot ... -Spaces a,b
#>
[CmdletBinding()]
param(
    [switch]$ListOnly,
    [string[]]$Spaces = @(),
    # data root of the deployment (AGENT_BROWSER_HOME); profiles live under <root>\profiles
    [string]$ProfileRoot = '',
    # deploy root; only CLI processes whose image path is under it are considered ours
    [string]$CliRoot = ''
)

if (-not $ProfileRoot) {
    $ProfileRoot = if ($env:AGENT_BROWSER_HOME) { $env:AGENT_BROWSER_HOME } else { Join-Path $env:LOCALAPPDATA 'agent-browser' }
}
$profileHint = Join-Path $ProfileRoot 'profiles'
$spaceFilters = @($Spaces | Where-Object { $_ })

$inScope = {
    param([string]$CommandLine)
    if (-not $CommandLine) { return $false }
    if (-not $CommandLine.Contains($profileHint)) { return $false }
    if ($spaceFilters.Count -eq 0) { return $true }
    foreach ($s in $spaceFilters) {
        if ($CommandLine.Contains((Join-Path $profileHint $s))) { return $true }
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
# our own CLI (a stuck `serve` / acceptance child would hold the exe and break scp);
# only those launched from THIS deploy root.
if ($CliRoot) {
    $cli = Get-CimInstance Win32_Process -Filter "Name='agent-browser.exe'" -ErrorAction SilentlyContinue
    foreach ($p in @($cli)) {
        $exePath = [string]$p.ExecutablePath
        if ($exePath -and $exePath.StartsWith($CliRoot, [System.StringComparison]::OrdinalIgnoreCase)) {
            $targets += $p
        }
    }
}

if ($targets.Count -eq 0) {
    Write-Output ("KERNELS=none (profileRoot={0})" -f $ProfileRoot)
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
Write-Output ("TOTAL={0} (profileRoot={1})" -f $targets.Count, $ProfileRoot)