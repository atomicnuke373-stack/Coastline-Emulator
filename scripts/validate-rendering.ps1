#requires -Version 7.2
param([string]$Output = (Join-Path $PSScriptRoot '../build/rendering-validation'))
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false
if ($env:OS -ne 'Windows_NT') { throw 'This validation requires Windows, .NET Framework and D3D12 WARP.' }

$root = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
$Output = [IO.Path]::GetFullPath($Output)
if (Test-Path -LiteralPath $Output) { throw 'Validation output already exists; use a new output directory.' }
$evidence = Join-Path $Output 'evidence'
$application = Join-Path $Output 'app'
New-Item -ItemType Directory -Path $evidence -Force | Out-Null
$stages = [Collections.Generic.List[object]]::new()
$failures = [Collections.Generic.List[string]]::new()
$strictDepthTest = 'pipeline::host::tests::depth_bounds_pipeline_loads_and_filters_draws'
$report = [ordered]@{
    schema = 2
    started_utc = [DateTime]::UtcNow.ToString('o')
    source_commit = $null
    source_tree = $null
    rust_toolchain = '1.98.1'
    host_os = [Environment]::OSVersion.VersionString
    target = 'x86_64-pc-windows-msvc'
    build_profile = 'release'
    engine_features = @('diagnostics')
    regression_test_threads = 1
    fixture_configuration = [ordered]@{VICTORY_D3D12_WARP='1';VICTORY_WARP='1'}
    debug_layer_fixtures = @('depth-bounds-diagnostic','required-partial-store-warp')
    stages = $stages
    failures = $failures
    depth_bounds_diagnostic = 'not-run'
    depth_conformance = 'not-run'
    known_limitations = @()
    excluded_tests = @([ordered]@{
        package = 'victory-gpu'
        name = $strictDepthTest
        stage = 'rust-gpu-regressions'
        reason = 'The required WARP diagnostic separately checks the exact native depth-bounds limitation; the strict specification test is retained and is not claimed to pass.'
    })
    required_warp_fixture = 'not-run'
    required_shader_fixture = 'not-run'
    required_loop_fixture = 'not-run'
    required_preload_regressions = 'not-run'
    required_translation_cache_regressions = 'not-run'
    required_cache_lock_regressions = 'not-run'
    required_launcher_settings_regressions = 'not-run'
    required_shader_strength_regressions = 'not-run'
    required_texture_transaction_regressions = 'not-run'
    required_render_health_regressions = 'not-run'
    required_menu_visual_regressions = 'not-run'
    required_plain_engine_check = 'not-run'
    required_runtime_batch_regressions = 'not-run'
    required_menu_lifetime_regressions = 'not-run'
    hardware_gpu_validated = $false
    gameplay_validated = $false
    success = $false
}

function Invoke-Attempt {
    param([scriptblock]$Body)
    try { & $Body } catch {
        $failures.Add($_.Exception.Message)
        Write-Warning $_.Exception.Message
    }
}

function Invoke-Checked {
    param([string]$Name, [string]$File, [string[]]$Arguments, [string]$Directory = $root)
    $log = '{0:D2}-{1}.log' -f $stages.Count, $Name
    $started = [DateTime]::UtcNow
    $stage = [ordered]@{name=$Name;command=@($File)+$Arguments;log=$log;exit_code=$null;success=$false}
    $stages.Add($stage)
    Push-Location $Directory
    try {
        & $File @Arguments 2>&1 | Tee-Object -FilePath (Join-Path $evidence $log)
        $stage.exit_code = $LASTEXITCODE
        if ($stage.exit_code -ne 0) { throw "$Name failed with exit code $($stage.exit_code)." }
        $stage.success = $true
    } finally {
        $stage['elapsed_seconds'] = ([DateTime]::UtcNow - $started).TotalSeconds
        Pop-Location
    }
}

# Use a reproducible test configuration without modifying saved game settings.
$savedSwitches = @(Get-ChildItem Env: | Where-Object Name -Like 'VICTORY_*')
foreach ($entry in $savedSwitches) { Remove-Item -LiteralPath ('Env:' + $entry.Name) }
try {
    $report.source_commit = (& git -C $root rev-parse HEAD).Trim()
    if ($LASTEXITCODE -ne 0) { throw 'Cannot identify the source commit.' }
    $report.source_tree = (& git -C $root rev-parse 'HEAD^{tree}').Trim()
    if ($LASTEXITCODE -ne 0) { throw 'Cannot identify the source tree.' }
    $status = @(& git -C $root status --porcelain --untracked-files=normal)
    if ($LASTEXITCODE -ne 0 -or $status.Count -ne 0) { throw 'Commit the source changes before producing build evidence.' }

    Invoke-Checked 'toolchain' 'rustup' @('run','1.98.1','rustc','-Vv')
    # The strict specification test stays available. This separate required
    # diagnostic verifies native equivalence and distinguishes full conformance
    # from the exact observed WARP limitation; neither missing devices nor new
    # discrepancies are accepted. A known limitation remains explicit evidence.
    $env:VICTORY_D3D12_WARP = '1'
    $env:VICTORY_WARP = '1'
    $env:VICTORY_D3D12_DEBUG = '1'
    Invoke-Attempt {
        $report.depth_bounds_diagnostic = 'failed'
        $report.depth_conformance = 'failed'
        Invoke-Checked 'depth-bounds-diagnostic' 'cargo' @('+1.98.1','test','--locked','-p','victory-gpu','--features','diagnostics','pipeline::host::tests::depth_bounds_warp_diagnostic','--','--ignored','--exact','--nocapture','--test-threads=1') (Join-Path $root 'engine')
        $fixtureLog = Get-Content -LiteralPath (Join-Path $evidence ($stages[$stages.Count - 1].log)) -Raw
        $diagnosticMatches = [regex]::Matches($fixtureLog, 'depth-bounds WARP diagnostic: (conformant|known-warp-limitation); 36 draws checked')
        if ($diagnosticMatches.Count -ne 1 -or $fixtureLog -notmatch 'depth-bounds WARP adapter verified' -or $fixtureLog -notmatch 'test result: ok\. 1 passed; 0 failed; 0 ignored;') {
            throw 'The depth-bounds diagnostic did not verify its device and complete all required comparisons.'
        }
        $report.depth_conformance = $diagnosticMatches[0].Groups[1].Value
        if ($report.depth_conformance -eq 'known-warp-limitation') {
            $report.known_limitations = @([ordered]@{
                id = 'warp-depth-bounds'
                conformance_test = $strictDepthTest
                description = 'This WARP device ignores native depth bounds when ordinary depth is disabled. Production matches independent native controls; this is not depth conformance. The ALWAYS/no-write workaround was withdrawn after it suppressed required late UAV writes.'
            })
        } else {
            $report.excluded_tests[0].reason = 'The required WARP diagnostic executed the same specification assertions successfully; this duplicate entry is excluded from the broad suite.'
        }
        $report.depth_bounds_diagnostic = 'passed'
    }
    Remove-Item Env:VICTORY_D3D12_WARP,Env:VICTORY_WARP,Env:VICTORY_D3D12_DEBUG
    Invoke-Attempt {
        Invoke-Checked 'rust-formats-regressions' 'cargo' @('+1.98.1','test','--locked','-p','victory-formats','--lib','--','--test-threads=1') (Join-Path $root 'engine')
        $formatsLog = Get-Content -LiteralPath (Join-Path $evidence ($stages[$stages.Count - 1].log)) -Raw
        foreach ($test in @(
            'bcpack::tests::chunk_boundaries_preserve_lane_state_and_truncation_errors',
            'bcpack::tests::multi_format_multi_chunk_golden',
            'bcpack::tests::bc7_blocks_match_the_reference',
            'bcpack::tests::bc7_unused_control_code_stops_at_the_same_block'
        )) {
            if ($formatsLog -notmatch ('test ' + [regex]::Escape($test) + ' \.\.\. ok')) {
                throw "The bounded texture-decoder regression did not pass: $test"
            }
        }
    }
    # Separate Cargo invocations retain results from every crate when an
    # earlier test fails. Their failures still fail the aggregate validation.
    Invoke-Attempt {
        $report.required_translation_cache_regressions = 'failed'
        $report.required_render_health_regressions = 'failed'
        Invoke-Checked 'rust-gpu-regressions' 'cargo' @('+1.98.1','test','--locked','-p','victory-gpu','--features','diagnostics,victory-shader/diagnostics','--lib','--','--test-threads=1','--skip',$strictDepthTest) (Join-Path $root 'engine')
        $gpuLog = Get-Content -LiteralPath (Join-Path $evidence ($stages[$stages.Count - 1].log)) -Raw
        if ($gpuLog -notmatch 'test result: ok\. [1-9][0-9]* passed; 0 failed; [0-9]+ ignored; 0 measured; 1 filtered out;') {
            throw 'The broad GPU suite must execute and exclude exactly the one explicitly recorded conformance test.'
        }
        foreach ($test in @(
            'shader_cache::tests::concurrent_processes_translate_each_key_once',
            'shader_cache::tests::independent_keys_compile_while_another_key_is_locked',
            'shader_cache::tests::killed_translation_owner_releases_key_for_another_process',
            'shader_cache::tests::compatible_profiles_share_translations_and_preserve_legacy_entries',
            'shader_cache::tests::incompatible_or_damaged_legacy_entries_are_not_reused',
            'shader_cache::tests::required_cache_lock_failure_does_not_claim_a_translation',
            'host::menu::tests::coastline_settings_handoff_is_strict_and_keeps_custom_fps',
            'host::menu::tests::coastline_menu_shows_actual_fps_and_separates_live_from_restart',
            'host::menu::tests::coastline_restart_arguments_keep_identity_and_force_full_preparation',
            'host::menu::tests::coastline_redesigned_panel_preserves_values_selection_and_actions',
            'host::card_steps::range_levels::tests::range_planning_preserves_copy_levels_and_flanking_reads',
            'host::mapping_batches::tests::allocations_during_a_probe_share_only_the_following_barrier',
            'pipeline::known::index::tests::worker_seeks_to_selected_records_and_rejects_replaced_catalogue',
            'render_health::tests::startup_events_and_later_present_deltas_are_not_lost_or_counted_twice',
            'render_health::tests::distinct_drop_reasons_keep_their_names_and_independent_deltas',
            'render_health::tests::a_failed_write_keeps_unreported_counts_pending',
            'pipeline::make::tests::health_reason_distinguishes_pending_from_completed_refusal',
            'pipeline::known::tests::a_record_rejected_for_being_over_the_pending_budget_is_not_marked_seen',
            'pipeline::known::tests::a_failure_opening_the_first_file_leaves_the_entry_fully_pending',
            'pipeline::known::tests::a_failure_opening_the_second_file_keeps_the_first_written_without_duplicating_it',
            'pipeline::known::tests::a_partial_write_is_rolled_back_so_a_retry_does_not_duplicate_a_torn_record',
            'pipeline::known::tests::a_failed_rollback_is_reported_separately_from_the_write_failure',
            'pipeline::known::tests::a_jammed_file_keeps_its_pending_data_and_accepts_no_more_appends',
            'pipeline::tests::image_stores_and_atomics_invalidate_shared_memory_but_reads_do_not',
            'pipeline::make::tests::compiles_are_held_back_when_commit_is_short',
            'pipeline::make::tests::commit_gate_blocks_at_capacity_and_wakes_after_release',
            'pipeline::make::tests::commit_gate_rechecks_headroom_without_an_existing_compile_finishing',
            'pipeline::make::tests::commit_gate_releases_permits_after_refusal_and_caught_build_panics'
        )) {
            if ($gpuLog -notmatch ('test ' + [regex]::Escape($test) + ' \.\.\. ok')) {
                throw "The required cache or native-menu regression did not pass: $test"
            }
        }
        $report.required_translation_cache_regressions = 'passed'
        $report.required_render_health_regressions = 'passed'
    }
    Invoke-Attempt {
        $report.required_cache_lock_regressions = 'failed'
        Invoke-Checked 'rust-pipeline-regressions' 'cargo' @('+1.98.1','test','--locked','-p','victory-pipeline','--lib','--','--test-threads=1') (Join-Path $root 'engine')
        $pipelineLog = Get-Content -LiteralPath (Join-Path $evidence ($stages[$stages.Count - 1].log)) -Raw
        foreach ($test in @(
            'cache::tests::fill_lock_times_out_without_stealing_live_ownership',
            'cache::tests::fill_locks_are_per_key_and_reusable_after_close'
        )) {
            if ($pipelineLog -notmatch ('test ' + [regex]::Escape($test) + ' \.\.\. ok')) {
                throw "The required cache-lock regression did not pass: $test"
            }
        }
        $report.required_cache_lock_regressions = 'passed'
    }
    Invoke-Attempt {
        $report.required_shader_strength_regressions = 'failed'
        Invoke-Checked 'rust-shader-regressions' 'cargo' @('+1.98.1','test','--locked','-p','victory-shader','--features','host,diagnostics','--lib','--','--test-threads=1') (Join-Path $root 'engine')
        $shaderLog = Get-Content -LiteralPath (Join-Path $evidence ($stages[$stages.Count - 1].log)) -Raw
        foreach ($test in @(
            'power_of_two_unsigned_operations_match_integer_reference',
            'power_of_two_reduction_respects_the_fold_switch',
            'power_of_two_reduction_keeps_other_divisors_and_signed_operations',
            'power_of_two_reduction_keeps_runtime_divisors',
            'power_of_two_thread_coordinates_preserve_flat_indices'
        )) {
            if ($shaderLog -notmatch ('test emit::bitcode::opt::power_of_two_tests::' + [regex]::Escape($test) + ' \.\.\. ok')) {
                throw "The required exact-integer shader regression did not pass: $test"
            }
        }
        $report.required_shader_strength_regressions = 'passed'
    }
    Invoke-Attempt {
        $report.required_preload_regressions = 'failed'
        Invoke-Checked 'rust-preload-regressions' 'cargo' @('+1.98.1','test','--locked','-p','victory','--bin','victory','--','--test-threads=1','--show-output') (Join-Path $root 'engine')
        $preloadLog = Get-Content -LiteralPath (Join-Path $evidence ($stages[$stages.Count - 1].log)) -Raw
        if ($preloadLog -notmatch 'test result: ok\. [1-9][0-9]* passed; 0 failed;') {
            throw 'The preload regression stage did not execute passing tests.'
        }
        foreach ($test in @(
            'warm::tests::failed_records_only_apply_to_the_current_fingerprint',
            'warm::tests::selection_preserves_used_priority_and_resumes_successes',
            'warm::tests::pipeline_batches_balance_small_catalogues_and_bound_large_batches',
            'warm::tests::child_protocol_requires_every_requested_completion',
            'warm::tests::child_protocol_rejects_wrong_order_and_invalid_records',
            'warm::tests::child_failure_without_an_active_pipeline_is_infrastructure_error',
            'warm::tests::missing_worker_executable_is_not_successful_preparation',
            'warm::tests::missing_worker_directory_reports_paths_without_completing_work',
            'warm::tests::replacement_workers_keep_the_captured_working_directory',
            'warm::tests::replacement_workers_complete_repeated_batches_at_supported_counts',
            'warm::tests::real_worker_process_reports_only_observed_completions',
            'warm::tests::worker_without_output_pipe_is_not_successful_preparation',
            'warm::tests::completed_worker_notifies_watchdog_without_waiting_for_poll',
            'warm::tests::worker_stdout_closure_does_not_disable_hang_deadline',
            'warm::tests::worker_hang_with_open_stdout_is_killed',
            'warm::tests::launch_preparation_defers_only_the_last_started_pipeline',
            'warm::tests::worker_activity_refreshes_hang_deadline',
            'warm::tests::worker_callback_panic_stops_child_and_watchdog',
            'warm::tests::synthetic_short_worker_teardown_timing',
            'shader::tests::embedded_containers_keep_runtime_hashes',
            'translate::tests::shader_scan_counts_new_cached_and_failed_unique_containers',
            'translate::tests::shader_scan_cache_write_failure_is_not_counted_as_ready',
            'translate::tests::shader_scan_rejects_missing_roots_and_zero_workers',
            'translate::tests::shader_scan_reports_locked_descendant_without_claiming_a_shader',
            'translate::tests::shader_scan_indexes_sparse_sources_and_rechecks_changed_files',
            'translate::tests::shader_scan_index_retains_packed_and_raw_sources_far_apart'
        )) {
            if ($preloadLog -notmatch ('test ' + [regex]::Escape($test) + ' \.\.\. ok')) {
                throw "The required preload regression did not pass: $test"
            }
        }
        $report.required_preload_regressions = 'passed'
    }

    # A successful broad suite may contain device-dependent skips. This fixture
    # is explicitly required, rejects missing devices, and checks actual uploads.
    $env:VICTORY_D3D12_WARP = '1'
    $env:VICTORY_WARP = '1'
    Invoke-Attempt {
        $report.required_warp_fixture = 'failed'
        $report.required_texture_transaction_regressions = 'failed'
        Invoke-Checked 'required-sparse-texture-warp' 'cargo' @('+1.98.1','test','--locked','-p','victory-gpu','--features','diagnostics','texture::stream_tests::sparse_texture_reuse_readback','--','--ignored','--exact','--nocapture','--test-threads=1') (Join-Path $root 'engine')
        $fixtureLog = Get-Content -LiteralPath (Join-Path $evidence ($stages[$stages.Count - 1].log)) -Raw
        if ($fixtureLog -notmatch 'test result: ok\. 1 passed; 0 failed; 0 ignored;') {
            throw 'The required WARP fixture did not execute exactly one passing test.'
        }
        $report.required_warp_fixture = 'passed'
        if ($fixtureLog -notmatch 'sparse texture validation: 78 required-device GPU readbacks passed;' -or $fixtureLog -notmatch 'transactional conversion failure/retry and staging reuse') {
            throw 'The required texture fixture did not execute transactional rejection, retained-image readback and successful retry.'
        }
        $report.required_texture_transaction_regressions = 'passed'
    }
    $env:VICTORY_D3D12_DEBUG = '1'
    Invoke-Attempt {
        $report.required_shader_fixture = 'failed'
        Invoke-Checked 'required-partial-store-warp' 'cargo' @('+1.98.1','test','--locked','-p','victory-shader','--features','diagnostics','emit::size_tests::partial_image_store_gpu_readback','--','--ignored','--exact','--nocapture','--test-threads=1') (Join-Path $root 'engine')
        $fixtureLog = Get-Content -LiteralPath (Join-Path $evidence ($stages[$stages.Count - 1].log)) -Raw
        if ($fixtureLog -notmatch 'partial-store execution/readback fixture passed' -or $fixtureLog -notmatch 'test result: ok\. 1 passed; 0 failed; 0 ignored;') {
            throw 'The required shader fixture did not complete its execution/readback cases.'
        }
        $report.required_shader_fixture = 'passed'
    }
    Remove-Item Env:VICTORY_D3D12_DEBUG
    Invoke-Attempt {
        $report.required_loop_fixture = 'failed'
        Invoke-Checked 'required-loop-warp' 'cargo' @('+1.98.1','test','--locked','-p','victory-shader','--features','diagnostics','emit::lower::loop_tests::constant_trip_loops_gpu_readback','--','--ignored','--exact','--nocapture','--test-threads=1') (Join-Path $root 'engine')
        $fixtureLog = Get-Content -LiteralPath (Join-Path $evidence ($stages[$stages.Count - 1].log)) -Raw
        if ($fixtureLog -notmatch 'constant-trip WARP execution/readback fixture passed' -or $fixtureLog -notmatch 'test result: ok\. 1 passed; 0 failed; 0 ignored;') {
            throw 'The required loop fixture did not complete its execution/readback cases.'
        }
        $report.required_loop_fixture = 'passed'
    }
    Remove-Item Env:VICTORY_D3D12_WARP,Env:VICTORY_WARP

    Invoke-Attempt {
        $report.required_menu_lifetime_regressions = 'failed'
        Invoke-Checked 'required-menu-lifetime-warp' 'cargo' @('+1.98.1','test','--locked','-p','victory-gpu','--features','diagnostics','host::menu::tests::menu_repaints_and_resizes_keep_pending_pixels','--','--ignored','--exact','--nocapture','--test-threads=1') (Join-Path $root 'engine')
        $menuLifetimeLog = Get-Content -LiteralPath (Join-Path $evidence ($stages[$stages.Count - 1].log)) -Raw
        if ($menuLifetimeLog -notmatch 'test result: ok\. 1 passed; 0 failed; 0 ignored;') {
            throw 'The required menu GPU lifetime fixture did not execute successfully.'
        }
        $report.required_menu_lifetime_regressions = 'passed'
    }
    Invoke-Attempt {
        $report.required_runtime_batch_regressions = 'failed'
        Invoke-Checked 'required-runtime-batch' 'pwsh' @('-NoLogo','-NoProfile','-NonInteractive','-File',(Join-Path $root 'scripts/validate-runtime-batch.ps1'))
        $runtimeLog = Get-Content -LiteralPath (Join-Path $evidence ($stages[$stages.Count - 1].log)) -Raw
        if ($runtimeLog -notmatch 'Coastline recovered runtime and required-device rendering regressions passed\.') {
            throw 'The recovered runtime and rendering batch did not complete all required regressions.'
        }
        $report.required_runtime_batch_regressions = 'passed'
    }

    Invoke-Attempt {
        $report.required_menu_visual_regressions = 'failed'
        Invoke-Checked 'required-experiments' 'pwsh' @('-NoLogo','-NoProfile','-NonInteractive','-File',(Join-Path $root 'scripts/validate-experiments.ps1'),'-EvidenceRoot',$evidence)
        $experimentLog = Get-Content -LiteralPath (Join-Path $evidence ($stages[$stages.Count - 1].log)) -Raw
        foreach ($marker in @(
            'Coastline transactional texture and bounded workspace fixtures passed.',
            'Coastline menu pixel fixtures passed: 8 production painter previews.',
            'Coastline rendering-health report regressions passed.'
        )) {
            if ($experimentLog -notmatch [regex]::Escape($marker)) { throw "Missing experiment evidence: $marker" }
        }
        $report.required_menu_visual_regressions = 'passed'
    }
    Invoke-Attempt {
        $report.required_plain_engine_check = 'failed'
        Invoke-Checked 'plain-engine-check' 'cargo' @('+1.98.1','check','--locked','-p','victory') (Join-Path $root 'engine')
        $report.required_plain_engine_check = 'passed'
    }

    Invoke-Attempt {
        $report.required_launcher_settings_regressions = 'failed'
        Invoke-Checked 'launcher-regressions' 'pwsh' @('-NoLogo','-NoProfile','-NonInteractive','-File',(Join-Path $root 'test.ps1'),'-EvidenceRoot',(Join-Path $Output 'launcher-tests'))
        $launcherLog = Get-Content -LiteralPath (Join-Path $evidence ($stages[$stages.Count - 1].log)) -Raw
        if ($launcherLog -notmatch 'Coastline settings and restart regression scenarios passed') {
            throw 'The launcher did not complete the required settings and restart regression scenarios.'
        }
        if ($launcherLog -notmatch 'Coastline preparation launch diagnostics regression scenarios passed') {
            throw 'The launcher did not complete the required package identity and missing-worker-path regressions.'
        }
        $report.required_launcher_settings_regressions = 'passed'
    }
    Invoke-Attempt {
        Invoke-Checked 'build' 'pwsh' @('-NoLogo','-NoProfile','-NonInteractive','-File',(Join-Path $root 'build-all.ps1'),'-Output',$application)
        $report['binaries'] = @(
            foreach ($relative in @('Coastline.exe','Coastline.exe.config','engine/CoastlineEngine.exe')) {
                $file = Join-Path $application $relative
                if (!(Test-Path -LiteralPath $file -PathType Leaf)) { throw "Missing build output: $relative" }
                [ordered]@{path=$relative;bytes=(Get-Item -LiteralPath $file).Length;sha256=(Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash}
            }
        )
    }
    $status = @(& git -C $root status --porcelain --untracked-files=normal)
    if ($LASTEXITCODE -ne 0 -or $status.Count -ne 0) { throw 'Source changed during validation; commit and rerun against a fixed revision.' }
    if ($failures.Count -ne 0) { throw ('Validation failed: ' + ($failures -join '; ')) }
    $report.success = $true
} catch {
    $report['error'] = $_.Exception.Message
    throw
} finally {
    foreach ($entry in @(Get-ChildItem Env: | Where-Object Name -Like 'VICTORY_*')) {
        Remove-Item -LiteralPath ('Env:' + $entry.Name)
    }
    foreach ($entry in $savedSwitches) { Set-Item -LiteralPath ('Env:' + $entry.Name) -Value $entry.Value }
    $report['finished_utc'] = [DateTime]::UtcNow.ToString('o')
    $report | ConvertTo-Json -Depth 10 | Set-Content -LiteralPath (Join-Path $evidence 'validation.json') -Encoding utf8
}
