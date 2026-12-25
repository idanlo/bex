# Start a staged Bex build on this VM's desktop and print its process id.
#
#   powershell.exe -NoProfile -ExecutionPolicy Bypass -File Z:\bex\tools\vm\run.ps1 -Stage <stage>
#       [-Exe bex.exe] [-Arguments "C:\BexTest\names"] [-Env "BEX_LOG=debug,X=Y"] [-KeepData] [-NoFocus] [-Offer] [-Box] [-NoA11y]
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
# Without -Offer, Bex starts without the card that offers Win+E at the first start (BEX_LAYOUT=no-offer): it would be there
# at every start with an empty data folder, and it takes three rows of the list. With no-offer Bex doesn't note an answer
# either. An older build only writes a line to its log about the word that it doesn't know.
#
# Without -Box, Bex shows no message box when it can't open its window (BEX_NO_BOX=1), and ends: nobody may be there to
# press its button, and it would be taken for the window of Bex.
#
# With -NoA11y Bex starts without accessibility (BEX_NO_A11Y=1): vmpal_tree finds nothing in its window, and VMPal's own
# looks at the window in front don't slow it down. For measuring speed only, see "Two speeds" in docs/testing/vm.md. A build
# older than 25 Dec 2026, 14:00, doesn't know the switch and starts as always.
#
# The log is C:\dev\run\<stage>\data\logs\bex.log.
param(
    [Parameter(Mandatory = $true)][string]$Stage,
    [string]$Exe = "bex.exe",
    [string]$Arguments = "",
    [string]$Env = "",
    [switch]$KeepData,
    [switch]$NoFocus,
    [switch]$Offer,
    [switch]$Box,
    [switch]$NoA11y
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
# A value may have commas of its own: BEX_LAYOUT=side,no-preview. A part without a name belongs to the one before it.
foreach ($part in ($Env -split ',' | Where-Object { $_ })) {
    if ($part.Contains('=')) { $allEnv += $part } else { $allEnv[-1] += ",$part" }
}
if (-not $Box) { $allEnv += 'BEX_NO_BOX=1' }
if ($NoA11y) { $allEnv += 'BEX_NO_A11Y=1' }
if (-not $Offer) {
    $layout = $allEnv | Where-Object { $_ -like 'BEX_LAYOUT=*' } | Select-Object -Last 1
    $allEnv = @($allEnv | Where-Object { $_ -notlike 'BEX_LAYOUT=*' })
    $allEnv += if ($layout) { "$layout,no-offer" } else { 'BEX_LAYOUT=no-offer' }
}
# launch.ps1 cuts its -Env at commas, but it also hands on the variables of this process, which stay whole.
foreach ($pair in ($allEnv | Where-Object { $_.Contains(',') })) {
    $name, $value = $pair -split '=', 2
    Set-Item "Env:$name" $value
}
$allEnv = @($allEnv | Where-Object { -not $_.Contains(',') })

$launch = @{ Env = $allEnv }
if ($Arguments) { $launch.Arguments = $Arguments }
if ($NoFocus) { $launch.NoFocus = $true }
if (Test-Path (Join-Path $dest "BUILD.txt")) { Get-Content (Join-Path $dest "BUILD.txt") | ForEach-Object { "build: $_" } }
& C:\dev\launch.ps1 (Join-Path $dest $Exe) @launch
