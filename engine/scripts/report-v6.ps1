# RAM and rendered-FPS report for a completed bounded test; no game assets.
param(
    [Parameter(Mandatory)][string]$RunDir,
    [ValidateRange(0,86400)][double]$StartSeconds = 150,
    [ValidateRange(1,3600)][double]$DurationSeconds = 60,
    [ValidateRange(0,86400)][double]$MemoryStartSeconds = 165
)
$ErrorActionPreference = 'Stop'
$RunDir = (Resolve-Path -LiteralPath $RunDir).Path
$frames = Join-Path $RunDir 'frames.csv'
$metadata = Get-Content -LiteralPath (Join-Path $RunDir 'run.json') -Raw | ConvertFrom-Json
$stop = Get-Content -LiteralPath (Join-Path $RunDir 'stop.json') -Raw | ConvertFrom-Json
$validationPath = Join-Path $RunDir 'validation.json'
$validation = if (Test-Path -LiteralPath $validationPath) {
    Get-Content -LiteralPath $validationPath -Raw | ConvertFrom-Json
} else { $null }
$comparison = & (Join-Path $PSScriptRoot 'compare-v6.ps1') -BeforeCsv $frames -AfterCsv $frames `
    -BeforeStartSeconds $StartSeconds -AfterStartSeconds $StartSeconds -DurationSeconds $DurationSeconds | ConvertFrom-Json
$fps = $comparison.After
if ($fps.CoverageSeconds -lt $DurationSeconds * 0.98) {
    throw 'The requested scene interval is incomplete; no comparable RAM/FPS report was saved.'
}
$earlyComparison = & (Join-Path $PSScriptRoot 'compare-v6.ps1') -BeforeCsv $frames -AfterCsv $frames `
    -BeforeStartSeconds 0 -AfterStartSeconds 0 -DurationSeconds 90 | ConvertFrom-Json
$early = $earlyComparison.After
$samples = @(Import-Csv -LiteralPath (Join-Path $RunDir 'process.csv'))
$steady = @($samples | Where-Object {
    [double]$_.ElapsedSeconds -ge $MemoryStartSeconds -and [double]$_.ElapsedSeconds -le ($StartSeconds+$DurationSeconds)
})
if (!$steady.Count) { throw 'No RAM samples in the requested interval.' }
$orderedFrames = @(Import-Csv -LiteralPath $frames | Sort-Object { [double]$_.frame_ms } -Descending)
$worst = $orderedFrames[0]
$sceneWorst = @($orderedFrames | Where-Object {
    [double]$_.elapsed_ms - [double]$_.frame_ms -ge $StartSeconds*1000 -and
    [double]$_.elapsed_ms -le ($StartSeconds+$DurationSeconds)*1000
} | Select-Object -First 3)
$report = [pscustomobject]@{
    Run=$metadata
    Stop=$stop
    Validation=$validation
    Note=$comparison.Note + ' Scene matching still requires visual inspection. EarlyRunFPS covers the first 90 seconds after first present, including menus/loading; it is not gameplay FPS. WholeRun includes loading. Process RAM excludes other programs and is not proof of 16 GB compatibility.'
    SceneFPS=$fps
    EarlyRunFPS=$early
    EarlyRunComplete=($early.CoverageSeconds -ge 90 * 0.98)
    WorstSceneFrames=$sceneWorst
    RAM=[pscustomobject]@{
        Unit='GiB (1024 MiB)'
        MemoryStartSeconds=$MemoryStartSeconds
        MemoryEndSeconds=$StartSeconds+$DurationSeconds
        SteadyWorkingSetGiB=($steady | Measure-Object WorkingSetMB -Average).Average/1024
        PeakWorkingSetGiB=($samples | Measure-Object WorkingSetMB -Maximum).Maximum/1024
        SteadyPrivateCommitGiB=($steady | Measure-Object PrivateMB -Average).Average/1024
        PeakPrivateCommitGiB=($samples | Measure-Object PrivateMB -Maximum).Maximum/1024
        HostTotalPhysicalGiB=if($metadata.HostTotalPhysicalMB){$metadata.HostTotalPhysicalMB/1024}else{$null}
        LowestHostAvailablePhysicalGiB=if($samples[0].PSObject.Properties.Name -contains 'HostAvailablePhysicalMB') {
            ($samples | Where-Object HostAvailablePhysicalMB | Measure-Object HostAvailablePhysicalMB -Minimum).Minimum/1024
        }else{$null}
    }
    WholeRun=[pscustomobject]@{
        LowestFrameFPS=1000/[double]$worst.frame_ms
        WorstFrameMs=[double]$worst.frame_ms
        AtSeconds=[double]$worst.elapsed_ms/1000
        FrameDetails=$worst
    }
}
$report | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath (Join-Path $RunDir 'ram-fps-report.json')
$text = @(
    "Run: $(Split-Path $RunDir -Leaf)"
    if ($validation) { "Validation: $($validation.Status). $($validation.Note)" }
    ('Resident RAM: {0:N2} GiB steady, {1:N2} GiB peak including loading.' -f $report.RAM.SteadyWorkingSetGiB,$report.RAM.PeakWorkingSetGiB)
    ('Private commit: {0:N2} GiB steady, {1:N2} GiB peak.' -f $report.RAM.SteadyPrivateCommitGiB,$report.RAM.PeakPrivateCommitGiB)
    ('Scene FPS: {0:N2} average; {1:N2} 1% low; {2:N2} lowest single-frame equivalent ({3:N2} ms).' -f $fps.RenderedFPS,$fps.OnePercentLowFPS,$fps.LowestFrameFPS,$fps.WorstFrameMs)
    ('First 90 seconds including menus/loading: {0:N2} average; {1:N2} 1% low; {2:N3} lowest single-frame FPS; {3} frames over 100 ms, {4} over 1 second.' -f $early.RenderedFPS,$early.OnePercentLowFPS,$early.LowestFrameFPS,$early.Over100Ms,$early.Over1000Ms)
    ('Early interval coverage: {0:N2} seconds; complete: {1}.' -f $early.CoverageSeconds,$report.EarlyRunComplete)
    ('Whole-run minimum including loading: {0:N3} FPS equivalent ({1:N1} ms at {2:N1} seconds).' -f $report.WholeRun.LowestFrameFPS,$report.WholeRun.WorstFrameMs,$report.WholeRun.AtSeconds)
    "FPS window: $StartSeconds to $($StartSeconds+$DurationSeconds) seconds from first present. RAM window: $MemoryStartSeconds to $($StartSeconds+$DurationSeconds) seconds from process launch."
    $report.Note
)
$text | Set-Content -LiteralPath (Join-Path $RunDir 'ram-fps-report.txt')
$text | ForEach-Object { Write-Host $_ }
