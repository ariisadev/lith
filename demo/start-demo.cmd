@echo off
rem Start the Lith demo. Add --reset to bring back the original samples.
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0start-demo.ps1" %*
if errorlevel 1 pause
