@echo off
rem S3 acceptance wrapper (pure ASCII, CRLF). Started by scheduled task AB_ACCEPT3
rem with /IT so the GUI kernel runs in the interactive session of user yudia.
rem Result: <ROOT>\accept-s3.log, last line is EXITCODE=n (0 = all four checks passed).
setlocal
set ROOT=C:\Users\yudia\projects\agent-browser
set LOG=%ROOT%\accept-s3.log

if not exist "%ROOT%\target\release\agent-browser.exe" (
  echo MISSING-EXE: run deploy-22.sh first >> "%LOG%"
  echo EXITCODE=1 >> "%LOG%"
  exit /b 1
)

if exist "%LOG%" del /q "%LOG%" >nul 2>&1

echo === agent-browser S3 acceptance %DATE% %TIME% === >> "%LOG%"
powershell -NoProfile -ExecutionPolicy Bypass -File "%ROOT%\scripts\accept-s3.ps1" >> "%LOG%" 2>&1
set RC=%ERRORLEVEL%
echo EXITCODE=%RC% >> "%LOG%"
exit /b %RC%
