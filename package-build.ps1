param(
    [string]$Build = (Join-Path $PSScriptRoot 'build'),
    [string]$Output = (Join-Path $PSScriptRoot 'dist')
)
$ErrorActionPreference = 'Stop'
$Build = [IO.Path]::GetFullPath($Build)
$Output = [IO.Path]::GetFullPath($Output)
$version = '0.1.5-integration'
$packageName = 'Coastline-' + $version + '-Windows-x64'
$stage = Join-Path $Output $packageName
if (!(Test-Path -LiteralPath (Join-Path $Build 'Coastline.exe'))) { throw 'Build the launcher before packaging.' }
if (!(Test-Path -LiteralPath (Join-Path $Build 'engine/victory.exe'))) { throw 'Build the engine before packaging.' }
if (Test-Path -LiteralPath $stage) { throw ('Package staging directory already exists: ' + $stage) }
New-Item -ItemType Directory -Path $stage -Force | Out-Null
Copy-Item -Path (Join-Path $Build '*') -Destination $stage -Recurse
foreach ($name in @('README.txt', 'CHANGELOG.txt', 'CREDITS.txt', 'LICENSE', 'ENGINE-SOURCE.txt')) {
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot $name) -Destination $stage
}
if (Test-Path -LiteralPath (Join-Path $PSScriptRoot 'implementation')) {
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'implementation') -Destination $stage -Recurse
}
$source = Join-Path $stage 'source'
New-Item -ItemType Directory -Path $source -Force | Out-Null
Push-Location $PSScriptRoot
try {
    $sourceCommit = (& git rev-parse HEAD).Trim()
    if ($LASTEXITCODE -ne 0) { throw 'Cannot identify the source commit.' }
    $dirty = @(& git status --porcelain --untracked-files=no)
    if ($LASTEXITCODE -ne 0 -or $dirty.Count -ne 0) { throw 'Package only a committed source tree.' }
    & git archive --format=zip ('--output=' + (Join-Path $source 'coastline-source.zip')) HEAD
    if ($LASTEXITCODE -ne 0) { throw 'Source archive failed.' }
} finally { Pop-Location }
$files = @(Get-ChildItem -LiteralPath $stage -Recurse -File | Sort-Object FullName | ForEach-Object {
    [ordered]@{
        path = $_.FullName.Substring($stage.Length + 1).Replace('\', '/')
        bytes = $_.Length
        sha256 = (Get-FileHash -LiteralPath $_.FullName -Algorithm SHA256).Hash
    }
})
$manifest = [ordered]@{
    name = 'Coastline Emulator'
    version = $version
    created_utc = [DateTime]::UtcNow.ToString('o')
    source_commit = $sourceCommit
    source_baseline = '7c7980793759ed74e1ab60c89f5ffe0fa5f01db4'
    engine_sha256 = (Get-FileHash -LiteralPath (Join-Path $stage 'engine/victory.exe') -Algorithm SHA256).Hash
    build_run_url = if ($env:GITHUB_RUN_ID) { 'https://github.com/' + $env:GITHUB_REPOSITORY + '/actions/runs/' + $env:GITHUB_RUN_ID } else { $null }
    gameplay_tested = $false
    published = $false
    files = $files
}
$manifest | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath (Join-Path $stage 'package-manifest.json') -Encoding utf8
New-Item -ItemType Directory -Path $Output -Force | Out-Null
$zip = Join-Path $Output ($packageName + '.zip')
if (Test-Path -LiteralPath $zip) { throw ('Package already exists: ' + $zip) }
Compress-Archive -Path (Join-Path $stage '*') -DestinationPath $zip -CompressionLevel Optimal
Write-Host ('Packaged: ' + $zip)
