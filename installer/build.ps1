# Build the agent-browser Windows installer(s) with Inno Setup 6.
#
#   powershell -File installer\build.ps1          # full installer (bundles Chromium kernel)
#   powershell -File installer\build.ps1 -Lite    # lite installer (agent-browser.exe only)
#   powershell -File installer\build.ps1 -All     # both
#
# Prereq: Inno Setup 6  (winget install JRSoftware.InnoSetup)
# Staging dir: dist\stage\agent-browser-win-x64  (auto-extracted from dist\agent-browser-win-x64.zip)
param(
  [switch]$Lite,
  [switch]$All,
  [string]$Iscc = ""
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$stage = Join-Path $root 'dist\stage\agent-browser-win-x64'

if (-not $Iscc) {
  $candidates = @(
    (Join-Path $env:LOCALAPPDATA 'Programs\Inno Setup 6\ISCC.exe'),
    'C:\Program Files (x86)\Inno Setup 6\ISCC.exe',
    'C:\Program Files\Inno Setup 6\ISCC.exe'
  )
  $Iscc = $candidates | Where-Object { Test-Path $_ } | Select-Object -First 1
  if (-not $Iscc) { throw 'ISCC.exe not found -- install Inno Setup 6: winget install JRSoftware.InnoSetup' }
}

# 1) stage from the portable zip if not present
if (-not (Test-Path $stage)) {
  $zip = Join-Path $root 'dist\agent-browser-win-x64.zip'
  if (-not (Test-Path $zip)) { throw "missing $zip (portable bundle) and no staging dir" }
  Expand-Archive -Path $zip -DestinationPath (Join-Path $root 'dist\stage') -Force
}

# 2) refresh staged files from the repo / cargo output
$exe = Join-Path $root 'target\release\agent-browser.exe'
if (Test-Path $exe) { Copy-Item $exe $stage -Force }
foreach ($f in 'README.md', 'README.zh-CN.md', 'LICENSE', 'CHANGELOG.md', 'THIRD_PARTY_NOTICES.md') {
  Copy-Item (Join-Path $root $f) $stage -Force
}
if (Test-Path (Join-Path $root 'licenses')) {
  Copy-Item (Join-Path $root 'licenses') $stage -Recurse -Force
}
Copy-Item (Join-Path $root 'skills\agent-browser\SKILL.md') $stage -Force
Copy-Item (Join-Path $root 'examples\*') (Join-Path $stage 'examples') -Recurse -Force

# 3) compile installer(s)
$iss = Join-Path $PSScriptRoot 'agent-browser.iss'
if ($All -or -not $Lite) {
  & $Iscc $iss | Out-Host
  if ($LASTEXITCODE) { exit $LASTEXITCODE }
}
if ($All -or $Lite) {
  & $Iscc '/DLITE' $iss | Out-Host
  if ($LASTEXITCODE) { exit $LASTEXITCODE }
}

Get-ChildItem (Join-Path $root 'dist') -Filter 'agent-browser-setup-*.exe' |
  Select-Object Name, @{n = 'MB'; e = { [math]::Round($_.Length / 1MB, 1) } } | Format-Table -AutoSize
