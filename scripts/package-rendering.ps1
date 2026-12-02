#requires -Version 7.2
param(
    [string]$Validation = (Join-Path $PSScriptRoot '../build/rendering-validation'),
    [string]$Output = (Join-Path $PSScriptRoot '../dist')
)
$ErrorActionPreference = 'Stop'
$root = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
$Validation = [IO.Path]::GetFullPath($Validation)
$Output = [IO.Path]::GetFullPath($Output)
$evidence = Join-Path $Validation 'evidence'
$report = Get-Content -LiteralPath (Join-Path $evidence 'validation.json') -Raw | ConvertFrom-Json
if ($report.schema -ne 2) { throw 'Validation schema 2 with explicit depth conformance is required.' }
if (!$report.success -or $report.depth_bounds_diagnostic -ne 'passed' -or $report.required_warp_fixture -ne 'passed' -or $report.required_shader_fixture -ne 'passed' -or $report.required_loop_fixture -ne 'passed' -or $report.required_preload_regressions -ne 'passed') {
    throw 'Successful required validation, including preload regressions, the native depth diagnostic and all three rendering fixtures, is required.'
}
foreach ($gate in @('required_translation_cache_regressions','required_cache_lock_regressions','required_launcher_settings_regressions','required_shader_strength_regressions','required_texture_transaction_regressions','required_render_health_regressions','required_menu_visual_regressions','required_plain_engine_check','required_menu_lifetime_regressions','required_runtime_batch_regressions')) {
    if ($report.$gate -ne 'passed') { throw "Successful required validation is missing: $gate" }
}
if ($report.depth_conformance -notin @('conformant','known-warp-limitation')) { throw 'Depth conformance must be explicit; diagnostic success alone is insufficient.' }
$strictDepthTest = 'pipeline::host::tests::depth_bounds_pipeline_loads_and_filters_draws'
$excluded = @($report.excluded_tests)
if ($excluded.Count -ne 1 -or $excluded[0].package -ne 'victory-gpu' -or $excluded[0].name -ne $strictDepthTest -or $excluded[0].stage -ne 'rust-gpu-regressions' -or [string]::IsNullOrWhiteSpace($excluded[0].reason)) {
    throw 'Exactly the recorded strict depth conformance test may be excluded from the broad GPU suite.'
}
$limitations = @($report.known_limitations)
if ($report.depth_conformance -eq 'known-warp-limitation') {
    if ($limitations.Count -ne 1 -or $limitations[0].id -ne 'warp-depth-bounds' -or $limitations[0].conformance_test -ne $strictDepthTest -or [string]::IsNullOrWhiteSpace($limitations[0].description)) {
        throw 'The observed WARP limitation must be explicitly recorded.'
    }
    $depthNote = @"
KNOWN DEPTH CONFORMANCE LIMITATION (NOT FIXED)
This WARP device ignores native depth bounds when ordinary depth is disabled.
The required diagnostic verified the exact native behaviour, device identity,
resource/debug validity and production/native equivalence. This is not a passed
depth conformance test. The strict test remains in source and is explicitly
excluded once from the broad suite. The ALWAYS/no-write workaround was withdrawn
because it suppressed required late pixel-shader UAV writes.
"@
} else {
    if ($limitations.Count -ne 0) { throw 'Conformant depth results must not contain unsupported limitation claims.' }
    $depthNote = 'Depth conformance: all specification assertions in the required WARP diagnostic passed.'
}
$requiredStages = @('toolchain','depth-bounds-diagnostic','rust-formats-regressions','rust-gpu-regressions','rust-pipeline-regressions','rust-shader-regressions','rust-preload-regressions','required-sparse-texture-warp','required-partial-store-warp','required-loop-warp','required-menu-lifetime-warp','required-runtime-batch','required-experiments','plain-engine-check','launcher-regressions','build')
$actualStages = @($report.stages | ForEach-Object { $_.name })
if ($actualStages.Count -ne $requiredStages.Count -or ($actualStages -join ',') -ne ($requiredStages -join ',')) {
    throw 'The evidence must contain every required validation stage exactly once in the recorded order.'
}
if (@($report.stages | Where-Object { !$_.success -or $_.exit_code -ne 0 }).Count -ne 0) { throw 'The evidence contains unsuccessful stages.' }
$revision = (& git -C $root rev-parse HEAD).Trim()
if ($LASTEXITCODE -ne 0 -or $revision -ne $report.source_commit) { throw 'Validation does not describe the current source revision.' }
$status = @(& git -C $root status --porcelain --untracked-files=normal)
if ($LASTEXITCODE -ne 0 -or $status.Count -ne 0) { throw 'Package only committed, unchanged source.' }

$name = 'Coastline-rendering-' + $revision.Substring(0,12) + '-Windows-x64'
$stage = Join-Path $Output $name
$archive = Join-Path $Output ($name + '.zip')
if ((Test-Path -LiteralPath $stage) -or (Test-Path -LiteralPath $archive)) { throw 'Package destination already exists; choose a new output directory.' }
$application = Join-Path $Validation 'app'

# Verify and copy only named build outputs: no game, runtime cache, save, SDK,
# arbitrary build directory contents, or unrelated workspace files enter the ZIP.
$allowed = @('Coastline.exe','Coastline.exe.config','engine/CoastlineEngine.exe')
foreach ($relative in $allowed) {
    $file = Join-Path $application $relative
    $record = @($report.binaries | Where-Object path -EQ $relative)
    if ($record.Count -ne 1 -or (Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash -ne $record[0].sha256) {
        throw "Build output differs from validation: $relative"
    }
}
New-Item -ItemType Directory -Path (Join-Path $stage 'engine'),(Join-Path $stage 'source'),(Join-Path $stage 'validation') -Force | Out-Null
foreach ($relative in $allowed) {
    Copy-Item -LiteralPath (Join-Path $application $relative) -Destination (Join-Path $stage $relative)
}
foreach ($relative in @('README.txt','CHANGELOG.txt','CREDITS.txt','LICENSE')) {
    Copy-Item -LiteralPath (Join-Path $root $relative) -Destination $stage
}
Copy-Item -LiteralPath (Join-Path $evidence 'validation.json') -Destination (Join-Path $stage 'validation')
Copy-Item -LiteralPath (Join-Path $evidence 'menu-preview') -Destination (Join-Path $stage 'validation/menu-preview') -Recurse
New-Item -ItemType Directory -Path (Join-Path $stage 'tools') -Force | Out-Null
Copy-Item -LiteralPath (Join-Path $root 'engine/scripts/render-health-summary.py') -Destination (Join-Path $stage 'tools')
foreach ($step in $report.stages) {
    if ($step.log -notmatch '^[0-9]+-[a-z0-9-]+\.log$') { throw 'Unexpected validation log path.' }
    Copy-Item -LiteralPath (Join-Path $evidence $step.log) -Destination (Join-Path $stage 'validation')
}
& git -C $root archive --format=zip ('--output=' + (Join-Path $stage 'source/coastline-source.zip')) $revision
if ($LASTEXITCODE -ne 0) { throw 'Corresponding source export failed.' }
@"
COASTLINE RENDERING EXPERIMENTAL BUILD

Source commit: $revision
Rust toolchain: $($report.rust_toolchain)
Engine profile/features: release / diagnostics

$depthNote

This package contains the exact binaries recorded in validation/validation.json
and their corresponding source. It is an experimental branch build, not the
previous measured release described by historical notes in the source archive.

The required sparse-texture, partial-image-store and constant-trip-loop
execution/readback fixtures passed on D3D12 WARP. Depth status is stated above.
Full-preparation worker, shared-cache, cross-process recovery and launcher
settings/restart regression checks also passed.
This revision adds transactional texture conversion with bounded reusable CPU
scratch, exact integer shader simplifications, classified rendering diagnostics,
and the redesigned F1 panel. The texture fixture includes 78 GPU readbacks and
forced conversion failures. Menu pixel/layout fixtures and the plain engine
compile check passed; production-painter previews are in validation/menu-preview.
Failed first conversions after staging recreation can still show a temporary
zero fallback; descriptor-level retries now survive the staging allocation.
The additional batch validates descriptor replacement, deferred-upload retries,
same-frame mapping refresh, 32 pending menu repaint/resize images, compact and
sparse mip identity, mesh dispatch, fog finite-value handling, callback lifetime,
overlapping memory aliases and offline input-user lookup. Missing devices fail
the explicitly required GPU fixtures. The full logs record every executed test.
CPU conversion work adds a private-buffer clear and copy for changed textures;
real gameplay speed and peak memory still require measurements on your PC.
Other device-dependent tests may have skipped; see the individual logs.
Hardware GPU behaviour, gameplay performance and visual parity have not been
validated by this build workflow. No game, saves, caches or optional NVIDIA
components are included.

Extract the entire archive and open Coastline.exe. Existing runtime requirements
and setup instructions are in README.txt. Build evidence is under validation/.
"@ | Set-Content -LiteralPath (Join-Path $stage 'BUILD-INFO.txt') -Encoding utf8
$files = @(Get-ChildItem -LiteralPath $stage -Recurse -File | Sort-Object FullName | ForEach-Object {
    [ordered]@{path=$_.FullName.Substring($stage.Length+1).Replace('\','/');bytes=$_.Length;sha256=(Get-FileHash -LiteralPath $_.FullName -Algorithm SHA256).Hash}
})
[ordered]@{
    schema=2
    name='Coastline Emulator'
    channel='rendering-experimental'
    source_commit=$revision
    source_tree=$report.source_tree
    rust_toolchain=$report.rust_toolchain
    created_utc=[DateTime]::UtcNow.ToString('o')
    build_run_url=$(if ($env:GITHUB_RUN_ID) { 'https://github.com/' + $env:GITHUB_REPOSITORY + '/actions/runs/' + $env:GITHUB_RUN_ID } else { $null })
    required_warp_fixture=$report.required_warp_fixture
    required_shader_fixture=$report.required_shader_fixture
    required_loop_fixture=$report.required_loop_fixture
    required_preload_regressions=$report.required_preload_regressions
    required_translation_cache_regressions=$report.required_translation_cache_regressions
    required_cache_lock_regressions=$report.required_cache_lock_regressions
    required_launcher_settings_regressions=$report.required_launcher_settings_regressions
    required_shader_strength_regressions=$report.required_shader_strength_regressions
    required_texture_transaction_regressions=$report.required_texture_transaction_regressions
    required_render_health_regressions=$report.required_render_health_regressions
    required_menu_visual_regressions=$report.required_menu_visual_regressions
    required_plain_engine_check=$report.required_plain_engine_check
    required_menu_lifetime_regressions=$report.required_menu_lifetime_regressions
    required_runtime_batch_regressions=$report.required_runtime_batch_regressions
    depth_bounds_diagnostic=$report.depth_bounds_diagnostic
    depth_conformance=$report.depth_conformance
    known_limitations=$report.known_limitations
    excluded_tests=$report.excluded_tests
    hardware_gpu_validated=$false
    gameplay_validated=$false
    release=$false
    files=$files
} | ConvertTo-Json -Depth 10 | Set-Content -LiteralPath (Join-Path $stage 'package-manifest.json') -Encoding utf8
[IO.Compression.ZipFile]::CreateFromDirectory($stage,$archive,[IO.Compression.CompressionLevel]::Optimal,$true)
$hash = (Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash.ToLowerInvariant()
($hash + '  ' + [IO.Path]::GetFileName($archive)) | Set-Content -LiteralPath ($archive + '.sha256') -Encoding ascii
Write-Host ('Packaged experimental build: ' + $archive)
