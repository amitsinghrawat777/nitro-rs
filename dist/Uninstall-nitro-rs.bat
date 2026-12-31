@echo off
setlocal
title nitro-rs Uninstaller

set "INSTALL_DIR=%LOCALAPPDATA%\Programs\nitro-rs"

echo ============================================
echo   nitro-rs Uninstaller
echo ============================================
echo.
echo Please quit nitro-rs from the system tray before continuing.
pause

del /F /Q "%APPDATA%\Microsoft\Windows\Start Menu\Programs\nitro-rs.lnk" 2>nul
del /F /Q "%USERPROFILE%\Desktop\nitro-rs.lnk" 2>nul

if exist "%INSTALL_DIR%" (
    rmdir /S /Q "%INSTALL_DIR%"
)

if exist "%INSTALL_DIR%" (
    echo [WARN] Could not remove "%INSTALL_DIR%" because nitro-rs.exe is still running.
    echo Quit nitro-rs from the system tray and run this script again.
) else (
    echo [OK] nitro-rs and its shortcuts have been removed.
    echo Note: Your saved fan curve config (if any) remains at %APPDATA%\nitro-rs\config.ini
)
echo.
pause
endlocal
