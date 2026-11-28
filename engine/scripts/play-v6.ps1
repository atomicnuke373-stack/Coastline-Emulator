# NVIDIA preset with independent saves, settings, cache and V6 timing exports.
param(
    [Parameter(Mandatory)][string]$Exe,
    [string]$RuntimeRoot = (Join-Path $env:LOCALAPPDATA 'victory-nvidia-v6'),
    [ValidateSet('off','dlaa','quality','balanced','performance')][string]$Dlss = 'quality',
    [switch]$SeriesS,
    [switch]$LowMemory,
    [switch]$FrameGen,
    # Keep FG resources ready while off only when live F1 switching is wanted.
    [switch]$FrameGenReady,
    [ValidateRange(2,6)][int]$FrameGenX = 2,
    [string]$StreamlineDir,
    [string]$RunDir,
    [switch]$Benchmark,
    [hashtable]$More = @{}
)
$ErrorActionPreference = 'Stop'
$repo = Split-Path $PSScriptRoot -Parent
$Exe = (Resolve-Path -LiteralPath $Exe).Path
$profile = if ($SeriesS) { 'series-s-' + $Dlss } else { 'series-x-' + $Dlss }
$profileRoot = Join-Path $RuntimeRoot $profile
if (!$RunDir) { $RunDir = Join-Path $profileRoot ('runs\' + (Get-Date -Format 'yyyyMMdd-HHmmss')) }
$env:VICTORY_GAME_DIR = [IO.Path]::GetDirectoryName($Exe)
$env:VICTORY_CACHE_DIR = Join-Path $profileRoot 'cache'
$env:VICTORY_DATA_DIR = Join-Path $profileRoot 'data'
$env:VICTORY_MENU_FILE = Join-Path $profileRoot 'settings.txt'
if ($StreamlineDir) { $env:VICTORY_STREAMLINE_DIR = (Resolve-Path -LiteralPath $StreamlineDir).Path }
foreach ($dir in @($RunDir, $env:VICTORY_CACHE_DIR, $env:VICTORY_DATA_DIR)) {
    [IO.Directory]::CreateDirectory($dir) | Out-Null
}
$settings = @{
    VICTORY_LOG = 'info'
    VICTORY_LOG_FILE = (Join-Path $RunDir 'engine.log')
    VICTORY_FRAME_LOG = (Join-Path $RunDir 'frames.csv')
    VICTORY_FRAMETIME_DUMP = (Join-Path $RunDir 'frametime.csv')
    VICTORY_MENU_FILE = $env:VICTORY_MENU_FILE
}
foreach ($key in $More.Keys) { $settings[$key] = [string]$More[$key] }
if ($Benchmark) {
    [IO.File]::WriteAllText((Join-Path $RunDir 'keys.txt'), '')
    if (!$settings.ContainsKey('VICTORY_KEYS')) { $settings.VICTORY_KEYS = '15:Enter' }
    $settings.VICTORY_KEYS_FILE = Join-Path $RunDir 'keys.txt'
    $settings.VICTORY_MOUSE_CAPTURE = '0'
    if (!$settings.ContainsKey('VICTORY_PANEL')) { $settings.VICTORY_PANEL = '1' }
    $settings.VICTORY_TIMER_LOG = '1'
    # A test always starts from its declared preset, independently of saved F1 choices.
    $settings.VICTORY_MENU_FILE = Join-Path $RunDir 'settings.txt'
}
Write-Host "Saves: $env:VICTORY_DATA_DIR"
Write-Host "Run: $RunDir"
& (Join-Path $PSScriptRoot 'play-foxhound.ps1') -Exe $Exe -Build release -Res 1440 -Dlss $Dlss `
    -SeriesS:$SeriesS -LowMemory:$LowMemory -FrameGen:$FrameGen -FrameGenX $FrameGenX -FrameGenReady:$FrameGenReady -NoFrameGenReady:($Benchmark -or !$FrameGenReady) -More $settings
exit $LASTEXITCODE
