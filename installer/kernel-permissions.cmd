@echo off
rem reticle — grant AppContainer (all packaged apps, S-1-15-2-1) read+execute on the bundled kernel.
rem Run this once after unpacking the portable zip (or let the installer do it).
setlocal
set "KDIR=%~dp0kernel"
if not exist "%KDIR%\chrome.exe" (
  echo [reticle] bundled kernel not found at "%KDIR%" - lite build, nothing to do.
  exit /b 0
)
icacls "%KDIR%" /grant *S-1-15-2-1:(OI)(CI)(RX) /T /Q >nul
if errorlevel 1 (
  echo [reticle] FAILED: could not grant AppContainer read/execute on "%KDIR%".
  echo            Right-click -^> Run as administrator, then run this script again.
  exit /b 1
)
echo [reticle] OK: AppContainer ^(S-1-15-2-1^) can read/execute "%KDIR%".
exit /b 0
