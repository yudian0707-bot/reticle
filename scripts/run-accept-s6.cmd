@echo off
rem S6 acceptance wrapper (pure ASCII, CRLF). Started by scheduled task AB_ACCEPT6
rem with /IT so browsers/GUI run in the interactive session of user yudia.
rem Result: <ROOT>\accept-s6.log, last line is EXITCODE=n (0 = all final checks passed).
setlocal
set ROOT=C:\Users\yudia\projects\agent-browser
set LOG=%ROOT%\accept-s6.log

if not exist "%ROOT%\target\release\agent-browser.exe" (
  echo MISSING-EXE: run deploy-22.sh first >> "%LOG%"
  echo EXITCODE=1 >> "%LOG%"
  exit /b 1
)

if exist "%LOG%" del /q "%LOG%" >nul 2>&1

echo === agent-browser S6 acceptance %DATE% %TIME% === >> "%LOG%"
powershell -NoProfile -ExecutionPolicy Bypass -File "%ROOT%\scripts\accept-s6.ps1" >> "%LOG%" 2>&1
set RC=%ERRORLEVEL%
echo EXITCODE=%RC% >> "%LOG%"
exit /b %RC%
