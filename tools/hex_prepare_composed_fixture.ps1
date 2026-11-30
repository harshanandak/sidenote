$fixtureTools = $env:HEX_ENTRY_FIXTURE_TOOLS
. (Join-Path $fixtureTools 'qualify_hex_prepare_internal.ps1')
. (Join-Path $fixtureTools 'hex_qualification_fixture_helpers.ps1')
$fixtureCase = $env:HEX_ENTRY_FIXTURE_CASE
$fixtureHome = Split-Path -Parent $env:HEX_ENTRY_FIXTURE_PID
$fixtureBinary = [IO.File]::ReadAllBytes((Join-Path $fixtureHome 'fake.exe'))
$bodies = @{ installer = $fixtureBinary; exe = [byte[]]($fixtureBinary + 1); console = [byte[]]($fixtureBinary + 2) }
$fixtureCandidate = Get-HexCandidate 'dev-1782'
$fixtureManifest = $fixtureCandidate.manifest
foreach ($target in 'windows_x86_64', 'windows_aarch64') {
    foreach ($kind in $bodies.Keys) {
        $fixtureManifest[$target][$kind] = Get-QualificationFixtureIdentity $bodies[$kind]
    }
    $digest = $fixtureManifest[$target].installer.sha256
    $fixtureManifest[$target].installer_url = "https://anoma.ly/release/hex/files/$digest/HexSetup.exe"
}
function Get-HexCandidate([string]$Version) {
    if ($Version -cne 'dev-1782') { throw 'Unexpected composed candidate.' }
    $fixtureCandidate
}
$fixturePins = Get-HexQualificationPins
$archive = [Text.Encoding]::ASCII.GetBytes('sample')
$wave = [Text.Encoding]::ASCII.GetBytes('speech')
$archiveIdentity = Get-QualificationFixtureIdentity $archive
$waveIdentity = Get-QualificationFixtureIdentity $wave
$fixturePins.public_speech.archive_bytes = $archiveIdentity.bytes
$fixturePins.public_speech.archive_sha256 = $archiveIdentity.sha256
$fixturePins.public_speech.bytes = $waveIdentity.bytes
$fixturePins.public_speech.sha256 = $waveIdentity.sha256
$pinsJson = $fixturePins | ConvertTo-Json -Depth 8
function Get-HexQualificationPins { $pinsJson | ConvertFrom-Json -AsHashtable }

$archiveUrl = $fixturePins.public_speech.archive_url
$responses = @{ $archiveUrl = $archive }
if ($fixtureCase -ceq 'composed_archive') { $responses[$archiveUrl] = [Text.Encoding]::ASCII.GetBytes('change') }
$items = @(Get-HexArtifacts $fixtureManifest)
foreach ($item in $items) { $responses[$item.url] = $bodies[$item.kind] }
$replyFactory = ${function:New-QualificationFixtureReply}
$recordCall = ${function:Add-FixtureStep}
$sendComposedReply = {
    param($request, $option, $token)
    $url = $request.RequestUri.AbsoluteUri
    if (!$responses.ContainsKey($url) -or $request.Method.Method -cne 'GET' -or !$token.CanBeCanceled -or
        $option -ne [Net.Http.HttpCompletionOption]::ResponseHeadersRead) { throw 'Invalid composed request.' }
    & $recordCall $(if ($url -ceq $archiveUrl) { 'archive_http' } else { 'hex_http' })
    $completion = [Threading.Tasks.TaskCompletionSource[Net.Http.HttpResponseMessage]]::new()
    $completion.SetResult((& $replyFactory $request $responses[$url]))
    $completion.Task
}.GetNewClosure()
function New-HexDownloadClient {
    $client = [pscustomobject]@{}
    $client | Add-Member -MemberType ScriptMethod -Name SendAsync -Value $sendComposedReply
    $client | Add-Member -MemberType ScriptMethod -Name Dispose -Value {}
    $client
}
function Read-HexAuthenticode([string]$Path, [Threading.CancellationToken]$Token) {
    if (!$Token.CanBeCanceled -or ![IO.File]::Exists($Path)) { throw 'Invalid composed signature input.' }
    $signer = $fixtureManifest.signer
    if ([IO.Path]::GetFileName($Path) -ceq 'HexSetup.exe') {
        Add-FixtureStep 'installer_signature'
        if ($fixtureCase -ceq 'composed_installer') { $signer = 'Unexpected signer' }
    }
    @{ status = 'Valid'; signer = $signer; timestamped = $true }
}

function Invoke-HexPreparationTool([string]$Image, [string[]]$Arguments, [string]$Directory, [int]$Limit) {
    if ($Arguments[0] -ceq '-I') {
        if ($Arguments.Count -eq 3 -and $Arguments[1].EndsWith('hex_prepare_speech.py')) {
            Assert-HexQualificationFile $Arguments[2] 'fleurs-en-us-test.tar.gz' $archiveIdentity
            [IO.File]::WriteAllBytes((Join-Path $Arguments[2] 'public-audio.wav'), $wave)
        }
        return
    }
    $client = New-HexDownloadClient
    try {
        $evidence = Invoke-HexArtifactQualification ($fixtureManifest | ConvertTo-Json -Depth 8) $fixtureCandidate {
            param($request, $token)
            $client.SendAsync($request, [Net.Http.HttpCompletionOption]::ResponseHeadersRead, $token).GetAwaiter().GetResult()
        } ${function:Read-HexAuthenticode} $Arguments[-1]
        if ($fixtureCase -ceq 'composed_evidence') { $evidence.publish_run++ }
        $evidence | ConvertTo-Json -Depth 8
    } finally { $client.Dispose() }
}

$observeFixture = ${function:Invoke-HexInstallerPreparation}
function Invoke-HexInstallerPreparation($WorkRoot, $InputDirectory, $ContractJson, $SourceCommit) {
    Add-FixtureStep 'observe'
    [IO.File]::WriteAllBytes((Join-Path $WorkRoot 'hex.exe'), $bodies.exe)
    [IO.File]::WriteAllBytes((Join-Path $WorkRoot 'hex.com'), $bodies.console)
    $scenario = switch -CaseSensitive ($fixtureCase) {
        'composed_ready_status_exit' { 'status_failed' }
        'composed_ready_status_unknown' { 'status_oversize' }
        'composed_ready_reply' { 'status_pid' }
        'composed_ready_expired' { 'ready_timeout' }
        default { 'composed_success' }
    }
    [IO.File]::WriteAllText((Join-Path $WorkRoot 'fake-scenario.json'), (ConvertTo-Json $scenario -Compress))
    if ($fixtureCase -cin 'composed_ready_launch_setup', 'composed_ready_launch') {
        $readFixtureNamespace = ${function:Assert-ProofNamespace}
        $failOn = if ($fixtureCase -ceq 'composed_ready_launch_setup') { 1 } else { 2 }
        $launchChecks = [Collections.Generic.List[int]]::new()
        function Assert-ProofNamespace($Root) {
            & $readFixtureNamespace $Root
            # During ready, Get-ProofLaunch checks first and the status poll checks again.
            if ($step -ceq 'ready') {
                $launchChecks.Add(1)
                if ($launchChecks.Count -eq $failOn) { throw 'hex-proof-path-canary' }
            }
        }
    }
    $limits = @{ Overall = 20000; Install = 5000; Command = 5000; Ready = 5000; Quit = 5000 }
    try { & $observeFixture $WorkRoot $InputDirectory $ContractJson $SourceCommit $limits }
    finally {
        if ($fixtureCase -ceq 'composed_evidence' -and (Get-ChildItem -LiteralPath $WorkRoot -Filter calls.jsonl -File -Recurse)) {
            Add-FixtureStep 'unexpected_native_launch'
        }
    }
}

$signature = @{ status = 'Valid'; signer = $fixtureManifest.signer; timestamped = $true }
$before = @{ app_version = $fixtureManifest.version; protocol = 6; model_id = 'parakeet_v3'; listener_running = $true }
$after = $before.Clone()
$after.model_id = 'parakeet_v2'
$expectedProjection = @{
    mode = 'prepare'; status = 'prepared'; target = 'windows_x86_64'; version = $fixtureManifest.version
    source_commit = $fixtureManifest.source_commit; publish_run = $fixtureCandidate.publish_run
    before = $before; after = $after; relaunch_new_pid = $true
    sidenote_source_commit = $env:GITHUB_SHA; public_audio_sha256 = $waveIdentity.sha256
    artifacts = @(foreach ($item in $items) {
        @{ target = $item.target; kind = $item.kind; url = $item.url; bytes = $item.bytes; sha256 = $item.sha256; signature = $signature }
    })
}
[IO.File]::WriteAllText((Join-Path $fixtureHome 'projection.json'), ($expectedProjection | ConvertTo-Json -Depth 8))
