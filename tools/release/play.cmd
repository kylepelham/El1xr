@echo off
rem El1xr: starts the game with this package's victory.exe through tools\lancer_victory.ps1.
rem Usage: play.cmd [game folder]   (or double-click it, or drop the game folder onto it)
setlocal
set "HERE=%~dp0"
set "GAMEDIR=%~1"
if "%GAMEDIR%"=="" (
    echo Drag your game folder ^(the one that holds game_scarlett_master.exe^) into this window, then press Enter.
    set /p "GAMEDIR=Game folder: "
)
set "GAMEDIR=%GAMEDIR:"=%"
if "%GAMEDIR:~-1%"=="\" set "GAMEDIR=%GAMEDIR:~0,-1%"
if not exist "%GAMEDIR%\game_scarlett_master.exe" (
    echo game_scarlett_master.exe was not found in "%GAMEDIR%".
    pause
    exit /b 1
)
set "LAUNCH=powershell -NoProfile -ExecutionPolicy Bypass -File "%HERE%tools\lancer_victory.ps1" -VictoryExe "%HERE%victory.exe" -GameDir "%GAMEDIR%""
set /p VERSION=<"%HERE%VERSION"
set "WARMED=%LOCALAPPDATA%\victory\el1xr-warmed-%VERSION%.txt"
if not exist "%WARMED%" (
    echo First start of El1xr %VERSION%: translating the game's shaders, about 10 minutes.
    %LAUNCH% -Precompile -Warm -NoGame
    if errorlevel 1 (
        echo The shader translation stopped with an error. See the lines above.
        pause
        exit /b 1
    )
    if not exist "%LOCALAPPDATA%\victory" mkdir "%LOCALAPPDATA%\victory"
    >"%WARMED%" echo %VERSION%
)
%LAUNCH%
set "CODE=%ERRORLEVEL%"
if not "%CODE%"=="0" (
    echo The game ended with code %CODE%. crashes.log is in %LOCALAPPDATA%\victory\data.
    pause
)
exit /b %CODE%
