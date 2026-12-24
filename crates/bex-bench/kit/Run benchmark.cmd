@echo off
rem Starts a normal run with no questions and puts the results beside this file.
rem Options can be given after the name, for instance:  "Run benchmark.cmd" --quick
setlocal
cd /d "%~dp0"
title Bex benchmark
echo Bex benchmark. It takes about 15 minutes. Please do not touch the mouse or the keyboard.
echo To stop it: click this window, then press Ctrl+C. It cleans up and ends by itself.
echo.
BexBench.exe --results "%~dp0results" %*
echo.
pause
