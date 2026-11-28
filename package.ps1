param(
    [Parameter(Mandatory)][string]$EngineRepository,
    [Parameter(Mandatory)][string]$DestinationRoot
)
$ErrorActionPreference = 'Stop'
$expectedEngine = '77AB2556F2801B7D5643041AC90D8C59CBB24B5C445357D55286444E2723C202'
$sourceRevision = '6fbfb61a67903786c5dbfad78cfe4a1577b1a3b5'
$EngineRepository = (Resolve-Path -LiteralPath $EngineRepository).Path
$DestinationRoot = [IO.Path]::GetFullPath($DestinationRoot)
$name = 'Coastline-0.1.3-Windows-x64'
$package = Join-Path $DestinationRoot $name
$archive = Join-Path $DestinationRoot ($name + '.zip')
if ((Test-Path -LiteralPath $package) -or (Test-Path -LiteralPath $archive)) { throw 'Package destination already exists; use a new destination for this build.' }
$engine = Join-Path $EngineRepository 'target\release\victory.exe'
if ((Get-FileHash -LiteralPath $engine -Algorithm SHA256).Hash -ne $expectedEngine) { throw 'The engine binary does not match the measured source revision.' }
& (Join-Path $PSScriptRoot 'build.ps1')
New-Item -ItemType Directory -Path (Join-Path $package 'engine'),(Join-Path $package 'source') -Force | Out-Null
# An explicit allowlist, never a recursive copy of the workspace or runtime.
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'build\Coastline.exe'),(Join-Path $PSScriptRoot 'build\Coastline.exe.config'),(Join-Path $PSScriptRoot 'README.txt'),(Join-Path $PSScriptRoot 'CREDITS.txt'),(Join-Path $PSScriptRoot 'LICENSE') -Destination $package
Copy-Item -LiteralPath $engine -Destination (Join-Path $package 'engine\victory.exe')
& git -C $EngineRepository archive --format=zip ('--output=' + (Join-Path $package 'source\engine-source.zip')) $sourceRevision
if ($LASTEXITCODE -ne 0) { throw 'Engine source export failed.' }
Add-Type -AssemblyName System.IO.Compression,System.IO.Compression.FileSystem
$launcherSource = Join-Path $package 'source\launcher-source.zip'
$sourceFiles = @('Launcher.cs','Dependencies.cs','ShaderPreparation.cs','Launcher.xaml','preset.env','app.manifest','Coastline.exe.config','build.ps1','test.ps1','package.ps1','.gitignore','README.txt','CREDITS.txt','LICENSE','art\sunset.jpg','art\provenance.json','tests\EngineProbe.cs','tests\LauncherTests.cs','tests\DependencyTests.cs')
$zip = [IO.Compression.ZipFile]::Open($launcherSource,[IO.Compression.ZipArchiveMode]::Create)
try {
    foreach ($relative in $sourceFiles) {
        [IO.Compression.ZipFileExtensions]::CreateEntryFromFile($zip,(Join-Path $PSScriptRoot $relative),$relative.Replace('\','/'),[IO.Compression.CompressionLevel]::Optimal) | Out-Null
    }
} finally { $zip.Dispose() }
$files = @(Get-ChildItem -LiteralPath $package -Recurse -File | ForEach-Object {
    [ordered]@{path=$_.FullName.Substring($package.Length+1).Replace('\','/');bytes=$_.Length;sha256=(Get-FileHash -LiteralPath $_.FullName -Algorithm SHA256).Hash}
})
$manifest = [ordered]@{name='Coastline Emulator';version='0.1.3-preview';design='Sunset';created_utc=[DateTime]::UtcNow.ToString('o');published=$false;engine_source_commit=$sourceRevision;engine_sha256=$expectedEngine;files=$files}
$manifest | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath (Join-Path $package 'package-manifest.json') -Encoding UTF8
[IO.Compression.ZipFile]::CreateFromDirectory($package,$archive,[IO.Compression.CompressionLevel]::Optimal,$true)
Get-Item -LiteralPath $archive | Select-Object FullName,Length
Get-FileHash -LiteralPath $archive -Algorithm SHA256
