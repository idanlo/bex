# How long does Bex take to start on this PC? Needs nothing installed and no administrator. Nothing is sent anywhere.
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File .\start-times.ps1 -Exe .\bex.exe
#       [-Runs 20] [-Folder "C:\Windows\System32"] [-Report times.txt]
#
# It opens and closes about 50 windows. Don't touch mouse and keyboard until it is done, two to five minutes.
# How to use it and what to send back: docs/testing/start-times.md.
#
# It leaves the PC as it was: every Bex it starts has an empty folder in %TEMP% for its settings, which is deleted at the
# end, so the tabs and the settings of whoever runs it are neither read nor written. A Bex that is open stays open.
param(
    [string]$Exe = ".\bex.exe",
    [ValidateRange(1, 200)][int]$Runs = 20,
    [string]$Folder = "",
    [string]$Report = ""
)
$ErrorActionPreference = "Stop"
if ($ExecutionContext.SessionState.LanguageMode -ne "FullLanguage") {
    Write-Host "This PC lets PowerShell run only a small part of its language ($($ExecutionContext.SessionState.LanguageMode))."
    Write-Host "Bex can't be measured with this script here. Nothing was started."
    exit 2
}
# "C:\Some folder\" reaches a program with the last quote taken for a part of the name, and all that follows it too.
foreach ($path in $Exe, $Folder, $Report) {
    if ($path.Contains('"')) { Write-Host "Write the path without a \ at its end: $path"; exit 2 }
}
if (-not (Test-Path -LiteralPath $Exe -PathType Leaf)) { 
    Write-Host $(if ($PSBoundParameters.ContainsKey("Exe")) { "There is no file $Exe." }
        else { "There is no bex.exe in this folder. Copy it here, next to the script, or say with -Exe where it is." })
    exit 2
}
if ($Folder -and -not (Test-Path -LiteralPath $Folder -PathType Container)) { Write-Host "There is no folder $Folder"; exit 2 }
$Exe = (Resolve-Path -LiteralPath $Exe).ProviderPath
if ($Folder) { $Folder = (Resolve-Path -LiteralPath $Folder).ProviderPath }

# Before the five minutes, not after them: can the report be written?
if (-not $Report) { $Report = "bex-start-times {0:yyyy-MM-dd HH-mm-ss}.txt" -f (Get-Date) }
$Report = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Report)
try { [IO.File]::WriteAllText($Report, "The measurement has not come to its end.") }
catch { Write-Host "Nothing can be written to $Report. Give another file with -Report."; exit 2 }

$root = Join-Path $env:TEMP "bex-start-times-$PID"
$text = New-Object Collections.Generic.List[string]
$started = New-Object Collections.Generic.List[Diagnostics.Process]
$patience = 60 # seconds for one window: the first start of a program nobody knows can take many
$windowLine = "a window on the screen, seen from outside"
$askedLine = "(asked, until Windows had the process)"
function Say([string]$line) { $text.Add($line); Write-Host $line }

# Only what helps to compare PCs: no name of the PC or the person, no path.
function Say-Pc {
    function Ask([string]$class, [string]$space = "root\cimv2") {
        try { @(Get-CimInstance -ClassName $class -Namespace $space -ErrorAction Stop) } catch { @() }
    }
    Say ""
    Say "The PC"
    $windows = Get-ItemProperty "HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion"
    $system = Ask Win32_OperatingSystem | Select-Object -First 1
    Say ("Windows      {0}, {1}, build {2}.{3}, {4}" -f $system.Caption, $windows.DisplayVersion, $windows.CurrentBuild, $windows.UBR, $system.OSArchitecture)
    foreach ($one in Ask Win32_Processor) {
        Say ("Processor    {0}, {1} cores, {2} threads" -f "$($one.Name)".Trim(), $one.NumberOfCores, $one.NumberOfLogicalProcessors)
    }
    Say ("Memory       {0:N0} GB, {1:N1} GB of it free" -f ($system.TotalVisibleMemorySize / 1MB), ($system.FreePhysicalMemory / 1MB))
    foreach ($one in Ask Win32_VideoController) { Say ("Graphics     {0}, driver {1}" -f $one.Name, $one.DriverVersion) }
    try { Add-Type -AssemblyName System.Windows.Forms; Say ("Screens      {0}" -f [Windows.Forms.Screen]::AllScreens.Count) } catch { }
    foreach ($one in Ask Win32_DiskDrive) { Say ("Disk         {0}, {1}" -f $one.Model, $one.InterfaceType) }
    foreach ($one in Ask AntiVirusProduct "root\SecurityCenter2") { Say ("Antivirus    {0}" -f $one.displayName) }
    $battery = Ask Win32_Battery | Select-Object -First 1
    if ($battery) { Say ("Power        {0}" -f $(if ($battery.BatteryStatus -eq 1) { "battery" } else { "plugged in" })) }
    if ($system.LastBootUpTime) { Say ("Restarted    {0:N1} hours ago" -f ((Get-Date) - $system.LastBootUpTime).TotalHours) }

    $where = "a share"
    if ($Exe -match '^[A-Za-z]:') {
        $kind = (New-Object IO.DriveInfo $Exe.Substring(0, 1)).DriveType
        $where = switch ("$kind") { "Removable" { "a removable drive" } "Fixed" { "a local disk" } "Network" { "a share, as a drive" } default { "a drive of the kind $kind" } }
    }
    $file = Get-Item -LiteralPath $Exe
    $mark = try { Get-Item -LiteralPath $Exe -Stream Zone.Identifier -ErrorAction SilentlyContinue } catch { }
    Say ("bex.exe      {0}, {1:N0} bytes, on {2}, {3}" -f $file.VersionInfo.ProductVersion, $file.Length, $where, $(
            if ($mark) { "marked as downloaded" } else { "not marked as downloaded" }))
    Say ("It showed    {0}" -f $(if ($Folder) { "a folder that was given" } else { "Home" }))
    if ($open) { Say "NOTE         $open Bex of the person was open meanwhile. That makes the starts quicker: close it and measure again." }
}

# Starts Bex with settings of its own in $data. Gives the process, and when it was asked for.
function Start-Bex([string]$data) {
    New-Item -ItemType Directory -Force $data | Out-Null
    # Without the shell, so that Windows doesn't ask at each of the starts whether to run a file from a share.
    $about = New-Object Diagnostics.ProcessStartInfo $Exe
    $about.UseShellExecute = $false
    $about.WorkingDirectory = $env:SystemRoot
    if ($Folder) { $about.Arguments = '"' + ($Folder -replace '\\$', '\\') + '"' }
    $about.EnvironmentVariables["BEX_DATA_DIR"] = $data
    $about.EnvironmentVariables["BEX_PERF"] = "1"
    # No box when it can't open a window: that would be taken for the window. And no card that offers Win+E: a key that is
    # pressed by accident must not change this PC.
    $about.EnvironmentVariables["BEX_NO_BOX"] = "1"
    $about.EnvironmentVariables["BEX_LAYOUT"] = "no-offer"
    $asked = Get-Date
    try { $process = [Diagnostics.Process]::Start($about) }
    catch {
        $why = $_.Exception.GetBaseException()
        Write-Host $why.Message
        throw "Windows did not start bex.exe (error $($why.NativeErrorCode))"
    }
    $started.Add($process)
    $null = $process.Handle # so that Windows still tells when it began and ended after it is gone
    [pscustomobject]@{ Process = $process; Asked = $asked }
}

# As a click on X, for each of its windows. What has not gone after ten seconds is ended.
function Stop-Bex($process) {
    $until = (Get-Date).AddSeconds(10)
    while (-not $process.HasExited -and (Get-Date) -lt $until) {
        $process.Refresh()
        if ($process.MainWindowHandle -ne 0) { $null = $process.CloseMainWindow() }
        if ($process.WaitForExit(500)) { return }
    }
    if (-not $process.HasExited) { try { $process.Kill(); $null = $process.WaitForExit(5000) } catch { } }
}

# Waits for a window. Milliseconds from the creation of the process until it is on the screen, up to 30 too many: Windows
# gives this script its turn only every 15. $null when none came.
function Wait-Window($process) {
    $until = (Get-Date).AddSeconds($patience)
    while (-not $process.HasExited -and (Get-Date) -lt $until) {
        $process.Refresh()
        if ($process.MainWindowHandle -ne 0) { return ((Get-Date) - $process.StartTime).TotalMilliseconds }
        Start-Sleep -Milliseconds 5
    }
}

# The marks that Bex has written: name and milliseconds since Windows created the process.
function Read-Marks([string]$data) {
    $marks = [ordered]@{}
    $log = Join-Path $data "logs\bex.log"
    if (Test-Path -LiteralPath $log) {
        foreach ($line in Get-Content -LiteralPath $log -Encoding UTF8) {
            if ($line -match 'perf: +([\d.]+) ms +(.+)$' -and $Matches[2] -notmatch ' took ' -and -not $marks.Contains($Matches[2])) {
                $marks[$Matches[2]] = [double]::Parse($Matches[1], [Globalization.CultureInfo]::InvariantCulture)
            }
        }
    }
    $marks
}

function Measure-Starts([string]$title, [string]$name) {
    $all = @{}
    $missed = 0
    for ($run = 1; $run -le $Runs; $run++) {
        Write-Progress -Activity $title -Status "$run of $Runs" -PercentComplete (100 * $run / $Runs)
        $data = Join-Path $root "$name-$run"
        $start = Start-Bex $data
        $seen = Wait-Window $start.Process
        if ($run -eq 1) {
            Say ""
            Say "$title. The first one alone: $(if ($seen) { 'a window after {0:N0} ms' -f $seen } else { 'no window' })"
        }
        if ($seen) {
            # The drives come last, and Bex writes its log a little later. One without marks never says so.
            $until = (Get-Date).AddSeconds(3)
            do { Start-Sleep -Milliseconds 200 } until ((Read-Marks $data).Contains("drives known") -or (Get-Date) -gt $until)
            Start-Sleep -Milliseconds 500
            $marks = Read-Marks $data
            $marks[$askedLine] = ($start.Process.StartTime - $start.Asked).TotalMilliseconds
            $marks[$windowLine] = $seen
            foreach ($mark in $marks.Keys) {
                if (-not $all.ContainsKey($mark)) { $all[$mark] = @() }
                $all[$mark] += $marks[$mark]
            }
        }
        else {
            $missed++
            Say "Start ${run}: $(if ($start.Process.HasExited) { 'Bex ended without a window, code ' + $start.Process.ExitCode } else { "no window within $patience s" })"
        }
        Stop-Bex $start.Process
        if ($missed -ge 3) { throw "Three starts without a window" }
    }
    Write-Progress -Activity $title -Completed
    Say-Table $all
    Say-Missing $all
}

# The steps that a Bex can write down, since the version after 0.1.5 all of them.
$steps = "main", "gpui: platform and fonts", "gpui: DXGI factory and adapter", "gpui: Direct3D device", "GPUI ready", "theme",
    "features ready", "asking for the window", "gpui: window made", "window created", "first frame", "window shown", "drives known"
$script:told = $false
function Say-Missing($all) {
    $missing = @($steps | Where-Object { -not $all.ContainsKey($_) })
    if ($script:told -or -not $missing.Count) { return }
    $script:told = $true
    Say "Not in this table: $($missing -join ', ')."
    Say "  This bex.exe doesn't write these down; versions after 0.1.5 do. What the person waits for is there all the same:"
    Say "  `"$windowLine`" is measured by this script and is the same for every version."
}

function Get-Median($sorted) {
    $count = $sorted.Count
    ($sorted[[int][math]::Floor(($count - 1) / 2)] + $sorted[[int][math]::Ceiling(($count - 1) / 2)]) / 2
}

function Say-Table($all) {
    if (-not $all.Count) { return }
    Say ("{0,-44}{1,8}{2,9}{3,9}{4,7}" -f "milliseconds since Windows made the process", "median", "fastest", "slowest", "starts")
    $all.Keys | ForEach-Object {
        $sorted = @($all[$_] | Sort-Object)
        [pscustomobject]@{ Name = $_; Median = Get-Median $sorted; Sorted = $sorted }
    } | Sort-Object { $_.Name -ne $askedLine }, { $_.Name -ne $windowLine }, Median | ForEach-Object {
        Say ("{0,-44}{1,8:N1}{2,9:N1}{3,9:N1}{4,7}" -f $_.Name, $_.Median, $_.Sorted[0], $_.Sorted[-1], $_.Sorted.Count)
    }
}

# When Win+E opens a bex.exe that is gone, the next Bex that starts takes the key over. That is for whoever moved it, and
# not for a copy that is only being measured. These are the two values it writes.
$winE = "Software\Classes\CLSID\{52205fd8-5dfb-447d-801a-d0b52f2e83e1}\shell\opennewwindow\command"
function Get-WinE {
    $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey($winE)
    if ($key) { $key.GetValue("Bex.Exe"); $key.GetValue(""); $key.Close() }
}
function Restore-WinE($was) {
    if (-not $was -or -not $was[0] -or (Get-WinE)[0] -eq $was[0]) { return }
    $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey($winE, $true)
    if ($key) { $key.SetValue("Bex.Exe", $was[0]); $key.SetValue("", $was[1]); $key.Close() }
}

$open = @(Get-Process -Name "bex", ([IO.Path]::GetFileNameWithoutExtension($Exe)) -ErrorAction SilentlyContinue | Select-Object -Unique Id).Count
$key = @(Get-WinE)
$code = 0
$stopped = ""
try {
    Say "Bex start times, script of 25 December 2026, starts for each part: $Runs"
    if ($open) { Write-Host "A Bex is open. It is left alone, but the starts are quicker with it. Better: Ctrl+C, close it, and start again." }
    Measure-Starts "Starts, $(if ($open) { "beside the person's own Bex" } else { "no other Bex open" })" "alone"

    # One stays open. The others get settings of their own, so they are whole starts beside it.
    $beside = Start-Bex (Join-Path $root "beside")
    $null = Wait-Window $beside.Process
    Start-Sleep -Seconds 3
    Measure-Starts "Starts while another Bex is open, which has nothing to do with them" "second"

    # The usual case on a PC where Bex is open: the new process gives its folder to the one that is there, and ends.
    $took = @()
    for ($run = 1; $run -le [math]::Min($Runs, 10); $run++) {
        $start = Start-Bex (Join-Path $root "beside")
        if ($start.Process.WaitForExit(15000)) { $took += ($start.Process.ExitTime - $start.Process.StartTime).TotalMilliseconds }
        else { Stop-Bex $start.Process }
        Start-Sleep -Milliseconds 700
    }
    if ($took.Count) {
        Say ""
        Say "Starts that gave their window to the Bex that was open: how long the new process lived"
        Say-Table @{ "from its creation to its end" = $took }
    }
}
catch {
    # What Windows says may have a path in it, so that goes to the screen only.
    $own = $_.CategoryInfo.Category -eq "OperationStopped" -and $_.CategoryInfo.Reason -eq "RuntimeException"
    if (-not $own) { Write-Host $_.Exception.Message }
    $stopped = if ($own) { $_.Exception.Message } else { "error in line $($_.InvocationInfo.ScriptLineNumber) of the script" }
    Say "STOPPED      $stopped"
    $code = 1
}
finally {
    # Also after Ctrl+C.
    Write-Host "Closing what was opened ..."
    foreach ($process in $started) { Stop-Bex $process }
    Restore-WinE $key
    for ($try = 1; $try -le 20 -and (Test-Path -LiteralPath $root); $try++) {
        Remove-Item -LiteralPath $root -Recurse -Force -ErrorAction SilentlyContinue
        Start-Sleep -Milliseconds 250
    }
}
# Last, so that the first start of the day doesn't come after these questions to Windows.
try { Say-Pc } catch { Say "STOPPED      Windows did not say everything about the PC" }
$text | Set-Content -LiteralPath $Report -Encoding UTF8
Write-Host ""
if ($stopped) {
    Write-Host "The measurement did NOT come to its end: $stopped."
    Write-Host "Send back this file all the same: $Report"
}
else { Write-Host "Done. Send back this file: $Report" }
exit $code
