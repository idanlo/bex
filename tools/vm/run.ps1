# Start a staged Bex build on this VM's desktop and print its process id.
#
#   powershell.exe -NoProfile -ExecutionPolicy Bypass -File Z:\bex\tools\vm\run.ps1 -Stage <stage>
#       [-Exe bex.exe] [-Arguments "C:\BexTest\names"] [-Env "BEX_LOG=debug,X=Y"] [-KeepData] [-NoFocus]
#
# What it does:
#   1. Stops any running copy of that exe.
#   2. Copies Z:\bex-out\<stage>\ to C:\dev\run\<stage>\ (never run from Z: — it is a network drive,
#      which changes start-up time and file locking).
#   3. Points BEX_DATA_DIR at C:\dev\run\<stage>\data, emptied first unless -KeepData, so every run
#      starts from known settings and never touches another run's state.
#   4. Launches through C:\dev\launch.ps1, which starts the process outside the exec call's process
#      tree (so it survives the call), brings the window to the front, and prints "pid=... title=...".
#
# The log is C:\dev\run\<stage>\data\logs\bex.log.
param(
    [Parameter(Mandatory = $true)][string]$Stage,
    [string]$Exe = "bex.exe",
    [string]$Arguments = "",
    [string]$Env = "",
    [switch]$KeepData,
    [switch]$NoFocus
)
$ErrorActionPreference = "Stop"

$source = "Z:\bex-out\$Stage"
$dest = "C:\dev\run\$Stage"
$data = Join-Path $dest "data"
if (-not (Test-Path (Join-Path $source $Exe))) { throw "No $Exe in $source. Run tools/build-win on the Mac first." }

$name = [IO.Path]::GetFileNameWithoutExtension($Exe)
Get-Process -Name $name -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue

New-Item -ItemType Directory -Force $dest | Out-Null
# Windows can hold on to an .exe for a moment after its process is gone, so a copy right after a stop may be refused.
for ($try = 1; ; $try++) {
    try { Copy-Item (Join-Path $source "*") $dest -Force; break }
    catch [IO.IOException] {
        if ($try -ge 20) { throw }
        Start-Sleep -Milliseconds 250
    }
}
if (-not $KeepData -and (Test-Path $data)) { Remove-Item $data -Recurse -Force }
New-Item -ItemType Directory -Force $data | Out-Null

$allEnv = @("BEX_DATA_DIR=$data")
if ($Env) { $allEnv += ($Env -split ',') }

$launch = @{ Env = $allEnv }
if ($Arguments) { $launch.Arguments = $Arguments }
if ($NoFocus) { $launch.NoFocus = $true }
if (Test-Path (Join-Path $dest "BUILD.txt")) { Get-Content (Join-Path $dest "BUILD.txt") | ForEach-Object { "build: $_" } }
& C:\dev\launch.ps1 (Join-Path $dest $Exe) @launch
