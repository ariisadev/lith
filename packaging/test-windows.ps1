# Unpack the ZIP like a user would and check it without any other FFmpeg on the system's path.
param([string]$Archive = (Join-Path $PSScriptRoot '../target/lith-windows-x64.zip'))

$ErrorActionPreference = 'Stop'
# A space, and letters outside of ASCII, as in many user names.
$place = Join-Path ([System.IO.Path]::GetTempPath()) "Lith tést $([guid]::NewGuid())"
Expand-Archive -LiteralPath $Archive -DestinationPath $place
$folder = Join-Path $place 'Lith'
foreach ($file in 'lith-client.exe', 'LICENSE', 'THIRD-PARTY-LICENSES.txt', 'OFL.txt', 'README.md', 'ffmpeg/ffmpeg.exe',
    'ffmpeg/ffprobe.exe', 'ffmpeg/LICENSE.txt', 'ffmpeg/LIBRARY-LICENSES.txt', 'ffmpeg/NOTICE.txt') {
    if (-not (Test-Path -LiteralPath (Join-Path $folder $file))) { throw "The ZIP has no $file" }
}
if ((Get-Content -Raw -LiteralPath (Join-Path $folder 'ffmpeg/NOTICE.txt')) -match '@[A-Z0-9_]+@') {
    throw 'NOTICE.txt has an empty value'
}

function Invoke-Check([string]$Program) {
    $start = [System.Diagnostics.ProcessStartInfo]::new($Program, '--check')
    $start.UseShellExecute = $false
    $start.RedirectStandardOutput = $true
    $start.RedirectStandardError = $true
    # Not Lith's folder, and nothing but Windows itself on the path.
    $start.WorkingDirectory = $env:SystemRoot
    $start.Environment['PATH'] = "$env:SystemRoot\System32;$env:SystemRoot"
    $process = [System.Diagnostics.Process]::Start($start)
    $output = $process.StandardOutput.ReadToEndAsync()
    $problem = $process.StandardError.ReadToEndAsync()
    if (-not $process.WaitForExit(120000)) { $process.Kill(); throw 'The check did not end' }
    [pscustomobject]@{ Code = $process.ExitCode; Text = $output.Result + $problem.Result }
}

$program = Join-Path $folder 'lith-client.exe'
# The version details and the icon are embedded together.
if ((Get-Item -LiteralPath $program).VersionInfo.ProductName -ne 'Lith') {
    throw 'lith-client.exe has no icon and version details'
}
$vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
$visualStudio = & $vswhere -latest -products '*' -property installationPath
if ($LASTEXITCODE -ne 0 -or -not $visualStudio) { throw 'Could not locate Visual Studio tools.' }
$dumpbin = Get-ChildItem -Path (Join-Path $visualStudio 'VC\Tools\MSVC') -Filter dumpbin.exe -Recurse |
    Where-Object { $_.FullName -match '\\Hostx64\\x64\\dumpbin\.exe$' } |
    Select-Object -First 1 -ExpandProperty FullName
if (-not $dumpbin) { throw 'Could not locate dumpbin.exe.' }
$imports = & $dumpbin /nologo /dependents $program 2>&1
if ($LASTEXITCODE -ne 0) { throw "Could not inspect Lith imports: $imports" }
if ($imports -match '(?i)\b(?:VCRUNTIME|MSVCP|CONCRT)[^\s]*\.dll\b') {
    throw "Lith still imports a Visual C++ runtime DLL despite the static CRT build: $imports"
}
$result = Invoke-Check $program
$result.Text
if ($result.Code -ne 0) { throw "Lith cannot use its FFmpeg ($($result.Code))" }
foreach ($tool in 'ffmpeg.exe', 'ffprobe.exe') {
    # Only the end, because Windows can shorten the names of the folders before it.
    if (-not $result.Text.Contains("$(Split-Path -Leaf $place)\Lith\ffmpeg\$tool")) {
        throw "Lith used another $tool than its own"
    }
}

# Proof that the path was really empty: without its copy, Lith has to notice.
Rename-Item -LiteralPath (Join-Path $folder 'ffmpeg') -NewName 'moved'
$result = Invoke-Check $program
if ($result.Code -eq 0) { throw 'Another FFmpeg was found, so this test proves nothing' }
if ($result.Text -notmatch 'extract the whole ZIP') { throw "Unhelpful message: $($result.Text)" }
Remove-Item -LiteralPath $place -Recurse
'The packaged Lith works without an installed FFmpeg.'
