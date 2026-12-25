# Starts builds of Bex in turns, each many times, and writes every mark of every start into one file.
#
#   powershell.exe -NoProfile -ExecutionPolicy Bypass -File C:\dev\start\starts.ps1 -Runs 30 -Out C:\dev\start\warm.csv
#       -Plan "old|C:\dev\start\a\bex.exe||;new|C:\dev\start\b\bex.exe||;new closed|C:\dev\start\b\bex.exe|C:\BexTest\names|BEX_LAYOUT=no-offer+no-preview"
#
# The plan has ways to start with ; between, each "name|exe|argument|variables", variables with & between and + in place
# of the comma. One round starts each way once, and every other round goes backwards. The first round is not written.
# -Cold empties the file cache before every start. That takes an administrator (vmpal_exec_admin, which has no Z:, so
# copy this file and the builds to C: first).
# -Pause waits so many milliseconds after each Bex has ended, before the next one starts.
# -Beside starts one more Bex first, with a data folder of its own, and leaves it open meanwhile.
#
# Every start has settings of its own and no card of the first start (BEX_LAYOUT=no-offer, unless the plan sets it).
#
# "window seen" is the same for every build: this script asks Windows each millisecond whether the new process has a window
# on the screen. The mark "window shown" says it from inside, since the version after 0.1.5. Compare one of these two and
# not "first frame", which GPUI reaches before it draws.
#
# A row is: round, way, mark, milliseconds since the process was created. "asked" is negative: how long before that the
# start was asked for. tools/vm/starts-table makes the tables on the Mac.
param(
    [Parameter(Mandatory = $true)][string]$Plan,
    [Parameter(Mandatory = $true)][string]$Out,
    [int]$Runs = 30,
    [int]$Settle = 700,
    [int]$Pause = 0,
    [switch]$Cold,
    [string]$Beside = ""
)
$ErrorActionPreference = "Stop"
$root = Join-Path $env:TEMP "bex-starts"
$ways = @($Plan -split ';' | Where-Object { $_ } | ForEach-Object {
        $part = $_ -split '\|'
        [pscustomobject]@{ Name = $part[0]; Exe = $part[1]; Argument = $part[2]; Variables = @($part[3] -split '&' | Where-Object { $_ }) }
    })

Add-Type -TypeDefinition @'
using System; using System.Diagnostics; using System.Runtime.InteropServices; using System.Threading;
public static class Watch {
    delegate bool Each(IntPtr window, IntPtr none);
    struct Rect { public int Left, Top, Right, Bottom; }
    [DllImport("user32")] static extern bool EnumWindows(Each each, IntPtr none);
    [DllImport("user32")] static extern bool IsWindowVisible(IntPtr window);
    [DllImport("user32")] static extern bool GetWindowRect(IntPtr window, out Rect rect);
    [DllImport("user32")] static extern uint GetWindowThreadProcessId(IntPtr window, out uint process);
    [DllImport("winmm")] static extern uint timeBeginPeriod(uint milliseconds);
    [DllImport("winmm")] static extern uint timeEndPeriod(uint milliseconds);
    [DllImport("kernel32")] static extern void GetSystemTimePreciseAsFileTime(out long time);
    // Milliseconds from the creation of the process until it has a visible window, or -1.
    public static double Window(Process process, int atMost) {
        uint id = (uint)process.Id; long created = process.StartTime.ToFileTimeUtc(), now; bool seen = false;
        Each each = (window, none) => {
            uint owner; Rect rect; GetWindowThreadProcessId(window, out owner);
            if (owner == id && IsWindowVisible(window) && GetWindowRect(window, out rect) && rect.Right - rect.Left > 100) seen = true;
            return !seen;
        };
        timeBeginPeriod(1);
        try {
            do {
                EnumWindows(each, IntPtr.Zero);
                GetSystemTimePreciseAsFileTime(out now);
                double ms = (now - created) / 1e4;
                if (seen) return ms;
                if (ms > atMost || process.HasExited) return -1;
                Thread.Sleep(1);
            } while (true);
        } finally { timeEndPeriod(1); }
    }
}
'@

if ($Cold) {
    Add-Type -TypeDefinition @'
using System; using System.Runtime.InteropServices;
public static class FileCache {
    [DllImport("ntdll")] static extern int NtSetSystemInformation(int what, ref int command, int size);
    [DllImport("ntdll")] static extern int RtlAdjustPrivilege(int privilege, bool on, bool thread, out bool was);
    // SeProfileSingleProcessPrivilege; SystemMemoryListInformation: take the memory of all programs,
    // write what was changed, empty the standby list. Without the first, what Bex shares with others stays.
    public static void Empty() {
        bool was; RtlAdjustPrivilege(13, true, false, out was);
        foreach (int each in new[] { 2, 3, 4 }) {
            int command = each, said = NtSetSystemInformation(80, ref command, 4);
            if (said != 0) throw new Exception("the file cache was not emptied: " + said.ToString("x"));
        }
    }
}
'@
}

function Start-Bex($way, $data) {
    New-Item -ItemType Directory -Force $data | Out-Null
    $about = New-Object Diagnostics.ProcessStartInfo $way.Exe
    $about.UseShellExecute = $false
    if ($way.Argument) { $about.Arguments = '"' + $way.Argument + '"' }
    $about.EnvironmentVariables["BEX_DATA_DIR"] = $data
    $about.EnvironmentVariables["BEX_PERF"] = "1"
    $about.EnvironmentVariables["BEX_NO_BOX"] = "1"
    $about.EnvironmentVariables["BEX_LAYOUT"] = "no-offer"
    foreach ($variable in $way.Variables) {
        $name, $value = $variable -split '=', 2
        $about.EnvironmentVariables[$name] = $value.Replace('+', ',')
    }
    if ($Cold) { [FileCache]::Empty(); Start-Sleep -Milliseconds 300 }
    $script:asked = [DateTime]::Now
    [Diagnostics.Process]::Start($about)
}

function Stop-Bex($process) {
    $process.Refresh()
    if ($process.HasExited) { return }
    $process.CloseMainWindow() | Out-Null
    if (-not $process.WaitForExit(4000)) { $process.Kill(); $process.WaitForExit() }
}

if (Test-Path $root) { Remove-Item $root -Recurse -Force }
$other = $null
if ($Beside) {
    $other = Start-Bex ([pscustomobject]@{ Exe = $Beside; Argument = ""; Variables = @() }) "$root\beside"
    Start-Sleep -Seconds 4
}
$rows = New-Object Collections.Generic.List[string]
$rows.Add("round,way,mark,ms")
try {
    for ($round = 0; $round -le $Runs; $round++) {
        $turn = @($ways)
        if ($round % 2) { [array]::Reverse($turn) }
        foreach ($way in $turn) {
            $data = "$root\$round-$($way.Name)"
            $process = Start-Bex $way $data
            $before = $asked
            $log = "$data\logs\bex.log"
            $seen = [Watch]::Window($process, 20000)
            # The drives come last of what a start waits for, and the log is written a little after that.
            $until = (Get-Date).AddSeconds(5)
            while ((Get-Date) -lt $until) {
                Start-Sleep -Milliseconds 100
                if ((Test-Path $log) -and (Select-String -Path $log -Pattern 'ms  drives known' -Quiet)) { break }
            }
            Start-Sleep -Milliseconds $Settle
            if (-not (Test-Path $log)) { "round $round, $($way.Name): no log"; Stop-Bex $process; continue }
            if ($round) {
                $rows.Add(("{0},{1},asked,{2:F1}" -f $round, $way.Name, -($process.StartTime - $before).TotalMilliseconds))
                if ($seen -ge 0) { $rows.Add([string]::Format([Globalization.CultureInfo]::InvariantCulture, "{0},{1},window seen,{2:F1}", $round, $way.Name, $seen)) }
                foreach ($line in (Select-String -Path $log -Pattern 'perf: +([\d.]+) ms +(.+)$')) {
                    $group = $line.Matches[0].Groups
                    $rows.Add(("{0},{1},{2},{3}" -f $round, $way.Name, $group[2].Value.Replace(',', ' '), $group[1].Value))
                }
            }
            Stop-Bex $process
            Remove-Item $data -Recurse -Force -ErrorAction SilentlyContinue
            Start-Sleep -Milliseconds $Pause
        }
    }
}
finally {
    if ($other) { Stop-Bex $other }
    [IO.File]::WriteAllLines($Out, $rows)
}
"$($rows.Count - 1) rows in $Out"
