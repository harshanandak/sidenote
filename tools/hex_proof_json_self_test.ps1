#Requires -Version 7.2
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'hex_proof_json.ps1')
. (Join-Path $PSScriptRoot 'hex_proof_status_field.ps1')

function Assert-JsonFixture([string]$Name, [bool]$Condition, [string]$Observed) {
    if (!$Condition) { throw "FAIL $Name ($Observed)" }
    "ok $Name"
}

function Assert-JsonRefused([string]$Name, [string]$Reason, [scriptblock]$Read) {
    try { $null = & $Read }
    catch {
        Assert-JsonFixture $Name ($_.Exception.Message -ceq $Reason) "exception=$($_.Exception.GetType().Name), reasonLength=$($_.Exception.Message.Length), expectedLength=$($Reason.Length)"
        return
    }
    throw "FAIL $Name (accepted; expected $Reason)"
}

# Run the 2a producer and verifier callback against tiny, distinct artifact bodies.
$pin = Get-HexCandidate 'dev-1782'
$bodies = @{}
foreach ($item in Get-HexArtifacts $pin.manifest) {
    $body = [Text.Encoding]::UTF8.GetBytes("Synthetic $($item.target) $($item.kind)")
    $entry = $pin.manifest[$item.target][$item.kind]
    $entry.bytes = $body.Length
    $entry.sha256 = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($body)).ToLowerInvariant()
    $bodies["https://anoma.ly/release/hex/files/$($entry.sha256)/$($item.filename)"] = $body
    if ($item.kind -ceq 'installer') {
        $pin.manifest[$item.target].installer_url = "https://anoma.ly/release/hex/files/$($entry.sha256)/$($item.filename)"
    }
}
$requests = [Collections.Generic.List[string]]::new()
$produced = Invoke-HexArtifactQualification ($pin.manifest | ConvertTo-Json -Depth 8) $pin {
    param($request)
    $uri = $request.RequestUri.AbsoluteUri
    $requests.Add($uri)
    $reply = [Net.Http.HttpResponseMessage]::new([Net.HttpStatusCode]::OK)
    $reply.RequestMessage = $request
    $reply.Content = [Net.Http.ByteArrayContent]::new($bodies[$uri])
    $reply
} {
    param($path)
    $signatureRead = [IO.File]::OpenRead($path)
    try { @{ status = 'Valid'; signer = $pin.manifest.signer; timestamped = $true } }
    finally { $signatureRead.Dispose() }
} $env:RUNNER_TEMP
$json = $produced | ConvertTo-Json -Compress -Depth 8
$evidencePath = Join-Path $env:RUNNER_TEMP ("hex-json-" + [guid]::NewGuid().ToString('N'))
try {
    [IO.File]::WriteAllText($evidencePath, $json)
    $evidence = Assert-HexPairEvidence $evidencePath $pin
    Assert-JsonFixture 'json.evidence_exact' ($requests.Count -eq 6 -and $evidence.artifacts.Count -eq 6 -and
        $evidence.publish_run -eq $pin.publish_run) "requests=$($requests.Count), artifacts=$($evidence.artifacts.Count), run=$($evidence.publish_run)"
    $run = '"publish_run":' + $pin.publish_run
    $sha = $produced.artifacts[0].sha256
    foreach ($case in @(
        @{ Name = 'quoted_number'; Text = $json.Replace($run, ('"publish_run":"' + $pin.publish_run + '"')); Why = 'Candidate manifest mismatch: evidence.publish_run' }
        @{ Name = 'float_number'; Text = $json.Replace($run, "$run.0"); Why = 'Candidate manifest mismatch: evidence.publish_run' }
        @{ Name = 'numeric_boolean'; Text = $json.Replace('"timestamped":true', '"timestamped":1'); Why = 'Invalid manifest Boolean: evidence.artifacts[0].signature.timestamped' }
        @{ Name = 'quoted_boolean'; Text = $json.Replace('"timestamped":true', '"timestamped":"true"'); Why = 'Invalid manifest Boolean: evidence.artifacts[0].signature.timestamped' }
        @{ Name = 'missing'; Text = $json.Replace("$run,", ''); Why = 'Missing manifest property: evidence' }
        @{ Name = 'extra'; Text = $json.Insert(1, '"extra":null,'); Why = 'Unexpected or duplicate property in manifest: evidence' }
        @{ Name = 'duplicate'; Text = $json.Insert(1, "$run,"); Why = 'Duplicate Hex proof JSON property.' }
        @{ Name = 'unexpected_null'; Text = $json.Replace($run, '"publish_run":null'); Why = 'Candidate manifest mismatch: evidence.publish_run' }
        @{ Name = 'key_case'; Text = $json.Replace('"publish_run"', '"Publish_Run"'); Why = 'Unexpected or duplicate property in manifest: evidence' }
        @{ Name = 'digest_case'; Text = $json.Replace(('"sha256":"' + $sha + '"'), ('"sha256":"' + $sha.ToUpperInvariant() + '"')); Why = 'Candidate manifest mismatch: evidence.artifacts[0].sha256' }
    )) {
        [IO.File]::WriteAllText($evidencePath, $case.Text)
        Assert-JsonRefused "json.evidence_variants/$($case.Name)" $case.Why { Assert-HexPairEvidence $evidencePath $pin }
    }
    $edited = $json | ConvertFrom-Json -AsHashtable
    $edited.artifacts = @($edited.artifacts[1], $edited.artifacts[0]) + @($edited.artifacts[2..5])
    [IO.File]::WriteAllText($evidencePath, ($edited | ConvertTo-Json -Compress -Depth 8))
    Assert-JsonRefused 'json.evidence_variants/order' 'Candidate manifest mismatch: evidence.artifacts[0].kind' { Assert-HexPairEvidence $evidencePath $pin }
    $edited.artifacts = @($edited.artifacts[0..4])
    [IO.File]::WriteAllText($evidencePath, ($edited | ConvertTo-Json -Compress -Depth 8))
    Assert-JsonRefused 'json.evidence_variants/short_array' 'Invalid manifest array: evidence.artifacts' { Assert-HexPairEvidence $evidencePath $pin }
    [IO.File]::WriteAllText($evidencePath, $json + (' ' * (256KB + 1 - $json.Length)))
    Assert-JsonRefused 'json.evidence_variants/byte_limit' 'Hex evidence exceeds 256 KiB.' { Assert-HexPairEvidence $evidencePath $pin }
    [IO.File]::WriteAllBytes($evidencePath, ([Text.Encoding]::UTF8.GetBytes($json) + [byte]0xff))
    Assert-JsonRefused 'json.evidence_variants/encoding' 'Invalid Hex evidence UTF-8.' { Assert-HexPairEvidence $evidencePath $pin }
} finally { [IO.File]::Delete($evidencePath) }

$status = '{"status":"status","version":6,"app_version":"0.0.0-dev-1782","pid":123,"meeting":{"state":"idle"},"capture":{"state":"idle"},"model":{"id":"parakeet_unified_en","preparing":null},"listener":{"running":true}}'
$before = Read-HexStatusReply $status 0 $pin 123
$pending = Read-HexStatusReply ($status.Replace('"preparing":null', '"preparing":"parakeet_v2"')) 0 $pin 123
Assert-JsonFixture 'json.status_reply' ($before.state -ceq 'ready' -and $pending.state -ceq 'preparing' -and
    $before.snapshot.listener_running -ceq $true) "ready=$($before.state), pending=$($pending.state), listener=$($before.snapshot.listener_running)"
foreach ($case in @(
    @('status', '"status":"status"', '"status":"done"', 'Candidate manifest mismatch: status'),
    @('quoted_version', '"version":6', '"version":"6"', 'Invalid Hex reply property: version'),
    @('protocol', '"version":6', '"version":7', 'Candidate manifest mismatch: version'),
    @('app_version', 'dev-1782', 'dev-1779', 'Candidate manifest mismatch: app_version'),
    @('quoted_pid', '"pid":123', '"pid":"123"', 'Invalid Hex reply property: pid'),
    @('wrong_pid', '"pid":123', '"pid":124', 'Candidate manifest mismatch: pid'),
    @('meeting', '"meeting":{"state":"idle"}', '"meeting":{"state":"recording"}', 'Candidate manifest mismatch: meeting.state'),
    @('capture', '"capture":{"state":"idle"}', '"capture":{"state":"active"}', 'Candidate manifest mismatch: capture.state'),
    @('capture_uppercase', '"capture":{"state":"idle"}', '"capture":{"state":"UNKNOWN"}', 'Candidate manifest mismatch: capture.state'),
    @('capture_trailing_space', '"capture":{"state":"idle"}', '"capture":{"state":"unknown "}', 'Candidate manifest mismatch: capture.state'),
    @('long_model', 'parakeet_unified_en', ('a' * 129), 'Invalid Hex model ID.'),
    @('model_space', 'parakeet_unified_en', 'model 1', 'Invalid Hex model ID.'),
    @('missing_preparing', ',"preparing":null', '', 'Invalid Hex reply property: preparing'),
    @('object_preparing', '"preparing":null', '"preparing":{}', 'Invalid Hex reply property: preparing'),
    @('blank_preparing', '"preparing":null', '"preparing":""', 'Invalid Hex model ID.'),
    @('boolean_preparing', '"preparing":null', '"preparing":true', 'Invalid Hex reply property: preparing'),
    @('quoted_listener', '"running":true', '"running":"true"', 'Invalid Hex reply property: running'),
    @('array_listener', '"running":true', '"running":[]', 'Invalid Hex reply property: running'),
    @('duplicate_status', '"status":"status"', '"status":"status","status":"status"', 'Duplicate Hex proof JSON property.')
)) {
    $name, $old, $new, $why = $case
    Assert-JsonRefused "json.status_reply/$name" $why { Read-HexStatusReply ($status.Replace($old, $new)) 0 $pin 123 }
}
Assert-JsonRefused 'json.status_reply/exit' 'Hex status exited unsuccessfully.' { Read-HexStatusReply $status 1 $pin 123 }

$listenerOff = $status.Replace('"running":true', '"running":false')
$prepareReady = Read-HexStatusReply $listenerOff 0 $pin 123 -Preparation
Assert-JsonFixture 'json.status_reply/prepare_listener_off' ($prepareReady.state -ceq 'ready' -and
    $prepareReady.snapshot.listener_running -is [bool] -and !$prepareReady.snapshot.listener_running) 'listener-off plus idle'

$listenerMismatch = 'Candidate manifest mismatch: listener.running'
Assert-JsonRefused 'json.status_reply/full_listener_off' $listenerMismatch {
    Read-HexStatusReply $listenerOff 0 $pin 123
}
Assert-JsonRefused 'json.status_reply/prepare_listener_running' $listenerMismatch {
    Read-HexStatusReply $status 0 $pin 123 -Preparation
}
Assert-JsonRefused 'json.status_reply/prepare_listener_quoted' 'Invalid Hex reply property: running' {
    Read-HexStatusReply ($listenerOff.Replace('"running":false', '"running":"false"')) 0 $pin 123 -Preparation
}
Assert-JsonRefused 'json.status_reply/prepare_listener_missing' 'Invalid Hex reply property: running' {
    Read-HexStatusReply ($listenerOff.Replace('"listener":{"running":false}', '"listener":{}')) 0 $pin 123 -Preparation
}
Assert-JsonRefused 'json.status_reply/prepare_pid' 'Candidate manifest mismatch: pid' {
    Read-HexStatusReply $listenerOff 0 $pin 124 -Preparation
}
Assert-JsonRefused 'json.status_reply/prepare_capture_recording' 'Candidate manifest mismatch: capture.state' {
    Read-HexStatusReply ($listenerOff.Replace('"capture":{"state":"idle"}', '"capture":{"state":"recording"}')) 0 $pin 123 -Preparation
}

$fullUnknown = $status.Replace('"capture":{"state":"idle"}', '"capture":{"state":"unknown"}')
$prepareUnknown = $fullUnknown.Replace('"running":true', '"running":false')
Assert-JsonRefused 'json.status_reply/prepare_listener_running_unknown' $listenerMismatch {
    Read-HexStatusReply $fullUnknown 0 $pin 123 -Preparation
}
Assert-JsonFixture 'json.status_reply/prepare_unknown' (
    (Read-HexStatusReply $prepareUnknown 0 $pin 123 -Preparation).state -ceq 'capture-unknown') 'preparation unknown is polling-only'
Assert-JsonFixture 'json.status_reply/full_unknown' (
    (Read-HexStatusReply $fullUnknown 0 $pin 123).state -ceq 'capture-unknown') 'full unknown is polling-only'
Assert-JsonFixture 'json.status_reply/listener_field' ((Get-ProofStatusField $listenerMismatch) -ceq 'listener.running' -and
    (Get-ProofStatusField 'Candidate manifest mismatch: listenerXrunning') -ceq 'unknown' -and
    (Get-ProofStatusField "junk $listenerMismatch") -ceq 'unknown' -and
    (Get-ProofStatusField ($listenerMismatch + [char]10)) -ceq 'unknown' -and
    (Get-ProofStatusField "$listenerMismatch hex-proof-output-canary") -ceq 'unknown') 'only the exact listener field is recognized'

$seedId = 'parakeet_unified_en'
$seedStatus = $status.Replace('"preparing":null', '"preparing":null,"language":"en","installed":true,"error":null,"downloaded_bytes":0')
$prepareSeed = $seedStatus.Replace('"running":true', '"running":false')
$seedReady = Read-HexStatusReply $prepareSeed 0 $pin 123 $seedId -Preparation
Assert-JsonFixture 'json.status_reply/prepare_seeded' ($seedReady.state -ceq 'ready' -and
    $seedReady.snapshot.model_id -ceq $seedId -and $seedReady.snapshot.listener_running -ceq $false) 'seeded preparation ready'
Assert-JsonRefused 'json.status_reply/prepare_seed_wrong_model' 'Candidate manifest mismatch: model.id' {
    Read-HexStatusReply ($prepareSeed.Replace('"id":"parakeet_unified_en"', '"id":"parakeet_v3"')) 0 $pin 123 $seedId -Preparation
}
Assert-JsonRefused 'json.status_reply/prepare_seed_uninstalled' 'Candidate manifest mismatch: model.installed' {
    Read-HexStatusReply ($prepareSeed.Replace('"installed":true', '"installed":false')) 0 $pin 123 $seedId -Preparation
}
foreach ($case in @(
    @('"id":"parakeet_unified_en"', '"id":"parakeet_v3"', 'Candidate manifest mismatch: model.id'),
    @('"language":"en"', '"language":"fr"', 'Candidate manifest mismatch: model.language'),
    @('"installed":true', '"installed":false', 'Candidate manifest mismatch: model.installed'),
    @('"error":null', '"error":"hex-proof-output-canary"', 'Invalid Hex reply property: error'),
    @('"preparing":null', '"preparing":"parakeet_v3"', 'Candidate manifest mismatch: model.preparing')
)) {
    $from, $to, $why = $case
    Assert-JsonRefused 'seed.status_selection' $why {
        Read-HexStatusReply ($seedStatus.Replace($from, $to)) 0 $pin 123 $seedId
    }
}
$seedPreparing = $seedStatus.Replace('"preparing":null', '"preparing":"parakeet_unified_en"')
$maxStatus = Read-HexStatusReply ($seedPreparing.Replace('"downloaded_bytes":0', '"downloaded_bytes":18446744073709551615')) 0 $pin 123 $seedId
$zeroStatus = Read-HexStatusReply $seedStatus 0 $pin 123 $seedId
Assert-JsonFixture 'seed.byte_counts' ($maxStatus.state -ceq 'preparing' -and $maxStatus.downloaded_bytes -eq [uint64]::MaxValue -and
    $maxStatus.downloaded_bytes -is [uint64] -and $zeroStatus.state -ceq 'ready' -and
    $zeroStatus.downloaded_bytes -is [uint64] -and $zeroStatus.downloaded_bytes -eq 0) 'typed state is independent of byte counts'
$missingCount = Read-HexStatusReply ($seedPreparing.Replace(',"downloaded_bytes":0', '')) 0 $pin 123 $seedId
Assert-JsonFixture 'seed.missing_byte_count' ($missingCount.state -ceq 'preparing' -and $null -eq $missingCount.downloaded_bytes) 'missing counter'
foreach ($invalid in 'null', '"7"', '-1', '0.5', '18446744073709551616', '"hex-proof-output-canary"') {
    $unknown = Read-HexStatusReply ($seedPreparing.Replace('"downloaded_bytes":0', ('"downloaded_bytes":' + $invalid))) 0 $pin 123 $seedId
    Assert-JsonFixture 'seed.ignored_byte_count' ($unknown.state -ceq 'preparing' -and $null -eq $unknown.downloaded_bytes) 'invalid optional counter'
}
$settingsReply = '{"version":6,"status":"done","message":"hex-proof-output-canary","changed":false}'
if (@(Read-HexSettingsApplyReply $settingsReply 0 6).Count) { throw 'FAIL seed.settings_reply_output' }
Assert-JsonRefused 'seed.settings_reply_exit' 'Hex settings apply exited unsuccessfully.' { Read-HexSettingsApplyReply $settingsReply 1 6 }
Assert-JsonRefused 'seed.settings_reply_type' 'Invalid Hex reply property: changed' {
    Read-HexSettingsApplyReply ($settingsReply.Replace('false', '"false"')) 0 6
}
Assert-JsonRefused 'seed.settings_reply_status' 'Candidate manifest mismatch: status' {
    Read-HexSettingsApplyReply ($settingsReply.Replace('"status":"done"', '"status":"error"')) 0 6
}
foreach ($case in @(@('missing', ''), @('non_string', ',"message":true'))) {
    $name, $message = $case
    Assert-JsonRefused "seed.settings_reply_message_$name" 'Invalid Hex reply property: message' {
        Read-HexSettingsApplyReply ($settingsReply.Replace(',"message":"hex-proof-output-canary"', $message)) 0 6
    }
}

# Frozen Hex's complete as_str() catalog plus a representative imported model.
foreach ($id in 'parakeet_unified_en', 'parakeet_v2', 'parakeet_v3', 'orukeet', 'fluid_speech_pro',
    'whisper_large_v3_turbo', 'qwen3_asr06_b', 'qwencleo_asr_1_7b', 'ivrit_whisper_large_v3_turbo',
    'sense_voice_small', 'cohere_transcribe', 'cohere_transcribe_2', 'cohere_transcribe_2_nano', 'underdog_bark_3_pro', 'underdog_bark_3_clean',
    'parakeet_ultra', 'nemotron_3_5_asr', 'gigaam_v3', 'nb_whisper_medium', 'kb_whisper_medium',
    'granite_speech_5', 'apple_speech', 'custom-0123456789abcdef') {
    $ready = Read-HexStatusReply ($status.Replace('parakeet_unified_en', $id)) 0 $pin 123
    $pending = Read-HexStatusReply ($status.Replace('null', ('"' + $id + '"'))) 0 $pin 123
    Assert-JsonFixture "json.status_reply/model_id/$id" ($ready.snapshot.model_id -ceq $id -and
        $ready.state -ceq 'ready' -and $pending.state -ceq 'preparing') "model=$($ready.snapshot.model_id), ready=$($ready.state), preparing=$($pending.state)"
}
foreach ($case in @(
    @('unknown_underscore', 'model_1'), @('unknown_dash', 'model-2'), @('catalog_case', 'Parakeet_v3'),
    @('catalog_unicode', 'parakeet_\u00adv3'),
    @('prefix_case', 'Custom-0123456789abcdef'), @('digit_case', 'custom-0123456789abcdeF'),
    @('non_hex', 'custom-0123456789abcdeg'), @('short', 'custom-0123456789abcde'),
    @('long', 'custom-0123456789abcdef0'), @('trailing_newline', 'custom-0123456789abcdef\n')
)) {
    $name, $id = $case
    Assert-JsonRefused "json.status_reply/id/$name" 'Invalid Hex model ID.' {
        Read-HexStatusReply ($status.Replace('parakeet_unified_en', $id)) 0 $pin 123
    }
    Assert-JsonRefused "json.status_reply/preparing/$name" 'Invalid Hex model ID.' {
        Read-HexStatusReply ($status.Replace('null', ('"' + $id + '"'))) 0 $pin 123
    }
}

$notRunning = '{"status":"error","code":"not-running"}'
Read-HexNotRunningReply $notRunning 3
'ok json.not_running'
Assert-JsonRefused 'json.not_running/code' 'Candidate manifest mismatch: code' { Read-HexNotRunningReply ($notRunning.Replace('not-running', 'busy')) 3 }
Assert-JsonRefused 'json.not_running/exit' 'Hex not-running exit code mismatch.' { Read-HexNotRunningReply $notRunning 0 }
$quit = '{"status":"done"}'
Read-HexQuitReply $quit 0
'ok json.quit_reply'
Assert-JsonRefused 'json.quit_reply/exit' 'Hex quit exited unsuccessfully.' { Read-HexQuitReply $quit 1 }
Assert-JsonRefused 'json.quit_reply/array' 'Invalid Hex reply property: status' { Read-HexQuitReply '[]' 0 }

$probeText = '{"status":"passed","capture":true,"stop":true,"transcript":true,"listener":true,"reconciliation":true}'
$probe = Read-HexProbeReply $probeText 0
Assert-JsonFixture 'json.probe_reply' ($probe.Count -eq 6 -and $probe.reconciliation -ceq $true) "properties=$($probe.Count), reconciliation=$($probe.reconciliation)"
Assert-JsonRefused 'json.probe_reply/exit' 'Hex probe exited unsuccessfully.' { Read-HexProbeReply $probeText 1 }
Assert-JsonRefused 'json.probe_reply/status' 'Candidate manifest mismatch: probe.status' { Read-HexProbeReply ($probeText.Replace('passed', 'failed')) 0 }
foreach ($check in 'capture', 'stop', 'transcript', 'listener', 'reconciliation') {
    $property = '"' + $check + '":'
    foreach ($token in 'false', '"true"', '1', '[]') {
        Assert-JsonRefused "json.probe_reply/$check/$token" "Invalid manifest Boolean: probe.$check" {
            Read-HexProbeReply ($probeText.Replace($property + 'true', $property + $token)) 0
        }
    }
    Assert-JsonRefused "json.probe_reply/$check/missing" 'Missing manifest property: probe' {
        Read-HexProbeReply ($probeText.Replace(',' + $property + 'true', '')) 0
    }
}
Assert-JsonRefused 'json.probe_reply/extra' 'Unexpected or duplicate property in manifest: probe' {
    Read-HexProbeReply ($probeText.Insert(1, '"extra":true,')) 0
}

foreach ($case in @(
    @('trailing_data', '{} garbage'), @('two_documents', '{} {}'), @('comment', '{/* comment */}'),
    @('trailing_comma', '{"x":true,}'), @('depth', ('[' * 17 + '0' + ']' * 17))
)) {
    Assert-JsonRefused "json.strict_parse/$($case[0])" 'Invalid Hex proof JSON.' { Read-ProofJson $case[1] }
}
Assert-JsonRefused 'json.strict_parse/bom' 'Invalid Hex proof JSON BOM.' { Read-ProofJson ([string][char]0xfeff + $status) }
Assert-JsonRefused 'json.strict_parse/nested_duplicate' 'Duplicate Hex proof JSON property.' {
    Read-HexStatusReply ($status.Insert(1, '"extra":[{"key":1,"key":2}],')) 0 $pin 123
}
Assert-HexManifest (Read-ProofJson 'null') $null 'nullable'
Assert-JsonRefused 'json.strict_parse/nullable_shape' 'Invalid manifest null: nullable' {
    Assert-HexManifest (Read-ProofJson 'false') $null 'nullable'
}

$after = Read-HexStatusReply ($status.Replace('"pid":123', '"pid":124').Replace('parakeet_unified_en', 'parakeet_v2').
    Insert(1, '"extra":{"path":"hex-proof-path-canary"},')) 0 $pin 124
$projection = New-HexPairProjection $evidence 'windows_x86_64' $before $after $probe
$expectedProjection = [ordered]@{
    target = 'windows_x86_64'; version = $produced.version; source_commit = $produced.source_commit; publish_run = $produced.publish_run
    artifacts = $produced.artifacts
    before = @{ app_version = $produced.version; protocol = 6; model_id = 'parakeet_unified_en'; listener_running = $true }
    after = @{ app_version = $produced.version; protocol = 6; model_id = 'parakeet_v2'; listener_running = $true }
    relaunch_new_pid = $true; probe = ($probeText | ConvertFrom-Json -AsHashtable)
}
$projected = $projection | ConvertTo-Json -Compress -Depth 8
Assert-HexManifest (Read-ProofJson $projected) $expectedProjection 'projection'
Assert-JsonFixture 'json.projection' ($projected -cnotmatch 'hex-proof-path-canary|"pid"') "fields=$($projection.Count), artifacts=$($projection.artifacts.Count)"
