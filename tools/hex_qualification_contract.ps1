. (Join-Path $PSScriptRoot 'hex_proof_json.ps1')

function Read-HexQualificationSpeech([string]$BaselinePath) {
    $baseline = Read-ProofJson (Get-Content -Raw -LiteralPath $BaselinePath -ErrorAction Stop)
    $speech = [ordered]@{}
    foreach ($field in 'dataset_revision', 'archive_url', 'archive_member') {
        $speech[$field] = (Get-HexJsonValue $baseline $field 'String').GetString()
    }
    $speech.sha256 = (Get-HexJsonValue $baseline 'normalized_wav_sha256' 'String').GetString()
    $archiveUrl = "https://huggingface.co/datasets/google/fleurs/resolve/$($speech.dataset_revision)/data/en_us/audio/test.tar.gz"
    if ($speech.dataset_revision -cnotmatch '\A(?!0{40})[0-9a-f]{40}\z' -or $speech.archive_url -cne $archiveUrl -or
        $speech.archive_member -cnotmatch '\Atest/[0-9]+\.wav\z' -or $speech.sha256 -cnotmatch '\A[0-9a-f]{64}\z') {
        throw 'Invalid frozen speech provenance.'
    }
    [long]$archiveBytes = 0
    if (!(Get-HexJsonValue $baseline 'archive_bytes' 'Number').TryGetInt64([ref]$archiveBytes) -or
        $archiveBytes -lt 1 -or $archiveBytes -gt 512MB) {
        throw 'Invalid frozen speech archive size.'
    }
    $speech.archive_bytes = $archiveBytes
    $speech.archive_sha256 = (Get-HexJsonValue $baseline 'archive_sha256' 'String').GetString()
    if ($speech.archive_sha256 -cnotmatch '\A(?!0{64})[0-9a-f]{64}\z') {
        throw 'Invalid frozen speech archive SHA-256.'
    }
    $speech.bytes = 397484
    $speech.normalization = 'Decode with SoundFile as float32. Require mono at 16000 Hz. Write WAV with SoundFile as PCM_16.'
    $speech.license = 'CC-BY-4.0'
    $speech.license_url = 'https://creativecommons.org/licenses/by/4.0/'
    $speech.attribution = 'FLEURS by Alexis Conneau et al. (2022), https://arxiv.org/abs/2205.12446. Converted to PCM16 WAV.'
    $speech
}

function Get-HexQualificationPins {
    $candidate = Get-HexCandidate 'dev-1782'
    $manifest = $candidate.manifest
    $target = $manifest.windows_x86_64
    $baselinePath = Join-Path $PSScriptRoot '../src/core/meeting_router/production/fleurs_english_baseline.json'
    [ordered]@{
        candidate = [ordered]@{
            version = $manifest.version; source_commit = $manifest.source_commit
            publish_run = $candidate.publish_run; protocol = $manifest.protocol; signer = $manifest.signer
        }
        target = 'windows_x86_64'
        installer_url = $target.installer_url
        hex_files = [ordered]@{ 'HexSetup.exe' = $target.installer; 'hex.exe' = $target.exe; 'hex.com' = $target.console }
        public_speech = Read-HexQualificationSpeech $baselinePath
        hex_model = Get-HexQualificationModelPin
    }
}

function Get-HexQualificationProducer([System.Text.Json.JsonElement]$Element, [string]$Label) {
    $producer = [ordered]@{}
    foreach ($field in 'source_commit', 'toolchain', 'sha256') {
        $producer[$field] = (Get-HexJsonValue $Element $field 'String').GetString()
    }
    if ($producer.source_commit -cnotmatch '\A(?!0{40})[0-9a-f]{40}\z' -or
        $producer.sha256 -cnotmatch '\A(?!0{64})[0-9a-f]{64}\z' -or
        $producer.toolchain -cnotmatch '\A[0-9]+\.[0-9]+\.[0-9]+(?:-x86_64-pc-windows-gnu)?\z') {
        throw "Invalid immutable producer identity: $Label"
    }
    foreach ($field in 'artifact_id', 'bytes') {
        [long]$number = 0
        if (!(Get-HexJsonValue $Element $field 'Number').TryGetInt64([ref]$number) -or $number -lt 1) {
            throw "Invalid producer integer: $Label.$field"
        }
        $producer[$field] = $number
    }
    if ($producer.bytes -gt 512MB) { throw "Producer file exceeds its size cap: $Label" }

    $features = Get-HexJsonValue $Element 'features' 'Array'
    if ($features.GetArrayLength() -gt 32) { throw "Too many producer features: $Label" }
    $seen = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
    $producer.features = @(foreach ($feature in $features.EnumerateArray()) {
        if ($feature.ValueKind -ne 'String' -or $feature.GetString() -cnotmatch '\A[A-Za-z0-9_][A-Za-z0-9_/-]{0,63}\z' -or
            !$seen.Add($feature.GetString())) { throw "Invalid producer feature: $Label" }
        $feature.GetString()
    })
    $producer
}

function Read-HexQualificationContract([string]$Json, [string]$Mode, [string]$SourceCommit, [string]$ExpectedProducersJson) {
    if ($Mode -cnotin 'prepare', 'full' -or $SourceCommit -cnotmatch '\A(?!0{40})[0-9a-f]{40}\z') {
        throw 'Require a qualification mode and a frozen Sidenote source commit.'
    }
    if ($Json.Length -gt 16KB) { throw 'Qualification contract exceeds its size cap.' }
    $root = Read-ProofJson $Json
    $expected = Get-HexQualificationPins
    $expected.mode = $Mode
    if ($Mode -ceq 'prepare') {
        $expected.sidenote = [ordered]@{ source_commit = $SourceCommit }
    } else {
        $null = $expected.Remove('hex_model')
        if ([string]::IsNullOrWhiteSpace($ExpectedProducersJson) -or $ExpectedProducersJson.Length -gt 16KB) {
            throw 'Full mode requires bounded independent producer expectations.'
        }
        $producerRoot = Read-ProofJson $ExpectedProducersJson
        $frozenProducers = [ordered]@{}
        foreach ($name in 'sidenote', 'probe') {
            $frozenProducers[$name] = Get-HexQualificationProducer (Get-HexJsonValue $producerRoot $name 'Object') $name
            $expected[$name] = $frozenProducers[$name]
        }
        Assert-HexManifest $producerRoot $frozenProducers 'expected_producers'
        if ($frozenProducers.sidenote.source_commit -cne $SourceCommit) {
            throw 'Expected Sidenote producer does not match the frozen source commit.'
        }
        $expected.required_capabilities = [ordered]@{
            public_input = $true; listener = $true; reconciliation = 'pre_adoption_safe_rejection'
            network_control = $true; update_suppression_witness = $true
        }
    }
    Assert-HexManifest $root $expected 'qualification'
    $expected
}
