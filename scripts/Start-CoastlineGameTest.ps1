param(
    [Parameter(Mandatory)]
    [ValidateSet('Reference','RequestedWorker','DemandPermit','DemandAndWorker','TrainWarm','RegularWarm','CostWarm','PersistentWarm','Visual','EarlyDepthOff','EagerTexture','DiscardPrevious','Memory','UploadTrimOff','ExactIdleTrim','PreludePoolOff')]
    [string]$Case,
    [string]$FromProfile = (Join-Path $env:LOCALAPPDATA 'Coastline'),
    [string]$RunParent = (Join-Path $env:LOCALAPPDATA 'Coastline-TestRuns'),
    [string]$Adapter,
    [switch]$StageOnly
)
$ErrorActionPreference = 'Stop'
$source = (Resolve-Path -LiteralPath $FromProfile).Path
$launcher = Join-Path (Split-Path -Parent $PSScriptRoot) 'Coastline.exe'
if (!$StageOnly -and !(Test-Path -LiteralPath $launcher -PathType Leaf)) {
    throw 'Run this script from the tools folder of the extracted preview.'
}
if (Get-Process Coastline,CoastlineEngine -ErrorAction SilentlyContinue) {
    throw 'Close Coastline before taking a test snapshot.'
}
if (!(Test-Path -LiteralPath (Join-Path $source 'settings.xml') -PathType Leaf)) {
    throw 'The source profile needs saved game settings. First choose your local game in Coastline.'
}
if ($Adapter -match '[\r\n]' -or $Adapter.Length -gt 100) { throw 'Enter a single adapter name.' }

$parentPath = [IO.Path]::GetFullPath($RunParent)
if ($parentPath.TrimEnd('\').Equals($source.TrimEnd('\'), [StringComparison]::OrdinalIgnoreCase) -or
    $parentPath.StartsWith($source.TrimEnd('\') + '\', [StringComparison]::OrdinalIgnoreCase)) {
    throw 'Choose a test folder outside the source profile.'
}
$profile = Join-Path $parentPath ((Get-Date -Format 'yyyyMMdd-HHmmss-fff') + '-' + $Case)
New-Item -ItemType Directory -Path $parentPath -Force | Out-Null
New-Item -ItemType Directory -Path $profile | Out-Null
foreach ($name in 'settings.xml','bindings.ini','menu-settings-v1.txt') {
    $file = Join-Path $source $name
    if (Test-Path -LiteralPath $file -PathType Leaf) { Copy-Item -LiteralPath $file -Destination $profile }
}
foreach ($name in 'data','cache','profiles') {
    $folder = Join-Path $source $name
    if (!(Test-Path -LiteralPath $folder -PathType Container)) { continue }
    if ((Get-Item -LiteralPath $folder).Attributes -band [IO.FileAttributes]::ReparsePoint) {
        throw 'The test snapshot requires ordinary profile folders.'
    }
    & robocopy $folder (Join-Path $profile $name) /E /XJ /R:1 /W:1 /NFL /NDL /NJH /NJS /NP | Out-Null
    if ($LASTEXITCODE -ge 8) { throw "Could not copy the profile's $name folder." }
}

$options = [ordered]@{ReserveRequestedWorker=0; PrioritizeDemandPermits=0; PipelineWorkers=2; TracePipelineStages=1}
switch ($Case) {
    'RequestedWorker' { $options.ReserveRequestedWorker = 1 }
    'DemandPermit' { $options.PrioritizeDemandPermits = 1 }
    'DemandAndWorker' { $options.ReserveRequestedWorker = 1; $options.PrioritizeDemandPermits = 1 }
    'TrainWarm' { $options.WarmByCompileCost = 1 }
    'RegularWarm' { $options.WarmByCompileCost = 0; $options.WarmLimit = 16 }
    'CostWarm' { $options.WarmByCompileCost = 1; $options.WarmLimit = 16 }
    'PersistentWarm' { $options.PersistentWarmWorkers = 1; $options.WarmLimit = 16 }
    'Visual' { $options.Screenshots = 1 }
    'EarlyDepthOff' { $options.Screenshots = 1; $options.EarlyDepth = 0 }
    'EagerTexture' { $options.Screenshots = 1; $options.DeferTexturePublication = 0 }
    'DiscardPrevious' { $options.Screenshots = 1; $options.KeepPreviousTexture = 0 }
    'Memory' { $options.MemoryCheckpoints = 1 }
    'UploadTrimOff' { $options.MemoryCheckpoints = 1; $options.TrimUploadPool = 0 }
    'ExactIdleTrim' { $options.MemoryCheckpoints = 1; $options.TrimIdleExactViews = 1 }
    'PreludePoolOff' { $options.MemoryCheckpoints = 1; $options.ReusePreludePool = 0 }
}
if ($Adapter) { $options.Adapter = $Adapter }
$lines = foreach ($option in $options.GetEnumerator()) { "$($option.Key)=$($option.Value)" }
[IO.File]::WriteAllLines((Join-Path $profile 'game-tests.ini'), [string[]]$lines)
Write-Output $profile
if (!$StageOnly) {
    & $launcher --profile-dir $profile
}
