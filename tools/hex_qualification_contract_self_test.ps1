#Requires -Version 7.2
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'hex_qualification_contract.ps1')

function Assert-ContractRefused([string]$Name, [string]$Expected, [scriptblock]$Action) {
    try { $null = & $Action }
    catch {
        if ($_.Exception.Message -cnotmatch $Expected) { throw "FAIL qualification.contract.$Name (wrong refusal): $_" }
        return "ok qualification.contract.$Name"
    }
    throw "FAIL qualification.contract.$Name (accepted)"
}

$source = 'a' * 40
$pins = Get-HexQualificationPins
$pins.mode = 'prepare'
$pins.sidenote = @{ source_commit = $source }
$prepare = $pins | ConvertTo-Json -Depth 8
$pins.mode = 'full'
$null = $pins.Remove('hex_model')
$pins.sidenote += @{ toolchain = '1.95.0-x86_64-pc-windows-gnu'; features = @('dev', 'asr-runtime')
    artifact_id = 1; bytes = 5; sha256 = 'b' * 64 }
$pins.probe = @{ source_commit = 'c' * 40; toolchain = '10.0.100'; features = @()
    artifact_id = 2; bytes = 7; sha256 = 'd' * 64 }
$pins.required_capabilities = @{ public_input = $true; listener = $true; reconciliation = 'pre_adoption_safe_rejection'
    network_control = $true; update_suppression_witness = $true }
$full = $pins | ConvertTo-Json -Depth 8
$expectedProducers = @{ sidenote = $pins.sidenote; probe = $pins.probe } | ConvertTo-Json -Depth 8
$ready = Read-HexQualificationContract $prepare 'prepare' $source
$pair = Read-HexQualificationContract $full 'full' $source $expectedProducers
if ($ready.Contains('probe') -or $pair.probe.artifact_id -ne 2 -or $pair.public_speech.license -cne 'CC-BY-4.0') {
    throw 'FAIL qualification.contract.accepted_shape'
}
$expectedModel = [ordered]@{
    target = 'hex_model'; kind = 'gguf'; id = 'parakeet_unified_en'
    filename = 'parakeet-unified-en-0.6b-Q8_0.gguf'; bytes = 731357568L
    sha256 = '4b50b6dd862bf6e346929aaf4f5eaacec003bfa3f56462d6c874b41ef2f38795'
    repository = 'handy-computer/parakeet-unified-en-0.6b-gguf'
    revision = '7e948f21b7bdbac698d3318db9d350f1096f3b6c'
    url = 'https://huggingface.co/handy-computer/parakeet-unified-en-0.6b-gguf/resolve/' +
        '7e948f21b7bdbac698d3318db9d350f1096f3b6c/parakeet-unified-en-0.6b-Q8_0.gguf'
}
Assert-HexManifest (Read-ProofJson (ConvertTo-Json -InputObject $ready.hex_model -Depth 4)) $expectedModel 'hex_model'
$fullKeys = 'candidate,target,installer_url,hex_files,public_speech,mode,sidenote,probe,required_capabilities'
if (($pair.Keys -join ',') -cne $fullKeys) { throw 'FAIL qualification.contract.full_model_less_shape' }
$withModel = $full | ConvertFrom-Json -AsHashtable
$withModel.hex_model = $expectedModel
Assert-ContractRefused full_unexpected_model '\AUnexpected or duplicate property in manifest: qualification\z' {
    Read-HexQualificationContract ($withModel | ConvertTo-Json -Depth 8) 'full' $source $expectedProducers
}
foreach ($key in $expectedModel.Keys) {
    $edited = $prepare | ConvertFrom-Json -AsHashtable
    $edited.hex_model[$key] = if ($key -ceq 'bytes') { $expectedModel.bytes + 1 } else { $expectedModel[$key] + '-changed' }
    Assert-ContractRefused "model_changed_$key" ("\A" + [regex]::Escape("Candidate manifest mismatch: qualification.hex_model.$key") + "\z") {
        Read-HexQualificationContract ($edited | ConvertTo-Json -Depth 8) 'prepare' $source
    }
}
$edited = $prepare | ConvertFrom-Json -AsHashtable
$null = $edited.Remove('hex_model')
Assert-ContractRefused model_missing '\AMissing manifest property: qualification\z' {
    Read-HexQualificationContract ($edited | ConvertTo-Json -Depth 8) 'prepare' $source
}
'ok model.pin_exact'
$baselineSource = Join-Path $PSScriptRoot '../src/core/meeting_router/production/fleurs_english_baseline.json'
$published = Get-Content -LiteralPath $baselineSource -Raw | ConvertFrom-Json -AsHashtable
foreach ($record in $ready, $pair) {
    $publicSpeech = $record.public_speech
    if ($publicSpeech.archive_bytes -ne $published.archive_bytes -or $publicSpeech.archive_sha256 -cne $published.archive_sha256 -or
        $publicSpeech.sha256 -cne $published.normalized_wav_sha256 -or $publicSpeech.bytes -ge $publicSpeech.archive_bytes) {
        throw "FAIL qualification.contract.archive_pin_$($record.mode)"
    }
    "ok qualification.contract.archive_pin_$($record.mode)"
}
foreach ($mode in 'prepare', 'full') {
    $submission = if ($mode -ceq 'prepare') { $prepare } else { $full }
    $producerInput = if ($mode -ceq 'full') { $expectedProducers }
    foreach ($case in @(
        @('revision', 'dataset_revision', ('f' * 40)), @('url', 'archive_url', 'https://example.invalid/other'),
        @('bytes', 'archive_bytes', ($published.archive_bytes + 1)), @('digest', 'archive_sha256', ('f' * 64))
    )) {
        $name, $field, $changedValue = $case
        $changed = $submission | ConvertFrom-Json -AsHashtable
        $changed.public_speech[$field] = $changedValue
        Assert-ContractRefused "archive_${mode}_changed_$name" "qualification.public_speech.$field" {
            Read-HexQualificationContract ($changed | ConvertTo-Json -Depth 8) $mode $source $producerInput
        }
    }
    foreach ($field in 'archive_bytes', 'archive_sha256') {
        $changed = $submission | ConvertFrom-Json -AsHashtable
        $null = $changed.public_speech.Remove($field)
        Assert-ContractRefused "archive_${mode}_missing_$field" 'Missing manifest property: qualification.public_speech' {
            Read-HexQualificationContract ($changed | ConvertTo-Json -Depth 8) $mode $source $producerInput
        }
    }
}
Assert-ContractRefused prepare_as_full 'qualification.mode' {
    $wrongMode = $prepare | ConvertFrom-Json
    $wrongMode.PSObject.Properties.Remove('hex_model')
    Read-HexQualificationContract ($wrongMode | ConvertTo-Json -Depth 8) 'full' $source $expectedProducers
}
Assert-ContractRefused missing_expected_producers 'independent producer expectations' {
    Read-HexQualificationContract $full 'full' $source
}
$badExpected = $expectedProducers | ConvertFrom-Json -AsHashtable
$badExpected.probe.sha256 = 'latest'
Assert-ContractRefused expected_producer_identity 'Invalid immutable producer identity: probe' {
    Read-HexQualificationContract $full 'full' $source ($badExpected | ConvertTo-Json -Depth 8)
}
$floatingSubmission = $full | ConvertFrom-Json -AsHashtable
$floatingSubmission.probe.toolchain = '10.0.100-latest'
$floatingJson = $floatingSubmission | ConvertTo-Json -Depth 8
Assert-ContractRefused floating_submitted_toolchain 'qualification.probe.toolchain' {
    Read-HexQualificationContract $floatingJson 'full' $source $expectedProducers
}
$floatingExpected = $expectedProducers | ConvertFrom-Json -AsHashtable
$floatingExpected.probe.toolchain = $floatingSubmission.probe.toolchain
Assert-ContractRefused floating_expected_and_submitted_toolchain 'Invalid immutable producer identity: probe' {
    Read-HexQualificationContract $floatingJson 'full' $source ($floatingExpected | ConvertTo-Json -Depth 8)
}
Assert-ContractRefused full_as_prepare 'Candidate manifest mismatch: qualification.mode' {
    Read-HexQualificationContract $full 'prepare' $source
}
$bad = $full | ConvertFrom-Json -AsHashtable
$bad.mode = 'prepare'
$bad.sidenote = @{ source_commit = $source }
Assert-ContractRefused prepare_with_full_fields 'Unexpected or duplicate property' {
    Read-HexQualificationContract ($bad | ConvertTo-Json -Depth 8) 'prepare' $source
}
Assert-ContractRefused duplicate_key 'Duplicate Hex proof JSON property' {
    Read-HexQualificationContract ('{"mode":"full",' + $full.TrimStart().Substring(1)) 'full' $source $expectedProducers
}

foreach ($case in @(
    @('unknown_candidate', 'qualification.candidate.version', { $bad.candidate.version = '0.0.0-dev-1779' }),
    @('unknown_arch', 'qualification.target', { $bad.target = 'windows_aarch64' }),
    @('mutable_ref', 'qualification.sidenote.source_commit', { $bad.sidenote.source_commit = 'refs/heads/main' }),
    @('mutable_toolchain', 'qualification.probe.toolchain', { $bad.probe.toolchain = 'latest' }),
    @('missing_key', 'Missing manifest property: qualification', { $null = $bad.Remove('installer_url') }),
    @('extra_key', 'Unexpected or duplicate property', { $bad.result = 'success' }),
    @('producer_extra_key', 'Unexpected or duplicate property', { $bad.probe.run = 7 }),
    @('hex_identity', 'qualification.candidate.publish_run', { $bad.candidate.publish_run++ }),
    @('installer_url', 'qualification.installer_url', { $bad.installer_url = 'https://example.invalid/latest' }),
    @('swapped_images', 'qualification.hex_files.hex', {
        $bad.hex_files['hex.exe'], $bad.hex_files['hex.com'] = $bad.hex_files['hex.com'], $bad.hex_files['hex.exe']
    }),
    @('public_provenance', 'Missing manifest property: qualification.public_speech', { $null = $bad.public_speech.Remove('license') }),
    @('public_attribution', 'qualification.public_speech.attribution', { $bad.public_speech.attribution = '' }),
    @('public_tuple', 'qualification.public_speech.archive_member', { $bad.public_speech.archive_member = 'test/other.wav' }),
    @('public_hash', 'qualification.public_speech.sha256', { $bad.public_speech.sha256 = 'f' * 64 }),
    @('producer_identity', 'qualification.sidenote.source_commit', { $bad.sidenote.source_commit = 'e' * 40 }),
    @('producer_features', 'qualification.sidenote.features', { $bad.sidenote.features = @('dev', 'dev') }),
    @('producer_size', 'qualification.sidenote.bytes', { $bad.sidenote.bytes = 513MB }),
    @('producer_artifact', 'qualification.sidenote.artifact_id', { $bad.sidenote.artifact_id = 0 }),
    @('probe_identity', 'Missing manifest property: qualification.probe', { $null = $bad.probe.Remove('sha256') }),
    @('changed_producer_artifact_id', 'qualification.sidenote.artifact_id', { $bad.sidenote.artifact_id = 42 }),
    @('changed_probe_source', 'qualification.probe.source_commit', { $bad.probe.source_commit = 'e' * 40 })
)) {
    $name, $reason, $edit = $case
    $bad = $full | ConvertFrom-Json -AsHashtable
    $null = & $edit
    Assert-ContractRefused $name $reason {
        Read-HexQualificationContract ($bad | ConvertTo-Json -Depth 8) 'full' $source $expectedProducers
    }
}
foreach ($name in $pins.required_capabilities.Keys) {
    $bad = $full | ConvertFrom-Json -AsHashtable
    $null = $bad.required_capabilities.Remove($name)
    Assert-ContractRefused "capability_requirement.$name" 'Missing manifest property: qualification.required_capabilities' {
        Read-HexQualificationContract ($bad | ConvertTo-Json -Depth 8) 'full' $source $expectedProducers
    }
}
$bad = $full | ConvertFrom-Json -AsHashtable
$bad.required_capabilities.reconciliation = 'ready'
Assert-ContractRefused reconciliation_rule 'qualification.required_capabilities.reconciliation' {
    Read-HexQualificationContract ($bad | ConvertTo-Json -Depth 8) 'full' $source $expectedProducers
}

$speech = $pins.public_speech
$baseline = @{
    dataset_revision = $speech.dataset_revision; archive_url = $speech.archive_url; normalized_wav_sha256 = $speech.sha256
    archive_bytes = $speech.archive_bytes; archive_sha256 = $speech.archive_sha256
}
$baselinePath = Join-Path $env:RUNNER_TEMP ("hex-qualification-baseline-" + [guid]::NewGuid().ToString('N') + '.json')
try {
    [IO.File]::WriteAllText($baselinePath, ($baseline | ConvertTo-Json))
    Assert-ContractRefused missing_baseline_provenance 'Invalid Hex reply property: archive_member' {
        Read-HexQualificationSpeech $baselinePath
    }
    $baseline.archive_member = $speech.archive_member
    foreach ($case in @(
        @('missing_size', 'property: archive_bytes', { $null = $badBaseline.Remove('archive_bytes') }),
        @('null_size', 'property: archive_bytes', { $badBaseline.archive_bytes = $null }),
        @('string_size', 'property: archive_bytes', { $badBaseline.archive_bytes = '6' }),
        @('fractional_size', 'Invalid frozen speech archive size', { $badBaseline.archive_bytes = 6.5 }),
        @('zero_size', 'Invalid frozen speech archive size', { $badBaseline.archive_bytes = 0 }),
        @('one_byte_over_cap', 'Invalid frozen speech archive size', { $badBaseline.archive_bytes = 512MB + 1 }),
        @('oversize', 'Invalid frozen speech archive size', { $badBaseline.archive_bytes = 513MB }),
        @('missing_digest', 'property: archive_sha256', { $null = $badBaseline.Remove('archive_sha256') }),
        @('null_digest', 'property: archive_sha256', { $badBaseline.archive_sha256 = $null }),
        @('malformed_digest', 'Invalid frozen speech archive SHA-256', { $badBaseline.archive_sha256 = 'latest' }),
        @('uppercase_digest', 'Invalid frozen speech archive SHA-256', { $badBaseline.archive_sha256 = 'A' * 64 }),
        @('zero_digest', 'Invalid frozen speech archive SHA-256', { $badBaseline.archive_sha256 = '0' * 64 })
    )) {
        $name, $reason, $edit = $case
        $badBaseline = $baseline.Clone()
        $null = & $edit
        [IO.File]::WriteAllText($baselinePath, ($badBaseline | ConvertTo-Json))
        Assert-ContractRefused "archive_baseline_$name" $reason { Read-HexQualificationSpeech $baselinePath }
    }
    $zeroRevision = '0' * 40
    $baseline.archive_url = $speech.archive_url.Replace($speech.dataset_revision, $zeroRevision)
    $baseline.dataset_revision = $zeroRevision
    [IO.File]::WriteAllText($baselinePath, ($baseline | ConvertTo-Json))
    Assert-ContractRefused zero_speech_revision 'Invalid frozen speech provenance' {
        Read-HexQualificationSpeech $baselinePath
    }
} finally { [IO.File]::Delete($baselinePath) }

'ok qualification.contract'
