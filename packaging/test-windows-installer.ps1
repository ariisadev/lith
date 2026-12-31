# Install, repeat, and uninstall Lith without questions, and check what is left. Not for a PC with
# an installed Lith: it is removed.
param([string]$Setup = (Join-Path $PSScriptRoot '../target/lith-windows-x64-setup.exe'))

$ErrorActionPreference = 'Stop'
$folder = Join-Path $env:LOCALAPPDATA 'Programs\Lith'
$program = Join-Path $folder 'lith-client.exe'
$menu = Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs\Lith.lnk'
$entry = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Lith'
$run = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
if (Test-Path -LiteralPath $folder) { throw "Lith is installed already: $folder" }

function Invoke-Setup([int]$Expected) {
    $process = Start-Process -FilePath $Setup -ArgumentList '/S' -PassThru -Wait
    if ($process.ExitCode -ne $Expected) { throw "Setup ended with $($process.ExitCode), not $Expected" }
}

function Assert-Path([string]$Path, [bool]$Exists) {
    if ((Test-Path -LiteralPath $Path) -ne $Exists) { throw "$Path should exist: $Exists" }
}

Invoke-Setup 0
foreach ($path in $program, $menu, $entry, (Join-Path $folder 'ffmpeg\ffmpeg.exe')) { Assert-Path $path $true }
if ((New-Object -ComObject WScript.Shell).CreateShortcut($menu).TargetPath -ne $program) {
    throw 'The Start menu starts something else'
}
$check = Start-Process -FilePath $program -ArgumentList '--check' -PassThru -Wait -NoNewWindow
if ($check.ExitCode -ne 0) { throw "The installed Lith cannot record ($($check.ExitCode))" }

# As if Lith were running: Windows keeps the file of a running program from being written.
$held = [System.IO.File]::Open($program, 'Open', 'Read', 'Read')
try { Invoke-Setup 2 } finally { $held.Close() }
Invoke-Setup 0

# What belongs to the user, in the places that Lith uses and in the program's own folder.
$kept = (Join-Path $env:APPDATA 'Lith\setup-test'), (Join-Path $env:USERPROFILE 'Videos\Lith\setup-test.mp4'),
    (Join-Path $folder 'ffmpeg\setup-test.txt')
foreach ($file in $kept) { New-Item -ItemType File -Path $file -Force | Out-Null }
# A new Windows account has no login entries, and not even a place for them.
if (-not (Test-Path -LiteralPath $run)) { New-Item -Path $run | Out-Null }
Set-ItemProperty -LiteralPath $run -Name 'Lith' -Value "`"$program`" --background"
Start-Process -FilePath (Join-Path $folder 'uninstall.exe') -ArgumentList '/S' -Wait
# The uninstaller goes on as a copy of itself.
for ($i = 0; (Test-Path -LiteralPath $entry) -and $i -lt 60; $i++) { Start-Sleep -Seconds 1 }
foreach ($path in $entry, $program, $menu, (Join-Path $folder 'uninstall.exe'), (Join-Path $folder 'ffmpeg\ffmpeg.exe')) {
    Assert-Path $path $false
}
if ((Get-Item -LiteralPath $run).GetValue('Lith')) { throw 'Lith would still start at login' }
foreach ($file in $kept) {
    Assert-Path $file $true
    Remove-Item -LiteralPath $file
}
'Lith installs, updates and uninstalls, and leaves what belongs to the user.'
