# Unpack the demo like a user would, start it, and take real pictures of the running window.
param(
    [Parameter(Mandatory)][string]$Archive,
    [Parameter(Mandatory)][string]$Output
)
$ErrorActionPreference = 'Stop'
New-Item -ItemType Directory -Force -Path $Output | Out-Null
# A space, and letters outside of ASCII, as in many user names.
$place = Join-Path ([IO.Path]::GetTempPath()) "Lith démo $([guid]::NewGuid())"
Expand-Archive -LiteralPath $Archive -DestinationPath $place
$demo = Join-Path $place 'lith-demo'

Add-Type -AssemblyName System.Windows.Forms, System.Drawing
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class DemoWindow {
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr window);
    [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr window, int how);
}
'@

function Save-Screen([string]$name) {
    $area = [Windows.Forms.Screen]::PrimaryScreen.Bounds
    $picture = [Drawing.Bitmap]::new($area.Width, $area.Height)
    $canvas = [Drawing.Graphics]::FromImage($picture)
    $canvas.CopyFromScreen($area.Location, [Drawing.Point]::Empty, $area.Size)
    $picture.Save((Join-Path $Output "$name.png"))
    $canvas.Dispose()
    $picture.Dispose()
}

# The file a user double-clicks. Its "pause" after an error would wait for a key forever.
$null | & (Join-Path $demo 'start-demo.cmd')
if ($LASTEXITCODE -ne 0) { throw "start-demo.cmd failed ($LASTEXITCODE)" }
$lith = $null
for ($i = 0; $i -lt 60 -and -not ($lith -and $lith.MainWindowHandle -ne 0); $i++) {
    Start-Sleep 1
    $lith = Get-Process lith-client -ErrorAction SilentlyContinue | Select-Object -First 1
}
if (-not $lith) { throw 'Lith is not running' }
if ($lith.MainWindowHandle -eq 0) { throw 'Lith has no window' }
"Window: $($lith.MainWindowTitle)"

$videos = Join-Path $demo 'data\profile\Videos\Lith'
$samples = @(Get-Content -LiteralPath (Join-Path $demo 'samples\library.tsv')).Count
if (@(Get-ChildItem -LiteralPath $videos -Filter *.mp4).Count -ne $samples) { throw 'Not every sample clip is there' }
if (@(Get-ChildItem -LiteralPath (Join-Path $videos '.lith-categories') -Filter *.toml).Count -ne $samples) {
    throw 'Not every sample clip has its game'
}

[DemoWindow]::ShowWindow($lith.MainWindowHandle, 3) | Out-Null
[DemoWindow]::SetForegroundWindow($lith.MainWindowHandle) | Out-Null
Start-Sleep 10
$pages = 'overview', 'library', 'games', 'recording', 'settings', 'diagnostics'
for ($i = 0; $i -lt $pages.Count; $i++) {
    [Windows.Forms.SendKeys]::SendWait("^$($i + 1)")
    Start-Sleep 4
    Save-Screen $pages[$i]
}
$lith.Refresh()
if ($lith.HasExited) { throw "Lith stopped by itself ($($lith.ExitCode))" }
# Nothing of the demo may reach the user's own folders.
foreach ($own in "$env:APPDATA\Lith", "$env:LOCALAPPDATA\Lith", "$env:USERPROFILE\Videos\Lith") {
    if (Test-Path -LiteralPath $own) { throw "The demo wrote to $own" }
}
$lith.Kill()
'The Windows demo starts, shows its samples and keeps to its folder.'
