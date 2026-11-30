#Requires -Version 7.2
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'hex_qualification_inputs.ps1')

function Assert-QualificationFilesRefused([string]$Name, [string]$Expected, [scriptblock]$Action) {
    try { $null = & $Action }
    catch {
        if ($_.Exception.Message -cnotmatch $Expected) { throw "FAIL qualification.files.$Name (wrong refusal): $_" }
        return "ok qualification.files.$Name"
    }
    throw "FAIL qualification.files.$Name (accepted)"
}

function Get-QualificationFixtureIdentity([byte[]]$Bytes) {
    $sha = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($Bytes)).ToLowerInvariant()
    @{ bytes = $Bytes.Length; sha256 = $sha }
}

function Write-QualificationFixture([string]$Name, [string]$Content) {
    $bytes = [Text.Encoding]::UTF8.GetBytes($Content)
    [IO.File]::WriteAllBytes((Join-Path $fixtureStage $Name), $bytes)
    Get-QualificationFixtureIdentity $bytes
}

$source = 'a' * 40
$pins = Get-HexQualificationPins
$pins.mode = 'prepare'
$pins.sidenote = @{ source_commit = $source }
$prepare = $pins | ConvertTo-Json -Depth 8

$fixtureRoot = [IO.Directory]::CreateDirectory((Join-Path $env:RUNNER_TEMP ([guid]::NewGuid().ToString('N')))).FullName
$fixtureParent = [IO.Directory]::CreateDirectory((Join-Path $fixtureRoot 'regular')).FullName
$fixtureStage = [IO.Directory]::CreateDirectory((Join-Path $fixtureParent 'stage')).FullName
$downloadPath = Join-Path $fixtureStage 'synthetic'
$sampleBytes = [Text.Encoding]::UTF8.GetBytes('sample')
$fixtureArtifact = Get-QualificationFixtureIdentity $sampleBytes
$fixtureArtifact.target = 'fixture'
$fixtureArtifact.kind = 'bytes'
$fixtureArtifact.url = 'https://example.invalid/frozen'
try {
    Assert-QualificationFilesRefused missing_file 'Missing qualification file: HexSetup.exe' {
        Assert-HexQualificationInputs $prepare 'prepare' $source $fixtureStage
    }
    $sendFixtureReply = {
        param($request, $token)
        if ($request.RequestUri.AbsoluteUri -cne $fixtureArtifact.url -or !$token.CanBeCanceled) { throw 'Invalid request fixture.' }
        if ($fixtureFault -eq 'timeout') {
            if (!$token.WaitHandle.WaitOne(1000)) { throw 'Download timer did not fire.' }
            $token.ThrowIfCancellationRequested()
        }
        $reply = [Net.Http.HttpResponseMessage]::new([Net.HttpStatusCode]::OK)
        $reply.RequestMessage = $request
        [byte[]]$responseBytes = if ($fixtureFault -eq 'hash') { [Text.Encoding]::UTF8.GetBytes('change') } else { $sampleBytes }
        $reply.Content = [Net.Http.ByteArrayContent]::new($responseBytes)
        switch ($fixtureFault) {
            'redirect' { $reply.StatusCode = [Net.HttpStatusCode]::Found; $reply.Headers.Location = [uri]'https://example.invalid/other' }
            'wrong_url' { $request.RequestUri = [uri]'https://example.invalid/other' }
            'size' { $reply.Content.Headers.ContentLength = $fixtureArtifact.bytes + 1 }
        }
        $reply
    }
    foreach ($case in @(
        @('redirect', 'exact URL'), @('wrong_url', 'exact URL'), @('size', 'Content-Length mismatch'),
        @('hash', 'SHA-256 mismatch'), @('timeout', 'canceled')
    )) {
        $fixtureFault, $reason = $case
        $deadline = if ($fixtureFault -eq 'timeout') { 250 } else { 120000 }
        Assert-QualificationFilesRefused "download_$fixtureFault" $reason {
            Read-HexPinnedDownload $fixtureArtifact $downloadPath $sendFixtureReply {
                throw 'Unverified content reached its consumer.'
            } -Keep -TimeoutMs $deadline
        }
        if ([IO.File]::Exists($downloadPath)) { throw "FAIL qualification.files.download_$fixtureFault (partial file retained)" }
    }
    $fixtureFault = ''
    Read-HexPinnedDownload $fixtureArtifact $downloadPath $sendFixtureReply -Keep
    Assert-HexQualificationFile $fixtureStage 'synthetic' $fixtureArtifact
    [IO.File]::WriteAllText($downloadPath, 'too long')
    Assert-QualificationFilesRefused file_size 'Qualification file size mismatch' {
        Assert-HexQualificationFile $fixtureStage 'synthetic' $fixtureArtifact
    }
    [IO.File]::WriteAllText($downloadPath, 'change')
    Assert-QualificationFilesRefused file_hash 'Qualification file SHA-256 mismatch' {
        Assert-HexQualificationFile $fixtureStage 'synthetic' $fixtureArtifact
    }

    $filePins = Get-HexQualificationPins
    foreach ($name in @($filePins.hex_files.Keys)) {
        $filePins.hex_files[$name] = Write-QualificationFixture $name $name
    }
    $audio = Write-QualificationFixture 'public-audio.wav' 'synthetic speech fixture'
    $filePins.public_speech.bytes = $audio.bytes
    $filePins.public_speech.sha256 = $audio.sha256
    $localPinsJson = $filePins | ConvertTo-Json -Depth 8
    function Get-HexQualificationPins { $localPinsJson | ConvertFrom-Json -AsHashtable }
    $stagedPrepare = $prepare | ConvertFrom-Json -AsHashtable
    $stagedPrepare.hex_files = $filePins.hex_files
    $stagedPrepare.public_speech = $filePins.public_speech
    $prepareJson = $stagedPrepare | ConvertTo-Json -Depth 8
    $null = Assert-HexQualificationInputs $prepareJson 'prepare' $source $fixtureStage
    'ok qualification.files.inputs_prepare_pass'

    $audioPath = Join-Path $fixtureStage 'public-audio.wav'
    $audioBytes = [IO.File]::ReadAllBytes($audioPath)
    [IO.File]::WriteAllText($audioPath, 'short')
    try {
        Assert-QualificationFilesRefused short_public_audio 'size mismatch: public-audio.wav' {
            Assert-HexQualificationInputs $prepareJson 'prepare' $source $fixtureStage
        }
    } finally { [IO.File]::WriteAllBytes($audioPath, $audioBytes) }

    $externalAudioPath = Join-Path $fixtureRoot 'external-audio.wav'
    [IO.File]::Move($audioPath, $externalAudioPath)
    try {
        $null = New-Item -ItemType SymbolicLink -Path $audioPath -Target $externalAudioPath
        Assert-QualificationFilesRefused linked_audio_leaf 'Reparse point in qualification path' {
            Assert-HexQualificationInputs $prepareJson 'prepare' $source $fixtureStage
        }
    } finally {
        [IO.File]::Delete($audioPath)
        [IO.File]::Move($externalAudioPath, $audioPath)
    }

    $stagedFull = $prepareJson | ConvertFrom-Json -AsHashtable
    $stagedFull.mode = 'full'
    $stagedFull.sidenote = @{ source_commit = $source; toolchain = '1.95.0-x86_64-pc-windows-gnu'; features = @('dev', 'asr-runtime')
        artifact_id = 1 }
    $stagedFull.probe = @{ source_commit = 'c' * 40; toolchain = '10.0.100'; features = @(); artifact_id = 2 }
    $stagedFull.required_capabilities = @{ public_input = $true; listener = $true; reconciliation = 'pre_adoption_safe_rejection'
        network_control = $true; update_suppression_witness = $true }
    foreach ($producer in @(@('sidenote', 'sidenote.exe'), @('probe', 'public-probe.exe'))) {
        $name, $fileName = $producer
        $identity = Write-QualificationFixture $fileName $name
        $stagedFull[$name].bytes = $identity.bytes
        $stagedFull[$name].sha256 = $identity.sha256
    }
    $frozenFiles = @{ sidenote = $stagedFull.sidenote; probe = $stagedFull.probe } | ConvertTo-Json -Depth 8
    $stagedJson = $stagedFull | ConvertTo-Json -Depth 8
    $null = Assert-HexQualificationInputs $stagedJson 'full' $source $fixtureStage $frozenFiles
    'ok qualification.files.inputs_full_pass'
    Assert-HexQualificationInstalledImages $fixtureStage
    'ok qualification.files.installed_images_pass'

    $junctionPath = Join-Path $fixtureRoot 'ancestor-junction'
    $null = New-Item -ItemType Junction -Path $junctionPath -Target $fixtureParent
    try {
        Assert-QualificationFilesRefused junction_in_image_ancestors 'Reparse point in qualification path' {
            Assert-HexQualificationInstalledImages (Join-Path $junctionPath 'stage')
        }
    } finally { [IO.Directory]::Delete($junctionPath) }

    $exe = Join-Path $fixtureStage 'hex.exe'
    $console = Join-Path $fixtureStage 'hex.com'
    $exeBytes = [IO.File]::ReadAllBytes($exe)
    $consoleBytes = [IO.File]::ReadAllBytes($console)
    try {
        [IO.File]::WriteAllBytes($console, $exeBytes)
        Assert-QualificationFilesRefused installed_console_digest 'SHA-256 mismatch: hex.com' {
            Assert-HexQualificationInstalledImages $fixtureStage
        }
        [IO.File]::Delete($console)
        Assert-QualificationFilesRefused installed_console_missing 'Missing qualification file: hex.com' {
            Assert-HexQualificationInstalledImages $fixtureStage
        }
        [IO.File]::WriteAllBytes($console, $exeBytes)
        [IO.File]::WriteAllBytes($exe, $consoleBytes)
        Assert-QualificationFilesRefused installed_images_swapped 'SHA-256 mismatch: hex.exe' {
            Assert-HexQualificationInstalledImages $fixtureStage
        }
    } finally {
        [IO.File]::WriteAllBytes($exe, $exeBytes)
        [IO.File]::WriteAllBytes($console, $consoleBytes)
    }

    [IO.File]::Delete((Join-Path $fixtureStage 'public-probe.exe'))
    Assert-QualificationFilesRefused producer_file_missing 'Missing qualification file: public-probe.exe' {
        Assert-HexQualificationInputs $stagedJson 'full' $source $fixtureStage $frozenFiles
    }
    $null = Write-QualificationFixture 'public-probe.exe' 'probe'
    $replacement = Write-QualificationFixture 'sidenote.exe' 'replaced'
    Assert-QualificationFilesRefused producer_file_mismatch 'SHA-256 mismatch: sidenote.exe' {
        Assert-HexQualificationInputs $stagedJson 'full' $source $fixtureStage $frozenFiles
    }
    $stagedFull.sidenote.sha256 = $replacement.sha256
    Assert-QualificationFilesRefused producer_replacement_with_matching_file 'qualification.sidenote.sha256' {
        Assert-HexQualificationInputs ($stagedFull | ConvertTo-Json -Depth 8) 'full' $source $fixtureStage $frozenFiles
    }
} finally {
    foreach ($file in [IO.Directory]::GetFiles($fixtureStage)) { [IO.File]::Delete($file) }
    [IO.Directory]::Delete($fixtureStage)
    [IO.Directory]::Delete($fixtureParent)
    [IO.Directory]::Delete($fixtureRoot)
}

'ok qualification.files'
