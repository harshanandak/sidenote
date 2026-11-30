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
$ready = Read-HexQualificationContract $prepare 'prepare' $source
$pair = Read-HexQualificationContract $full 'full' $source
if ($ready.Contains('probe') -or $pair.probe.artifact_id -ne 2 -or $pair.public_speech.license -cne 'CC-BY-4.0') {
    throw 'FAIL qualification.contract.accepted_shape'
}
Assert-ContractRefused prepare_as_full 'Invalid Hex reply property: artifact_id|Invalid Hex reply property: toolchain' {
    Read-HexQualificationContract $prepare 'full' $source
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
    Read-HexQualificationContract ('{"mode":"full",' + $full.TrimStart().Substring(1)) 'full' $source
}

foreach ($case in @(
    @('unknown_candidate', 'qualification.candidate.version', { $bad.candidate.version = '0.0.0-dev-1779' }),
    @('unknown_arch', 'qualification.target', { $bad.target = 'windows_aarch64' }),
    @('mutable_ref', 'Invalid immutable producer identity: sidenote', { $bad.sidenote.source_commit = 'refs/heads/main' }),
    @('mutable_toolchain', 'Invalid immutable producer identity: probe', { $bad.probe.toolchain = 'latest' }),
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
    @('producer_features', 'Invalid producer feature: sidenote', { $bad.sidenote.features = @('dev', 'dev') }),
    @('producer_size', 'Producer file exceeds its size cap', { $bad.sidenote.bytes = 513MB }),
    @('producer_artifact', 'Invalid producer integer: sidenote.artifact_id', { $bad.sidenote.artifact_id = 0 }),
    @('probe_identity', 'Invalid Hex reply property: sha256', { $null = $bad.probe.Remove('sha256') })
)) {
    $name, $reason, $edit = $case
    $bad = $full | ConvertFrom-Json -AsHashtable
    $null = & $edit
    Assert-ContractRefused $name $reason { Read-HexQualificationContract ($bad | ConvertTo-Json -Depth 8) 'full' $source }
}
foreach ($name in $pins.required_capabilities.Keys) {
    $bad = $full | ConvertFrom-Json -AsHashtable
    $null = $bad.required_capabilities.Remove($name)
    Assert-ContractRefused "capability_requirement.$name" 'Missing manifest property: qualification.required_capabilities' {
        Read-HexQualificationContract ($bad | ConvertTo-Json -Depth 8) 'full' $source
    }
}
$bad = $full | ConvertFrom-Json -AsHashtable
$bad.required_capabilities.reconciliation = 'ready'
Assert-ContractRefused reconciliation_rule 'qualification.required_capabilities.reconciliation' {
    Read-HexQualificationContract ($bad | ConvertTo-Json -Depth 8) 'full' $source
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
        $deadline = if ($fault -eq 'timeout') { 1 } else { 120000 }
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
} finally {
    [IO.File]::Delete($path)
    [IO.Directory]::Delete($folder)
}

'ok qualification.contract'
