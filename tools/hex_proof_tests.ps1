$ErrorActionPreference = 'Stop'
$workflow = [IO.File]::ReadAllText((Join-Path $PSScriptRoot '../.github/workflows/ci.yml'))
if ($workflow -notmatch '(?ms)^  gate:.*?^    needs: \[[^\n]*\btools-windows\b' -or
    $workflow -notmatch 'TOOLS_WINDOWS: \$\{\{ needs\.tools-windows\.result \}\}/\$\{\{ needs\.changes\.outputs\.tools \}\}' -or
    $workflow -notmatch 'for job in [A-Z_ ]+\bTOOLS_WINDOWS\b.*; do') { throw 'FAIL runner.ci_gate' }
'ok runner.ci_gate'
$filesWitnesses = @(
    'missing_file', 'download_(?:redirect|wrong_url|size|hash|timeout)', 'file_(?:size|hash)',
    'adapter_(?:installer_retained|archive_retained|archive_wrong_body|signer_refusal)',
    'archive_(?:single_positional_override|positional_override|named_override_(?:Bytes|Sha256)|replacement_pin|redirects)',
    'archive_diagnostic_(?:pin_or_staging|url|transport|http_status|http_unknown|redirect_refused|size|digest|retention)',
    '(?:archive|model)_redirect_(?:one_hop_(?:301|302|307|308)|second_redirect|http|suffix_attack|prefix_attack|userinfo|empty_userinfo)',
    '(?:archive|model)_redirect_(?:missing_location|relative|port|fragment|wrong_source|wrong_final|final_status|final_size|final_digest)',
    'installer_redirect_(?:refused|opt_in_refused)', 'model_redirect_(?:admission|final_partial)',
    'model_(?:filename_guard|hosted_only|requires_owned_stage|transport_canaries|retention_(?:reread|dispose)|stage_collision)',
    'inputs_(?:prepare_pass|full_pass)', 'short_public_audio', 'linked_audio_leaf', 'installed_images_(?:pass|swapped)',
    '(?:inputs|images)_(?:relative|empty)_directory', 'junction_in_image_ancestors', 'installed_console_(?:digest|missing)',
    'producer_(?:file_missing|file_mismatch|replacement_with_matching_file)'
) -join '|'
$modelWitnesses = 'one_hop|redirect_hosts_refused|second_hop_refused|installer_redirect_still_refused|failed_retention_deleted|public_error_canaries'
$filesOutput = "\A(?:ok (?:qualification\.files(?:\.(?:$filesWitnesses))?|model\.(?:$modelWitnesses))\r?\n)+\z"
function Invoke-ProofSelfTest([string]$path) {
    if (![IO.File]::Exists($path)) { throw 'Missing Hex proof self-test.' }
    # Read text directly so a CLIXML marker on stderr cannot hide later diagnostics.
    $start = [Diagnostics.ProcessStartInfo]::new((Join-Path $PSHOME 'pwsh.exe'))
    $start.UseShellExecute = $false
    $start.RedirectStandardOutput = $true
    $start.RedirectStandardError = $true
    $start.Environment['NO_COLOR'] = '1'
    foreach ($argument in '-NoProfile', '-OutputFormat', 'Text', '-File', $path) {
        $start.ArgumentList.Add($argument)
    }
    $child = [Diagnostics.Process]::Start($start)
    try {
        $stdout = $child.StandardOutput.ReadToEndAsync()
        $stderr = $child.StandardError.ReadToEndAsync()
        $child.WaitForExit()
        if ([IO.Path]::GetFileName($path) -ceq 'hex_qualification_files_self_test.ps1' -and $child.ExitCode -eq 0 -and
            ($stderr.GetAwaiter().GetResult().Length -ne 0 -or $stdout.GetAwaiter().GetResult() -cnotmatch $filesOutput)) {
            throw 'FAIL qualification.files.fixed_output'
        }
        foreach ($stream in $stdout, $stderr) {
            foreach ($line in $stream.GetAwaiter().GetResult() -split '\r?\n') {
                if ($line -cmatch 'hex-proof-(output|path)-canary') { throw 'FAIL runner.fixed_step_messages (a canary escaped)' }
                if ($line.Length) { $line }
            }
        }
        if ($child.ExitCode -ne 0) { throw 'Hex proof self-test failed.' }
    } finally {
        $child.Dispose()
    }
}

$registration = [IO.Directory]::CreateDirectory((Join-Path $env:RUNNER_TEMP ([guid]::NewGuid()))).FullName
$failing = Join-Path $registration 'failing child.ps1'
try {
    [IO.File]::WriteAllText($failing, 'exit 7')
    foreach ($case in @(
        @{ Path = (Join-Path $registration 'missing.ps1'); Expected = 'Missing Hex proof self-test.' }
        @{ Path = $failing; Expected = 'Hex proof self-test failed.' }
    )) {
        try { Invoke-ProofSelfTest $case.Path } catch {
            if ($_.Exception.Message -ceq $case.Expected) { continue }
            throw "FAIL runner.test_registration (unexpected message length=$($_.Exception.Message.Length))"
        }
        throw "FAIL runner.test_registration (expected $($case.Expected))"
    }

    [IO.File]::WriteAllText($failing, @'
[Console]::Error.WriteLine('#< CLIXML')
throw ('Proof driver fixture message ' + '591.')
'@)
    $lines = [Collections.Generic.List[string]]::new()
    $failure = ''
    try { Invoke-ProofSelfTest $failing | ForEach-Object { $lines.Add($_) } }
    catch { $failure = $_.Exception.Message }
    $matchesPlainText = ($lines -join "`n") -cmatch '(?m)^[^\n\x1b]*Proof driver fixture message 591\.[^\n\x1b]*$'
    if ($failure -cne 'Hex proof self-test failed.' -or !$matchesPlainText) {
        throw "FAIL runner.child_error_text (driver rejected child=$($failure -ceq 'Hex proof self-test failed.'), plain message seen=$matchesPlainText)"
    }
    'ok runner.child_error_text'
} finally {
    [IO.File]::Delete($failing)
    [IO.Directory]::Delete($registration)
}

'hex_proof_runner_self_test.ps1', 'hex_proof_capture_self_test.ps1', 'hex_proof_workspace_self_test.ps1',
'hex_proof_json_self_test.ps1', 'qualify_hex_pair_self_test.ps1', 'hex_qualification_contract_self_test.ps1',
'hex_qualification_files_self_test.ps1', 'qualify_hex_prepare_self_test.ps1', 'qualify_hex_artifacts_self_test.ps1',
'hex_prepare_routing_self_test.ps1' | ForEach-Object {
    Invoke-ProofSelfTest (Join-Path $PSScriptRoot $_)
} | Tee-Object -Variable results
if ($results -cnotcontains 'ok runner.resident_nul' -or $results -cnotcontains 'ok runner.fixed_step_messages' -or
    $results -cnotcontains 'ok runner.worker_pipe_descendant' -or $results -cnotcontains 'ok runner.worker_success_descendant' -or
    $results -cnotcontains 'ok runner.worker_stream_caps' -or $results -cnotcontains 'ok runner.worker_cancellation' -or
    $results -cnotcontains 'ok runner.worker_cleanup_deadline' -or $results -cnotcontains 'Hex artifact qualification self-test passed.' -or
    $results -cnotcontains 'ok runner.ready_deadline_diagnostic' -or
    $results -cnotcontains 'ok model.pin_exact' -or $results -cnotcontains 'ok model.other_kind_cap' -or
    $results -cnotcontains 'ok model.extended_timeout_scoped' -or $results -cnotcontains 'ok model.stream_overrun' -or
    $results -cnotcontains 'ok model.partial_stream_overrun' -or
    $results -cnotcontains 'ok model.digest_refused' -or $results -cnotcontains 'ok model.reread_cancelled' -or
    $results -cnotcontains 'ok model.reread_timeout' -or
    $results -cnotcontains 'ok model.one_hop' -or $results -cnotcontains 'ok model.redirect_hosts_refused' -or
    $results -cnotcontains 'ok model.second_hop_refused' -or $results -cnotcontains 'ok model.installer_redirect_still_refused' -or
    $results -cnotcontains 'ok model.failed_retention_deleted' -or $results -cnotcontains 'ok model.public_error_canaries' -or
    $results -cnotcontains 'ok qualification.files.model_filename_guard' -or
    $results -cnotcontains 'ok qualification.files.installer_redirect_opt_in_refused' -or
    $results -cnotcontains 'ok workspace.breakaway_denied' -or $results -cnotcontains 'ok json.projection' -or
    $results -cnotcontains 'ok json.status_reply/prepare_listener_off' -or $results -cnotcontains 'ok json.status_reply/prepare_listener_running' -or
    $results -cnotcontains 'ok json.status_reply/prepare_listener_quoted' -or
    $results -cnotcontains 'ok json.status_reply/prepare_capture_recording' -or
    $results -cnotcontains 'ok json.status_reply/prepare_listener_running_unknown' -or
    $results -cnotcontains 'ok json.status_reply/prepare_unknown' -or $results -cnotcontains 'ok json.status_reply/full_unknown' -or
    $results -cnotcontains 'ok json.status_reply/listener_field' -or
    $results -cnotcontains 'ok json.status_reply/full_listener_off' -or $results -cnotcontains 'ok json.status_reply/prepare_listener_missing' -or
    $results -cnotcontains 'ok json.status_reply/prepare_pid' -or $results -cnotcontains 'ok json.status_reply/prepare_seeded' -or
    $results -cnotcontains 'ok json.status_reply/prepare_seed_uninstalled' -or
    $results -cnotcontains 'ok json.status_reply/prepare_seed_wrong_model' -or
    $results -cnotcontains 'ok pair.full_listener_off' -or $results -cnotcontains 'ok pair.full_listener_off_relaunch' -or
    $results -cnotcontains 'ok pair.capture_recovers' -or $results -cnotcontains 'ok pair.capture_expires' -or
    $results -cnotcontains 'ok pair.capture_relaunch_expires' -or $results -cnotcontains 'ok prepare.entry.composed_capture_relaunch_expires' -or
    $results -cnotcontains 'ok qualification.prepare.listener_off' -or $results -cnotcontains 'ok seed.listener_off' -or
    $results -cnotcontains 'ok prepare.entry.composed_listener_off' -or $results -cnotcontains 'ok prepare.entry.composed_listener_running' -or
    $results -cnotcontains 'ok prepare.entry.composed_listener_running_relaunch' -or
    $results -cnotcontains 'ok prepare.entry.capture_marker_missing' -or $results -cnotcontains 'ok prepare.entry.capture_marker_true' -or
    $results -cnotcontains 'ok prepare.entry.capture_marker_empty' -or $results -cnotcontains 'ok prepare.entry.capture_marker_null' -or
    $results -cnotcontains 'ok prepare.entry.capture_marker_string' -or $results -cnotcontains 'ok prepare.entry.ready_unlisted_listener_field' -or
    $results -cnotcontains 'ok prepare.entry.ready_listener_trailing_text' -or
    $results -cnotcontains 'ok pair.fixed_messages' -or $results -cnotcontains 'ok qualification.contract' -or
    $results -cnotcontains 'ok qualification.prepare.stop_failure' -or
    $results -cnotcontains 'ok seed.destination' -or $results -cnotcontains 'ok seed.reparse_refused' -or
    $results -cnotcontains 'ok seed.changed_refused' -or $results -cnotcontains 'ok seed.settings_apply_bounded' -or
    $results -cnotcontains 'ok seed.wrong_model_refused' -or $results -cnotcontains 'ok seed.bytes_not_network_proof' -or
    $results -cnotcontains 'ok seed.relaunch_selection' -or $results -cnotcontains 'ok workspace.seed_destination_bounds' -or
    $results -cnotcontains 'ok seed.case.seed_collision' -or $results -cnotcontains 'ok seed.case.seed_short' -or
    $results -cnotcontains 'ok seed.case.seed_bad_image' -or $results -cnotcontains 'ok seed.case.seed_settings_bad' -or
    $results -cnotcontains 'ok seed.case.seed_settings_stray' -or $results -cnotcontains 'ok seed.case.seed_settings_bom' -or
    $results -cnotcontains 'ok qualification.prepare.settings_stray' -or
    $results -cnotcontains 'ok seed.case.seed_settings_exists' -or $results -cnotcontains 'ok seed.case.seed_settings_tamper' -or
    $results -cnotcontains 'ok seed.guard_lifetime' -or
    $results -cnotcontains 'ok seed.case.seed_full_refused' -or
    $results -cnotcontains 'ok workspace.seed_file_collision' -or $results -cnotcontains 'ok seed.case.seed_bytes_exact' -or
    $results -cnotcontains 'ok seed.settings_reply_status' -or $results -cnotcontains 'ok seed.settings_reply_message_missing' -or
    $results -cnotcontains 'ok seed.settings_reply_message_non_string' -or
    $results -cnotcontains 'ok qualification.files' -or $results -cnotcontains 'ok qualification.prepare' -or
    $results -cnotcontains 'ok qualification.files.archive_diagnostic_pin_or_staging' -or
    $results -cnotcontains 'ok qualification.files.archive_diagnostic_url' -or $results -cnotcontains 'ok qualification.files.archive_diagnostic_transport' -or
    $results -cnotcontains 'ok qualification.files.archive_diagnostic_http_status' -or
    $results -cnotcontains 'ok qualification.files.archive_diagnostic_http_unknown' -or
    $results -cnotcontains 'ok qualification.files.archive_diagnostic_redirect_refused' -or
    $results -cnotcontains 'ok qualification.files.archive_diagnostic_size' -or $results -cnotcontains 'ok qualification.files.archive_diagnostic_digest' -or
    $results -cnotcontains 'ok qualification.files.archive_diagnostic_retention' -or
    $results -cnotcontains 'ok qualification.files.archive_redirects' -or $results -cnotcontains 'ok qualification.files.installer_redirect_refused' -or
    $results -cnotcontains 'ok qualification.prepare.entry' -or $results -cnotcontains 'ok qualification.prepare.trusted_acquisition' -or
    $results -cnotcontains 'ok qualification.prepare.sanitized_evidence' -or $results -cnotcontains 'ok qualification.prepare.loader_boundary' -or
    $results -cnotcontains 'ok qualification.prepare.checkout_worker' -or $results -cnotcontains 'ok qualification.prepare.composed_acquisition' -or
    $results -cnotcontains 'ok qualification.prepare.composed_projection' -or
    $results -cnotcontains 'ok prepare.model_acquisition_order' -or $results -cnotcontains 'ok prepare.model_failure_no_launch' -or
    $results -cnotcontains 'ok prepare.seeded_composed_success' -or $results -cnotcontains 'ok prepare.seeded_expired' -or
    $results -cnotcontains 'ok prepare.seeded_cleanup' -or $results -cnotcontains 'ok prepare.readiness_limits_unchanged' -or
    $results -cnotcontains 'ok prepare.entry.model_failure_canaries' -or $results -cnotcontains 'ok prepare.entry.composed_seed_identity' -or
    $results -cnotcontains 'ok prepare.entry.unverified_seed' -or
    $results -cnotcontains 'ok prepare.entry.untyped_seed' -or $results -cnotcontains 'ok prepare.entry.cleanup_blocked' -or
    $results -cnotcontains 'ok prepare.entry.composed_seed_path_wrong' -or $results -cnotcontains 'ok prepare.entry.composed_seed_path_missing' -or
    $results -cnotcontains 'ok prepare.entry.composed_seed_path_reparse' -or
    $results -cnotcontains 'ok prepare.entry.composed_seed_path_short' -or
    $results -cnotcontains 'ok prepare.entry.model_wrong_error_family' -or $results -cnotcontains 'ok prepare.seeded_stdout_framing' -or
    $results -cnotcontains 'ok prepare.entry.composed_unverified_seed' -or $results -cnotcontains 'ok prepare.entry.composed_untyped_seed' -or
    $results -cnotcontains 'ok prepare.entry.composed_ready_launch_setup' -or $results -cnotcontains 'ok prepare.entry.composed_ready_launch' -or
    $results -cnotcontains 'ok prepare.entry.composed_ready_status_exit' -or $results -cnotcontains 'ok prepare.entry.composed_ready_status_unknown' -or
    $results -cnotcontains 'ok prepare.entry.composed_ready_reply' -or $results -cnotcontains 'ok prepare.entry.composed_ready_expired' -or
    $results -cnotcontains 'ok prepare.entry.composed_ready_reply_error' -or $results -cnotcontains 'ok prepare.entry.ready_unlisted_field' -or
    $results -cnotcontains 'ok prepare.entry.composed_ready_reply_uninstalled' -or $results -cnotcontains 'ok prepare.entry.composed_ready_reply_unknown' -or
    $results -cnotcontains 'ok prepare.entry.composed_startup_recovers' -or $results -cnotcontains 'ok prepare.entry.composed_startup_expires' -or
    $results -cnotcontains 'ok prepare.entry.composed_startup_transport' -or $results -cnotcontains 'ok prepare.entry.composed_startup_mismatch' -or
    $results -cnotcontains 'ok prepare.entry.composed_startup_unknown' -or $results -cnotcontains 'ok prepare.entry.composed_startup_nul' -or
    $results -cnotcontains 'ok prepare.entry.composed_startup_json' -or $results -cnotcontains 'ok prepare.entry.composed_startup_multiple_json' -or
    $results -cnotcontains 'ok prepare.entry.composed_startup_wrong_protocol' -or $results -cnotcontains 'ok prepare.entry.composed_startup_wrong_status' -or
    $results -cnotcontains 'ok prepare.entry.composed_startup_wrong_message' -or $results -cnotcontains 'ok prepare.entry.composed_startup_wrong_exit' -or
    $results -cnotcontains 'ok prepare.entry.ready_unlisted_code' -or
    $results -cnotcontains 'ok prepare.entry.composed_capture_recovers' -or $results -cnotcontains 'ok prepare.entry.composed_capture_expires' -or
    $results -cnotcontains 'ok prepare.entry.composed_capture_recording' -or $results -cnotcontains 'ok prepare.entry.composed_capture_transcribing' -or
    $results -cnotcontains 'ok prepare.entry.composed_capture_unknown_then_recording' -or
    $results -cnotcontains 'ok prepare.entry.composed_capture_unlisted' -or $results -cnotcontains 'ok prepare.entry.composed_capture_pid' -or
    $results -cnotcontains 'ok prepare.entry.composed_capture_model_error' -or $results -cnotcontains 'ok prepare.entry.ready_unlisted_capture_state' -or
    $results -cnotcontains 'ok prepare.entry.ready_exit_overflow' -or $results -cnotcontains 'ok prepare.entry.ready_exit_three' -or
    $results -cnotcontains 'ok prepare.entry.ready_exit_legacy' -or $results -cnotcontains 'ok prepare.entry.ready_exit_max' -or
    $results -cnotcontains 'ok prepare.entry.ready_unlisted_state' -or $results -cnotcontains 'ok prepare.entry.ready_trailing_text' -or
    $results -cnotcontains 'ok qualification.selection.refusal' -or
    $results -cnotcontains 'ok qualification.selection.published_empty_tag' -or
    $results -cnotcontains 'ok qualification.selection.protected_main' -or $results -cnotcontains 'ok qualification.selection.release_exclusion') {
    throw 'FAIL runner.test_registration (expected fixture reports were absent)'
}
$cleanupReports = @('pair.cleanup_full_entry') +
    @('path', 'programs_readonly', 'menu_readonly', 'original_delete', 'normalized_delete', 'unexpected_dir', 'readonly_file', 'reparse' |
        ForEach-Object { "prepare.shell_$_" }) +
    @('prepare.entry.cleanup_shell_attrs', 'prepare.entry.cleanup_shell_prior', 'prepare.entry.cleanup_shell_forged',
        'prepare.entry.composed_shell_existing_leaf') +
    @('root', 'nested', 'throws', 'unlisted', 'prior', 'forged', 'unknown_part', 'multiple' |
        ForEach-Object { "prepare.entry.cleanup_residue_$_" }) +
    @('missing', 'empty', 'normal', 'reparse_root', 'reparse_child', 'budget', 'inaccessible' |
        ForEach-Object { "prepare.entry.cleanup_observation_$_" }) +
    @('stop', 'processes', 'files', 'job', 'first_failure', 'prior_failure' | ForEach-Object { "qualification.prepare.cleanup_$_" }) +
    @('readonly', 'reason_classes', 'forwarding', 'rejects_unlisted', 'exact_streams', 'prior_failure',
        'forward_stop', 'forward_processes', 'forward_files', 'forward_job',
        'reject_0', 'reject_1', 'reject_2', 'reject_3', 'reject_root', 'missing_root' |
        ForEach-Object { "prepare.entry.cleanup_$_" }) +
    @('path_not_found', 'file_not_found', 'cant_access', 'delete_pending', 'invalid_name', 'invalid_parameter', 'io_generic', 'io_other', 'non_io' |
        ForEach-Object { "prepare.entry.cleanup_reject_root_$_" }) +
    @('access_type', 'access_hresult', 'sharing_hresult', 'not_empty_hresult', 'long_type', 'long_hresult', 'path_type', 'path_hresult',
        'file_type', 'file_hresult', 'cant_access', 'delete_pending', 'invalid_name', 'invalid_parameter', 'io_generic', 'io_generic_default',
        'io_other', 'wrong_delete_pending', 'cancelled', 'argument', 'argument_null', 'other', 'sharing_non_io', 'io_generic_non_io' |
        ForEach-Object { "prepare.entry.cleanup_reason_$_" })
foreach ($report in $cleanupReports) {
    if ($results -cnotcontains "ok $report") { throw "FAIL runner.test_registration (missing $report)" }
}
$speechFixture = @(& python -I -B (Join-Path $PSScriptRoot 'hex_prepare_speech_self_test.py'))
if ($LASTEXITCODE -ne 0 -or $speechFixture -cnotcontains 'ok qualification.prepare.speech_normalization') {
    throw 'FAIL qualification.prepare.speech_normalization'
}
$speechFixture
'ok runner.test_registration'
