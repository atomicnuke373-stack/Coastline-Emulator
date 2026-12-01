#requires -Version 7.2
param([Parameter(Mandatory=$true)][string]$EvidenceRoot)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false
$root = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
$engine = Join-Path $root 'engine'
$EvidenceRoot = [IO.Path]::GetFullPath($EvidenceRoot)
$binaries = Join-Path $root 'build/experiment-fixtures'
$previews = Join-Path $EvidenceRoot 'menu-preview'
New-Item -ItemType Directory -Path $binaries,$previews -Force | Out-Null

function Invoke-RustFixture {
    param([string]$Name, [string]$Source, [string[]]$RequiredTests)
    $binary = Join-Path $binaries ($Name + '.exe')
    & rustup run 1.98.1 rustc --edition=2024 --test (Join-Path $engine $Source) -o $binary
    if ($LASTEXITCODE -ne 0) { throw "$Name fixture did not compile." }
    $lines = @(& $binary --show-output --test-threads=1 2>&1)
    $exitCode = $LASTEXITCODE
    $lines | ForEach-Object { Write-Output $_ }
    if ($exitCode -ne 0) { throw "$Name fixture failed with exit code $exitCode." }
    $text = $lines -join "`n"
    foreach ($test in $RequiredTests) {
        if ($text -notmatch ('test ' + [regex]::Escape($test) + ' \.\.\. ok')) {
            throw "Required experiment did not execute successfully: $test"
        }
    }
    if ($text -notmatch 'test result: ok\. [1-9][0-9]* passed; 0 failed; 0 ignored;') {
        throw "$Name did not run its required tests without skips."
    }
}

Invoke-RustFixture 'texture-content' 'crates/victory-gpu/tests/texture_content_portable.rs' @(
    'content::tests::a_failed_transaction_keeps_all_accepted_bytes_and_identity_then_retries',
    'content::tests::failed_watched_transaction_retains_hash_and_residency_identity',
    'content::tests::changed_judgement_retries_identical_bytes_without_forgetting_accepted_state',
    'content::tests::scratch_reuses_small_allocations_and_drops_oversized_or_pressured_ones',
    'content::tests::scratch_allocation_failure_and_converter_panic_leave_accepted_bytes_unchanged',
    'content::tests::two_workspaces_convert_concurrently_and_a_third_waits_without_being_dropped',
    'content::tests::panic_returns_a_workspace_and_preserves_the_pool_retention_cap'
)
Write-Output 'Coastline transactional texture and bounded workspace fixtures passed.'

$previousPreview = $env:COASTLINE_MENU_PREVIEW_DIR
try {
    $env:COASTLINE_MENU_PREVIEW_DIR = $previews
    Invoke-RustFixture 'menu-preview' 'crates/victory-gpu/src/host/menu/preview.rs' @(
        'menu_layout_fits_standard_ultrawide_and_compact_windows',
        'selected_menu_rows_remain_visible_when_sections_scroll',
        'menu_pixel_formats_preserve_channels_and_padding',
        'menu_production_pixel_previews'
    )
} finally {
    if ($null -eq $previousPreview) { Remove-Item Env:COASTLINE_MENU_PREVIEW_DIR -ErrorAction SilentlyContinue }
    else { $env:COASTLINE_MENU_PREVIEW_DIR = $previousPreview }
}
$expected = @(
    'settings-1280x720.ppm','settings-1920x1080.ppm','settings-2560x1440.ppm',
    'settings-ultrawide-3440x1440.ppm','settings-compact-800x600.ppm',
    'settings-short-800x300.ppm','bindings-1920x1080.ppm','import-confirm-1920x1080.ppm'
)
foreach ($name in $expected) {
    $file = Join-Path $previews $name
    if (!(Test-Path -LiteralPath $file -PathType Leaf) -or (Get-Item -LiteralPath $file).Length -lt 100) {
        throw "The production menu preview was not generated: $name"
    }
}
Write-Output 'Coastline menu pixel fixtures passed: 8 production painter previews.'

& python (Join-Path $engine 'scripts/test-render-health-summary.py')
if ($LASTEXITCODE -ne 0) { throw 'Rendering-health report regressions failed.' }
Write-Output 'Coastline rendering-health report regressions passed.'
