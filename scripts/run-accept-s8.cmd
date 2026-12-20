@echo off
rem S8 acceptance wrapper (pure ASCII, CRLF). Started by scheduled task AB_ACCEPT8
rem with /IT so the GUI kernel runs in the interactive session of user worker.
rem Result: <ROOT>\accept-s8.log, last line is EXITCODE=n.
setlocal
for %%I in ("%~dp0..") do set "ROOT=%%~fI"
if exist "%ROOT%\scripts\ab-env.cmd" call "%ROOT%\scripts\ab-env.cmd"
set LOG=%ROOT%\accept-s8.log

if not exist "%ROOT%\target\release\agent-browser.exe" (
  echo MISSING-EXE: run deploy-22.sh first >> "%LOG%"
  echo EXITCODE=1 >> "%LOG%"
  exit /b 1
)

if exist "%LOG%" del /q "%LOG%" >nul 2>&1

echo === agent-browser S8 acceptance %DATE% %TIME% === >> "%LOG%"
powershell -NoProfile -ExecutionPolicy Bypass -File "%ROOT%\scripts\accept-s8.ps1" >> "%LOG%" 2>&1
set RC=%ERRORLEVEL%
echo EXITCODE=%RC% >> "%LOG%"
exit /b %RC%
