$fixtureTools = $env:HEX_ENTRY_FIXTURE_TOOLS
. (Join-Path $fixtureTools 'qualify_hex_prepare_internal.ps1')
. (Join-Path $fixtureTools 'hex_qualification_fixture_helpers.ps1')
$fixtureCase = $env:HEX_ENTRY_FIXTURE_CASE
$fixtureHome = Split-Path -Parent $env:HEX_ENTRY_FIXTURE_PID
$fixtureBinary = [IO.File]::ReadAllBytes((Join-Path $fixtureHome 'fake.exe'))
$bodies = @{ installer = $fixtureBinary; exe = [byte[]]($fixtureBinary + 1); console = [byte[]]($fixtureBinary + 2) }
$fixtureCandidate = Get-HexCandidate 'dev-1782'
$fixtureManifest = $fixtureCandidate.manifest
$fixtureManifest.signer = 'Fixture https://example.invalid/?sig=hex-proof-output-canary C:\hex-proof-path-canary\seed.gguf'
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
$seedBytes = [Text.Encoding]::ASCII.GetBytes('pinned model')
$seedIdentity = Get-QualificationFixtureIdentity $seedBytes
$fixtureModel = $fixturePins.hex_model
$fixtureModel.bytes = $seedIdentity.bytes
$fixtureModel.sha256 = $seedIdentity.sha256
function Get-HexQualificationModelPin { $fixtureModel }
$pinsJson = $fixturePins | ConvertTo-Json -Depth 8
function Get-HexQualificationPins { $pinsJson | ConvertFrom-Json -AsHashtable }

$archiveUrl = $fixturePins.public_speech.archive_url
$modelUrl = $fixtureModel.url
$responses = @{ $archiveUrl = $archive; $modelUrl = $seedBytes }
if ($fixtureCase -ceq 'composed_archive') { $responses[$archiveUrl] = [Text.Encoding]::ASCII.GetBytes('change') }
if ($fixtureCase -ceq 'composed_model') { $responses[$modelUrl] = [Text.Encoding]::ASCII.GetBytes('changed seed') }
$items = @(Get-HexArtifacts $fixtureManifest)
foreach ($item in $items) { $responses[$item.url] = $bodies[$item.kind] }
$replyFactory = ${function:New-QualificationFixtureReply}
$recordCall = ${function:Add-FixtureStep}
$sendComposedReply = {
    param($request, $option, $token)
    $url = $request.RequestUri.AbsoluteUri
    if (!$responses.ContainsKey($url) -or $request.Method.Method -cne 'GET' -or !$token.CanBeCanceled -or
        $option -ne [Net.Http.HttpCompletionOption]::ResponseHeadersRead) { throw 'Invalid composed request.' }
    & $recordCall $(if ($url -ceq $archiveUrl) { 'archive_http' } elseif ($url -ceq $modelUrl) { 'model_http' } else { 'hex_http' })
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
function Invoke-HexInstallerPreparation($WorkRoot, $InputDirectory, $ContractJson, $SourceCommit, [string]$ModelSeedPath, [string]$Leaf,
    [hashtable]$WorkspaceAcquisition) {
    Add-FixtureStep 'observe'
    if ($ModelSeedPath -cne (Join-Path $InputDirectory $fixtureModel.filename)) { throw 'Missing staged model handoff.' }
    Assert-HexQualificationFile $InputDirectory $fixtureModel.filename $seedIdentity
    if ($fixtureCase -ceq 'composed_seed_identity') {
        $changedContract = $ContractJson | ConvertFrom-Json -AsHashtable
        $changedContract.hex_model.sha256 = 'f' * 64
        $ContractJson = $changedContract | ConvertTo-Json -Depth 8
    }
    $rejectSeedPath = $fixtureCase -clike 'composed_seed_path_*'
    if ($rejectSeedPath) {
        # Prove the ordinary inputs pass before changing the seed handoff.
        $null = Assert-HexQualificationInputs $ContractJson 'prepare' $SourceCommit $InputDirectory
        $alternateSeed = Join-Path $InputDirectory 'alternate.gguf'
        switch -CaseSensitive ($fixtureCase) {
            'composed_seed_path_wrong' {
                [IO.File]::Copy($ModelSeedPath, $alternateSeed)
                $ModelSeedPath = $alternateSeed
            }
            'composed_seed_path_missing' { [IO.File]::Delete($ModelSeedPath) }
            'composed_seed_path_short' { [IO.File]::WriteAllText($ModelSeedPath, 'short') }
            'composed_seed_path_reparse' {
                [IO.File]::Move($ModelSeedPath, $alternateSeed)
                $null = New-Item -ItemType SymbolicLink -Path $ModelSeedPath -Target $alternateSeed
                if (![IO.File]::Exists($ModelSeedPath)) { throw 'Unresolved fixture seed link.' }
            }
        }
        Add-FixtureStep 'seed_path_prepared'
    }
    [IO.File]::WriteAllBytes((Join-Path $WorkRoot 'hex.exe'), $bodies.exe)
    [IO.File]::WriteAllBytes((Join-Path $WorkRoot 'hex.com'), $bodies.console)
    $scenario = switch -CaseSensitive ($fixtureCase) {
        'composed_ready_status_exit' { 'status_failed' }
        'composed_ready_status_unknown' { 'status_oversize' }
        'composed_ready_reply' { 'status_pid' }
        'composed_ready_reply_error' { 'seed_status_error' }
        'composed_ready_reply_uninstalled' { 'seed_status_uninstalled' }
        'composed_ready_reply_unknown' { 'seed_status_error' }
        'composed_ready_expired' { 'ready_timeout' }
        { $_ -clike 'composed_listener_running*' } { 'prepare_' + $_.Substring('composed_'.Length) }
        { $_ -clike 'composed_startup_*' } { $_.Substring('composed_'.Length) }
        { $_ -clike 'composed_capture_*' } { $_.Substring('composed_'.Length) }
        default { 'composed_success' }
    }
    [IO.File]::WriteAllText((Join-Path $WorkRoot 'fake-scenario.json'), (ConvertTo-Json $scenario -Compress))
    if ($fixtureCase -ceq 'composed_ready_reply_unknown') {
        $readFixtureStatus = ${function:Read-HexStatusReply}
        function Read-HexStatusReply([string]$Text, [int]$ExitCode, $Candidate, [int]$ResidentPid, [string]$SeedModelId, [switch]$Preparation) {
            try { & $readFixtureStatus @PSBoundParameters }
            catch { throw 'Invalid Hex reply property: modelXinstalled' }
        }
    }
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
    $relaunchExpiry = @{}
    if ($scenario -ceq 'capture_relaunch_expires') {
        $stopComposedJob = ${function:Stop-HexPairJob}
        function Stop-HexPairJob($Runner) {
            $relaunchExpiry.Observed = $step -ceq 'relaunch' -and $readyDiagnostic.predicate -ceq 'expired' -and
                $readyDiagnostic.state -ceq 'capture-unknown'
            & $stopComposedJob $Runner
        }
    }
    $runFixturePair = ${function:Invoke-HexPairQualification}
    function Invoke-HexPairQualification($WorkRoot, $Paths, $Hashes, $Candidate, $Target, $Limits, $Trace, $Leaf,
        [switch]$Preparation, [string]$ModelSeedPath, [hashtable]$WorkspaceAcquisition) {
        if ($rejectSeedPath) { Add-FixtureStep 'unexpected_pair_handoff' }
        $expected = @{ Overall = 1200000; Install = 300000; Command = 20000; Ready = 20000; Quit = 20000 }
        if (!$Preparation -or $ModelSeedPath -cne (Join-Path (Split-Path $Paths.Evidence -Parent) $fixtureModel.filename) -or
            $Limits.Count -ne $expected.Count) { throw 'Wrong seeded preparation handoff.' }
        foreach ($name in $expected.Keys) {
            if ($Limits[$name] -ne $expected[$name]) { throw 'A preparation limit changed.' }
        }
        Add-FixtureStep 'limits'
        if ($fixtureCase -cin 'composed_unverified_seed', 'composed_untyped_seed') {
            $unverifiedResult = $expectedProjection.Clone()
            $unverifiedResult.seed_verified = if ($fixtureCase -ceq 'composed_untyped_seed') { 'false' } else { $false }
            return $unverifiedResult
        }
        # Check the production arguments first, then keep the synthetic negative cases short.
        $PSBoundParameters.Limits = @{ Overall = 20000; Install = 5000; Command = 5000; Ready = 5000; Quit = 5000 }
        & $runFixturePair @PSBoundParameters
    }
    try {
        if ($fixtureCase -ceq 'composed_shell_existing_leaf') {
            Add-FixtureReadOnlyShellDirectories (Get-FixtureShellProfile $WorkRoot $Leaf)
            Add-FixtureStep 'shell_collision'
            $openFixtureWorkspace = ${function:Open-ProofWorkspace}
            function Open-ProofWorkspace([string]$WorkRoot, [string]$Leaf, [hashtable]$WorkspaceAcquisition) {
                try { & $openFixtureWorkspace @PSBoundParameters }
                catch {
                    $cause = $_.Exception.GetBaseException()
                    if ($cause -is [ComponentModel.Win32Exception] -and $cause.NativeErrorCode -eq 183) {
                        Add-FixtureStep 'shell_collision_refused'
                    }
                    throw
                }
            }
        }
        $projection = & $observeFixture $WorkRoot $InputDirectory $ContractJson $SourceCommit -Leaf $Leaf -ModelSeedPath $ModelSeedPath `
            -WorkspaceAcquisition $WorkspaceAcquisition
        if ($fixtureCase -ceq 'composed_success') {
            $profilePath = Get-FixtureShellProfile $WorkRoot $Leaf
            if (![IO.Directory]::Exists($profilePath)) { throw 'Expected proof profile was not created.' }
            Add-FixtureReadOnlyShellDirectories $profilePath
            Add-FixtureStep 'shell_dirs'
        }
        $projection
    }
    finally {
        if ($fixtureCase -clike 'composed_listener_running*') {
            $callLogs = @(Get-ChildItem -LiteralPath $WorkRoot -Filter calls.jsonl -File -Recurse)
            $expectedCount = if ($fixtureCase -ceq 'composed_listener_running') { 6 } else { 13 }
            if ($callLogs.Count -eq 1) {
                $nativeCalls = @([IO.File]::ReadLines($callLogs[0].FullName) | ForEach-Object { ConvertFrom-Json -AsHashtable $_ })
                if ($nativeCalls.Count -eq $expectedCount -and $nativeCalls[-1].args[0] -ceq 'status') {
                    Add-FixtureStep 'listener_status_reached'
                }
            }
        }
        if ($scenario -clike 'startup_*' -or $scenario -clike 'capture_*') {
            $family = $scenario.Split('_')[0]
            $polls = @(Get-ChildItem -LiteralPath $WorkRoot -Filter "$family-polls" -File -Recurse)
            if ($polls.Count -eq 1) {
                $count = $polls[0].Length
                $valid = switch -CaseSensitive ($scenario) {
                    'startup_recovers' { $count -eq 4 }
                    'capture_recovers' { $count -eq 5 }
                    'capture_unknown_then_recording' { $count -eq 2 }
                    'capture_relaunch_expires' { $count -gt 1 -and $relaunchExpiry.Observed }
                    { $_ -cin 'startup_expires', 'capture_expires' } { $count -gt 1 }
                    default { $count -eq 1 }
                }
                if ($valid) { Add-FixtureStep "${family}_polls" }
            }
        }
        if (($rejectSeedPath -or $fixtureCase -cin 'composed_evidence', 'composed_seed_identity') -and
            (Get-ChildItem -LiteralPath $WorkRoot -Filter calls.jsonl -File -Recurse)) {
            Add-FixtureStep 'unexpected_native_launch'
        }
    }
}

$signature = @{ status = 'Valid'; timestamped = $true }
$before = @{ app_version = $fixtureManifest.version; protocol = 6; model_id = 'parakeet_unified_en'; listener_running = $false }
$after = $before.Clone()
$expectedProjection = @{
    mode = 'prepare'; status = 'prepared'; target = 'windows_x86_64'; version = $fixtureManifest.version; capture_exercised = $false
    source_commit = $fixtureManifest.source_commit; publish_run = $fixtureCandidate.publish_run
    before = $before; after = $after; relaunch_new_pid = $true; seed_verified = $true
    sidenote_source_commit = $env:GITHUB_SHA; public_audio_sha256 = $waveIdentity.sha256
    artifacts = @(foreach ($item in $items) {
        @{ target = $item.target; kind = $item.kind; bytes = $item.bytes; sha256 = $item.sha256; signature = $signature }
    })
}
[IO.File]::WriteAllText((Join-Path $fixtureHome 'projection.json'), ($expectedProjection | ConvertTo-Json -Depth 8))
