param(
    [string]$Binary = (Join-Path $PSScriptRoot '../target/release/lith-client.exe'),
    [string]$Output = (Join-Path $PSScriptRoot '../target/lith-windows-x64.zip')
)

$ErrorActionPreference = 'Stop'
$exe = Get-Item -LiteralPath $Binary
if ($exe.Name -ne 'lith-client.exe' -or $exe.PSIsContainer) {
    throw 'Pass the path to the release lith-client.exe.'
}
$readme = Join-Path $PSScriptRoot '../README.md'
$archive = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Output)
if (Test-Path -LiteralPath $archive) {
    throw "Archive already exists: $archive"
}
New-Item -ItemType Directory -Path (Split-Path -Parent $archive) -Force | Out-Null
Compress-Archive -LiteralPath @($exe.FullName, $readme) -DestinationPath $archive
Get-Item -LiteralPath $archive
