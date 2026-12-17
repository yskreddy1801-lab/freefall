@echo off
setlocal DisableDelayedExpansion
rem Preview launcher: no device, capture or cloud session starts automatically.
set "BIN=%~dp0bin"
set "PY=%~dp0brain\python\python.exe"
if not "%~1"=="" set "PY=%~f1"
:menu
echo.
echo SaiVa AI Windows developer preview
echo 1. Simulated desktop
echo 2. Offline screen capture
echo 3. Offline private-app capture
echo 4. Local audio recording and playback
echo 5. Local duplex voice diagnostic
echo 6. Exit
choice /c 123456 /n /m "Select a mode: "
if errorlevel 6 exit /b 0
if errorlevel 5 goto duplex
if errorlevel 4 goto audio
if errorlevel 3 goto private
if errorlevel 2 goto capture
if errorlevel 1 goto simulated
exit /b 1
:simulated
"%BIN%\freefall-native-preview.exe"
goto menu
:audio
"%BIN%\freefall-audio-preview.exe"
goto menu
:capture
if not exist "%PY%" goto missingpython
"%BIN%\freefall-native-preview.exe" --offline-capture "%PY%"
goto menu
:private
if not exist "%PY%" goto missingpython
"%BIN%\freefall-native-preview.exe" --offline-private "%PY%"
goto menu
:duplex
if not exist "%PY%" goto missingpython
"%BIN%\freefall-live-window.exe" --local-device "%PY%"
goto menu
:missingpython
echo A trusted Python 3.12 executable with the SaiVa AI runtime installed is required.
echo Run this launcher again with its absolute path as the first argument.
goto menu
