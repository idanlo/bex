@echo off
rem Starts a normal run and puts the results beside this file.
rem Options can be given after the name, for instance:  "Run benchmark.cmd" --small
setlocal
cd /d "%~dp0"
title Bex benchmark
echo Bex benchmark. A normal run takes 15 to 20 minutes. Please do not touch the mouse or the keyboard.
echo As long as the time in this window moves on, it is working.
echo To stop it: click this window, then press Ctrl+C. If nothing happens, press Ctrl+C once more.
echo It then cleans up and ends by itself.
echo.
BexBench.exe %*
echo.
pause
