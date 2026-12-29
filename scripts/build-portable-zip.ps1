# Build the portable Windows bundle (reticle.exe + reticle-gui.exe + kernel + docs).
#
#   powershell -File scripts/build-portable-zip.ps1                     # auto-detect kernel
#   powershell -File scripts/build-portable-zip.ps1 -Kernel D:/kernel   # explicit kernel dir
#   powershell -File scripts/build-portable-zip.ps1 -NoKernel           # lite-ish bundle (no kernel)
param(
  [string]$Out = "",
  [string]$Stage = "",
  [string]$Kernel = "",
  [switch]$NoKernel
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

# 2) docs / skill / assets
foreach ($f in 'README.md', 'README.zh-CN.md', 'LICENSE', 'CHANGELOG.md', 'THIRD_PARTY_NOTICES.md') {
  $src = Join-Path $root $f
  if (Test-Path $src) { Copy-Item $src $stageDir -Force }
}
$skill = Join-Path $root 'skills/reticle/SKILL.md'
if (Test-Path $skill) { Copy-Item $skill (Join-Path $stageDir 'SKILL.md') -Force }
foreach ($d in 'docs', 'examples', 'assets', 'licenses') {
  $src = Join-Path $root $d
  if (Test-Path $src) { Copy-Item $src $stageDir -Recurse -Force }
}

# 3) kernel (Chromium build that ships with the full installer)
if (-not $NoKernel) {
  if (-not $Kernel) {
    $cands = @(
      (Join-Path $env:LOCALAPPDATA 'Programs/reticle/kernel'),
      'C:/Program Files/reticle/kernel'
    )
    $Kernel = $cands | Where-Object { Test-Path (Join-Path $_ 'chrome.exe') } | Select-Object -First 1
  }
  if (-not $Kernel) { throw 'kernel dir not found - pass -Kernel <dir> or -NoKernel' }
  $kd = Join-Path $stageDir 'kernel'
  New-Item -ItemType Directory -Force -Path $kd | Out-Null
  Copy-Item (Join-Path $Kernel '*') $kd -Recurse -Force
  # 带内核的包必须附带 kernel-permissions.cmd（AppContainer 读 kernel 的授权脚本），缺失直接失败。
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
    & $seven a -tzip $Out 'reticle-win-x64' -mx=5 -y | Out-Null
    if ($LASTEXITCODE) { throw "7z failed ($LASTEXITCODE)" }
  } else {
    Compress-Archive -Path (Join-Path $Stage 'reticle-win-x64') -DestinationPath $Out -CompressionLevel Optimal
  }
} finally { Pop-Location }
Write-Host ("portable zip: {0} ({1:N0} B)" -f $Out, (Get-Item $Out).Length)
