#Requires -Version 7.2
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'hex_qualification_inputs.ps1')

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
Assert-ContractRefused prepare_as_full 'qualification.mode' {
    Read-HexQualificationContract $prepare 'full' $source $expectedProducers
}
Assert-ContractRefused missing_expected_producers 'independent producer expectations' {
    Read-HexQualificationContract $full 'full' $source
}
$badExpected = $expectedProducers | ConvertFrom-Json -AsHashtable
$badExpected.probe.sha256 = 'latest'
Assert-ContractRefused expected_producer_identity 'Invalid immutable producer identity: probe' {
    Read-HexQualificationContract $full 'full' $source ($badExpected | ConvertTo-Json -Depth 8)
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

function Write-QualificationFixture([string]$Name, [string]$Content) {
    $bytes = [Text.Encoding]::UTF8.GetBytes($Content)
    [IO.File]::WriteAllBytes((Join-Path $folder $Name), $bytes)
    @{ bytes = $bytes.Length; sha256 = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($bytes)).ToLowerInvariant() }
}

$folder = [IO.Directory]::CreateDirectory((Join-Path $env:RUNNER_TEMP ([guid]::NewGuid()))).FullName
$path = Join-Path $folder 'synthetic'
[byte[]]$body = [Text.Encoding]::UTF8.GetBytes('sample')
$artifact = @{
    target = 'fixture'; kind = 'bytes'; url = 'https://example.invalid/frozen'
    bytes = $body.Length; sha256 = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($body)).ToLowerInvariant()
}
try {
    Assert-ContractRefused missing_file 'Missing qualification file: HexSetup.exe' {
        Assert-HexQualificationInputs $prepare 'prepare' $source $folder
    }
    $send = {
        param($request, $token)
        if ($request.RequestUri.AbsoluteUri -cne $artifact.url -or !$token.CanBeCanceled) { throw 'Invalid request fixture.' }
        if ($fault -eq 'timeout') {
            if (!$token.WaitHandle.WaitOne(1000)) { throw 'Download timer did not fire.' }
            $token.ThrowIfCancellationRequested()
        }
        $reply = [Net.Http.HttpResponseMessage]::new([Net.HttpStatusCode]::OK)
        $reply.RequestMessage = $request
        $reply.Content = [Net.Http.ByteArrayContent]::new($body)
        switch ($fault) {
            'redirect' { $reply.StatusCode = [Net.HttpStatusCode]::Found; $reply.Headers.Location = [uri]'https://example.invalid/other' }
            'wrong_url' { $request.RequestUri = [uri]'https://example.invalid/other' }
            'size' { $reply.Content.Headers.ContentLength = $artifact.bytes + 1 }
            'hash' { $reply.Content = [Net.Http.ByteArrayContent]::new([Text.Encoding]::UTF8.GetBytes('change')) }
        }
        $reply
    }
    foreach ($case in @(
        @('redirect', 'exact URL'), @('wrong_url', 'exact URL'), @('size', 'Content-Length mismatch'),
        @('hash', 'SHA-256 mismatch'), @('timeout', 'canceled')
    )) {
        $fault, $reason = $case
        $deadline = if ($fault -eq 'timeout') { 250 } else { 120000 }
        Assert-ContractRefused "download_$fault" $reason {
            Read-HexPinnedDownload $artifact $path $send { throw 'Unverified content reached its consumer.' } -Keep -TimeoutMs $deadline
        }
        if ([IO.File]::Exists($path)) { throw "FAIL qualification.contract.download_$fault (partial file retained)" }
    }
    $fault = ''
    Read-HexPinnedDownload $artifact $path $send -Keep
    Assert-HexQualificationFile $folder 'synthetic' $artifact
    [IO.File]::WriteAllText($path, 'too long')
    Assert-ContractRefused file_size 'Qualification file size mismatch' { Assert-HexQualificationFile $folder 'synthetic' $artifact }
    [IO.File]::WriteAllText($path, 'change')
    Assert-ContractRefused file_hash 'Qualification file SHA-256 mismatch' { Assert-HexQualificationFile $folder 'synthetic' $artifact }

    $filePins = Get-HexQualificationPins
    $speech = $filePins.public_speech
    $baselinePath = Join-Path $folder 'synthetic-baseline.json'
    @{
        dataset_revision = $speech.dataset_revision; archive_url = $speech.archive_url; normalized_wav_sha256 = $speech.sha256
    } | ConvertTo-Json | Set-Content -LiteralPath $baselinePath
    Assert-ContractRefused missing_baseline_provenance 'Invalid Hex reply property: archive_member' {
        Read-HexQualificationSpeech $baselinePath
    }

    foreach ($name in @($filePins.hex_files.Keys)) {
        $filePins.hex_files[$name] = Write-QualificationFixture $name $name
    }
    $audio = Write-QualificationFixture 'public-audio.wav' 'synthetic speech fixture'
    $speech.bytes = $audio.bytes
    $speech.sha256 = $audio.sha256
    $localPinsJson = $filePins | ConvertTo-Json -Depth 8
    function Get-HexQualificationPins { $localPinsJson | ConvertFrom-Json -AsHashtable }
    $stagedPrepare = $prepare | ConvertFrom-Json -AsHashtable
    $stagedFull = $full | ConvertFrom-Json -AsHashtable
    foreach ($staged in $stagedPrepare, $stagedFull) {
        $staged.hex_files = $filePins.hex_files
        $staged.public_speech = $speech
    }
    $null = Assert-HexQualificationInputs ($stagedPrepare | ConvertTo-Json -Depth 8) 'prepare' $source $folder
    'ok qualification.contract.inputs_prepare_pass'
    foreach ($producer in @(@('sidenote', 'sidenote.exe'), @('probe', 'public-probe.exe'))) {
        $name, $fileName = $producer
        $identity = Write-QualificationFixture $fileName $name
        $stagedFull[$name].bytes = $identity.bytes
        $stagedFull[$name].sha256 = $identity.sha256
    }
    $frozenFiles = @{ sidenote = $stagedFull.sidenote; probe = $stagedFull.probe } | ConvertTo-Json -Depth 8
    $stagedJson = $stagedFull | ConvertTo-Json -Depth 8
    $null = Assert-HexQualificationInputs $stagedJson 'full' $source $folder $frozenFiles
    'ok qualification.contract.inputs_full_pass'
    Assert-HexQualificationInstalledImages $folder
    'ok qualification.contract.installed_images_pass'

    $exe = Join-Path $folder 'hex.exe'
    $console = Join-Path $folder 'hex.com'
    $consoleBytes = [IO.File]::ReadAllBytes($console)
    [IO.File]::Delete($console)
    Assert-ContractRefused installed_console_missing 'Missing qualification file: hex.com' { Assert-HexQualificationInstalledImages $folder }
    [IO.File]::WriteAllBytes($console, [IO.File]::ReadAllBytes($exe))
    [IO.File]::WriteAllBytes($exe, $consoleBytes)
    Assert-ContractRefused installed_images_swapped 'SHA-256 mismatch: hex.exe' { Assert-HexQualificationInstalledImages $folder }
    [IO.File]::Delete((Join-Path $folder 'public-probe.exe'))
    Assert-ContractRefused producer_file_missing 'Missing qualification file: public-probe.exe' {
        Assert-HexQualificationInputs $stagedJson 'full' $source $folder $frozenFiles
    }
    $null = Write-QualificationFixture 'public-probe.exe' 'probe'
    $replacement = Write-QualificationFixture 'sidenote.exe' 'replaced'
    Assert-ContractRefused producer_file_mismatch 'SHA-256 mismatch: sidenote.exe' {
        Assert-HexQualificationInputs $stagedJson 'full' $source $folder $frozenFiles
    }
    $stagedFull.sidenote.sha256 = $replacement.sha256
    Assert-ContractRefused producer_replacement_with_matching_file 'qualification.sidenote.sha256' {
        Assert-HexQualificationInputs ($stagedFull | ConvertTo-Json -Depth 8) 'full' $source $folder $frozenFiles
    }
} finally {
    foreach ($file in [IO.Directory]::GetFiles($folder)) { [IO.File]::Delete($file) }
    [IO.Directory]::Delete($folder)
}

'ok qualification.contract'
