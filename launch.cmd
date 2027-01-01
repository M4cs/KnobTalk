@echo off
cd /d "%~dp0"
if not exist "KnobTalk.exe" (
 echo Run setup.cmd first.
 exit /b 1
)
start "" "%~dp0KnobTalk.exe"
