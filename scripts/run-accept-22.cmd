@echo off
rem S1 acceptance wrapper. Started by scheduled task AB_ACCEPT (/IT: runs in the
rem interactive session where user yudia is logged on, which the GUI kernel needs).
rem
rem Why the work goes through a batch file instead of schtasks /TR directly:
rem   Redirection plus nested quotes inside /TR is unreliable (measured last round:
rem   task result was 1 and accept.log was never created).
rem   Keeping the redirection inside this .cmd and pointing /TR at it stays clean.
rem
rem Usage (on the .22 box):
rem   schtasks /Create /TN AB_ACCEPT /TR "C:\Users\yudia\projects\agent-browser\scripts\run-accept-22.cmd" /SC ONCE /ST 23:59 /SD 2099/12/31 /IT /RL HIGHEST /F
rem   schtasks /Run /TN AB_ACCEPT
rem Result: ROOT\accept.log, last line is EXITCODE=n (0 means all five checks passed).

setlocal
set ROOT=C:\Users\yudia\projects\agent-browser
set LOG=%ROOT%\accept.log

if not exist "%ROOT%\target\release\agent-browser.exe" (
  echo MISSING-EXE: run deploy-22.sh first >> "%LOG%"
  echo EXITCODE=1 >> "%LOG%"
  exit /b 1
)

if exist "%LOG%" del /q "%LOG%" >nul 2>&1

echo === agent-browser S1 acceptance %DATE% %TIME% === >> "%LOG%"
powershell -NoProfile -ExecutionPolicy Bypass -File "%ROOT%\scripts\accept-s1.ps1" >> "%LOG%" 2>&1
set RC=%ERRORLEVEL%
echo EXITCODE=%RC% >> "%LOG%"
exit /b %RC%
