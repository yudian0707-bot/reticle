# reticle one-command installer (Windows)
#
#   powershell -NoProfile -ExecutionPolicy Bypass -c "irm https://github.com/yudian0707-bot/reticle/releases/latest/download/reticle-install.ps1 | iex"
#
# What it does:
#   1. downloads reticle.exe + reticle-gui.exe from the latest GitHub Release
#      (temp .tmp first, verified against SHA256SUMS.txt, then replaced in place)
#   2. installs to %LOCALAPPDATA%\Programs\reticle
#   3. adds that directory to the user PATH (exact ';' segment match) and refreshes this session
#   4. checks earlier PATH copies of reticle.exe (version via `reticle --version` + SHA256):
#      syncs a stale unlocked copy; for a locked one prints PID / process name + the copy command
#   5. optional Start Menu shortcut for the GUI console
#   6. installs the agent skill to %USERPROFILE%\.agents\skills\reticle\SKILL.md
#
# Options:
#   -Full          also download the portable zip (Lite ~10 MB; no bundled kernel since 0.11.0)
#   -NoSkill       skip the skill file
#   -NoShortcut    do not create the Start Menu shortcut
#   -Dir PATH      install directory (default %LOCALAPPDATA%\Programs\reticle)
param(
  [string]$Dir = (Join-Path $env:LOCALAPPDATA 'Programs\reticle'),
  [switch]$Full,
  [switch]$NoSkill,
  [switch]$NoShortcut
)

$ErrorActionPreference = 'Stop'
# Windows PowerShell 5.1 defaults to TLS 1.0 for some hosts; GitHub needs 1.2+.
try { [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12 } catch {}
$ProgressPreference = 'SilentlyContinue'

$repo = 'yudian0707-bot/reticle'
$base = "https://github.com/$repo/releases/latest/download"
$targetExe = Join-Path $Dir 'reticle.exe'
$targetGui = Join-Path $Dir 'reticle-gui.exe'

Write-Host ''
Write-Host '  reticle installer' -ForegroundColor Cyan
Write-Host '  -----------------------'
New-Item -ItemType Directory -Force -Path $Dir | Out-Null

function Get-ExeVersion([string]$p) {
  try {
    $line = & $p --version 2>$null | Select-Object -First 1
    if ("$line" -match '(\d+\.\d+\.\d+)') { return $Matches[1] }
  } catch {}
  return ''
}
function Get-Sha256([string]$p) {
  try { return (Get-FileHash -Algorithm SHA256 -Path $p).Hash.ToLower() } catch { return '' }
}
function Test-Locked([string]$p) {
  if (-not (Test-Path $p)) { return $false }
  try { $fs = [IO.File]::Open($p, 'Open', 'ReadWrite', 'ReadWrite'); $fs.Close(); return $false } catch {
    # Only a sharing violation (0x80070020) means another process holds the file;
    # access denied / read-only attribute is a permission problem, not a lock.
    $hr = 0
    try { $hr = [int]$_.Exception.HResult } catch {}
    if ($_.Exception -is [System.UnauthorizedAccessException] -or $hr -eq -2147024891) { return $false }
    return ($hr -eq -2147024864 -or $hr -eq 32)
  }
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
function Get-SumsTable([string]$txt) {
  $t = @{}
  foreach ($line in ($txt -split "`n")) {
    $l = $line.Trim()
    if (-not $l) { continue }
    $parts = $l -split '\s+'
    if ($parts.Count -ge 2 -and $parts[0].Length -eq 64) { $t[$parts[1].TrimStart('*')] = $parts[0].ToLower() }
  }
  return $t
}

# Download to a sibling .tmp -> verify SHA256SUMS.txt -> replace in place; only HTTP 404 means 'old release has no such asset'.
function Install-FromRelease([string]$name, [string]$dest, $sums) {
  $tmp = "$dest.tmp"
  try {
    Invoke-WebRequest -Uri "$base/$name" -OutFile $tmp -UseBasicParsing
  } catch {
    $status = $null
    try { $status = [int]$_.Exception.Response.StatusCode } catch {}
    Remove-Item $tmp -Force -ErrorAction SilentlyContinue
    if ($status -eq 404) { return 'notfound' }
    throw "download $name failed (HTTP $status): $($_.Exception.Message)"
  }
  if ($sums -and $sums.ContainsKey($name)) {
    $got = Get-Sha256 $tmp
    if ($got -ne $sums[$name]) {
      Remove-Item $tmp -Force -ErrorAction SilentlyContinue
      throw "SHA256 mismatch for ${name}: got $got, want $($sums[$name])"
    }
  }
  try {
    Move-Item -Force -Path $tmp -Destination $dest
  } catch {
    Remove-Item $tmp -Force -ErrorAction SilentlyContinue
    if (Test-Locked $dest) {
      Write-Host "  $name is LOCKED - cannot replace $dest" -ForegroundColor Yellow
      foreach ($pr in (Get-Lockers $dest)) { Write-Host ("    PID {0}  {1}" -f $pr.ProcessId, $pr.Name) }
      Write-Host '    close that process, then run the installer again.'
      throw "install aborted: $name is locked by a running process"
    }
    throw "write $dest failed (check permissions / read-only dir): $($_.Exception.Message)"
  }
  return 'ok'
}

# Checksum manifest: if unavailable, warn and skip (do not fail the install on a flaky manifest).
$sums = $null
try {
  $raw = (Invoke-WebRequest -Uri "$base/SHA256SUMS.txt" -UseBasicParsing).Content
  if ($raw -is [byte[]]) { $raw = [Text.Encoding]::UTF8.GetString($raw) }
  $sums = Get-SumsTable ([string]$raw)
  Write-Host ("  SHA256SUMS.txt: {0} entries" -f $sums.Count)
} catch {
  $st = $null; try { $st = [int]$_.Exception.Response.StatusCode } catch {}
  Write-Host "  SHA256SUMS.txt unavailable (HTTP $st) - installing without checksum verification" -ForegroundColor Yellow
}

if ($Full) {
  $zip = Join-Path $env:TEMP 'reticle-win-x64.zip'
  $tmp = Join-Path $env:TEMP 'reticle-full'
  Write-Host '  downloading reticle-win-x64.zip (Lite portable bundle, ~10 MB)...'
  Invoke-WebRequest -Uri "$base/reticle-win-x64.zip" -OutFile $zip -UseBasicParsing
  if ($sums -and $sums.ContainsKey('reticle-win-x64.zip')) {
    $got = Get-Sha256 $zip
    if ($got -ne $sums['reticle-win-x64.zip']) {
      Remove-Item $zip -Force -ErrorAction SilentlyContinue
      throw "SHA256 mismatch for reticle-win-x64.zip: got $got"
    }
  }
  if (Test-Path $tmp) { Remove-Item $tmp -Recurse -Force }
  Expand-Archive -Path $zip -DestinationPath $tmp -Force
  Copy-Item (Join-Path $tmp 'reticle-win-x64\*') $Dir -Recurse -Force
  Remove-Item $zip -Force -ErrorAction SilentlyContinue
  Remove-Item $tmp -Recurse -Force -ErrorAction SilentlyContinue
  $kdir = Join-Path $Dir 'kernel'
  if (Test-Path (Join-Path $kdir 'chrome.exe')) {
    $permScript = Join-Path $Dir 'kernel-permissions.cmd'
    if (Test-Path $permScript) {
      & cmd.exe /c "`"$permScript`"" | Out-Null
    } else {
      & icacls.exe $kdir '/grant' '*S-1-15-2-1:(OI)(CI)(RX)' '/T' '/Q' | Out-Null
    }
    [Environment]::SetEnvironmentVariable('RETICLE_KERNEL', (Join-Path $kdir 'chrome.exe'), 'User')
    Write-Host "  installed full bundle (kernel: $(Join-Path $kdir 'chrome.exe'))"
  } else {
    Write-Host '  installed Lite portable bundle (no bundled kernel; uses system Chrome/Edge - or run: reticle engine install chromium)'
  }
} else {
  Write-Host '  downloading reticle.exe...'
  $r1 = Install-FromRelease 'reticle.exe' $targetExe $sums
  Write-Host "  installed: $targetExe (v$(Get-ExeVersion $targetExe))"
  Write-Host '  downloading reticle-gui.exe...'
  $r2 = Install-FromRelease 'reticle-gui.exe' $targetGui $sums
  if ($r2 -eq 'notfound') {
    Write-Host '  reticle-gui.exe not found in this release (HTTP 404) - older asset set, CLI only' -ForegroundColor Yellow
  } else {
    Write-Host "  installed: $targetGui"
  }
}

# --- user PATH: exact ';' segment match; also append $Dir to this session PATH ---
$userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
if ($null -eq $userPath) { $userPath = '' }
function Normalize-Dir([string]$s) {
  try { return ([IO.Path]::GetFullPath($s.Trim().Trim('"'))).TrimEnd('\').ToLowerInvariant() } catch { return $s.Trim().Trim('"').TrimEnd('\').ToLowerInvariant() }
}
$wantDir = Normalize-Dir $Dir
$segments = @($userPath -split ';' | Where-Object { $_ -ne '' })
$hasDir = $false
foreach ($seg in $segments) { if ((Normalize-Dir $seg) -eq $wantDir) { $hasDir = $true } }
if (-not $hasDir) {
  $newUserPath = ($segments + $Dir) -join ';'
  [Environment]::SetEnvironmentVariable('Path', $newUserPath, 'User')
  $userPath = $newUserPath
  Write-Host '  PATH: added to user PATH (open a new terminal to pick it up)'
} else {
  Write-Host '  PATH: already present'
}
$envSegments = @($env:Path -split ';' | Where-Object { $_ -ne '' })
$inSession = $false
foreach ($seg in $envSegments) { if ((Normalize-Dir $seg) -eq $wantDir) { $inSession = $true } }
if (-not $inSession) { $env:Path = ($env:Path.TrimEnd(';') + ';' + $Dir) }

# --- stale earlier PATH copies (version via reticle --version + SHA256, not FileVersion) ---
$installedVer = Get-ExeVersion $targetExe
$installedSha = Get-Sha256 $targetExe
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
  $csha = Get-Sha256 $candidate
  if ($csha -and $csha -eq $installedSha) { continue }
  $cver = Get-ExeVersion $candidate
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
        foreach ($pr in $lockers) { Write-Host ("    PID {0}  {1}" -f $pr.ProcessId, $pr.Name) }
      }
      Write-Host '    close that process, then run (reticle-gui.exe stays untouched):'
      Write-Host ("      Copy-Item '{0}' '{1}' -Force" -f $targetExe, $c)
    } else {
      try {
        Copy-Item $targetExe $c -Force
        $staleGui = Join-Path (Split-Path $c) 'reticle-gui.exe'
        if ((Test-Path $targetGui) -and (Test-Path $staleGui)) { Copy-Item $targetGui $staleGui -Force }
        Write-Host "  PATH copy synced: $c" -ForegroundColor Green
      } catch {
        Write-Host "  PATH copy could not be synced: $c ($($_.Exception.Message))" -ForegroundColor Yellow
      }
    }
  }
}

# --- Start Menu shortcut for the GUI console (skip with -NoShortcut) ---
if (-not $NoShortcut) {
  try {
    if (Test-Path $targetGui) {
      $lnk = Join-Path ([Environment]::GetFolderPath('Programs')) 'reticle GUI.lnk'
      $ws = New-Object -ComObject WScript.Shell
      $sc = $ws.CreateShortcut($lnk)
      $sc.TargetPath = $targetGui
      $sc.WorkingDirectory = $Dir
      $sc.Description = 'reticle GUI console (the browser an agent can aim)'
      $sc.Save()
      Write-Host "  shortcut: $lnk"
    }
  } catch {
    Write-Host "  shortcut: skipped ($($_.Exception.Message))" -ForegroundColor Yellow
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
try { & (Join-Path $Dir 'reticle.exe') doctor } catch { Write-Host "  doctor did not run yet: $($_.Exception.Message)" -ForegroundColor Yellow }
Write-Host ''
Write-Host '  Done. Try it:' -ForegroundColor Green
Write-Host '    reticle --space work open https://example.com'
Write-Host '    reticle --space work snapshot -i'
Write-Host '    reticle read                       # clean Markdown of the page'
Write-Host '    reticle gui --space work          # the GUI console'
Write-Host ''
Write-Host '  MCP (stdio) - add to your agent host:'
Write-Host '    Claude Code:  claude mcp add reticle -- reticle mcp --space work'
Write-Host '    Codex CLI:    codex mcp add reticle -- reticle mcp --space work'
Write-Host '    JSON config:  {"mcpServers":{"reticle":{"command":"reticle","args":["mcp","--space","work"]}}}'
Write-Host ''
