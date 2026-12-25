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
# creation of the process. "window shown" is the one that counts: the window with its first picture is on the screen. Until
# 25 December 2026 that was "first frame", which GPUI reaches before it draws, so older numbers are not comparable. For a
# build without that mark, and to compare two builds, there is starts.ps1.
#
# The last process is then left alone, and idle-threads.ps1 counts what each of its threads used.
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

$shown = @()
for ($run = 1; $run -le $Runs; $run++) {
    & "$PSScriptRoot\run.ps1" -Stage $Stage -NoFocus -Env $settings -Arguments $Arguments -Offer:$Offer | Out-Null
    Start-Sleep -Seconds 3
    $lines = @(Select-String -Path "$folder\data\logs\bex.log" -Pattern 'perf: +([\d.]+) ms +(.+)$')
    $shown += @($lines | Where-Object { $_.Matches[0].Groups[2].Value -eq "window shown" } | Select-Object -First 1 |
            ForEach-Object { [double]::Parse($_.Matches[0].Groups[1].Value, [Globalization.CultureInfo]::InvariantCulture) })
    $marks = $lines | ForEach-Object { "{0} {1}" -f $_.Matches[0].Groups[2].Value, $_.Matches[0].Groups[1].Value }
    "run ${run}: " + ($marks -join ', ')
}
if ($shown.Count) {
    $sorted = @($shown | Sort-Object)
    $median = ($sorted[[math]::Floor(($sorted.Count - 1) / 2)] + $sorted[[math]::Ceiling(($sorted.Count - 1) / 2)]) / 2
    "window shown: median {0:N0} ms of {1} starts ({2:N0} to {3:N0})" -f $median, $sorted.Count, $sorted[0], $sorted[-1]
}
else { "window shown: this build has no such mark" }

$process = Get-Process bex
& "$PSScriptRoot\idle-threads.ps1" -Id $process.Id -Seconds $IdleSeconds -After 5 -Label "idle"
$process.Refresh()
$private = (Get-CimInstance Win32_PerfRawData_PerfProc_Process -Filter "IDProcess=$($process.Id)").WorkingSetPrivate
"memory: working set {0:N1} MB, of it private {1:N1} MB, committed {2:N1} MB; {3} threads, {4} handles" -f `
    ($process.WorkingSet64 / 1MB), ($private / 1MB), ($process.PrivateMemorySize64 / 1MB), $process.Threads.Count, $process.HandleCount
"processor time since the start: {0:N0} ms" -f $process.TotalProcessorTime.TotalMilliseconds
