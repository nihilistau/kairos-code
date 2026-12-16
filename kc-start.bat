@echo off
rem Double-click or run from a terminal: starts the local model server, then kc. Options as in kc-start.ps1.
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0kc-start.ps1" %*
if "%~1"=="" pause
