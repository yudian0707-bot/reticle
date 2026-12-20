@echo off
rem Generic remote task runner for the .22 box (pure ASCII, CRLF).
rem Reads the powershell file name from scripts\task.target, runs it in the
rem interactive session (the task is created with schtasks /IT), and writes
rem C:\Users\worker\projects\agent-browser\<name>.log ending with TASKEXIT=n.
setlocal
rem ROOT = the tree that owns this file (works for both main and -dev roots)
for %%I in ("%~dp0..") do set ROOT=%%~fI
set TARGETFILE=%ROOT%\scripts\task.target
set PS1=
for /f "usebackq tokens=* delims=" %%i in ("%TARGETFILE%") do if not defined PS1 set PS1=%%i
if not defined PS1 goto notarget
set LOG=%ROOT%\%PS1:.ps1=.log%
if exist "%LOG%" del /q "%LOG%" >nul 2>&1
echo === %PS1% %DATE% %TIME% === >> "%LOG%"
powershell -NoProfile -ExecutionPolicy Bypass -File "%ROOT%\scripts\%PS1%" >> "%LOG%" 2>&1
set RC=%ERRORLEVEL%
echo TASKEXIT=%RC% >> "%LOG%"
exit /b %RC%

:notarget
echo NO_TARGET_SPECIFIED > "%ROOT%\task.log"
echo TASKEXIT=2 >> "%ROOT%\task.log"
exit /b 2
