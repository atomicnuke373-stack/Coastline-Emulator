#requires -Version 7.2
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false
$root = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))

function Invoke-RequiredSuite {
    param([string]$Package, [string]$Filter, [string[]]$RequiredTests, [switch]$Gpu, [switch]$Ignored)
    $arguments = @('+1.98.1','test','--locked','-p',$Package,'--lib')
    if ($Gpu) { $arguments += @('--features','diagnostics') }
    $arguments += @($Filter,'--','--test-threads=1','--show-output')
    if ($Gpu) { $arguments += '--exact' }
    if ($Ignored) { $arguments += '--ignored' }
    $lines = @(& cargo @arguments 2>&1)
    $exitCode = $LASTEXITCODE
    $lines | ForEach-Object { Write-Output $_ }
    if ($exitCode -ne 0) { throw "$Package / $Filter failed with exit code $exitCode." }
    $text = $lines -join "`n"
    if ($text -notmatch 'test result: ok\. [1-9][0-9]* passed; 0 failed; [0-9]+ ignored;') {
        throw "Required runtime tests did not execute successfully: $Package / $Filter"
    }
    if ($Gpu -and $text -notmatch 'test result: ok\. 1 passed; 0 failed; 0 ignored;') {
        throw "The exact required-device fixture did not execute: $Filter"
    }
    foreach ($test in $RequiredTests) {
        if ($text -notmatch ('test ' + [regex]::Escape($test) + ' \.\.\. ok')) {
            throw "Required runtime regression did not pass: $test"
        }
    }
}

$saved = @{}
foreach ($name in @('VICTORY_D3D12_WARP','VICTORY_WARP','VICTORY_HELD_LEVELS','VICTORY_LEVELS_ON_DEMAND','VICTORY_TEXTURE_POOL','VICTORY_WIDE_REFRESH','VICTORY_WIDE_TEXTURES','VICTORY_PRELUDE_UPLOADS','VICTORY_REFRESH_AHEAD','VICTORY_SHOW_NEW_LATER','VICTORY_KEEP_SHOWN','VICTORY_TEXTURE_NO_WAIT','COASTLINE_REQUIRE_GPU_FIXTURES')) {
    $saved[$name] = [Environment]::GetEnvironmentVariable($name)
}
Push-Location (Join-Path $root 'engine')
try {
    Invoke-RequiredSuite 'victory-hle' 'modules::xasync::tests::' @(
        'modules::xasync::tests::delayed_callbacks_do_not_start_a_thread_each',
        'modules::xasync::tests::cleanup_waits_for_work_under_way',
        'modules::xasync::tests::terminate_cancels_delayed_callbacks',
        'modules::xasync::tests::queued_callbacks_keep_their_origin_queue_alive',
        'modules::xasync::tests::running_callback_finishes_termination_after_handle_closes',
        'modules::xasync::tests::terminating_delayed_callbacks_releases_queue_before_deadline',
        'modules::xasync::tests::a_canceled_provider_cannot_complete_cancel_or_reschedule_a_reused_block',
        'modules::xasync::tests::immediate_completion_can_finish_a_new_call_on_the_same_block',
        'modules::xasync::tests::terminate_waiting_from_its_own_callback_returns',
        'modules::xasync::tests::a_canceled_pending_call_cannot_complete_the_next_call_on_its_block'
    )
    Invoke-RequiredSuite 'victory-hle' 'modules::xmem::tests::' @(
        'modules::xmem::tests::overlapping_aliases_keep_the_original_source_pages',
        'modules::xmem::tests::a_batched_alias_reads_changes_from_earlier_ranges'
    )
    Invoke-RequiredSuite 'victory-hle' 'modules::xuser::tests::' @(
        'modules::xuser::tests::input_devices_resolve_to_the_offline_user_through_the_device_interface'
    )
    Invoke-RequiredSuite 'victory-hle' 'modules::dstorage::tests::' @(
        'modules::dstorage::tests::a_staging_bypass_reserves_the_next_space_for_the_blocked_request',
        'modules::dstorage::tests::removing_a_lane_releases_its_staging_reservation',
        'modules::dstorage::tests::a_status_waits_for_every_earlier_read'
    )
    # Missing endpoint pages do not imply that the interior of a texture's
    # reservation is absent. Keep this restored consolidation fix mandatory.
    Invoke-RequiredSuite 'victory-gpu' 'texture::title_memory_tests::' @(
        'texture::title_memory_tests::a_texture_with_only_interior_pages_counts_its_resident_bytes'
    )

    $env:VICTORY_D3D12_WARP = '1'
    $env:VICTORY_WARP = '1'
    $env:VICTORY_HELD_LEVELS = '1'
    $env:VICTORY_LEVELS_ON_DEMAND = '0'
    $env:COASTLINE_REQUIRE_GPU_FIXTURES = '1'
    foreach ($test in @(
        'descriptor::host::bake_flip_tests::stale_show_later_keeps_the_replacement_and_the_upload_key',
        'descriptor::host::bake_flip_tests::failed_one_shot_conversions_remain_due_after_staging_is_released',
        'texture::ahead::tests::a_deferred_upload_can_retry_on_the_same_command_list',
        'indirect::tests::warp_window_leaves_unfilled_slots_empty_and_uncharged',
        'indirect::tests::warp_batch_clamps_as_the_clamp_of_one_does',
        'ambient::tests::nonfinite_scattering_is_cleared_on_the_gpu',
        'resource::tests::a_placed_texture_is_kept_from_the_level_viewed'
    )) {
        Invoke-RequiredSuite 'victory-gpu' $test @($test) -Gpu
    }
    # Tiled resources and compact committed fallbacks use different mip numbering.
    $env:VICTORY_TEXTURE_POOL = '1'
    $env:VICTORY_LEVELS_ON_DEMAND = '1'
    $test = 'resource::tests::a_placed_texture_is_kept_from_the_level_viewed'
    Invoke-RequiredSuite 'victory-gpu' $test @($test) -Gpu
    # Keep pooling and deferred texture batching enabled: reserved resources
    # must bypass the ordinary pool, and their mapping callbacks must observe
    # refreshed staging. Cover ordinary copies and submission-prelude copies.
    $env:VICTORY_WIDE_REFRESH = '1'
    $env:VICTORY_WIDE_TEXTURES = '1'
    $env:VICTORY_REFRESH_AHEAD = '0'
    $env:VICTORY_PRELUDE_UPLOADS = '0'
    $test = 'resource::tests::a_sparse_texture_keeps_native_mip_numbers'
    Invoke-RequiredSuite 'victory-gpu' $test @($test) -Gpu
    $env:VICTORY_PRELUDE_UPLOADS = '1'
    Invoke-RequiredSuite 'victory-gpu' $test @($test) -Gpu
    $env:VICTORY_PRELUDE_UPLOADS = '0'
    $test = 'texture::stream_tests::announced_sparse_texture_refresh_is_immediate'
    Invoke-RequiredSuite 'victory-gpu' $test @($test) -Gpu -Ignored
    $env:VICTORY_LEVELS_ON_DEMAND = '0'
    $env:VICTORY_SHOW_NEW_LATER = '1'
    $env:VICTORY_KEEP_SHOWN = '1'
    $env:VICTORY_TEXTURE_NO_WAIT = '0'
    $test = 'descriptor::host::bake_flip_tests::pooled_texture_replacement_keeps_the_previous_slot_until_upload'
    foreach ($prelude in @('0','1')) {
        $env:VICTORY_PRELUDE_UPLOADS = $prelude
        Invoke-RequiredSuite 'victory-gpu' $test @($test) -Gpu -Ignored
    }
    Write-Output 'Coastline recovered runtime and required-device rendering regressions passed.'
} finally {
    Pop-Location
    foreach ($name in $saved.Keys) {
        if ($null -eq $saved[$name]) { Remove-Item -LiteralPath ('Env:' + $name) -ErrorAction SilentlyContinue }
        else { Set-Item -LiteralPath ('Env:' + $name) -Value $saved[$name] }
    }
}
