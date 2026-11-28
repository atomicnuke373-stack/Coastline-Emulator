# Bounded opening-scene test. Uses only the specified local title and profile.
param(
    [Parameter(Mandatory)][string]$Exe,
    [string]$RuntimeRoot = (Join-Path $env:LOCALAPPDATA 'victory-nvidia-v6'),
    [string]$StreamlineDir,
    [switch]$SeriesS,
    [switch]$LowMemory,
    [ValidateRange(15,3600)][int]$Seconds = 240,
    [ValidatePattern('^[a-z0-9-]+$')][string]$Label = 'test',
    # JSON object of VICTORY_* string overrides, copied into the run evidence.
    [string]$SettingsFile,
    [switch]$Worker,
    [string]$RunDir
)
$ErrorActionPreference = 'Stop'
$overrides = @{}
if ($SettingsFile) {
    $SettingsFile = (Resolve-Path -LiteralPath $SettingsFile).Path
    $overrides = Get-Content -LiteralPath $SettingsFile -Raw | ConvertFrom-Json -AsHashtable
    if ($overrides -isnot [System.Collections.IDictionary]) { throw 'Settings must be a JSON object.' }
    foreach ($key in $overrides.Keys) {
        if ($key -notmatch '^VICTORY_[A-Z0-9_]+$' -or $overrides[$key] -isnot [string]) {
            throw 'Settings require VICTORY_* names and string values.'
        }
    }
}
if ($Worker) {
    & (Join-Path $PSScriptRoot 'play-v6.ps1') -Exe $Exe -RuntimeRoot $RuntimeRoot `
        -StreamlineDir $StreamlineDir -SeriesS:$SeriesS -LowMemory:$LowMemory -RunDir $RunDir -Benchmark -More $overrides
    exit $LASTEXITCODE
}
# Record actual host headroom alongside process memory; a low process sample
# alone does not establish that a 16 GB machine has room for Windows.
if (-not ('VictoryHostMemoryProbe' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class VictoryHostMemoryProbe {
    [StructLayout(LayoutKind.Sequential)]
    public struct Status {
        public uint Length, Load;
        public ulong TotalPhysical, AvailablePhysical, TotalPageFile, AvailablePageFile;
        public ulong TotalVirtual, AvailableVirtual, AvailableExtendedVirtual;
    }
    [DllImport("kernel32.dll", SetLastError=true)]
    private static extern bool GlobalMemoryStatusEx(ref Status status);
    public static Status Read() {
        var status = new Status { Length = (uint)Marshal.SizeOf<Status>() };
        if (!GlobalMemoryStatusEx(ref status))
            throw new System.ComponentModel.Win32Exception(Marshal.GetLastWin32Error());
        return status;
    }
}
'@
}
function Get-HostMemoryStatus {
    try { [VictoryHostMemoryProbe]::Read() } catch { $null }
}
$hostMemoryBefore = Get-HostMemoryStatus
$repo = Split-Path $PSScriptRoot -Parent
$engine = (Resolve-Path -LiteralPath (Join-Path $repo 'target\release\victory.exe')).Path
$RuntimeRoot = [IO.Path]::GetFullPath($RuntimeRoot)
$profile = if ($SeriesS) { 'series-s-quality' } else { 'series-x-quality' }
$RunDir = Join-Path $RuntimeRoot ($profile + '\runs\' + (Get-Date -Format 'yyyyMMdd-HHmmss') + '-' + $Label)
[IO.Directory]::CreateDirectory($RunDir) | Out-Null
$Exe = (Resolve-Path -LiteralPath $Exe).Path
$quote = { param($value) '"' + ([string]$value).Replace('"','\"') + '"' }
$args = @('-NoLogo','-NoProfile','-NonInteractive','-File',(& $quote $PSCommandPath),'-Worker',
    '-Exe',(& $quote $Exe),'-RuntimeRoot',(& $quote $RuntimeRoot),'-RunDir',(& $quote $RunDir))
if ($StreamlineDir) { $args += @('-StreamlineDir',(& $quote $StreamlineDir)) }
if ($SeriesS) { $args += '-SeriesS' }
if ($LowMemory) { $args += '-LowMemory' }
if ($SettingsFile) {
    $snapshot = Join-Path $RunDir 'overrides.json'
    $overrides | ConvertTo-Json | Set-Content -LiteralPath $snapshot
    $args += @('-SettingsFile',(& $quote $snapshot))
}
$process = Start-Process -FilePath (Join-Path $PSHOME 'pwsh.exe') -ArgumentList $args -WindowStyle Hidden `
    -PassThru -RedirectStandardOutput (Join-Path $RunDir 'stdout.log') -RedirectStandardError (Join-Path $RunDir 'stderr.log')
$state = [pscustomobject]@{
    RunDir=$RunDir; WorkerPID=$process.Id; ExpectedEngine=$engine; Started=(Get-Date).ToString('o')
    LimitSeconds=$Seconds; Label=$Label; EngineSHA256=(Get-FileHash -LiteralPath $engine -Algorithm SHA256).Hash
    LauncherSHA256=(Get-FileHash -LiteralPath (Join-Path $PSScriptRoot 'play-foxhound.ps1') -Algorithm SHA256).Hash
    HostTotalPhysicalMB=if ($hostMemoryBefore) { [math]::Round($hostMemoryBefore.TotalPhysical/1MB,1) } else { $null }
    HostFreePhysicalBeforeMB=if ($hostMemoryBefore) { [math]::Round($hostMemoryBefore.AvailablePhysical/1MB,1) } else { $null }
    Preset="$profile, $(if ($SeriesS) { 'stock Series S output' } else { '1440p output' }), frame generation off; see Overrides"
    LowMemory=[bool]$LowMemory
    Overrides=$overrides
}
$state | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $RuntimeRoot 'active-run.json')
$state | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $RunDir 'run.json')
$watch = [Diagnostics.Stopwatch]::StartNew()
$reason = 'Reached test time limit.'
$workerExit = $null
try {
    $engineProcess = $null
    $memory = [Collections.Generic.List[object]]::new()
    while (!$process.HasExited -and $watch.Elapsed.TotalSeconds -lt $Seconds) {
        if (!$engineProcess) {
            $child = Get-CimInstance Win32_Process -Filter ('ParentProcessId=' + $process.Id) |
                Where-Object { $_.Name -eq 'victory.exe' -and $_.ExecutablePath -eq $engine } | Select-Object -First 1
            if ($child) { $engineProcess = Get-Process -Id $child.ProcessId -ErrorAction SilentlyContinue }
        }
        if ($engineProcess -and !$engineProcess.HasExited) {
            $engineProcess.Refresh()
            $hostMemory = Get-HostMemoryStatus
            $memory.Add([pscustomobject]@{
                TimestampUTC=[datetime]::UtcNow.ToString('o')
                ElapsedSeconds=[math]::Round($watch.Elapsed.TotalSeconds,3)
                PrivateMB=[math]::Round($engineProcess.PrivateMemorySize64/1MB,1)
                WorkingSetMB=[math]::Round($engineProcess.WorkingSet64/1MB,1)
                CPUSeconds=[math]::Round($engineProcess.TotalProcessorTime.TotalSeconds,3)
                Threads=$engineProcess.Threads.Count
                HostAvailablePhysicalMB=if ($hostMemory) { [math]::Round($hostMemory.AvailablePhysical/1MB,1) } else { $null }
                HostAvailableCommitMB=if ($hostMemory) { [math]::Round($hostMemory.AvailablePageFile/1MB,1) } else { $null }
            })
        }
        Start-Sleep -Seconds 2
    }
    if ($process.HasExited) { $workerExit = $process.ExitCode; $reason = 'Worker exited with code ' + $workerExit }
} finally {
    & (Join-Path $PSScriptRoot 'stop-v6.ps1') -RuntimeRoot $RuntimeRoot
    [pscustomobject]@{Reason=$reason; WorkerExitCode=$workerExit; ElapsedSeconds=$watch.Elapsed.TotalSeconds; Ended=(Get-Date).ToString('o')} |
        ConvertTo-Json | Set-Content -LiteralPath (Join-Path $RunDir 'stop.json')
    if ($memory) { $memory | Export-Csv -LiteralPath (Join-Path $RunDir 'process.csv') -NoTypeInformation }
}
Write-Host "Test evidence: $RunDir"
if ($Seconds -ge 220 -and (Test-Path -LiteralPath (Join-Path $RunDir 'frames.csv'))) {
    try { & (Join-Path $PSScriptRoot 'report-v6.ps1') -RunDir $RunDir }
    catch { Write-Warning "RAM/FPS report unavailable: $_" }
}
if ($null -ne $workerExit -and $workerExit -ne 0) { exit 1 }
