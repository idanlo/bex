<#
.SYNOPSIS
  Installs the Bex test corpus in a Windows VM. Inventory: docs/testing/seed-corpus.md.

.DESCRIPTION
  Idempotent. User folders are copied from the Mac seed folder (tools/seed/generate.py), C:\BexTest is
  generated here. Only files of the corpus are written; other files in the user's folders are untouched,
  while each C:\BexTest section is deleted and rebuilt.

  powershell -NoProfile -ExecutionPolicy Bypass -File Z:\bex\tools\seed\seed-vm.ps1 [options]

.PARAMETER Only
  Sections to (re)build, e.g. -Only Downloads,names. Default: all but 'links'.
  'links' (symbolic links in attrs) needs an elevated shell; 'attrs' says so when it lacks one.
.PARAMETER ResetOps
  Restores C:\BexTest\ops to its pristine state. Same as -Only ops.
.PARAMETER Verify
  Compares what is on disk with the manifests and expected-vm.tsv, without changing anything.
#>
param(
    [string[]]$Only,
    [switch]$ResetOps,
    [switch]$Verify,
    [string]$Source = 'Z:\bex-seed',
    [string]$Root = 'C:\BexTest'
)
$ErrorActionPreference = 'Stop'
Add-Type -Path (Join-Path $PSScriptRoot 'SeedGen.cs')

$Copied = 'Downloads', 'Documents', 'Pictures', 'Desktop', 'Videos', 'Music'
$Generated = 'many-100k', 'many-10k-dirs', 'deep', 'longpath', 'names', 'attrs', 'dates', 'storage', 'ops'
$Shell = New-Object -ComObject WScript.Shell

function Folder([string]$name) { Join-Path $env:USERPROFILE $name }

function Remove-Tree([string]$path) {
    if (-not $path.StartsWith("$Root\")) { throw "Refusing to delete $path" }
    # rd removes links and junctions without following them, and \\?\ allows any length and name.
    if (Test-Path -LiteralPath $path) { cmd.exe /d /c "rd /s /q `"\\?\$path`"" }
    if (Test-Path -LiteralPath $path) { throw "Could not delete $path" }
}

function Copy-Tree([string]$from, [string]$to) {
    robocopy.exe $from $to /E /COPY:DT /DCOPY:T /A-:RSH /R:2 /W:1 /MT:8 /NFL /NDL /NJH /NJS /NP | Out-Null
    if ($LASTEXITCODE -ge 8) { throw "robocopy $from failed with $LASTEXITCODE" }
    $global:LASTEXITCODE = 0
}

function Shortcut([string]$path, [string]$target, [string]$description) {
    $link = $Shell.CreateShortcut($path)
    $link.TargetPath = $target
    $link.Description = $description
    $link.Save()
}

# Files that must come from this Windows, by folder: real icons, signatures and shell links.
function Local-Files([string]$name) {
    $folder = Folder $name
    $system = "$env:SystemRoot\System32"
    switch ($name) {
        'Downloads' {
            [pscustomobject]@{ Path = "$folder\RouteViewerSetup-2.8.1-arm64.exe"; From = "$system\notepad.exe"; Days = 0; Clock = '09:41:00' }
            [pscustomobject]@{ Path = "$folder\PortalInstaller-10.4.exe"; From = "$system\msinfo32.exe"; Days = 62; Clock = '14:00:00' }
            [pscustomobject]@{ Path = "$folder\Consolas-Regular.ttf"; From = "$env:SystemRoot\Fonts\consola.ttf"; Days = 170; Clock = '11:11:00' }
            [pscustomobject]@{ Path = "$folder\System information.lnk"; Target = "$system\msinfo32.exe"; Days = 35; Clock = '10:00:00' }
        }
        'Desktop' {
            [pscustomobject]@{ Path = "$folder\Reports 2026.lnk"; Target = "$(Folder 'Documents')\Work\Reports\2026"; Days = 40; Clock = '10:00:00' }
            [pscustomobject]@{ Path = "$folder\Notepad.lnk"; Target = "$system\notepad.exe"; Days = 41; Clock = '10:00:00' }
        }
    }
}

function Build-Copied([string]$name) {
    $folder = Folder $name
    Copy-Tree "$Source\$name" $folder
    [void][Bex.Seed]::ApplyManifest("$Source\manifest\$name.tsv", $folder)
    foreach ($file in Local-Files $name) {
        if ($file.From) { Copy-Item -LiteralPath $file.From -Destination $file.Path -Force }
        else { Shortcut $file.Path $file.Target 'Bex test corpus' }
        if ($file.Path -like '*.exe') {
            Set-Content -LiteralPath $file.Path -Stream Zone.Identifier -Value "[ZoneTransfer]`r`nZoneId=3`r`nHostUrl=https://example.com/download"
        }
        $time = [datetime]::Today.AddDays(-$file.Days).Add([timespan]$file.Clock)
        if ($time -gt [datetime]::Now) { $time = [datetime]::Now.AddMinutes(-2) }
        [Bex.Seed]::SetTime($file.Path, $time.ToUniversalTime())
    }
}

function Build-Attrs([string]$folder) {
    [Bex.Seed]::MakeFolder("$folder\link-targets\folder")
    1..3 | ForEach-Object { [Bex.Seed]::Text("$folder\link-targets\folder\inside-$_.txt", 200) }
    [Bex.Seed]::Text("$folder\link-targets\target.txt", 500)
    $flags = [ordered]@{ 'hidden.txt' = 2; 'system.txt' = 4; 'hidden-system.txt' = 6; 'read-only.txt' = 1; 'offline.txt' = 0x1000 }
    foreach ($name in $flags.Keys) {
        [Bex.Seed]::Text("$folder\$name", 300)
        [Bex.Seed]::SetAttributes("$folder\$name", $flags[$name] -bor 0x20)
    }
    [Bex.Seed]::MakeFolder("$folder\hidden-folder")
    [Bex.Seed]::Text("$folder\hidden-folder\inside.txt", 100)
    [Bex.Seed]::SetAttributes("$folder\hidden-folder", 2)
    [Bex.Seed]::Text("$folder\ntfs-compressed.log", 1048576)
    compact.exe /c "$folder\ntfs-compressed.log" | Out-Null
    [Bex.Seed]::Sparse("$folder\sparse-1GB.bin", 1GB)
    1..3 | ForEach-Object { [Bex.Seed]::Text("$folder\zero-bytes-$_.txt", 0) }
    [Bex.Seed]::Text("$folder\hardlink-a.txt", 700)
    [Bex.Seed]::HardLink("$folder\hardlink-b.txt", "$folder\hardlink-a.txt")
    [Bex.Seed]::Text("$folder\alternate-stream.txt", 400)
    Set-Content -LiteralPath "$folder\alternate-stream.txt" -Stream notes -Value 'text in the notes stream'
    [Bex.Seed]::Text("$folder\from-the-web.txt", 400)
    Set-Content -LiteralPath "$folder\from-the-web.txt" -Stream Zone.Identifier -Value "[ZoneTransfer]`r`nZoneId=3`r`nHostUrl=https://example.com/download"
    cmd.exe /d /c "mklink /J `"$folder\junction`" `"$folder\link-targets\folder`"" | Out-Null
    cmd.exe /d /c "mklink /J `"$folder\junction-to-parent (loop)`" `"$folder`"" | Out-Null
    $admin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole('Administrators')
    if ($admin) { Build-Links } else { Write-Host 'attrs: run "-Only links" in an elevated shell to add the symbolic links' }
}

function Build-Links {
    $folder = "$Root\attrs"
    foreach ($link in @(
            @('', 'file-symlink.txt', "$folder\link-targets\target.txt"),
            @('', 'file-symlink-relative.txt', 'link-targets\target.txt'),
            @('', 'broken-symlink.txt', "$folder\link-targets\missing.txt"),
            @('/D', 'folder-symlink', "$folder\link-targets\folder"))) {
        $path = "$folder\$($link[1])"
        $exists = (cmd.exe /d /c "dir /a /b `"$folder`"") -contains $link[1]
        if (-not $exists) {
            cmd.exe /d /c "mklink $($link[0]) `"$path`" `"$($link[2])`"" | Out-Null
            if ($LASTEXITCODE) { throw "mklink $path failed (needs an elevated shell)" }
        }
    }
}

# Date groups move with the calendar, so rerun '-Only dates' on the day of a test.
function Build-Dates([string]$folder) {
    [Bex.Seed]::MakeFolder($folder)
    $today = [datetime]::Today
    $week = $today.AddDays(-[int]$today.DayOfWeek)  # Sunday, as in en-US and he-IL
    $month = $today.AddDays(1 - $today.Day)
    $earlier = $today.AddDays(-2)
    $times = [ordered]@{
        'today.txt'               = [datetime]::Now.AddMinutes(-5)
        'yesterday.txt'           = $today.AddDays(-1).AddHours(15)
        'earlier this week.txt'   = $(if ($earlier -ge $week) { $earlier.AddHours(11) })
        'last week.txt'           = $week.AddDays(-4).AddHours(11)
        'earlier this month.txt'  = $(if ($week.AddDays(-8) -ge $month) { $week.AddDays(-8).AddHours(11) })
        'last month.txt'          = $month.AddDays(-12).AddHours(11)
        'earlier this year.txt'   = $(if ($today.Month -gt 2) { [datetime]"$($today.Year)-01-15T11:00:00" })
        '2019.txt'                = [datetime]'2019-06-15T11:00:00'
        '1999.txt'                = [datetime]'1999-12-31T23:59:00'
        'in the future (2030).txt' = [datetime]'2030-01-01T09:00:00'
    }
    foreach ($name in $times.Keys) {
        if ($times[$name]) { [Bex.Seed]::CreateText("$folder\$name", "Modified $($times[$name].ToString('s'))`r`n", $times[$name].ToUniversalTime()) }
        else { Write-Host "dates: '$name' does not exist on this day of the week or year" }
    }
}

function Build-Ops([string]$folder) {
    [Bex.Seed]::MakeFolder("$folder\src\big")
    # Everything but src\big goes; its files are rewritten only when a test changed them.
    foreach ($item in Get-ChildItem -LiteralPath $folder, "$folder\src", "$folder\src\big" -Force) {
        $keep = $item.FullName -in "$folder\src", "$folder\src\big" -or $item.FullName -like "$folder\src\big\dataset-202[456].csv"
        if ($keep) { continue }
        if ($item.PSIsContainer) { Remove-Tree $item.FullName }
        else { $item.Attributes = 'Normal'; [IO.File]::Delete("\\?\$($item.FullName)") }
    }
    [Bex.Seed]::MakeFolder("$folder\dst")
    Copy-Tree "$Source\ops" "$folder\src"
    [void][Bex.Seed]::ApplyManifest("$Source\manifest\ops.tsv", "$folder\src")
    [Bex.Seed]::OpsFiles("$folder\src")
    [Bex.Seed]::Text("$folder\src\read-only file.txt", 300)
    [Bex.Seed]::SetAttributes("$folder\src\read-only file.txt", 0x21)
    2024..2026 | ForEach-Object { [void][Bex.Seed]::BigFile("$folder\src\big\dataset-$_.csv", 200, $_ - 2020) }
}

function Build-Generated([string]$name) {
    $folder = "$Root\$name"
    if ($name -eq 'ops') { Build-Ops $folder; return }
    Remove-Tree $folder
    switch ($name) {
        'many-100k' { [Bex.Seed]::ManyFiles($folder, 100000) }
        'many-10k-dirs' { [Bex.Seed]::ManyFolders($folder, 10000) }
        'deep' { [Bex.Seed]::Deep($folder, 60) }
        'longpath' { [void][Bex.Seed]::LongPath($folder) }
        'names' { [Bex.Seed]::Names($folder) }
        'attrs' { Build-Attrs $folder }
        'dates' { Build-Dates $folder }
        'storage' { [Bex.Seed]::Storage($folder, 150000, 8000) }
    }
}

function Test-Corpus {
    $failed = 0
    foreach ($name in $Copied + 'ops') {
        $folder = if ($name -eq 'ops') { "$Root\ops\src" } else { Folder $name }
        $problems = @([Bex.Seed]::CheckManifest("$Source\manifest\$name.tsv", $folder))
        $problems += @(Local-Files $name | Where-Object { -not (Test-Path -LiteralPath $_.Path) } | ForEach-Object { "missing: $($_.Path)" })
        $count = [IO.File]::ReadAllLines("$Source\manifest\$name.tsv").Length + @(Local-Files $name).Count
        if ($problems) { $failed++; "FAIL $name (copied files)"; $problems | Select-Object -First 20 | ForEach-Object { "     $_" } }
        else { "ok   $name`: $count corpus files present, content matches" }
        if ($name -ne 'ops') {
            $other = [Bex.Seed]::Measure($folder).Files - $count - 1  # desktop.ini
            if ($other) { "     $other other files are in $folder" }
        }
    }
    foreach ($line in Import-Csv (Join-Path $PSScriptRoot 'expected-vm.tsv') -Delimiter "`t") {
        $got = [Bex.Seed]::Measure("$Root\$($line.location)")
        $match = $got.Files -eq $line.files -and $got.Folders -eq $line.folders -and $got.Bytes -eq $line.bytes
        if (-not $match) { $failed++ }
        "$(if ($match) { 'ok  ' } else { 'FAIL' }) $($line.location): $got"
        if (-not $match) { "     expected $($line.files) files, $($line.folders) folders, $($line.bytes) bytes" }
    }
    if ($failed) { "$failed locations do not match"; exit 1 }
    'All locations match'
}

if ($Verify) { Test-Corpus; return }

$sections = if ($ResetOps) { @('ops') } elseif ($Only) { $Only -split ',' } else { $Copied + $Generated }
$unknown = $sections | Where-Object { $_ -notin $Copied + $Generated + 'links' }
if ($unknown) { throw "Unknown section: $unknown. Choose from: $($Copied + $Generated + 'links')" }
[Bex.Seed]::MakeFolder($Root)
foreach ($name in $sections) {
    $watch = [Diagnostics.Stopwatch]::StartNew()
    if ($name -in $Copied) { Build-Copied $name } elseif ($name -eq 'links') { Build-Links } else { Build-Generated $name }
    '{0}: done in {1:N1} s' -f $name, $watch.Elapsed.TotalSeconds
}
