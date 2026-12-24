@echo off
rem Starts a normal run and puts the results beside this file.
rem Options can be given after the name, for instance:  "Run benchmark.cmd" --small
setlocal
cd /d "%~dp0"
title Bex benchmark
if /i "%~1"=="--quick" (
echo Bex benchmark, a quick look. It takes 5 to 10 minutes. Its numbers are not for publishing.
) else (
echo Bex benchmark. A normal run takes 15 to 20 minutes.
)
echo Please do not touch the mouse or the keyboard while it runs.
echo It is working as long as the time at the lower right of the screen moves on.
echo To stop it, press Ctrl+C, whichever window is in front. It then cleans up and ends by itself.
echo.
BexBench.exe %*
echo.
pause
