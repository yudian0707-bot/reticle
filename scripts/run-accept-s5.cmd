@echo off
rem S5 acceptance wrapper (pure ASCII, CRLF). Started by scheduled task AB_ACCEPT5
rem with /IT so the GUI window opens in the interactive session of user worker.
rem Result: <ROOT>\accept-s5.log, last line is EXITCODE=n (0 = all four checks passed).
setlocal
rem ROOT is derived from this script's location (%~dp0 = <root>\scripts\),
rem so the same wrapper works in any deploy root (main tree / dev tree).
for %%I in ("%~dp0..") do set "ROOT=%%~fI"
rem Optional per-deploy env (AGENT_BROWSER_HOME / ports), written by deploy-22.sh.
if exist "%ROOT%\scripts\ab-env.cmd" call "%ROOT%\scripts\ab-env.cmd"
set LOG=%ROOT%\accept-s5.log

if not exist "%ROOT%\target\release\agent-browser.exe" (
  echo MISSING-EXE: run deploy-22.sh first >> "%LOG%"
  echo EXITCODE=1 >> "%LOG%"
  exit /b 1
)
if not exist "%ROOT%\target\release\agent-browser-gui.exe" (
  echo MISSING-GUI: run deploy-22.sh first >> "%LOG%"
  echo EXITCODE=1 >> "%LOG%"
  exit /b 1
)

if exist "%LOG%" del /q "%LOG%" >nul 2>&1

echo === agent-browser S5 acceptance %DATE% %TIME% === >> "%LOG%"
powershell -NoProfile -ExecutionPolicy Bypass -File "%ROOT%\scripts\accept-s5.ps1" >> "%LOG%" 2>&1
set RC=%ERRORLEVEL%
echo EXITCODE=%RC% >> "%LOG%"
exit /b %RC%
