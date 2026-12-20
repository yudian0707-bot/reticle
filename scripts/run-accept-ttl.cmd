@echo off
rem TTL acceptance wrapper (pure ASCII, CRLF). Started by scheduled task AB_ACCEPTTTL
rem with /IT so browsers run in the interactive session of user worker.
rem Result: <ROOT>\accept-ttl.log, last line is EXITCODE=n (0 = all checks passed).
setlocal
rem ROOT is derived from this script's location (%~dp0 = <root>\scripts\),
rem so the same wrapper works in any deploy root (main tree / dev tree).
for %%I in ("%~dp0..") do set "ROOT=%%~fI"
rem Optional per-deploy env (AGENT_BROWSER_HOME / ports / TTL), written by deploy-22.sh.
if exist "%ROOT%\scripts\ab-env.cmd" call "%ROOT%\scripts\ab-env.cmd"
set LOG=%ROOT%\accept-ttl.log

if not exist "%ROOT%\target\release\agent-browser.exe" (
  echo MISSING-EXE: run deploy-22.sh first >> "%LOG%"
  echo EXITCODE=1 >> "%LOG%"
  exit /b 1
)

if exist "%LOG%" del /q "%LOG%" >nul 2>&1

echo === agent-browser TTL acceptance %DATE% %TIME% === >> "%LOG%"
rem AB_TTL_SECS drives the reaper's TTL; 20s keeps this acceptance under 2 minutes.
if not defined AB_TTL_SECS set "AB_TTL_SECS=20"
powershell -NoProfile -ExecutionPolicy Bypass -File "%ROOT%\scripts\accept-ttl.ps1" >> "%LOG%" 2>&1
set RC=%ERRORLEVEL%
echo EXITCODE=%RC% >> "%LOG%"
exit /b %RC%
