# Count, thread by thread, what a running Bex does while nobody touches it.
#
#   powershell.exe -NoProfile -ExecutionPolicy Bypass -File Z:\bex\tools\vm\idle-threads.ps1 -Id <process id>
#       [-Seconds 120] [-After 20] [-Label "Home"]
#
# It waits -After seconds, then counts for -Seconds and prints one line per thread that woke, the one with the most
# processor time first, and the sum. The helper processes that Bex started are counted too.
#
#   wakes   how often the thread was put on a processor (context switches)
#   ms      processor time, from the thread's cycles
#   asked   the part of both that fell into moments in which an accessibility client was asking the window, see below
#   Windows the processor time that Windows counts. Don't use it: it moves in steps of 15.6 ms and gives a whole step to
#           whatever runs as the clock ticks. A thread that a timer wakes always runs just then, so GPUI's check twice
#           a second shows as anything from 0 to 50 ms in a minute here, and it takes 4 to 11
#   when    the seconds in which it woke, the first dozen: a timer shows as an even row
#
# THE VM ITSELF ASKS THE WINDOW IN FRONT. VMPal Tools (seen with 0.83) reads the foreground window through UI Automation
# every five seconds, every two and a half while an agent works in the VM. Each reading costs Bex about ten milliseconds,
# in the thread of uiautomationcore.dll and in main. That is not Bex's own: count with another window in front (run.ps1
# -NoFocus), or read the columns "asked" and the line "not asked". The process that asks is named at the end.
#
# A thread that starts and ends between two looks (a tenth of a second apart) is not seen itself. Its processor time is in
# the line "threads that ended", which is what the process used beyond the threads that are listed.
#
# Looking doesn't disturb Bex: it asks the kernel, never the window. Nothing else may ask the window either: no vmpal_tree
# since the process started, and vmpal_act only with "observe": "none". Keep the pointer still and outside the window.
param(
    [Parameter(Mandatory = $true)][int]$Id,
    [int]$Seconds = 120,
    [int]$After = 20,
    [string]$Label = ""
)
$ErrorActionPreference = "Stop"

Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Linq;
using System.Runtime.InteropServices;
using System.Threading;

public static class IdleThreads {
    [DllImport("ntdll")] static extern int NtQuerySystemInformation(int what, IntPtr buffer, int size, out int needed);
    [DllImport("ntdll")] static extern int NtQueryInformationThread(IntPtr thread, int what, out IntPtr value, int size, IntPtr got);
    [DllImport("kernel32")] static extern IntPtr OpenThread(int access, bool inherit, int id);
    [DllImport("kernel32")] static extern bool CloseHandle(IntPtr handle);
    [DllImport("kernel32")] static extern IntPtr GetCurrentThread();
    [DllImport("kernel32")] static extern bool QueryThreadCycleTime(IntPtr thread, out ulong cycles);
    [DllImport("kernel32")] static extern bool QueryProcessCycleTime(IntPtr process, out ulong cycles);
    [DllImport("kernel32")] static extern int GetThreadDescription(IntPtr thread, out IntPtr name);
    [DllImport("kernel32")] static extern IntPtr LocalFree(IntPtr memory);

    class Row {
        public int Process, Id;
        public string Name;
        public IntPtr Handle;
        public ulong Cycles0, Cycles, Asked;
        public long Time0, Time;
        public uint Switches0, Switches, AskedSwitches, Delta;
        public ulong DeltaCycles;
        public bool Late, Ended;
        public List<int> When = new List<int>();
    }
    class Owner { public Process Process; public ulong Cycles0; public string Name; }

    // How often each process was switched, in all, while Bex was asked, and otherwise.
    static Dictionary<int, long> total = new Dictionary<int, long>(), step = new Dictionary<int, long>();

    static IntPtr buffer = IntPtr.Zero;
    static int size = 1 << 20;

    // What the kernel knows about the threads of this process and of those it started, by thread id.
    static void Look(int id, Dictionary<int, Row> rows, Dictionary<int, Owner> owners, int second) {
        int needed;
        if (buffer == IntPtr.Zero) buffer = Marshal.AllocHGlobal(size);
        while (NtQuerySystemInformation(5, buffer, size, out needed) != 0) {
            Marshal.FreeHGlobal(buffer);
            size = needed + (256 << 10);
            buffer = Marshal.AllocHGlobal(size);
        }
        var alive = new HashSet<int>();
        for (var at = buffer; ; ) {
            int process = (int)Marshal.ReadInt64(at, 80), parent = (int)Marshal.ReadInt64(at, 88);
            long switched = 0, before;
            for (int i = 0, n = Marshal.ReadInt32(at, 4); i < n; i++) switched += (uint)Marshal.ReadInt32(at + 256 + i * 80, 64);
            step[process] = total.TryGetValue(process, out before) ? switched - before : 0;
            total[process] = switched;
            if (process == id || parent == id) {
                if (!owners.ContainsKey(process)) {
                    try {
                        var p = Process.GetProcessById(process);
                        ulong c = 0;
                        if (second < 0) QueryProcessCycleTime(p.Handle, out c);
                        owners[process] = new Owner { Process = p, Cycles0 = c, Name = p.ProcessName };
                    } catch (Exception) { }
                }
                for (int i = 0, n = Marshal.ReadInt32(at, 4); i < n; i++) {
                    var t = at + 256 + i * 80;
                    int tid = (int)Marshal.ReadInt64(t, 48);
                    long time = Marshal.ReadInt64(t, 0) + Marshal.ReadInt64(t, 8);
                    uint switches = (uint)Marshal.ReadInt32(t, 64);
                    alive.Add(tid);
                    Row row;
                    if (!rows.TryGetValue(tid, out row)) {
                        row = new Row { Process = process, Id = tid, Late = second >= 0 };
                        row.Handle = OpenThread(0x40, false, tid);
                        if (row.Handle == IntPtr.Zero) row.Handle = OpenThread(0x800, false, tid);
                        if (second < 0) {
                            QueryThreadCycleTime(row.Handle, out row.Cycles0);
                            row.Time0 = time;
                            row.Switches0 = switches;
                        }
                        row.Switches = row.Switches0;
                        row.Cycles = row.Cycles0;
                        rows[tid] = row;
                    }
                    if (row.Name == null || row.Late) row.Name = NameOf(row, owners);
                    if (switches != row.Switches && second >= 0 && !row.When.Contains(second)) row.When.Add(second);
                    row.Delta = switches - row.Switches;
                    row.Switches = switches;
                    row.Time = time;
                }
            }
            int next = Marshal.ReadInt32(at, 0);
            if (next == 0) break;
            at += next;
        }
        foreach (var row in rows.Values) {
            ulong c;
            // The handle still answers after the thread ended.
            row.DeltaCycles = 0;
            if (QueryThreadCycleTime(row.Handle, out c)) { row.DeltaCycles = c - row.Cycles; row.Cycles = c; }
            row.Ended = !alive.Contains(row.Id);
            if (row.Ended) row.Delta = 0;
        }
    }

    static string NameOf(Row row, Dictionary<int, Owner> owners) {
        IntPtr text;
        if (GetThreadDescription(row.Handle, out text) >= 0 && text != IntPtr.Zero) {
            var name = Marshal.PtrToStringUni(text);
            LocalFree(text);
            if (!string.IsNullOrEmpty(name)) return name;
        }
        IntPtr start;
        if (NtQueryInformationThread(row.Handle, 9, out start, IntPtr.Size, IntPtr.Zero) == 0) {
            try {
                var process = owners[row.Process].Process;
                process.Refresh();
                foreach (ProcessModule m in process.Modules) {
                    long into = start.ToInt64() - m.BaseAddress.ToInt64();
                    if (into >= 0 && into < m.ModuleMemorySize) return string.Format("({0}+0x{1:x})", m.ModuleName, into);
                }
            } catch (Exception) { }
            return "(0x" + start.ToString("x") + ")";
        }
        return "(unnamed)";
    }

    // Cycles in a millisecond, as this machine counts them.
    static double Rate() {
        ulong a, b;
        var best = 0.0;
        for (int i = 0; i < 5; i++) {
            var watch = Stopwatch.StartNew();
            QueryThreadCycleTime(GetCurrentThread(), out a);
            while (watch.ElapsedMilliseconds < 40) { }
            QueryThreadCycleTime(GetCurrentThread(), out b);
            best = Math.Max(best, (b - a) / watch.Elapsed.TotalMilliseconds);
        }
        return best;
    }

    public static string[] Count(int id, int seconds) {
        var rate = Rate();
        var rows = new Dictionary<int, Row>();
        var owners = new Dictionary<int, Owner>();
        Look(id, rows, owners, -1);
        var windows0 = owners.ToDictionary(o => o.Key, o => o.Value.Process.TotalProcessorTime.TotalMilliseconds);
        var with = new Dictionary<int, double>();
        var without = new Dictionary<int, double>();
        int asked = 0, looks = seconds * 10, asks = 0, last = -100;
        var clock = Stopwatch.StartNew();
        for (int look = 1; look <= looks; look++) {
            var left = look * 100L - clock.ElapsedMilliseconds;
            if (left > 0) Thread.Sleep((int)left);
            Look(id, rows, owners, (look + 9) / 10);
            var isAsked = rows.Values.Any(r => r.Delta > 0 && r.Name.StartsWith("(uiautomationcore", StringComparison.OrdinalIgnoreCase));
            if (isAsked) {
                asked++;
                if (look - last > 5) asks++;
                last = look;
                foreach (var row in rows.Values) { row.Asked += row.DeltaCycles; row.AskedSwitches += row.Delta; }
            }
            var into = isAsked ? with : without;
            foreach (var s in step) { double v; into.TryGetValue(s.Key, out v); into[s.Key] = v + s.Value; }
        }
        var said = new List<string>();
        said.Add(string.Format("{0,-7} {1,6} {2,8} {3,6} {4,8} {5,7}  {6,-32} {7}", "thread", "wakes", "ms", "asked", "ms", "Windows", "name", "when (s)"));
        double sum = 0, askedSum = 0; long wakes = 0, askedWakes = 0;
        foreach (var row in rows.Values.OrderByDescending(r => r.Cycles - r.Cycles0)) {
            var ms = (row.Cycles - row.Cycles0) / rate;
            var n = row.Switches - row.Switches0;
            sum += ms;
            wakes += n;
            askedSum += row.Asked / rate;
            askedWakes += row.AskedSwitches;
            if (n == 0 && ms < 0.0005) continue;
            var name = (row.Process == id ? "" : "[" + owners[row.Process].Name + " " + row.Process + "] ") + row.Name
                + (row.Late ? " +new" : "") + (row.Ended ? " +ended" : "");
            said.Add(string.Format("{0,-7} {1,6} {2,8:N3} {3,6} {4,8:N3} {5,7:N1}  {6,-32} {7}", row.Id, n, ms, row.AskedSwitches, row.Asked / rate,
                (row.Time - row.Time0) / 1e4, name,
                string.Join(" ", row.When.Take(12)) + (row.When.Count > 12 ? " ... in " + row.When.Count + " of the seconds" : "")));
        }
        double all = 0, windows = 0;
        foreach (var o in owners) {
            ulong c;
            try {
                if (QueryProcessCycleTime(o.Value.Process.Handle, out c)) all += (c - o.Value.Cycles0) / rate;
                o.Value.Process.Refresh();
                double before; windows0.TryGetValue(o.Key, out before);
                windows += o.Value.Process.TotalProcessorTime.TotalMilliseconds - before;
            } catch (Exception) { }
        }
        if (all - sum > 0.05) said.Add(string.Format("{0,-7} {1,6} {2,8:N3}  threads that ended between two looks", "", "", all - sum));
        all = Math.Max(all, sum);
        said.Add(string.Format("sum: {0} wakes, {1:N1} ms in {2} s ({3:N1} by Windows' steps); per minute {4:N0} wakes, {5:N1} ms",
            wakes, all, seconds, windows, wakes * 60.0 / seconds, all * 60 / seconds));
        if (asked > 0) {
            var who = with.Where(w => w.Key != id && w.Key != 0).OrderByDescending(w => {
                double v; without.TryGetValue(w.Key, out v);
                return w.Value / asked - v / Math.Max(1, looks - asked);
            }).First().Key;
            var called = "?";
            try { called = Process.GetProcessById(who).ProcessName; } catch (Exception) { }
            said.Add(string.Format("not asked: per minute {0:N0} wakes, {1:N1} ms. An accessibility client asked the window {2} times, {3:N1} ms each; most likely {4} ({5})",
                (wakes - askedWakes) * 60.0 / seconds, (all - askedSum) * 60 / seconds, asks, askedSum / asks, called, who));
        }
        foreach (var row in rows.Values) CloseHandle(row.Handle);
        return said.ToArray();
    }
}
'@

$process = Get-Process -Id $Id
Start-Sleep -Seconds $After
"== {0} process {1}, {2} threads, {3:HH:mm:ss}" -f $Label, $process.Id, $process.Threads.Count, (Get-Date)
[IdleThreads]::Count($Id, $Seconds)
