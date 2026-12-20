# agent-browser one-command installer (Windows)
#
#   powershell -NoProfile -ExecutionPolicy Bypass -c "irm https://github.com/yudian0707-bot/agent-browser/releases/latest/download/install.ps1 | iex"
#
# What it does:
#   1. downloads agent-browser.exe (~15 MB) from the latest GitHub Release
#   2. installs it to %LOCALAPPDATA%\Programs\agent-browser
#   3. adds that directory to the user PATH
#   4. installs the agent skill to %USERPROFILE%\.agents\skills\agent-browser\SKILL.md
#   5. prints the MCP config / CLI one-liners
#
# Options (when run as a script):
#   -Full      also download the portable zip with the bundled Chromium kernel (~399 MB)
#   -NoSkill   skip the skill file
#   -Dir PATH  install directory (default %LOCALAPPDATA%\Programs\agent-browser)
param(
  [string]$Dir = (Join-Path $env:LOCALAPPDATA 'Programs\agent-browser'),
  [switch]$Full,
  [switch]$NoSkill
)

$ErrorActionPreference = 'Stop'
$repo = 'yudian0707-bot/agent-browser'
$base = "https://github.com/$repo/releases/latest/download"

Write-Host ''
Write-Host '  agent-browser installer' -ForegroundColor Cyan
Write-Host '  -----------------------'

New-Item -ItemType Directory -Force -Path $Dir | Out-Null

if ($Full) {
  $zip = Join-Path $env:TEMP 'agent-browser-win-x64.zip'
  $tmp = Join-Path $env:TEMP 'agent-browser-full'
  Write-Host '  downloading agent-browser-win-x64.zip (~399 MB, bundled Chromium kernel)...'
  Invoke-WebRequest -Uri "$base/agent-browser-win-x64.zip" -OutFile $zip -UseBasicParsing
  if (Test-Path $tmp) { Remove-Item $tmp -Recurse -Force }
  Expand-Archive -Path $zip -DestinationPath $tmp -Force
  Copy-Item (Join-Path $tmp 'agent-browser-win-x64\*') $Dir -Recurse -Force
  Remove-Item $zip -Force -ErrorAction SilentlyContinue
  Remove-Item $tmp -Recurse -Force -ErrorAction SilentlyContinue
  # Chromium's sandbox needs RX for ALL RESTRICTED APPLICATION PACKAGES (S-1-15-2-1)
  & icacls.exe (Join-Path $Dir 'kernel') '/grant' '*S-1-15-2-1:(OI)(CI)(RX)' '/T' '/Q' | Out-Null
  [Environment]::SetEnvironmentVariable('AGENT_BROWSER_KERNEL', (Join-Path $Dir 'kernel\chrome.exe'), 'User')
  Write-Host '  installed full bundle (kernel: ' -NoNewline; Write-Host (Join-Path $Dir 'kernel\chrome.exe') -NoNewline; Write-Host ')'
} else {
  $exe = Join-Path $Dir 'agent-browser.exe'
  Write-Host '  downloading agent-browser.exe (~15 MB)...'
  Invoke-WebRequest -Uri "$base/agent-browser.exe" -OutFile $exe -UseBasicParsing
  Write-Host "  installed: $exe"
}

# --- user PATH ---
$userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
if ($null -eq $userPath) { $userPath = '' }
if ($userPath -notlike "*$Dir*") {
  [Environment]::SetEnvironmentVariable('Path', ($userPath.TrimEnd(';') + ';' + $Dir), 'User')
  Write-Host '  PATH: added to user PATH (open a new terminal to pick it up)'
} else {
  Write-Host '  PATH: already present'
}

# --- skill ---
if (-not $NoSkill) {
  try {
    $skillDir = Join-Path $env:USERPROFILE '.agents\skills\agent-browser'
    New-Item -ItemType Directory -Force -Path $skillDir | Out-Null
    Invoke-WebRequest -Uri "https://raw.githubusercontent.com/$repo/main/skills/agent-browser/SKILL.md" `
      -OutFile (Join-Path $skillDir 'SKILL.md') -UseBasicParsing
    Write-Host "  skill:  $skillDir\SKILL.md"
  } catch {
    Write-Host "  skill:  skipped ($($_.Exception.Message))"
  }
}

Write-Host ''
Write-Host '  Done. Try it:' -ForegroundColor Green
Write-Host '    agent-browser --space work --headless open https://example.com'
Write-Host '    agent-browser --space work snapshot'
Write-Host ''
Write-Host '  MCP (stdio) - add to your agent host:'
Write-Host '    Claude Code:  claude mcp add agent-browser -- agent-browser mcp --space work --headless'
Write-Host '    Codex CLI:    codex mcp add agent-browser -- agent-browser mcp --space work --headless'
Write-Host '    JSON config:  {"mcpServers":{"agent-browser":{"command":"agent-browser","args":["mcp","--space","work","--headless"]}}}'
Write-Host ''
