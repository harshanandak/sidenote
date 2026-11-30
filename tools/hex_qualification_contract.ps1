. (Join-Path $PSScriptRoot 'hex_proof_json.ps1')

function Get-HexQualificationPins {
    $candidate = Get-HexCandidate 'dev-1782'
    $manifest = $candidate.manifest
    $target = $manifest.windows_x86_64
    $baseline = Get-Content -Raw -LiteralPath (Join-Path $PSScriptRoot '../src/core/meeting_router/production/fleurs_english_baseline.json') |
        ConvertFrom-Json -AsHashtable
    [ordered]@{
        candidate = [ordered]@{
            version = $manifest.version; source_commit = $manifest.source_commit
            publish_run = $candidate.publish_run; protocol = $manifest.protocol; signer = $manifest.signer
        }
        target = 'windows_x86_64'
        installer_url = $target.installer_url
        hex_files = [ordered]@{ 'HexSetup.exe' = $target.installer; 'hex.exe' = $target.exe; 'hex.com' = $target.console }
        public_speech = [ordered]@{
            dataset_revision = $baseline.dataset_revision; archive_url = $baseline.archive_url
            archive_member = $baseline.archive_member; sha256 = $baseline.normalized_wav_sha256
            bytes = 397484
            normalization = 'Decode with SoundFile as float32. Require mono at 16000 Hz. Write WAV with SoundFile as PCM_16.'
            license = 'CC-BY-4.0'; license_url = 'https://creativecommons.org/licenses/by/4.0/'
            attribution = 'FLEURS by Alexis Conneau et al. (2022), https://arxiv.org/abs/2205.12446. Converted to PCM16 WAV.'
        }
    }
}

function Get-HexQualificationProducer([System.Text.Json.JsonElement]$Element, [string]$Label) {
    $producer = [ordered]@{}
    foreach ($field in 'source_commit', 'toolchain', 'sha256') {
        $producer[$field] = (Get-HexJsonValue $Element $field 'String').GetString()
    }
    if ($producer.source_commit -cnotmatch '\A(?!0{40})[0-9a-f]{40}\z' -or
        $producer.sha256 -cnotmatch '\A(?!0{64})[0-9a-f]{64}\z' -or
        $producer.toolchain -cnotmatch '\A[0-9]+\.[0-9]+\.[0-9]+(?:-[a-z0-9_]+)*\z') {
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

function Read-HexQualificationContract([string]$Json, [string]$Mode, [string]$SourceCommit) {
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
        foreach ($name in 'sidenote', 'probe') {
            $expected[$name] = Get-HexQualificationProducer (Get-HexJsonValue $root $name 'Object') $name
        }
        $expected.sidenote.source_commit = $SourceCommit
        $expected.required_capabilities = [ordered]@{
            public_input = $true; listener = $true; reconciliation = 'pre_adoption_safe_rejection'
            network_control = $true; update_suppression_witness = $true
        }
    }
    Assert-HexManifest $root $expected 'qualification'
    $expected
}
