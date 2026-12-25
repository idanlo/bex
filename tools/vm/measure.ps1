# Measure how fast a staged release build starts and what it costs while nobody touches it.
#
#   powershell.exe -NoProfile -ExecutionPolicy Bypass -File Z:\bex\tools\vm\measure.ps1 -Stage <stage>
#       [-Runs 5] [-IdleSeconds 20] [-Env "BEX_THEME=dark"] [-Arguments "C:\BexTest\names"] [-Offer]
#
# The preview pane is open, as at every first start since 0.1.4. The numbers from before that were taken with it closed:
# to compare with them, add -Env "BEX_LAYOUT=no-preview".
#
# Without -Offer, run.ps1 starts Bex without the card that offers Win+E at the first start, so these numbers stay
# comparable with those from before there was one. With -Offer every run has it.
#
# Every run is a new process with an empty data folder, started in the background and never read by an accessibility
# tool: the first such read turns GPUI's caching off for good. The times are Bex's own (BEX_PERF=1) and count from the
# creation of the process. The last process is then left alone and asked what it used.
param(
    [Parameter(Mandatory = $true)][string]$Stage,
    [int]$Runs = 5,
    [int]$IdleSeconds = 20,
    [string]$Env = "",
    [string]$Arguments = "",
    [switch]$Offer
)
$ErrorActionPreference = "Stop"

$folder = "C:\dev\run\$Stage"
$settings = (@("BEX_PERF=1") + @($Env -split ',' | Where-Object { $_ })) -join ','
Get-Content "Z:\bex-out\$Stage\BUILD.txt"
Get-ChildItem "Z:\bex-out\$Stage\*.exe" | ForEach-Object { "{0,-12} {1:N0} bytes" -f $_.Name, $_.Length }

for ($run = 1; $run -le $Runs; $run++) {
    & "$PSScriptRoot\run.ps1" -Stage $Stage -NoFocus -Env $settings -Arguments $Arguments -Offer:$Offer | Out-Null
    Start-Sleep -Seconds 3
    $marks = Select-String -Path "$folder\data\logs\bex.log" -Pattern 'perf: +([\d.]+) ms +(.+)$' |
        ForEach-Object { "{0} {1}" -f $_.Matches[0].Groups[2].Value, $_.Matches[0].Groups[1].Value }
    "run ${run}: " + ($marks -join ', ')
}

$process = Get-Process bex
Start-Sleep -Seconds 5
$process.Refresh()
$before = $process.TotalProcessorTime.TotalMilliseconds
Start-Sleep -Seconds $IdleSeconds
$process.Refresh()
"idle: {0:N1} ms of processor time in {1} s" -f ($process.TotalProcessorTime.TotalMilliseconds - $before), $IdleSeconds
$private = (Get-CimInstance Win32_PerfRawData_PerfProc_Process -Filter "IDProcess=$($process.Id)").WorkingSetPrivate
"memory: working set {0:N1} MB, of it private {1:N1} MB, committed {2:N1} MB; {3} threads, {4} handles" -f `
    ($process.WorkingSet64 / 1MB), ($private / 1MB), ($process.PrivateMemorySize64 / 1MB), $process.Threads.Count, $process.HandleCount
"processor time since the start: {0:N0} ms" -f $process.TotalProcessorTime.TotalMilliseconds
