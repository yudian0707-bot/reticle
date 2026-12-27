# reticle one-command installer (Windows)
#
#   powershell -NoProfile -ExecutionPolicy Bypass -c "irm https://github.com/yudian0707-bot/reticle/releases/latest/download/install.ps1 | iex"
#
# What it does:
#   1. downloads reticle.exe and reticle-gui.exe from the latest GitHub Release
#   2. installs them to %LOCALAPPDATA%\Programs\reticle
#   3. adds that directory to the user PATH
#   4. checks earlier PATH copies of reticle.exe: syncs a stale unlocked copy,
#      and for a locked one prints the exact PID / process name + copy command
#   5. installs the agent skill to %USERPROFILE%\.agents\skills\reticle\SKILL.md
#   6. prints the MCP config / CLI one-liners
#
# Options (when run as a script):
#   -Full      also download the portable zip with the bundled Chromium kernel (~399 MB)
#   -NoSkill   skip the skill file
#   -Dir PATH  install directory (default %LOCALAPPDATA%\Programs\reticle)
param(
  [string]$Dir = (Join-Path $env:LOCALAPPDATA 'Programs\reticle'),
  [switch]$Full,
  [switch]$NoSkill
)

$ErrorActionPreference = 'Stop'
$repo = 'yudian0707-bot/reticle'
$base = "https://github.com/$repo/releases/latest/download"
$targetExe = Join-Path $Dir 'reticle.exe'
$targetGui = Join-Path $Dir 'reticle-gui.exe'

Write-Host ''
Write-Host '  reticle installer' -ForegroundColor Cyan
Write-Host '  -----------------------'
New-Item -ItemType Directory -Force -Path $Dir | Out-Null

function Get-Ver([string]$p) {
  try { return (Get-Item $p).VersionInfo.FileVersion } catch { return '' }
}
function Test-Locked([string]$p) {
  try {
    $fs = [IO.File]::Open($p, 'Open', 'ReadWrite', 'None')
    $fs.Close()
    return $false
  } catch { return $true }
}
function Get-Lockers([string]$p) {
  $full = [IO.Path]::GetFullPath($p)
  $hits = @()
  try {
    foreach ($proc in Get-CimInstance Win32_Process -ErrorAction Stop) {
      if ($proc.ExecutablePath) {
        try { if ([IO.Path]::GetFullPath($proc.ExecutablePath) -eq $full) { $hits += $proc } } catch {}
      }
    }
  } catch {}
  return $hits
}

if ($Full) {
  $zip = Join-Path $env:TEMP 'reticle-win-x64.zip'
  $tmp = Join-Path $env:TEMP 'reticle-full'
  Write-Host '  downloading reticle-win-x64.zip (~400 MB, bundled Chromium kernel + both binaries)...'
  Invoke-WebRequest -Uri "$base/reticle-win-x64.zip" -OutFile $zip -UseBasicParsing
  if (Test-Path $tmp) { Remove-Item $tmp -Recurse -Force }
  Expand-Archive -Path $zip -DestinationPath $tmp -Force
  Copy-Item (Join-Path $tmp 'reticle-win-x64\*') $Dir -Recurse -Force
  Remove-Item $zip -Force -ErrorAction SilentlyContinue
  Remove-Item $tmp -Recurse -Force -ErrorAction SilentlyContinue
  & icacls.exe (Join-Path $Dir 'kernel') '/grant' '*S-1-15-2-1:(OI)(CI)(RX)' '/T' '/Q' | Out-Null
  [Environment]::SetEnvironmentVariable('RETICLE_KERNEL', (Join-Path $Dir 'kernel\chrome.exe'), 'User')
  Write-Host '  installed full bundle (kernel: ' -NoNewline; Write-Host (Join-Path $Dir 'kernel\chrome.exe') -NoNewline; Write-Host ')'
} else {
  Write-Host '  downloading reticle.exe...'
  Invoke-WebRequest -Uri "$base/reticle.exe" -OutFile $targetExe -UseBasicParsing
  Write-Host '  downloading reticle-gui.exe...'
  try {
    Invoke-WebRequest -Uri "$base/reticle-gui.exe" -OutFile $targetGui -UseBasicParsing
    Write-Host "  installed: $targetExe + reticle-gui.exe"
  } catch {
    Write-Host "  GUI binary not present in this release (older asset set), CLI only: $targetExe" -ForegroundColor Yellow
  }
}

# --- user PATH ---
$userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
if ($null -eq $userPath) { $userPath = '' }
if ($userPath -notlike "*$Dir*") {
  [Environment]::SetEnvironmentVariable('Path', ($userPath.TrimEnd(';') + ';' + $Dir), 'User')
  $userPath = ($userPath.TrimEnd(';') + ';' + $Dir)
  Write-Host '  PATH: added to user PATH (open a new terminal to pick it up)'
} else {
  Write-Host '  PATH: already present'
}

# --- stale earlier PATH copies (never silently keep an old binary) ---
$installedVer = Get-Ver $targetExe
$entries = @()
foreach ($chunk in (($userPath + ';' + $env:Path) -split ';')) {
  if ($chunk -and ($entries -notcontains $chunk)) { $entries += $chunk }
}
$stale = @()
foreach ($entry in $entries) {
  $candidate = Join-Path $entry 'reticle.exe'
  if (-not (Test-Path $candidate)) { continue }
  $cfull = [IO.Path]::GetFullPath($candidate)
  if ($cfull -eq [IO.Path]::GetFullPath($targetExe)) { continue }
  $cver = Get-Ver $candidate
  $older = $true
  try { if ($cver -and $installedVer -and ([version]$cver -ge [version]$installedVer)) { $older = $false } } catch {}
  if ($older) { $stale += $cfull }
}
if ($stale.Count -eq 0) {
  Write-Host '  PATH copies: none behind the installed version'
} else {
  foreach ($c in $stale) {
    if (Test-Locked $c) {
      Write-Host "  PATH copy LOCKED: $c" -ForegroundColor Yellow
      $lockers = Get-Lockers $c
      if ($lockers.Count -eq 0) {
        Write-Host '    could not resolve the locking process; check Get-Process reticle'
      } else {
        foreach ($pr in $lockers) {
          Write-Host ("    PID {0}  {1}" -f $pr.ProcessId, $pr.Name)
        }
      }
      Write-Host '    close that process, then run (reticle-gui.exe stays untouched):'
      Write-Host ("      Copy-Item '{0}' '{1}' -Force" -f $targetExe, $c)
    } else {
      try {
        Copy-Item $targetExe $c -Force
        $staleGui = Join-Path (Split-Path $c) 'reticle-gui.exe'
        if ((Test-Path $targetGui) -and (Test-Path $staleGui)) {
          Copy-Item $targetGui $staleGui -Force
        }
        Write-Host "  PATH copy synced: $c" -ForegroundColor Green
      } catch {
        Write-Host "  PATH copy could not be synced: $c ($($_.Exception.Message))" -ForegroundColor Yellow
      }
    }
  }
}

# --- skill ---
if (-not $NoSkill) {
  try {
    $skillDir = Join-Path $env:USERPROFILE '.agents\skills\reticle'
    New-Item -ItemType Directory -Force -Path $skillDir | Out-Null
    Invoke-WebRequest -Uri "https://raw.githubusercontent.com/$repo/main/skills/reticle/SKILL.md" `
      -OutFile (Join-Path $skillDir 'SKILL.md') -UseBasicParsing
    Write-Host "  skill:  $skillDir\SKILL.md"
  } catch {
    Write-Host "  skill:  skipped ($($_.Exception.Message))"
  }
}

Write-Host ''
Write-Host '  Doctor (self-check):' -ForegroundColor Green
try {
  & (Join-Path $Dir 'reticle.exe') doctor
} catch {
  Write-Host "  doctor did not run yet: $($_.Exception.Message)" -ForegroundColor Yellow
}

Write-Host ''
Write-Host '  Done. Try it:' -ForegroundColor Green
Write-Host '    reticle --space work open https://example.com'
Write-Host '    reticle --space work snapshot'
Write-Host '    reticle gui --space work          # the GUI console (0.8.0+)'
Write-Host ''
Write-Host '  MCP (stdio) - add to your agent host:'
Write-Host '    Claude Code:  claude mcp add reticle -- reticle mcp --space work'
Write-Host '    Codex CLI:    codex mcp add reticle -- reticle mcp --space work'
Write-Host '    JSON config:  {"mcpServers":{"reticle":{"command":"reticle","args":["mcp","--space","work"]}}}'
Write-Host ''
