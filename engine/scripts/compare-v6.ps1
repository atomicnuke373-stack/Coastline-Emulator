# Compare explicit scene windows from V6-compatible per-present CSV logs.
param(
    [Parameter(Mandatory)][string]$BeforeCsv,
    [Parameter(Mandatory)][string]$AfterCsv,
    [ValidateRange(0,86400)][double]$BeforeStartSeconds = 0,
    [ValidateRange(0,86400)][double]$AfterStartSeconds = 0,
    [ValidateRange(1,3600)][double]$DurationSeconds = 60,
    [string]$OutputJson
)
$ErrorActionPreference = 'Stop'
function Read-Window([string]$Path,[double]$Start) {
    $culture = [Globalization.CultureInfo]::InvariantCulture
    $times = [Collections.Generic.List[double]]::new()
    $first = $null; $last = $null; $previous = $null
    $begin = $Start * 1000; $end = $begin + $DurationSeconds * 1000
    foreach ($row in Import-Csv -LiteralPath $Path) {
        $at = [double]::Parse($row.elapsed_ms,$culture)
        $ms = [double]::Parse($row.frame_ms,$culture)
        if (![double]::IsFinite($at) -or ![double]::IsFinite($ms) -or $ms -le 0 -or $at -lt 0) {
            throw "Invalid frame timing in $Path"
        }
        if ($null -ne $previous -and [math]::Abs(($at - $previous) - $ms) -gt 0.01) {
            throw "Missing or inconsistent frame rows in $Path"
        }
        $previous = $at
        # Exclude boundary-straddling frames; report the actual included duration.
        if ($at - $ms -lt $begin -or $at -gt $end) { continue }
        if ($null -eq $first) { $first = $at - $ms }
        $last = $at
        $times.Add($ms)
    }
    if ($times.Count -lt 2) { throw "Fewer than two complete frames in the requested window: $Path" }
    $sorted = @($times | Sort-Object)
    $sum = ($times | Measure-Object -Sum).Sum
    $slowCount = [int][math]::Ceiling($times.Count * 0.01)
    $slowSum = ($sorted[($sorted.Count-$slowCount)..($sorted.Count-1)] | Measure-Object -Sum).Sum
    [pscustomobject]@{
        File=[IO.Path]::GetFullPath($Path); Frames=$times.Count
        RequestedStartSeconds=$Start; RequestedDurationSeconds=$DurationSeconds
        ActualStartSeconds=$first/1000; ActualEndSeconds=$last/1000
        CoverageSeconds=$sum/1000; RenderedFPS=1000*$times.Count/$sum
        OnePercentLowFPS=1000*$slowCount/$slowSum
        LowestFrameFPS=1000/$sorted[-1]
        MeanFrameMs=$sum/$times.Count
        P95FrameMs=$sorted[[math]::Ceiling($times.Count*0.95)-1]
        P99FrameMs=$sorted[[math]::Ceiling($times.Count*0.99)-1]
        WorstFrameMs=$sorted[-1]
        Over100Ms=@($times | Where-Object { $_ -gt 100 }).Count
        Over1000Ms=@($times | Where-Object { $_ -gt 1000 }).Count
    }
}
$result = [pscustomobject]@{
    Note='Rendered presents only. 1% low is 1000 / mean of slowest ceil(1%) frame times; lowest frame FPS is 1000 / longest frame time, not a sustained rate. Use the same scene, settings and cache state.'
    Before=(Read-Window $BeforeCsv $BeforeStartSeconds)
    After=(Read-Window $AfterCsv $AfterStartSeconds)
}
$json = $result | ConvertTo-Json -Depth 5
if ($OutputJson) { [IO.File]::WriteAllText([IO.Path]::GetFullPath($OutputJson),$json) }
$json
