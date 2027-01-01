@echo off
setlocal
cd /d "%~dp0"
where uv.exe >nul 2>&1
if errorlevel 1 (
    echo Install uv from https://docs.astral.sh/uv/ then run setup again.
    exit /b 1
)
if not exist ".venv\Scripts\python.exe" (
    uv venv --python 3.13 .venv || exit /b 1
)
uv pip install --python ".venv\Scripts\python.exe" -r requirements.txt || exit /b 1
".venv\Scripts\python.exe" install.py %* || exit /b 1
echo Run launch.cmd to start KnobTalk.
