param([string]$Output = (Join-Path $PSScriptRoot 'build'))
$ErrorActionPreference = 'Stop'
$Output = [IO.Path]::GetFullPath($Output)
& (Join-Path $PSScriptRoot 'build.ps1') -Output $Output
$engineSource = Join-Path $PSScriptRoot 'engine'
if (!(Test-Path -LiteralPath (Join-Path $engineSource 'Cargo.toml'))) { throw 'The engine source is missing. Clone or extract the whole source repository.' }
Push-Location $engineSource
try {
    & cargo +1.98.1 build --release --locked -p victory --features diagnostics
    if ($LASTEXITCODE -ne 0) { throw 'Emulator build failed.' }
    $metadata = & cargo +1.98.1 metadata --format-version 1 --no-deps --offline
    if ($LASTEXITCODE -ne 0) { throw 'Could not locate the emulator build output.' }
    $targetDirectory = ($metadata | ConvertFrom-Json).target_directory
    $engineBinary = Join-Path $targetDirectory 'release\victory.exe'
    if (!(Test-Path -LiteralPath $engineBinary)) { throw 'The build did not produce victory.exe.' }
    $engineOutput = Join-Path $Output 'engine'
    New-Item -ItemType Directory -Path $engineOutput -Force | Out-Null
    Copy-Item -LiteralPath $engineBinary -Destination (Join-Path $engineOutput 'CoastlineEngine.exe') -Force
} finally { Pop-Location }
Write-Host ('Ready: ' + (Join-Path $Output 'Coastline.exe'))
