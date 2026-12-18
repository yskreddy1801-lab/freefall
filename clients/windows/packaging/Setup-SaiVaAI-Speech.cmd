@echo off
setlocal
title SaiVa AI Speech Setup
set "PY=%~dp0brain\python\python.exe"
if not exist "%PY%" (
    echo Bundled Python is missing. Repair or reinstall SaiVa AI.
    pause
    exit /b 1
)
echo The local Whisper small speech model is approximately 250 MB.
echo Model files are verified against pinned SHA-256 checksums.
echo Nothing is recorded and no transcript or API key is sent.
echo The model is installed for the current Windows user.
choice /C YN /N /M "Download or repair the speech model now? [Y/N] "
if errorlevel 2 exit /b 0
"%PY%" -I -B -m freefall.cli speech-model install whisper:small
if errorlevel 1 (
    echo Local speech setup failed. Check the message above and retry.
    pause
    exit /b 1
)
echo Setup complete. Return to SaiVa AI, record speech, and transcribe locally.
pause
