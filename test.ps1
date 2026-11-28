param([Parameter(Mandatory)][string]$EvidenceRoot)
$ErrorActionPreference = 'Stop'
& (Join-Path $PSScriptRoot 'build.ps1')
$compiler = Join-Path $env:WINDIR 'Microsoft.NET\Framework64\v4.0.30319\csc.exe'
$build = Join-Path $PSScriptRoot 'build'
& $compiler /nologo /target:exe /platform:x64 /optimize+ ('/out:' + (Join-Path $build 'EngineProbe.exe')) (Join-Path $PSScriptRoot 'tests\EngineProbe.cs')
if ($LASTEXITCODE -ne 0) { throw 'Probe build failed.' }
& $compiler /nologo /target:exe /platform:x64 /optimize+ ('/out:' + (Join-Path $build 'LauncherTests.exe')) ('/reference:' + (Join-Path $build 'Coastline.exe')) /reference:System.Core.dll (Join-Path $PSScriptRoot 'tests\LauncherTests.cs')
if ($LASTEXITCODE -ne 0) { throw 'Test build failed.' }
& (Join-Path $build 'LauncherTests.exe') ([IO.Path]::GetFullPath($EvidenceRoot))
if ($LASTEXITCODE -ne 0) { throw 'Launcher tests failed.' }
& $compiler /nologo /target:exe /platform:x64 /optimize+ ('/out:' + (Join-Path $build 'DependencyTests.exe')) ('/reference:' + (Join-Path $build 'Coastline.exe')) /reference:System.Core.dll /reference:System.Net.Http.dll (Join-Path $PSScriptRoot 'tests\DependencyTests.cs')
if ($LASTEXITCODE -ne 0) { throw 'Dependency test build failed.' }
& (Join-Path $build 'DependencyTests.exe') (Join-Path ([IO.Path]::GetFullPath($EvidenceRoot)) 'dependencies')
if ($LASTEXITCODE -ne 0) { throw 'Dependency tests failed.' }
