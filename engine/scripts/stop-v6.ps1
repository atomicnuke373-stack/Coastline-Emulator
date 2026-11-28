# Stop only the engine owned by this profile's recorded test worker.
param([string]$RuntimeRoot = (Join-Path $env:LOCALAPPDATA 'victory-nvidia-v6'))
$ErrorActionPreference = 'Stop'
$path = Join-Path $RuntimeRoot 'active-run.json'
if (!(Test-Path -LiteralPath $path)) { return }
$run = Get-Content -LiteralPath $path -Raw | ConvertFrom-Json
$repo = Split-Path $PSScriptRoot -Parent
$expected = [IO.Path]::GetFullPath((Join-Path $repo 'target\release\victory.exe'))
if ($run.ExpectedEngine -ne $expected) { throw 'The recorded test belongs to a different engine.' }
$children = @(Get-CimInstance Win32_Process -Filter ('ParentProcessId=' + [int]$run.WorkerPID) |
    Where-Object { $_.Name -eq 'victory.exe' -and $_.ExecutablePath -eq $expected -and
        $_.CommandLine -match '\srun\s' -and $_.CreationDate -ge [datetime]$run.Started })
foreach ($child in $children) { Stop-Process -Id $child.ProcessId -Force -ErrorAction SilentlyContinue }
Write-Host "Stopped $($children.Count) matching test process(es)."
