@echo off
rem Fetches Git for Windows into bayan-data\git. See bayan-data\get-git.ps1.
"%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -ExecutionPolicy Bypass -File "%~dp0bayan-data\get-git.ps1"
set result=%errorlevel%
if not "%~1"=="/q" pause
exit /b %result%
