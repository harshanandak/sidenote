. (Join-Path $PSScriptRoot 'qualify_hex_artifacts_internal.ps1')

function Assert-ProofJsonNames([System.Text.Json.JsonElement]$Element) {
    if ($Element.ValueKind -eq 'Object') {
        $names = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
        foreach ($property in $Element.EnumerateObject()) {
            if (!$names.Add($property.Name)) { throw 'Duplicate Hex proof JSON property.' }
            Assert-ProofJsonNames $property.Value
        }
    } elseif ($Element.ValueKind -eq 'Array') {
        foreach ($value in $Element.EnumerateArray()) { Assert-ProofJsonNames $value }
    }
}

function Read-ProofJson([string]$Text) {
    if ($Text.StartsWith([char]0xfeff)) { throw 'Invalid Hex proof JSON BOM.' }
    $options = [System.Text.Json.JsonDocumentOptions]::new()
    $options.CommentHandling = [System.Text.Json.JsonCommentHandling]::Disallow
    $options.AllowTrailingCommas = $false
    $options.MaxDepth = 16
    try { $document = [System.Text.Json.JsonDocument]::Parse($Text, $options) }
    catch [System.Text.Json.JsonException] { throw 'Invalid Hex proof JSON.' }
    try {
        Assert-ProofJsonNames $document.RootElement
        $document.RootElement.Clone()
    } finally { $document.Dispose() }
}

function Get-HexJsonValue(
    [System.Text.Json.JsonElement]$Element, [string]$Name, [System.Text.Json.JsonValueKind[]]$Kind
) {
    $value = [System.Text.Json.JsonElement]::new()
    if ($Element.ValueKind -ne 'Object' -or !$Element.TryGetProperty($Name, [ref]$value) -or
        $value.ValueKind -notin $Kind) { throw "Invalid Hex reply property: $Name" }
    $value
}

function Assert-HexPairEvidence([string]$Path, $Candidate) {
    $file = [IO.File]::OpenRead($Path)
    try {
        if ($file.Length -gt 256KB) { throw 'Hex evidence exceeds 256 KiB.' }
        $bytes = [byte[]]::new([int]$file.Length)
        $offset = 0
        while ($offset -lt $bytes.Length) {
            $read = $file.Read($bytes, $offset, $bytes.Length - $offset)
            if ($read -eq 0) { throw 'Hex evidence changed size during read.' }
            $offset += $read
        }
        if ($file.ReadByte() -ne -1) { throw 'Hex evidence changed size during read.' }
    } finally { $file.Dispose() }
    try { $json = [Text.UTF8Encoding]::new($false, $true).GetString($bytes) }
    catch [Text.DecoderFallbackException] { throw 'Invalid Hex evidence UTF-8.' }
    $manifest = $Candidate.manifest
    $expected = [ordered]@{
        version = $manifest.version; source_commit = $manifest.source_commit
        publish_run = $Candidate.publish_run; protocol = $manifest.protocol
        artifacts = @(foreach ($item in Get-HexArtifacts $manifest) {
            [ordered]@{
                target = $item.target; kind = $item.kind; url = $item.url; bytes = $item.bytes; sha256 = $item.sha256
                signature = [ordered]@{ status = 'Valid'; signer = $manifest.signer; timestamped = $true }
            }
        })
    }
    Assert-HexManifest (Read-ProofJson $json) $expected 'evidence'
    $expected
}

function Test-HexProofModelId([string]$Id) {
    $catalog = @(
        'parakeet_unified_en', 'parakeet_v2', 'parakeet_v3', 'orukeet', 'fluid_speech_pro',
        'whisper_large_v3_turbo', 'qwen3_asr06_b', 'qwencleo_asr_1_7b', 'ivrit_whisper_large_v3_turbo',
        'sense_voice_small', 'cohere_transcribe', 'cohere_transcribe_2', 'cohere_transcribe_2_nano', 'underdog_bark_3_pro', 'underdog_bark_3_clean',
        'parakeet_ultra', 'nemotron_3_5_asr', 'gigaam_v3', 'nb_whisper_medium', 'kb_whisper_medium',
        'granite_speech_5', 'apple_speech'
    )
    [Array]::IndexOf($catalog, $Id) -ge 0 -or $Id -cmatch '\Acustom-[0-9a-f]{16}\z'
}

function Read-HexStatusReply([string]$Text, [int]$ExitCode, $Candidate, [int]$ResidentPid, [string]$SeedModelId, [switch]$Preparation) {
    if ($ExitCode -ne 0) { throw 'Hex status exited unsuccessfully.' }
    $root = Read-ProofJson $Text
    $manifest = $Candidate.manifest
    Assert-HexManifest (Get-HexJsonValue $root 'status' 'String') 'status' 'status'
    Assert-HexManifest (Get-HexJsonValue $root 'version' 'Number') $manifest.protocol 'version'
    Assert-HexManifest (Get-HexJsonValue $root 'app_version' 'String') $manifest.version 'app_version'
    Assert-HexManifest (Get-HexJsonValue $root 'pid' 'Number') $ResidentPid 'pid'
    $meeting = Get-HexJsonValue $root 'meeting' 'Object'
    Assert-HexManifest (Get-HexJsonValue $meeting 'state' 'String') 'idle' 'meeting.state'
    $model = Get-HexJsonValue $root 'model' 'Object'
    $modelId = (Get-HexJsonValue $model 'id' 'String').GetString()
    $preparing = Get-HexJsonValue $model 'preparing' ('String', 'Null')
    if (!(Test-HexProofModelId $modelId) -or
        ($preparing.ValueKind -eq 'String' -and !(Test-HexProofModelId ($preparing.GetString())))) {
        throw 'Invalid Hex model ID.'
    }
    $listener = Get-HexJsonValue $root 'listener' 'Object'
    $listenerRunning = (Get-HexJsonValue $listener 'running' ('True', 'False')).GetBoolean()
    if ($listenerRunning -ne (!$Preparation)) { throw 'Candidate manifest mismatch: listener.running' }
    $status = @{
        state = if ($preparing.ValueKind -eq 'Null') { 'ready' } else { 'preparing' }
        snapshot = [ordered]@{
            app_version = $manifest.version; protocol = $manifest.protocol; model_id = $modelId
            listener_running = $listenerRunning
        }
    }
    if ($SeedModelId) {
        Assert-HexManifest (Get-HexJsonValue $model 'id' 'String') $SeedModelId 'model.id'
        Assert-HexManifest (Get-HexJsonValue $model 'language' 'String') 'en' 'model.language'
        if (!(Get-HexJsonValue $model 'installed' ('True', 'False')).GetBoolean()) {
            throw 'Candidate manifest mismatch: model.installed'
        }
        $null = Get-HexJsonValue $model 'error' 'Null'
        if ($preparing.ValueKind -eq 'String') { Assert-HexManifest $preparing $SeedModelId 'model.preparing' }
        $byteField = [System.Text.Json.JsonElement]::new()
        [uint64]$downloaded = 0
        $status.downloaded_bytes = if ($model.TryGetProperty('downloaded_bytes', [ref]$byteField) -and
            $byteField.ValueKind -eq 'Number' -and $byteField.TryGetUInt64([ref]$downloaded)) { $downloaded }
    }
    $capture = Get-HexJsonValue $root 'capture' 'Object'
    $captureState = Get-HexJsonValue $capture 'state' 'String'
    if ([string]::Equals($captureState.GetString(), 'unknown', [StringComparison]::Ordinal)) {
        $status.state = 'capture-unknown'
    } else {
        Assert-HexManifest $captureState 'idle' 'capture.state'
    }
    $status
}

function Read-HexSettingsApplyReply([string]$Text, [int]$ExitCode, [int]$Protocol) {
    if ($ExitCode -ne 0) { throw 'Hex settings apply exited unsuccessfully.' }
    $root = Read-ProofJson $Text
    Assert-HexManifest (Get-HexJsonValue $root 'version' 'Number') $Protocol 'version'
    Assert-HexManifest (Get-HexJsonValue $root 'status' 'String') 'done' 'status'
    $null = Get-HexJsonValue $root 'message' 'String'
    $null = Get-HexJsonValue $root 'changed' ('True', 'False')
}

function Read-HexNotRunningReply([string]$Text, [int]$ExitCode) {
    if ($ExitCode -ne 3) { throw 'Hex not-running exit code mismatch.' }
    $root = Read-ProofJson $Text
    Assert-HexManifest (Get-HexJsonValue $root 'status' 'String') 'error' 'status'
    Assert-HexManifest (Get-HexJsonValue $root 'code' 'String') 'not-running' 'code'
}

function Read-HexStatusErrorReply([string]$Text, [uint32]$ExitCode, [int]$Protocol, [hashtable]$Diagnostic) {
    try { $root = Read-ProofJson $Text }
    catch {
        if ((Get-ProofStatusField $_.Exception.Message) -ceq 'json') { $Diagnostic.code = 'json' }
        return
    }
    Assert-HexManifest (Get-HexJsonValue $root 'status' 'String') 'error' 'status'
    $code = (Get-HexJsonValue $root 'code' 'String').GetString()
    switch -CaseSensitive -Regex ($code) {
        '\Atransport\z' { $Diagnostic.code = 'transport' }
        '\Aversion-mismatch\z' { $Diagnostic.code = 'version-mismatch' }
        '\Anot-ready\z' { $Diagnostic.code = 'not-ready' }
    }
    if ($ExitCode -ne 1 -or $Diagnostic.code -cne 'not-ready') { return }
    Assert-HexManifest (Get-HexJsonValue $root 'version' 'Number') $Protocol 'version'
    $null = Get-HexJsonValue $root 'message' 'String'
    'not-ready'
}

function Read-HexQuitReply([string]$Text, [int]$ExitCode) {
    if ($ExitCode -ne 0) { throw 'Hex quit exited unsuccessfully.' }
    Assert-HexManifest (Get-HexJsonValue (Read-ProofJson $Text) 'status' 'String') 'done' 'status'
}

function Read-HexProbeReply([string]$Text, [int]$ExitCode) {
    if ($ExitCode -ne 0) { throw 'Hex probe exited unsuccessfully.' }
    $checks = [ordered]@{ status = 'passed'; capture = $true; stop = $true; transcript = $true; listener = $true; reconciliation = $true }
    Assert-HexManifest (Read-ProofJson $Text) $checks 'probe'
    $checks
}

function New-HexPairProjection($Evidence, [string]$Target, $Before, $After, $Probe) {
    [ordered]@{
        target = $Target; version = $Evidence.version; source_commit = $Evidence.source_commit; publish_run = $Evidence.publish_run
        artifacts = $Evidence.artifacts; before = $Before.snapshot; after = $After.snapshot
        relaunch_new_pid = $true; probe = $Probe
    }
}
