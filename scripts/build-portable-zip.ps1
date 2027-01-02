# Build the portable Windows bundle — **Lite-first** (0.11.0).
#
#   powershell -File scripts/build-portable-zip.ps1                      # Lite: ~10 MB (binaries + text only)
#   powershell -File scripts/build-portable-zip.ps1 -BundleKernel D:/kernel   # optional legacy full bundle (bundles Chromium kernel)
#   powershell -File scripts/build-portable-zip.ps1 -Out <zip> -Stage <dir>   # custom output/staging (e.g. temp measurement)
#
# Default (Lite) ships ONLY: reticle.exe, reticle-gui.exe, SKILL.md, LICENSE, README.md,
# README.zh-CN.md, CHANGELOG.md, THIRD_PARTY_NOTICES.md. No docs/, no assets/, no kernel/.
# Engines are fetched on demand: `reticle engine install chromium` / `reticle engine install obscura`.
param(
  [string]$Out = "",
  [string]$Stage = "",
  [string]$BundleKernel = ""
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
if (-not $Stage) { $Stage = Join-Path $root (Join-Path 'dist' 'stage') }
$stageDir = Join-Path $Stage 'reticle-win-x64'
if (-not $Out) { $Out = Join-Path $root (Join-Path 'dist' 'reticle-win-x64.zip') }
if (Test-Path $stageDir) { Remove-Item $stageDir -Recurse -Force }
New-Item -ItemType Directory -Force -Path $stageDir | Out-Null

# 1) binaries
Copy-Item (Join-Path $root 'target/release/reticle.exe') $stageDir -Force
$gui = Join-Path $root 'target/release/reticle-gui.exe'
if (Test-Path $gui) { Copy-Item $gui $stageDir -Force } else { throw "missing $gui (cargo build --release -p reticle-gui)" }

# 2) text only（Lite：不带 docs/ 与 assets/）
foreach ($f in 'README.md', 'README.zh-CN.md', 'LICENSE', 'CHANGELOG.md', 'THIRD_PARTY_NOTICES.md') {
  $src = Join-Path $root $f
  if (Test-Path $src) { Copy-Item $src $stageDir -Force }
}
$skill = Join-Path $root 'skills/reticle/SKILL.md'
if (Test-Path $skill) { Copy-Item $skill (Join-Path $stageDir 'SKILL.md') -Force }

# 3) optional legacy full bundle（-BundleKernel <dir>）
if ($BundleKernel) {
  if (-not (Test-Path (Join-Path $BundleKernel 'chrome.exe'))) { throw "BundleKernel dir has no chrome.exe: $BundleKernel" }
  $kd = Join-Path $stageDir 'kernel'
  New-Item -ItemType Directory -Force -Path $kd | Out-Null
  Copy-Item (Join-Path $BundleKernel '*') $kd -Recurse -Force
  foreach ($d in 'docs', 'assets') {
    $src = Join-Path $root $d
    if (Test-Path $src) { Copy-Item $src (Join-Path $stageDir $d) -Recurse -Force }
  }
  $perm = Join-Path $root 'installer/kernel-permissions.cmd'
  if (-not (Test-Path $perm)) { throw 'missing installer/kernel-permissions.cmd (required when bundling kernel)' }
  Copy-Item $perm (Join-Path $stageDir 'kernel-permissions.cmd') -Force
}

# 4) zip (7z when available, otherwise Compress-Archive)
if (Test-Path $Out) { Remove-Item $Out -Force }
$seven = Join-Path (Join-Path $env:ProgramFiles '7-Zip') '7z.exe'
Push-Location $Stage
try {
  if (Test-Path $seven) {
    & $seven a -tzip $Out 'reticle-win-x64' -mx=7 -y | Out-Null
    if ($LASTEXITCODE) { throw "7z failed ($LASTEXITCODE)" }
  } else {
    Compress-Archive -Path (Join-Path $Stage 'reticle-win-x64') -DestinationPath $Out -CompressionLevel Optimal
  }
} finally { Pop-Location }
if ($BundleKernel) {
  Write-Host ("portable zip: {0} ({1:N0} B, full: kernel bundled)" -f $Out, (Get-Item $Out).Length)
} else {
  Write-Host ("portable zip: {0} ({1:N0} B, lite: no kernel)" -f $Out, (Get-Item $Out).Length)
}
