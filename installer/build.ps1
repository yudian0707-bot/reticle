# Build the reticle Windows installer with Inno Setup 6 — **Lite-first** (0.11.0).
#
#   powershell -File installer\build.ps1                         # default Lite installer (~9 MB; no kernel/docs/assets)
#   powershell -File installer\build.ps1 -BundleKernel D:\kernel # optional legacy full installer (bundles Chromium kernel)
#
# Default staging comes from dist\reticle-win-x64.zip (run scripts\build-portable-zip.ps1 first).
# The kernel is fetched on demand at runtime:  reticle engine install chromium | obscura
param(
  [string]$Iscc = "",
  [string]$BundleKernel = ""
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$stage = Join-Path $root 'dist\stage\reticle-win-x64'

if (-not $Iscc) {
  $candidates = @(
    (Join-Path $env:LOCALAPPDATA 'Programs\Inno Setup 6\ISCC.exe'),
    'C:\Program Files (x86)\Inno Setup 6\ISCC.exe',
    'C:\Program Files\Inno Setup 6\ISCC.exe'
  )
  $Iscc = $candidates | Where-Object { Test-Path $_ } | Select-Object -First 1
  if (-not $Iscc) { throw 'ISCC.exe not found -- install Inno Setup 6: winget install JRSoftware.InnoSetup' }
}

# 1) stage from the Lite portable zip if not present
if (-not (Test-Path $stage)) {
  $zip = Join-Path $root 'dist\reticle-win-x64.zip'
  if (-not (Test-Path $zip)) { throw "missing $zip (run scripts\build-portable-zip.ps1 first) and no staging dir" }
  Expand-Archive -Path $zip -DestinationPath (Join-Path $root 'dist\stage') -Force
}

# 1.5) sign the release binaries before packaging (best effort: warn if signtool is missing)
$exe = Join-Path $root 'target\release\reticle.exe'
$gui = Join-Path $root 'target\release\reticle-gui.exe'
try { & (Join-Path $PSScriptRoot 'sign.ps1') -Files @($exe, $gui) | Out-Host } catch { Write-Warning ('signing skipped: ' + $_.Exception.Message) }

# 2) refresh binaries + text files from the repo / cargo output (Lite: no docs/, no assets/)
if (Test-Path $exe) { Copy-Item $exe $stage -Force }
if (Test-Path $gui) { Copy-Item $gui $stage -Force } else { Write-Warning 'target\release\reticle-gui.exe missing - installer ships without GUI' }
foreach ($f in 'README.md', 'README.zh-CN.md', 'LICENSE', 'CHANGELOG.md', 'THIRD_PARTY_NOTICES.md') {
  Copy-Item (Join-Path $root $f) $stage -Force
}
Copy-Item (Join-Path $root 'skills\reticle\SKILL.md') $stage -Force

$iss = Join-Path $PSScriptRoot 'reticle.iss'
if ($BundleKernel) {
  if (-not (Test-Path (Join-Path $BundleKernel 'chrome.exe'))) { throw "BundleKernel dir has no chrome.exe: $BundleKernel" }
  $kd = Join-Path $stage 'kernel'
  if (Test-Path $kd) { Remove-Item $kd -Recurse -Force }
  New-Item -ItemType Directory -Force -Path $kd | Out-Null
  Copy-Item (Join-Path $BundleKernel '*') $kd -Recurse -Force
  Copy-Item (Join-Path $root 'installer\kernel-permissions.cmd') $stage -Force
  foreach ($d in 'docs', 'assets') {
    $dst = Join-Path $stage $d
    if (Test-Path $dst) { Remove-Item $dst -Recurse -Force }
    Copy-Item (Join-Path $root $d) $dst -Recurse -Force
  }
  & $Iscc '/DBUNDLE_KERNEL=1' $iss | Out-Host
} else {
  # pure Lite: strip anything from an old full stage（kernel/docs/assets/perm）
  foreach ($x in 'kernel', 'docs', 'assets', 'kernel-permissions.cmd', 'examples', 'licenses') {
    $p = Join-Path $stage $x
    if (Test-Path $p) { Remove-Item $p -Recurse -Force }
  }
  & $Iscc $iss | Out-Host
}
if ($LASTEXITCODE) { exit $LASTEXITCODE }

Get-ChildItem (Join-Path $root 'dist') -Filter 'reticle-setup-*.exe' |
  Select-Object Name, @{n = 'MB'; e = { [math]::Round($_.Length / 1MB, 1) } } | Format-Table -AutoSize
