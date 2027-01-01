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
    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    public static extern IntPtr FindWindow(string kind, string title);
    [DllImport("user32.dll")]
    public static extern bool SetWindowPos(IntPtr window, IntPtr after, int x, int y, int width, int height, uint flags);
    [DllImport("user32.dll")] static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll")] static extern void mouse_event(uint what, int x, int y, uint data, UIntPtr extra);
    public static void Click(int x, int y) {
        SetCursorPos(x, y);
        System.Threading.Thread.Sleep(300);
        mouse_event(2, 0, 0, 0, UIntPtr.Zero);
        mouse_event(4, 0, 0, 0, UIntPtr.Zero);
    }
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
# By its title: the first window of the process is the hidden one behind the tray icon.
$window = [IntPtr]::Zero
for ($i = 0; $i -lt 60 -and $window -eq [IntPtr]::Zero; $i++) {
    Start-Sleep 1
    $window = [DemoWindow]::FindWindow([NullString]::Value, 'Lith')
}
if ($window -eq [IntPtr]::Zero) { throw 'Lith has no window' }
$lith = Get-Process lith-client | Select-Object -First 1

$videos = Join-Path $demo 'data\profile\Videos\Lith'
$samples = @(Get-Content -LiteralPath (Join-Path $demo 'samples\library.tsv')).Count
if (@(Get-ChildItem -LiteralPath $videos -Filter *.mp4).Count -ne $samples) { throw 'Not every sample clip is there' }
if (@(Get-ChildItem -LiteralPath (Join-Path $videos '.lith-categories') -Filter *.toml).Count -ne $samples) {
    throw 'Not every sample clip has its game'
}

# On top of everything, as large as the screen. A click into the empty part of the sidebar gives
# it the keyboard, which Windows does not let one program do for another.
$area = [Windows.Forms.Screen]::PrimaryScreen.WorkingArea
[DemoWindow]::SetWindowPos($window, [IntPtr]-1, 0, 0, $area.Width, $area.Height, 0x40) | Out-Null
Start-Sleep 8
[DemoWindow]::Click(60, 560)
$pages = 'overview', 'library', 'games', 'recording', 'settings', 'diagnostics'
for ($i = 0; $i -lt $pages.Count; $i++) {
    [Windows.Forms.SendKeys]::SendWait("^$($i + 1)")
    Start-Sleep 3
    Save-Screen $pages[$i]
}
$different = @(Get-ChildItem -LiteralPath $Output -Filter *.png | Get-FileHash | Select-Object -ExpandProperty Hash -Unique)
if ($different.Count -ne $pages.Count) { throw "Only $($different.Count) of $($pages.Count) pages look different" }
$lith.Refresh()
if ($lith.HasExited) { throw "Lith stopped by itself ($($lith.ExitCode))" }
# Nothing of the demo may reach the user's own folders.
foreach ($own in "$env:APPDATA\Lith", "$env:LOCALAPPDATA\Lith", "$env:USERPROFILE\Videos\Lith") {
    if (Test-Path -LiteralPath $own) { throw "The demo wrote to $own" }
}
$lith.Kill()
'The Windows demo starts, shows its samples and keeps to its folder.'
