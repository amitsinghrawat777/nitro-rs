@echo off
setlocal
title nitro-rs Installer

set "SRC=%~dp0nitro-rs.exe"
set "INSTALL_DIR=%LOCALAPPDATA%\Programs\nitro-rs"
set "TARGET=%INSTALL_DIR%\nitro-rs.exe"

if not exist "%SRC%" (
    echo [ERROR] nitro-rs.exe was not found in "%~dp0".
    echo Please extract the full ZIP archive first, then run Install-nitro-rs.bat again.
    pause
    exit /b 1
)

echo ============================================
echo   nitro-rs v0.5.0 - Quick Windows Installer
echo ============================================
echo.
echo Install folder: %INSTALL_DIR%
echo.

if not exist "%INSTALL_DIR%" mkdir "%INSTALL_DIR%"

copy /Y "%SRC%" "%TARGET%" >nul
if errorlevel 1 (
    echo [ERROR] Could not copy nitro-rs.exe. If nitro-rs is currently running,
    echo quit it from the system tray and run this installer again.
    pause
    exit /b 1
)

echo Creating Start Menu and Desktop shortcuts...
powershell -NoProfile -ExecutionPolicy Bypass -Command ^
  "$ws = New-Object -ComObject WScript.Shell; " ^
  "$exe = '%TARGET%'; " ^
  "$dir = '%INSTALL_DIR%'; " ^
  "foreach ($lnk in @('%APPDATA%\Microsoft\Windows\Start Menu\Programs\nitro-rs.lnk', '%USERPROFILE%\Desktop\nitro-rs.lnk')) { " ^
  "  $s = $ws.CreateShortcut($lnk); " ^
  "  $s.TargetPath = $exe; " ^
  "  $s.WorkingDirectory = $dir; " ^
  "  $s.IconLocation = $exe + ',0'; " ^
  "  $s.Description = 'nitro-rs Hardware Monitor & Fan Controller'; " ^
  "  $s.Save(); " ^
  "}"

echo.
echo [OK] nitro-rs installed successfully!
echo.
echo Tip: Right-click the shortcut and choose "Run as administrator"
echo      for full CPU temperature and fan speed control.
echo.
set /p LAUNCH="Launch nitro-rs now? (Y/N): "
if /I "%LAUNCH%"=="Y" start "" "%TARGET%"
endlocal
