# Frees space inside a Bex test VM. Run as administrator, only while you hold the lane and no Bex or test runs.
# Afterwards restart the VM and run trim-disk.ps1: see docs/testing/vm.md.
# It never touches Z: (the shares), any Downloads folder, C:\BexTest or the registry.
#   -Toolchain   also removes Visual Studio Build Tools and Rust, should a VM still hold them from the days when
#                Bex was built inside it (all were removed on 2026-12-25): nothing is built in a VM any more.
#   -Clone      also deletes Windows' restore points and empties the Recycle Bin: only for the Bex Lane clones,
#               never for the owner's own VM (lane 1).
param([switch]$Toolchain, [switch]$Clone)
$ErrorActionPreference = 'SilentlyContinue'
$ProgressPreference = 'SilentlyContinue'
function Free { [math]::Round((Get-Volume C).SizeRemaining / 1GB, 2) }
function Step($name, [scriptblock]$what) {
    $b = Free; & $what | Out-Null; $a = Free
    '{0,7:N2} GB  {1}' -f ($a - $b), $name
}
$start = Free
"free before: $start GB"

Step 'Windows Update delivery cache' { Delete-DeliveryOptimizationCache -Force }
Step 'Windows Update downloads' {
    Stop-Service wuauserv -Force
    Remove-Item 'C:\Windows\SoftwareDistribution\Download\*' -Recurse -Force
}
Step 'temp folders' {
    Remove-Item 'C:\Windows\Temp\*' -Recurse -Force
    Get-ChildItem 'C:\Users' -Directory | ForEach-Object { Remove-Item (Join-Path $_.FullName 'AppData\Local\Temp\*') -Recurse -Force }
}
Step 'error reports and crash dumps' {
    Remove-Item 'C:\ProgramData\Microsoft\Windows\WER\ReportArchive\*', 'C:\ProgramData\Microsoft\Windows\WER\ReportQueue\*' -Recurse -Force
    Get-ChildItem 'C:\Users' -Directory | ForEach-Object { Remove-Item (Join-Path $_.FullName 'AppData\Local\CrashDumps\*') -Recurse -Force }
    Remove-Item 'C:\Windows\Minidump\*', 'C:\Windows\MEMORY.DMP', 'C:\Windows\LiveKernelReports\*' -Recurse -Force
}
Step 'Bex run folders and the first evening''s build folders (C:\dev)' {
    foreach ($d in 'C:\dev\run', 'C:\dev\target', 'C:\dev\bex', 'C:\dev\probe') {
        if (Test-Path $d) { Get-ChildItem $d -Force | Remove-Item -Recurse -Force }
    }
}
Step 'Edge''s update downloads and versions it no longer runs' {
    Remove-Item 'C:\Program Files (x86)\Microsoft\EdgeUpdate\Download\*' -Recurse -Force
    $now = (Get-Item 'C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe').VersionInfo.ProductVersion
    $used = @(Get-Process msedge, msedgewebview2 | ForEach-Object { $_.Path }) -join '|'
    if ($now) {
        foreach ($root in 'C:\Program Files (x86)\Microsoft\Edge\Application', 'C:\Program Files (x86)\Microsoft\EdgeCore') {
            Get-ChildItem $root -Directory | Where-Object { $_.Name -match '^\d+\.\d+\.\d+\.\d+$' -and $_.Name -ne $now -and $used -notlike "*$($_.Name)*" -and (Test-Path (Join-Path $root $now)) } |
                ForEach-Object { Remove-Item $_.FullName -Recurse -Force }
        }
    }
}
if ($Clone) {
    Step 'Recycle Bin' { Clear-RecycleBin -Force }
    Step 'restore points' { vssadmin delete shadows /all /quiet }
}
if ($Toolchain) {
    Step 'Visual Studio Build Tools' {
        $setup = 'C:\Program Files (x86)\Microsoft Visual Studio\Installer\setup.exe'
        $where = 'C:\Program Files (x86)\Microsoft Visual Studio\Installer\vswhere.exe'
        if ((Test-Path $setup) -and (Test-Path $where)) {
            foreach ($p in @(& $where -all -products * -format value -property installationPath)) {
                if ($p) { Start-Process $setup -ArgumentList 'uninstall', '--installPath', "`"$p`"", '--quiet', '--norestart' -Wait }
            }
        }
    }
    Step 'Rust in the user''s folder' {
        Get-ChildItem 'C:\Users' -Directory | ForEach-Object {
            Remove-Item (Join-Path $_.FullName '.cargo'), (Join-Path $_.FullName '.rustup') -Recurse -Force
        }
    }
}
Step 'trim (hands the freed space back to the Mac)' { Optimize-Volume -DriveLetter C -ReTrim }
$end = Free
"free after: $end GB   freed: $([math]::Round($end - $start, 2)) GB"
'left: ' + ((Get-ChildItem 'C:\Program Files (x86)\Microsoft Visual Studio' -Directory | ForEach-Object Name) -join ', ')
