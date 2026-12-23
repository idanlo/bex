<#
.SYNOPSIS
  Turns a clean Windows 11 ARM64 VM into the Bex build and test machine. Idempotent: every step
  checks before it acts, so it can be re-run at any time.

.DESCRIPTION
  Two stages, because they need different tokens:

    Admin  (elevated)      system tuning, MinGit, Visual Studio Build Tools
    User   (not elevated)  git config, Rust, CARGO_TARGET_DIR, the C:\dev\bex clone,
                           the C:\dev\launch.ps1 helper that starts GUI apps on the desktop

  Run the User stage WITHOUT elevation. Files an elevated process creates are owned by the
  Administrators group rather than the user, which git then reports as "dubious ownership".

  From the Mac, through VMPal (the script is readable in the VM on the Z:\bex share):

    vmpal_exec_admin  powershell.exe -NoProfile -ExecutionPolicy Bypass -File Z:\bex\tools\vm\provision.ps1 -Stage Admin
    vmpal_exec        powershell.exe -NoProfile -ExecutionPolicy Bypass -File Z:\bex\tools\vm\provision.ps1 -Stage User

  The Admin stage downloads a few GB; give it timeoutSeconds 3600 and poll the job.

  winget is deliberately not used: see docs/testing/vm.md.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [ValidateSet('Admin', 'User')]
    [string]$Stage,

    # Where build trees and sources live. Excluded from Defender scanning by the Admin stage.
    [string]$DevRoot = 'C:\dev',

    # The Mac checkout as the VM sees it (read-only share).
    [string]$MacRepo = 'Z:\bex'
)

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'   # Invoke-WebRequest is many times slower with the bar on.

# --- Pinned versions ---------------------------------------------------------------------------
$RustToolchain = '1.100.0'
$MinGitUrl     = 'https://github.com/git-for-windows/git/releases/download/v2.56.1.windows.2/MinGit-2.56.1.2-arm64.zip'
$MinGitSha256  = '84ae1d8b39131a6ad363004a3681cc9fa7490ce8eb82bc4f956fa047a2701caf'
$MinGitDir     = 'C:\Program Files\MinGit'
$RustupUrl     = 'https://static.rust-lang.org/rustup/dist/aarch64-pc-windows-msvc/rustup-init.exe'
$VsUrl         = 'https://aka.ms/vs/17/release/vs_BuildTools.exe'
$VsDir         = 'C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools'
# The whole list. Without --includeRecommended the installer adds only what these strictly require:
# no x86/x64 toolset, no ATL/MFC, no CMake, no "Desktop development with C++" workload.
# The SDK is needed for its import libraries, rc.exe (GPUI embeds a manifest) and fxc.exe
# (GPUI 0.3.0 compiles its HLSL shaders at build time, in debug builds too).
$VsComponents  = @(
    'Microsoft.VisualStudio.Component.VC.Tools.ARM64'
    'Microsoft.VisualStudio.Component.Windows11SDK.26100'
)

# --- Helpers -----------------------------------------------------------------------------------
# One folder per stage: both may run at once, and each removes its own at the end.
$Downloads = Join-Path $DevRoot "downloads-$Stage"
New-Item -ItemType Directory -Force $DevRoot, $Downloads | Out-Null

$elevated = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).
    IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)

function Step($text) { Write-Output ("[{0:HH:mm:ss}] {1}" -f (Get-Date), $text) }

function Get-Download($url, $name) {
    $path = Join-Path $Downloads $name
    # curl.exe ships with Windows; --fail turns an HTTP error into an exit code instead of a file.
    & curl.exe --fail --silent --show-error --location --retry 3 --output $path $url
    if ($LASTEXITCODE) { throw "Download failed ($LASTEXITCODE): $url" }
    $path
}

function Invoke-Checked($exe, [string[]]$arguments) {
    # Native stderr is not an error by itself (git and rustup report progress there).
    $ErrorActionPreference = 'Continue'
    & $exe @arguments 2>&1 | ForEach-Object { "$_" }
    if ($LASTEXITCODE) { throw "$exe $arguments exited with $LASTEXITCODE" }
}

function Add-ToPath($dir, $scope) {
    $current = [Environment]::GetEnvironmentVariable('Path', $scope)
    if (($current -split ';') -notcontains $dir) {
        [Environment]::SetEnvironmentVariable('Path', ($current.TrimEnd(';') + ';' + $dir), $scope)
    }
}

# --- Admin stage ------------------------------------------------------------------------------
function Set-Tuning {
    Step 'Defender exclusions for the build trees and the build tools'
    # Defender itself stays on. Add-MpPreference appends and ignores duplicates.
    Add-MpPreference -ExclusionPath $DevRoot, "$env:USERPROFILE\.cargo", "$env:USERPROFILE\.rustup"
    Add-MpPreference -ExclusionProcess 'cargo.exe', 'rustc.exe', 'link.exe'

    Step 'Win32 long paths'
    Set-ItemProperty 'HKLM:\SYSTEM\CurrentControlSet\Control\FileSystem' LongPathsEnabled 1 -Type DWord

    Step 'No hibernation, no sleep, display always on, no screen saver'
    powercfg.exe /hibernate off
    foreach ($timeout in 'monitor-timeout-ac', 'monitor-timeout-dc', 'standby-timeout-ac',
                         'standby-timeout-dc', 'disk-timeout-ac', 'disk-timeout-dc') {
        powercfg.exe /change $timeout 0
    }
    # The elevated token is the same user, so HKCU is the right hive.
    Set-ItemProperty 'HKCU:\Control Panel\Desktop' ScreenSaveActive '0'

    Step 'Pause Windows Update for 35 days, the most the Settings app offers'
    # These are the values Settings > Windows Update > Pause writes. Re-run to extend.
    $ux    = 'HKLM:\SOFTWARE\Microsoft\WindowsUpdate\UX\Settings'
    $start = (Get-Date).ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ')
    $end   = (Get-Date).ToUniversalTime().AddDays(35).ToString('yyyy-MM-ddTHH:mm:ssZ')
    if (-not (Test-Path $ux)) { New-Item -Force $ux | Out-Null }
    foreach ($kind in 'Updates', 'FeatureUpdates', 'QualityUpdates') {
        Set-ItemProperty $ux "Pause${kind}StartTime" $start -Type String
        $endName = if ($kind -eq 'Updates') { 'PauseUpdatesExpiryTime' } else { "Pause${kind}EndTime" }
        Set-ItemProperty $ux $endName $end -Type String
    }
}

function Install-Git {
    if (Test-Path "$MinGitDir\cmd\git.exe") { Step 'MinGit already installed'; return }
    Step 'MinGit (ARM64)'
    $zip = Get-Download $MinGitUrl 'mingit.zip'
    $hash = (Get-FileHash $zip -Algorithm SHA256).Hash
    if ($hash -ne $MinGitSha256) { throw "MinGit hash mismatch: $hash" }
    Expand-Archive $zip $MinGitDir -Force
    Add-ToPath "$MinGitDir\cmd" 'Machine'
}

function Install-BuildTools {
    if (Get-ChildItem "$VsDir\VC\Tools\MSVC\*\bin\Hostarm64\arm64\link.exe" -ErrorAction SilentlyContinue) {
        Step 'Visual Studio Build Tools already installed'
        return
    }
    Step 'Visual Studio 2022 Build Tools (the long one)'
    $setup = Get-Download $VsUrl 'vs_BuildTools.exe'
    $signature = Get-AuthenticodeSignature $setup
    if ($signature.Status -ne 'Valid' -or $signature.SignerCertificate.Subject -notmatch 'O=Microsoft Corporation') {
        throw "vs_BuildTools.exe is not validly signed by Microsoft: $($signature.Status)"
    }
    # --nocache: do not keep the downloaded packages (over 1 GB) in C:\ProgramData.
    $arguments = @('--quiet', '--wait', '--norestart', '--nocache', '--installPath', "`"$VsDir`"")
    foreach ($component in $VsComponents) { $arguments += '--add', $component }
    $process = Start-Process $setup $arguments -Wait -PassThru
    # 3010: installed, restart recommended. Rust does not need the restart.
    if ($process.ExitCode -notin 0, 3010) { throw "vs_BuildTools.exe exited with $($process.ExitCode)" }
}

# --- User stage -------------------------------------------------------------------------------
function Set-GitConfig {
    Step 'git config'
    Invoke-Checked git @('config', '--global', 'core.longpaths', 'true')
    Invoke-Checked git @('config', '--global', 'core.autocrlf', 'false')
    # The share's files belong to nobody Windows knows, which git would refuse to read.
    if ((& git config --global --get-all safe.directory) -notcontains '*') {
        Invoke-Checked git @('config', '--global', '--add', 'safe.directory', '*')
    }
}

function Install-Rust {
    if (-not (Test-Path "$env:USERPROFILE\.cargo\bin\rustup.exe")) {
        Step "Rust $RustToolchain"
        $init = Get-Download $RustupUrl 'rustup-init.exe'
        Invoke-Checked $init @('-y', '--default-host', 'aarch64-pc-windows-msvc',
            '--default-toolchain', $RustToolchain, '--profile', 'minimal',
            '--component', 'rustfmt', '--component', 'clippy')
    } else {
        Step "Rust already installed; making sure of $RustToolchain"
        Invoke-Checked "$env:USERPROFILE\.cargo\bin\rustup.exe" @('toolchain', 'install', $RustToolchain,
            '--profile', 'minimal', '--component', 'rustfmt', '--component', 'clippy', '--no-self-update')
        Invoke-Checked "$env:USERPROFILE\.cargo\bin\rustup.exe" @('default', $RustToolchain)
    }
}

function Set-CargoTargetDir {
    Step "CARGO_TARGET_DIR = $DevRoot\target"
    New-Item -ItemType Directory -Force "$DevRoot\target" | Out-Null
    [Environment]::SetEnvironmentVariable('CARGO_TARGET_DIR', "$DevRoot\target", 'User')
}

function Initialize-Clone {
    $clone = Join-Path $DevRoot 'bex'
    if (-not (Test-Path "$clone\.git")) {
        Step "Clone $MacRepo"
        Invoke-Checked git @('clone', '--origin', 'mac', $MacRepo, $clone)
    }
    Step 'Fetch from the Mac'
    Invoke-Checked git @('-C', $clone, 'fetch', 'mac')
}

function Install-LaunchHelper {
    Step "$DevRoot\launch.ps1"
    # A process started by vmpal_exec dies with the exec call, and one started any other way opens
    # behind whatever has the focus. This script gets both right; docs/testing/vm.md has the usage.
    Set-Content "$DevRoot\launch.ps1" -Encoding UTF8 -Value @'
# Starts a GUI app on the desktop, waits for its window, brings it to the front, and prints its PID.
# The app outlives the vmpal_exec call that ran this. Written by tools/vm/provision.ps1.
param(
    [Parameter(Mandatory)][string]$Exe,
    [string]$Arguments = '',
    [string[]]$Env = @(),          # Extra variables: -Env RUST_LOG=info,BEX_X=1
    [int]$TimeoutSeconds = 20,
    [switch]$NoFocus
)
$ErrorActionPreference = 'Stop'
$Exe = (Resolve-Path $Exe).Path

# WMI creates the process outside vmpal_exec's process tree, which is killed when exec returns. It
# runs as the same user, not elevated, on the same desktop. An environment given here replaces the
# default one, so pass on this process's own.
$variables = @(Get-ChildItem Env: | ForEach-Object { "$($_.Name)=$($_.Value)" }) + ($Env -split ',' | Where-Object { $_ })
$startup = New-CimInstance -ClassName Win32_ProcessStartup -ClientOnly -Property @{ EnvironmentVariables = [string[]]$variables }
$created = Invoke-CimMethod Win32_Process -MethodName Create -Arguments @{
    CommandLine = "`"$Exe`" $Arguments".Trim()
    CurrentDirectory = Split-Path $Exe
    ProcessStartupInformation = $startup
}
if ($created.ReturnValue) { throw "Win32_Process.Create failed with $($created.ReturnValue)" }

$process = Get-Process -Id $created.ProcessId
$deadline = (Get-Date).AddSeconds($TimeoutSeconds)
while (-not $process.MainWindowHandle -or $process.MainWindowHandle -eq [IntPtr]::Zero) {
    if ($process.HasExited) { throw "$Exe exited with $($process.ExitCode) before showing a window" }
    if ((Get-Date) -gt $deadline) { throw "PID $($process.Id) showed no window in $TimeoutSeconds s" }
    Start-Sleep -Milliseconds 50
    $process.Refresh()
}

if (-not $NoFocus) {
    Add-Type -Namespace Launch -Name User32 -MemberDefinition @"
[DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
[DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr window);
[DllImport("user32.dll")] public static extern void keybd_event(byte key, byte scan, uint flags, UIntPtr extra);
"@
    $window = $process.MainWindowHandle
    if ([Launch.User32]::GetForegroundWindow() -ne $window) {
        # Windows lets a background process take the foreground only right after input: tap Alt.
        [Launch.User32]::keybd_event(0x12, 0, 0, [UIntPtr]::Zero)
        [Launch.User32]::SetForegroundWindow($window) | Out-Null
        [Launch.User32]::keybd_event(0x12, 0, 2, [UIntPtr]::Zero)
        Start-Sleep -Milliseconds 200
    }
    $focused = [Launch.User32]::GetForegroundWindow() -eq $window
}
"pid=$($process.Id) title=$($process.MainWindowTitle) focused=$focused"
'@
}

# --- Main -------------------------------------------------------------------------------------
if ($Stage -eq 'Admin') {
    if (-not $elevated) { throw 'The Admin stage needs an elevated token (vmpal_exec_admin).' }
    Set-Tuning
    Install-Git
    Install-BuildTools
} else {
    if ($elevated) { throw 'Run the User stage without elevation (vmpal_exec).' }
    # This process may have started before the Admin stage changed the machine PATH.
    $env:Path = [Environment]::GetEnvironmentVariable('Path', 'Machine') + ';' +
                [Environment]::GetEnvironmentVariable('Path', 'User')
    Set-GitConfig
    Install-Rust
    Set-CargoTargetDir
    Initialize-Clone
    Install-LaunchHelper
}

Remove-Item $Downloads -Recurse -Force -ErrorAction SilentlyContinue
Step "$Stage stage done"
