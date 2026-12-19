@echo off
setlocal
set "ARCH=x64"
if /I "%PROCESSOR_ARCHITECTURE%"=="ARM64" set "ARCH=arm64"
if /I "%PROCESSOR_ARCHITEW6432%"=="ARM64" set "ARCH=arm64"
set "APP=%~dp0rust\artifacts\win-%ARCH%\KeySpeak.exe"
if not exist "%APP%" (
    powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0rust\Build.ps1" -Architecture %ARCH%
    if errorlevel 1 exit /b 1
)
start "" "%APP%" %*
