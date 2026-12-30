# Start Lith with data of its own inside this folder, so it cannot touch your Lith.
#   start-demo.cmd            start the demo
#   start-demo.cmd --reset    bring back the original samples and settings, then start
$ErrorActionPreference = 'Stop'
$demo = $PSScriptRoot
$data = Join-Path $demo 'data'
$roaming = Join-Path $data 'AppData\Roaming'
$local = Join-Path $data 'AppData\Local'
$person = Join-Path $data 'profile'
$clips = Join-Path $person 'Videos\Lith'
$media = Join-Path $data 'media'
$exe = Join-Path $demo 'lith-client.exe'
$utf8 = New-Object System.Text.UTF8Encoding $false

# A junction or link that leads out of the demo would let it write into your own files.
function Assert-Inside {
    foreach ($folder in $data, (Split-Path $roaming), $roaming, $local, $person, (Split-Path $clips), $clips,
        (Join-Path $roaming 'Lith'), (Join-Path $local 'Lith'), $media) {
        if ((Test-Path -LiteralPath $folder) -and
            ((Get-Item -LiteralPath $folder -Force).Attributes -band [IO.FileAttributes]::ReparsePoint)) {
            throw "$folder leads outside the demo folder. Nothing was started."
        }
    }
}

# Text as it stands between quotes in a TOML file.
function Quoted([string]$text) { $text.Replace('\', '\\').Replace('"', '\"') }

function Write-Text([string]$path, [string]$text) { [IO.File]::WriteAllText($path, $text, $utf8) }

function Write-Settings {
    New-Item -ItemType Directory -Force -Path (Join-Path $roaming 'Lith') | Out-Null
    Write-Text (Join-Path $roaming 'Lith\settings.toml') @"
export_presets = ["8", "10", "25"]

[settings]
output = "$(Quoted $clips)"

[behavior]
notify = false
"@
}

# Lith knows a clip by its volume and file number, which Windows only tells through this call.
Add-Type -TypeDefinition @'
using System;
using System.IO;
using System.Runtime.InteropServices;
public static class LithDemoFile {
    [StructLayout(LayoutKind.Sequential, Pack = 4)]
    struct Raw {
        public uint Attributes; public uint C0, C1, A0, A1, W0, W1;
        public uint Volume, SizeHigh, SizeLow, Links, IndexHigh, IndexLow;
    }
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern bool GetFileInformationByHandle(IntPtr handle, out Raw info);
    public static ulong[] Identity(string path) {
        using (var file = File.OpenRead(path)) {
            Raw info;
            if (!GetFileInformationByHandle(file.SafeFileHandle.DangerousGetHandle(), out info))
                throw new IOException("Could not identify " + path);
            return new ulong[] { info.Volume, ((ulong)info.IndexHigh << 32) | info.IndexLow };
        }
    }
}
'@

# Games, favourites and Studio projects refer to the files as they are on this machine, so they
# are made here and not shipped.
function Initialize-Demo {
    Write-Host 'Preparing the demo, a few seconds...'
    $categories = Join-Path $clips '.lith-categories'
    New-Item -ItemType Directory -Force -Path $categories, $media | Out-Null
    Copy-Item -Path (Join-Path $demo 'samples\media\*') -Destination $media -Force
    $rows = @(Get-Content -LiteralPath (Join-Path $demo 'samples\library.tsv') -Encoding UTF8)
    $now = Get-Date
    for ($i = 0; $i -lt $rows.Count; $i++) {
        $name, $age, $clock, $game, $favorite = $rows[$i].Split("`t")
        $file = Join-Path $clips "$name.mp4"
        Copy-Item -LiteralPath (Join-Path $demo "samples\clips\$name.mp4") -Destination $file -Force
        $when = $now.Date.AddDays(-[int]$age).Add([TimeSpan]::Parse($clock))
        $latest = $now.AddMinutes($i - $rows.Count)
        if ($when -gt $latest) { $when = $latest }
        [IO.File]::SetCreationTime($file, $when)
        [IO.File]::SetLastWriteTime($file, $when)
        $device, $number = [LithDemoFile]::Identity($file)
        $size = (Get-Item -LiteralPath $file).Length
        $modified = ([IO.File]::GetLastWriteTimeUtc($file).ToFileTimeUtc() - 116444736000000000) * 100
        $text = "device = $device`nfile = $number`nsize = $size`nmodified_ns = $modified`nmanual = `"$game`"`n"
        if ($favorite -eq '1') { $text += "favorite = true`n" }
        Write-Text (Join-Path $categories ('{0:x}-{1:x}-{2:x}-{3:x}.toml' -f $device, $number, $size, $modified)) $text
    }
    foreach ($project in Get-ChildItem -LiteralPath (Join-Path $demo 'samples\projects') -Filter *.lithproj) {
        $text = [IO.File]::ReadAllText($project.FullName).Replace('@CLIPS@', (Quoted $clips)).Replace('@MEDIA@', (Quoted $media))
        Write-Text (Join-Path $clips $project.Name) $text
    }
    Write-Settings
    Write-Text (Join-Path $data 'seeded') $demo
}

function Reset-Demo {
    if (-not (Test-Path -LiteralPath $data)) { return }
    if (Get-Process -Name lith-client -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $exe }) {
        throw 'The demo is running. Choose Quit Lith from its tray icon first.'
    }
    $samples = Get-Content -LiteralPath (Join-Path $demo 'samples\library.tsv') -Encoding UTF8 |
        ForEach-Object { $_.Split("`t")[0] }
    $own = @(Get-ChildItem -LiteralPath $clips -File -ErrorAction SilentlyContinue |
        Where-Object { $_.Extension -in '.mp4', '.mkv' -and $_.BaseName -notin $samples })
    $kept = Join-Path $demo "data-before-reset-$(Get-Date -Format yyyyMMdd-HHmmss)"
    if ($own.Count) {
        Write-Host 'You made these videos in the demo:'
        $own | ForEach-Object { Write-Host "  $($_.Name)" }
        if ((Read-Host "Reset anyway? They move to $kept. [y/N]") -notin 'y', 'yes') { throw 'Nothing was changed.' }
    }
    Move-Item -LiteralPath $data -Destination $kept
    Write-Host "The old demo data is in $kept. Delete that folder when you do not need it."
}

Assert-Inside
if (-not (Test-Path -LiteralPath $exe)) { throw 'lith-client.exe is missing beside this script.' }
if ($args -contains '--reset') { Reset-Demo }

New-Item -ItemType Directory -Force -Path $roaming, $local, $clips | Out-Null
Assert-Inside
$seeded = Join-Path $data 'seeded'
if (-not (Test-Path -LiteralPath $seeded)) {
    Initialize-Demo
} elseif ([IO.File]::ReadAllText($seeded) -ne $demo) {
    # The folder was moved: point the settings at the clips again.
    Write-Settings
    Write-Text $seeded $demo
}

# Only for Lith and this script; your own settings stay as they are.
$env:APPDATA = $roaming
$env:LOCALAPPDATA = $local
$env:USERPROFILE = $person
Start-Process -FilePath $exe -WorkingDirectory $demo
