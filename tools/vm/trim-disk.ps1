# After a restart: says how large the page file is now and hands freed space back to the Mac. Run as administrator.
$ProgressPreference = 'SilentlyContinue'
Get-CimInstance Win32_PageFileUsage | ForEach-Object { 'page file: {0} MB allocated, {1} MB in use' -f $_.AllocatedBaseSize, $_.CurrentUsage }
Optimize-Volume -DriveLetter C -ReTrim | Out-Null
'{0:N2} GB free on C:' -f ((Get-Volume C).SizeRemaining / 1GB)
