# Experimental 1080p profile. It does NOT establish support for a 16 GB RAM PC.
# Measured on a 32 GB host with 16 GB VRAM; see docs/ram-next.txt and
# docs/frame-drop-fixes.txt for the subsequent hitch/cleanup comparison.
param(
    [Parameter(Mandatory)][string]$Exe,
    [string]$RuntimeRoot = (Join-Path $env:LOCALAPPDATA 'victory-nvidia-v6-experiment'),
    [string]$StreamlineDir
)
$ErrorActionPreference = 'Stop'
$settings = @{
    VICTORY_SOFT_VIEWS = '1'
    VICTORY_WINDOWS_BAR_MB = '4096'
    VICTORY_WC_BAR = '0'
    VICTORY_LIST_IDLE_MS = '5000'
    VICTORY_HEAP_RECLAIM = '1'
    VICTORY_PIPELINE_WORKERS = '2'
    VICTORY_LAZY_BACK = '1'
    VICTORY_BACK_IDLE_MS = '5000'
    VICTORY_STAGING_SPARES = '1'
    VICTORY_BUFFER_CREATION_READERS = '1'
    VICTORY_PARALLEL_BUFFER_CREATION = '0'
    VICTORY_ASYNC_LIST_RELEASE = '1'
    VICTORY_MEMORY_CENSUS = '0'
    VICTORY_PANEL = '0'
}
& (Join-Path $PSScriptRoot 'play-v6.ps1') -Exe $Exe -RuntimeRoot $RuntimeRoot `
    -StreamlineDir $StreamlineDir -SeriesS -LowMemory -More $settings
exit $LASTEXITCODE
