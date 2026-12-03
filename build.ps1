param([string]$Output = (Join-Path $PSScriptRoot 'build'))
$ErrorActionPreference = 'Stop'
$framework = Join-Path $env:WINDIR 'Microsoft.NET\Framework64\v4.0.30319'
$compiler = Join-Path $framework 'csc.exe'
if (!(Test-Path -LiteralPath $compiler)) { throw '.NET Framework 4.8 is required to build Coastline.' }
$Output = [IO.Path]::GetFullPath($Output)
New-Item -ItemType Directory -Path $Output -Force | Out-Null
$references = @('System.dll', 'System.Core.dll', 'System.Net.Http.dll', 'System.Xml.dll', 'System.Xml.Linq.dll', 'System.Xaml.dll', 'WPF\WindowsBase.dll', 'WPF\PresentationCore.dll', 'WPF\PresentationFramework.dll')
$arguments = @('/nologo','/target:winexe','/platform:x64','/optimize+','/warn:4',('/out:' + (Join-Path $Output 'Coastline.exe')),('/win32manifest:' + (Join-Path $PSScriptRoot 'app.manifest')))
foreach ($reference in $references) { $arguments += '/reference:' + (Join-Path $framework $reference) }
$arguments += '/resource:' + (Join-Path $PSScriptRoot 'Launcher.xaml') + ',Coastline.window'
$arguments += '/resource:' + (Join-Path $PSScriptRoot 'art\sunset.jpg') + ',Coastline.sunset'
$arguments += '/resource:' + (Join-Path $PSScriptRoot 'preset.env') + ',Coastline.preset'
$arguments += '/resource:' + (Join-Path $PSScriptRoot 'bindings.ini') + ',Coastline.bindings'
$arguments += Join-Path $PSScriptRoot 'Launcher.cs'
$arguments += Join-Path $PSScriptRoot 'Dependencies.cs'
$arguments += Join-Path $PSScriptRoot 'ShaderPreparation.cs'
$arguments += Join-Path $PSScriptRoot 'GameTests.cs'
& $compiler @arguments
if ($LASTEXITCODE -ne 0) { throw 'Launcher compilation failed.' }
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'Coastline.exe.config') -Destination $Output -Force
Write-Host ('Built ' + (Join-Path $Output 'Coastline.exe'))
